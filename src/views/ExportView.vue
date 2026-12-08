<script setup lang="ts">
import { computed } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import { formatIpcError, pickFcpxmlSavePath } from '@/services/tauri';
import type { RationalTime } from '@/types/project';

interface ExportPreviewRow {
  key: string;
  index: number;
  fileName: string;
  sourcePath: string;
  inSecs: number;
  outSecs: number;
  durationSecs: number;
  gainDb: number | null;
  speechProtected: boolean;
  endClickTrimmed: boolean;
}

const store = useProjectStore();

function rationalToSecs(rt: RationalTime): number {
  if (rt.den === 0) {
    return 0;
  }
  return rt.num / rt.den;
}

function extractFileName(filePath: string): string {
  const parts = filePath.split(/[/\\]/).filter((part) => part.length > 0);
  return parts.length > 0 ? parts[parts.length - 1] : filePath;
}

function formatTimecode(totalSecs: number): string {
  if (!Number.isFinite(totalSecs) || totalSecs < 0) {
    return '00:00.0';
  }
  const hours = Math.floor(totalSecs / 3600);
  const minutes = Math.floor((totalSecs % 3600) / 60);
  const seconds = totalSecs % 60;
  const secStr = seconds.toFixed(1).padStart(4, '0');
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, '0')}:${secStr}`;
  }
  return `${String(minutes).padStart(2, '0')}:${secStr}`;
}

function formatGainDb(gainDb: number | null): string {
  if (gainDb === null) {
    return '–';
  }
  const sign = gainDb >= 0 ? '+' : '';
  return `${sign}${gainDb.toFixed(1)} dB`;
}

function buildDefaultExportFileName(projectName: string): string {
  const sanitized = projectName
    .trim()
    .replace(/[<>:"/\\|?*]+/g, '-')
    .replace(/\s+/g, '-');
  const base = sanitized.length > 0 ? sanitized : 'timeline';
  return `${base}.fcpxml`;
}

const fpsLabel = computed(() => {
  const tl = store.project?.timeline;
  if (!tl || tl.fpsDen === 0) {
    return '25 fps';
  }
  const value = tl.fpsNum / tl.fpsDen;
  return Number.isInteger(value) ? `${value} fps` : `${value.toFixed(2)} fps`;
});

const resolutionLabel = computed(() => {
  const tl = store.project?.timeline;
  if (!tl) {
    return '3840 × 2160';
  }
  return `${tl.width} × ${tl.height}`;
});

const hasCutPlan = computed(
  () => store.project?.lastCutPlan !== null && store.project?.lastCutPlan !== undefined,
);
const usingCutPlan = computed(() => (store.project?.lastCutPlan?.entries.length ?? 0) > 0);
const isEmptyCutPlan = computed(() => hasCutPlan.value && !usingCutPlan.value);
const excludedClipCount = computed(() => store.project?.lastCutPlan?.excludedClipIds.length ?? 0);

const exportRows = computed<ExportPreviewRow[]>(() => {
  const project = store.project;
  if (!project) {
    return [];
  }

  if (project.lastCutPlan !== null) {
    return project.lastCutPlan.entries.map((entry, idx) => {
      const inSecs = rationalToSecs(entry.inPoint);
      const durationSecs = rationalToSecs(entry.duration);
      return {
        key: `${entry.clipId}-${idx}`,
        index: idx + 1,
        fileName: extractFileName(entry.sourcePath),
        sourcePath: entry.sourcePath,
        inSecs,
        outSecs: inSecs + durationSecs,
        durationSecs,
        gainDb: entry.gainDb,
        speechProtected: entry.speechProtected,
        endClickTrimmed: entry.endClickTrimmed,
      };
    });
  }

  const activeClips = project.clips
    .filter((clip) => clip.decision !== 'rejected')
    .slice()
    .sort((a, b) => {
      const aIdx = a.timelineIndex ?? Number.MAX_SAFE_INTEGER;
      const bIdx = b.timelineIndex ?? Number.MAX_SAFE_INTEGER;
      return aIdx - bIdx;
    });

  return activeClips.map((clip, idx) => {
    const inSecs = clip.sourceBounds?.startSecs ?? 0;
    const outSecs = clip.sourceBounds?.endSecs ?? clip.metadata?.durationSecs ?? inSecs;
    const durationSecs = Math.max(0, outSecs - inSecs);
    return {
      key: `${clip.id}-${idx}`,
      index: idx + 1,
      fileName: extractFileName(clip.sourcePath),
      sourcePath: clip.sourcePath,
      inSecs,
      outSecs,
      durationSecs,
      gainDb: null,
      speechProtected: false,
      endClickTrimmed: false,
    };
  });
});

const totalDurationSecs = computed(() => {
  if (store.project?.lastCutPlan) {
    return rationalToSecs(store.project.lastCutPlan.totalDuration);
  }
  return exportRows.value.reduce((sum, row) => sum + row.durationSecs, 0);
});

const speechProtectedCount = computed(
  () => exportRows.value.filter((row) => row.speechProtected).length,
);
const endClickTrimmedCount = computed(
  () => exportRows.value.filter((row) => row.endClickTrimmed).length,
);
const normalizedClipCount = computed(
  () => exportRows.value.filter((row) => row.gainDb !== null).length,
);

const canGenerateCutPlan = computed(() => store.hasProject && !store.isBusy);
const canExport = computed(() => store.hasProject && exportRows.value.length > 0 && !store.isBusy);
const canReveal = computed(() => store.lastExportPath !== null && !store.isBusy);

async function handleGenerateCutPlan(): Promise<void> {
  if (!store.project) {
    return;
  }
  await store.generateCutPlan();
}

async function handleExportFcpxml(): Promise<void> {
  if (!store.project) {
    return;
  }
  store.clearError();
  try {
    const defaultName = buildDefaultExportFileName(store.project.name);
    const targetPath = await pickFcpxmlSavePath(defaultName);
    if (targetPath) {
      await store.exportFcpxml(targetPath);
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleRevealExport(): Promise<void> {
  if (!store.lastExportPath) {
    return;
  }
  await store.revealInFolder(store.lastExportPath);
}
</script>

<template>
  <div class="space-y-6">
    <!-- Timeline-Zusammenfassung -->
    <section
      class="stats stats-vertical w-full border border-base-300 bg-base-200 lg:stats-horizontal"
    >
      <div class="stat">
        <div class="stat-title">Projekt</div>
        <div class="stat-value text-xl">
          {{ store.project ? store.project.name : 'Kein Projekt' }}
        </div>
        <div class="stat-desc">
          {{ store.project ? store.project.projectDir : 'Noch nicht geöffnet' }}
        </div>
      </div>

      <div class="stat">
        <div class="stat-title">Timeline-Format</div>
        <div class="stat-value text-xl">{{ resolutionLabel }}</div>
        <div class="stat-desc">
          {{ fpsLabel }} · FCPXML {{ store.project?.timeline.fcpxmlVersion ?? '1.9' }}
        </div>
      </div>

      <div class="stat">
        <div class="stat-title">Export-Umfang</div>
        <div class="stat-value text-xl">{{ exportRows.length }} Clips</div>
        <div class="stat-desc">
          Gesamtdauer {{ formatTimecode(totalDurationSecs) }} ·
          {{
            hasCutPlan
              ? 'Schnittplan'
              : exportRows.length > 0
                ? 'Aktive Clips'
                : 'Keine Clips vorhanden'
          }}<template v-if="hasCutPlan && excludedClipCount > 0">
            · {{ excludedClipCount }} ausgeschlossen
          </template>
        </div>
      </div>
    </section>

    <!-- Hinweis bei leerem Schnittplan -->
    <div v-if="isEmptyCutPlan" role="alert" class="alert alert-info alert-soft sm:alert-horizontal">
      <span>
        Der berechnete Schnittplan enthält keine Clips – alle Clips wurden durch die aktuellen
        Schnittregeln ausgeschlossen oder sind zu kurz. Passen Sie im Tab „3. Schnittregeln“ die
        Schwellenwerte an oder markieren Sie gewünschte Clips im Tab „2. Sichten“.
      </span>
      <div class="flex shrink-0 flex-wrap gap-2">
        <button
          type="button"
          class="btn btn-sm"
          :disabled="store.isBusy"
          @click="store.setActiveTab('rules')"
        >
          Zu 3. Schnittregeln
        </button>
      </div>
    </div>

    <!-- Erfolgs-Banner nach FCPXML-Export -->
    <div
      v-if="store.lastExportPath"
      role="alert"
      class="alert alert-success alert-soft sm:alert-horizontal"
    >
      <div class="min-w-0">
        <div class="font-semibold">FCPXML erfolgreich exportiert</div>
        <div class="break-all font-mono text-xs opacity-80">{{ store.lastExportPath }}</div>
      </div>
      <div class="flex shrink-0 flex-wrap gap-2">
        <button type="button" class="btn btn-sm" :disabled="!canReveal" @click="handleRevealExport">
          Im Ordner anzeigen
        </button>
      </div>
    </div>

    <!-- Export-Aktionen & Vorschau-Liste -->
    <section class="card card-border bg-base-200">
      <div class="card-body space-y-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 class="card-title">FCPXML-Export für DaVinci Resolve 21</h2>
            <p class="text-sm text-base-content/70">
              Exportiert eine bildgenaue <code>.fcpxml</code>-Timeline inklusive
              O-Ton-Pegelanpassung (<code>&lt;adjust-volume&gt;</code>) ohne Neukodierung der
              Originaldateien.
            </p>
          </div>
          <div class="flex flex-wrap gap-2">
            <button
              type="button"
              class="btn btn-secondary"
              :disabled="!canGenerateCutPlan"
              @click="handleGenerateCutPlan"
            >
              {{ usingCutPlan ? 'Schnittplan neu berechnen' : 'Schnittplan berechnen' }}
            </button>
            <button
              type="button"
              class="btn btn-primary"
              :disabled="!canExport"
              @click="handleExportFcpxml"
            >
              FCPXML exportieren
            </button>
            <button type="button" class="btn" :disabled="!canReveal" @click="handleRevealExport">
              Im Ordner anzeigen
            </button>
          </div>
        </div>

        <div
          v-if="store.hasProject && !hasCutPlan && exportRows.length > 0"
          role="alert"
          class="alert alert-info alert-soft"
        >
          <span>
            Die Vorschau listet aktuell alle aktiven Clips ohne automatisches Trimmen oder
            Pegel-Normalisierung. Über „Schnittplan berechnen“ oder „FCPXML exportieren“ werden Ihre
            konfigurierten Schnittregeln angewendet.
          </span>
        </div>

        <div v-if="usingCutPlan" class="flex flex-wrap items-center gap-2">
          <span class="badge badge-soft badge-info badge-sm">
            Sprachschutz: {{ speechProtectedCount }}
          </span>
          <span class="badge badge-soft badge-warning badge-sm">
            Klick entfernt: {{ endClickTrimmedCount }}
          </span>
          <span class="badge badge-soft badge-neutral badge-sm">
            Pegel angepasst: {{ normalizedClipCount }}
          </span>
        </div>

        <div
          v-if="exportRows.length > 0"
          class="overflow-x-auto rounded-box border border-base-300 bg-base-100"
        >
          <table class="table table-zebra table-sm">
            <thead>
              <tr>
                <th>#</th>
                <th>Quelldatei</th>
                <th class="text-right">In</th>
                <th class="text-right">Out</th>
                <th class="text-right">Länge</th>
                <th class="text-right">Pegel</th>
                <th>Hinweise</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="row in exportRows" :key="row.key">
                <th class="font-mono text-xs text-base-content/60">{{ row.index }}</th>
                <td>
                  <div class="font-medium">{{ row.fileName }}</div>
                  <div
                    class="max-w-md truncate text-xs text-base-content/60"
                    :title="row.sourcePath"
                  >
                    {{ row.sourcePath }}
                  </div>
                </td>
                <td class="text-right font-mono text-xs">{{ formatTimecode(row.inSecs) }}</td>
                <td class="text-right font-mono text-xs">{{ formatTimecode(row.outSecs) }}</td>
                <td class="text-right font-mono text-xs">{{ formatTimecode(row.durationSecs) }}</td>
                <td class="text-right font-mono text-xs">{{ formatGainDb(row.gainDb) }}</td>
                <td>
                  <div class="flex flex-wrap gap-1">
                    <span v-if="row.speechProtected" class="badge badge-soft badge-info badge-xs">
                      Sprachschutz
                    </span>
                    <span
                      v-if="row.endClickTrimmed"
                      class="badge badge-soft badge-warning badge-xs"
                    >
                      Klick entfernt
                    </span>
                    <span
                      v-if="!row.speechProtected && !row.endClickTrimmed"
                      class="text-xs text-base-content/50"
                    >
                      –
                    </span>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>

        <div v-else class="card card-dash bg-base-100">
          <div class="card-body items-center gap-3 py-12 text-center">
            <h3 class="text-base font-semibold">Noch keine exportierbaren Clips vorhanden</h3>
            <p class="max-w-md text-sm text-base-content/70">
              Importieren Sie zuerst Medienordner oder eine DaVinci-Resolve-Timeline (FCPXML) im Tab
              „1. Projekt &amp; Import“ oder berechnen Sie einen Schnittplan. Danach erscheinen hier
              alle übernommenen Clips mit In/Out-Punkten, Dauer und Pegel-Hinweisen.
            </p>
            <div class="card-actions pt-2">
              <button
                type="button"
                class="btn btn-sm btn-primary"
                :disabled="store.isBusy"
                @click="store.setActiveTab('import')"
              >
                Zu 1. Projekt &amp; Import
              </button>
            </div>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
