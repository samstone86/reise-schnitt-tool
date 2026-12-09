<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import { toThumbnailUrl } from '@/services/tauri';
import { formatOffsetSecs, normalizeCameraKey, useProjectStore } from '@/stores/projectStore';
import type { CameraGroupSummary, CameraOffset, Clip } from '@/types/project';

interface DraftOffset {
  negative: boolean;
  hours: number;
  minutes: number;
  seconds: number;
}

const store = useProjectStore();

const dateTimeFormatter = new Intl.DateTimeFormat('de-DE', {
  dateStyle: 'short',
  timeStyle: 'medium',
});

const isExpanded = ref(false);
const hasUserToggled = ref(false);
const isPairSyncOpen = ref(false);
const isSaving = ref(false);

const drafts = ref<Record<string, DraftOffset>>({});
const refClipId = ref('');
const targetClipId = ref('');

const summaries = computed<CameraGroupSummary[]>(() => store.cameraSummaries);
const clips = computed<Clip[]>(() => store.project?.clips ?? []);

function secondsToDraft(totalSecs: number): DraftOffset {
  const truncated = Math.trunc(totalSecs);
  const negative = truncated < 0;
  const abs = Math.abs(truncated);
  const hours = Math.floor(abs / 3600);
  const minutes = Math.floor((abs % 3600) / 60);
  const seconds = abs % 60;
  return { negative, hours, minutes, seconds };
}

function draftToSeconds(draft: DraftOffset | undefined): number {
  if (!draft) {
    return 0;
  }
  const abs = draft.hours * 3600 + draft.minutes * 60 + draft.seconds;
  if (abs === 0) {
    return 0;
  }
  return draft.negative ? -abs : abs;
}

function formatUtcTimestamp(iso: string | null): string | null {
  if (!iso) {
    return null;
  }
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) {
    return iso;
  }
  return dateTimeFormatter.format(new Date(ms));
}

function formatTimestampMs(ms: number): string {
  return dateTimeFormatter.format(new Date(ms));
}

function formatDateRange(summary: CameraGroupSummary): string {
  const earliest = formatUtcTimestamp(summary.earliestUtc);
  const latest = formatUtcTimestamp(summary.latestUtc);
  if (!earliest && !latest) {
    return 'Keine Zeitstempel';
  }
  if (earliest && (!latest || earliest === latest)) {
    return earliest;
  }
  if (!earliest && latest) {
    return latest;
  }
  return `${earliest} – ${latest}`;
}

function syncDraftsFromSummaries(list: CameraGroupSummary[]): void {
  const next: Record<string, DraftOffset> = {};
  for (const item of list) {
    next[item.cameraKey] = secondsToDraft(item.currentOffsetSecs);
  }
  drafts.value = next;
}

watch(
  summaries,
  (list) => {
    syncDraftsFromSummaries(list);
    if (!hasUserToggled.value) {
      const hasSuggestion = list.some(
        (item) => item.suggestedOffsetSecs !== null && item.suggestedOffsetSecs !== 0,
      );
      isExpanded.value = list.length >= 2 && hasSuggestion;
    }
  },
  { immediate: true },
);

const activeOffsetCount = computed(
  () => summaries.value.filter((item) => item.currentOffsetSecs !== 0).length,
);

const pendingSuggestionCount = computed(
  () =>
    summaries.value.filter(
      (item) =>
        item.suggestedOffsetSecs !== null &&
        item.suggestedOffsetSecs !== 0 &&
        draftToSeconds(drafts.value[item.cameraKey]) !== item.suggestedOffsetSecs,
    ).length,
);

const isDirty = computed(() =>
  summaries.value.some(
    (item) => draftToSeconds(drafts.value[item.cameraKey]) !== item.currentOffsetSecs,
  ),
);

function getDraft(cameraKey: string): DraftOffset {
  return drafts.value[cameraKey] ?? secondsToDraft(0);
}

function getDraftOffsetSecs(cameraKey: string): number {
  return draftToSeconds(drafts.value[cameraKey]);
}

function toggleExpanded(): void {
  hasUserToggled.value = true;
  isExpanded.value = !isExpanded.value;
}

function toggleSign(cameraKey: string): void {
  const draft = getDraft(cameraKey);
  drafts.value[cameraKey] = {
    ...draft,
    negative: !draft.negative,
  };
}

function parseClampedInt(raw: string, max: number): number {
  const parsed = Number.parseInt(raw, 10);
  if (Number.isNaN(parsed) || parsed < 0) {
    return 0;
  }
  return Math.min(max, parsed);
}

function updateHours(cameraKey: string, event: Event): void {
  const target = event.target as HTMLInputElement;
  const draft = getDraft(cameraKey);
  drafts.value[cameraKey] = {
    ...draft,
    hours: parseClampedInt(target.value, 99),
  };
}

function updateMinutes(cameraKey: string, event: Event): void {
  const target = event.target as HTMLInputElement;
  const draft = getDraft(cameraKey);
  drafts.value[cameraKey] = {
    ...draft,
    minutes: parseClampedInt(target.value, 59),
  };
}

function updateSeconds(cameraKey: string, event: Event): void {
  const target = event.target as HTMLInputElement;
  const draft = getDraft(cameraKey);
  drafts.value[cameraKey] = {
    ...draft,
    seconds: parseClampedInt(target.value, 59),
  };
}

function setDraftOffsetSecs(cameraKey: string, offsetSecs: number): void {
  drafts.value[cameraKey] = secondsToDraft(offsetSecs);
}

function resetCameraDraft(cameraKey: string): void {
  drafts.value[cameraKey] = secondsToDraft(0);
}

function resetAllDrafts(): void {
  syncDraftsFromSummaries(summaries.value);
}

async function saveOffsets(): Promise<void> {
  if (!isDirty.value || store.isBusy || isSaving.value) {
    return;
  }
  isSaving.value = true;
  try {
    const payload: CameraOffset[] = summaries.value.map((item) => ({
      cameraKey: item.cameraKey,
      offsetSecs: getDraftOffsetSecs(item.cameraKey),
    }));
    await store.updateCameraOffsets(payload);
  } finally {
    isSaving.value = false;
  }
}

// --- Pair Sync ("2 Clips gleichzeitig") ---

const timestampedClips = computed(() =>
  clips.value.filter((clip) => {
    const raw = clip.metadata?.creationTime;
    return typeof raw === 'string' && !Number.isNaN(Date.parse(raw));
  }),
);

function getClipFileName(clip: Clip): string {
  const parts = clip.sourcePath.split(/[/\\]/);
  return parts[parts.length - 1] || clip.sourcePath;
}

function getClipOptionLabel(clip: Clip): string {
  const cam = normalizeCameraKey(clip.metadata?.cameraModel);
  const time = formatUtcTimestamp(clip.metadata?.creationTime ?? null) ?? 'Unbekannt';
  return `[${cam}] ${getClipFileName(clip)} — ${time}`;
}

function getClipThumbUrl(clip: Clip | null): string {
  if (!clip || clip.thumbnails.length === 0) {
    return '';
  }
  return toThumbnailUrl(clip.thumbnails[0] ?? '');
}

const timestampedCameraCount = computed(() => {
  const keys = new Set<string>();
  for (const clip of timestampedClips.value) {
    keys.add(normalizeCameraKey(clip.metadata?.cameraModel));
  }
  return keys.size;
});

const canPairSync = computed(() => timestampedCameraCount.value >= 2);

const refClip = computed<Clip | null>(
  () => timestampedClips.value.find((clip) => clip.id === refClipId.value) ?? null,
);

const refCameraKey = computed<string | null>(() =>
  refClip.value ? normalizeCameraKey(refClip.value.metadata?.cameraModel) : null,
);

const targetClipOptions = computed<Clip[]>(() => {
  if (!refCameraKey.value) {
    return timestampedClips.value;
  }
  return timestampedClips.value.filter(
    (clip) => normalizeCameraKey(clip.metadata?.cameraModel) !== refCameraKey.value,
  );
});

const targetClip = computed<Clip | null>(
  () => targetClipOptions.value.find((clip) => clip.id === targetClipId.value) ?? null,
);

const targetCameraKey = computed<string | null>(() =>
  targetClip.value ? normalizeCameraKey(targetClip.value.metadata?.cameraModel) : null,
);

watch(
  [timestampedClips, refClipId],
  () => {
    if (refClipId.value && !timestampedClips.value.some((clip) => clip.id === refClipId.value)) {
      refClipId.value = '';
    }
    if (
      targetClipId.value &&
      !targetClipOptions.value.some((clip) => clip.id === targetClipId.value)
    ) {
      targetClipId.value = '';
    }
  },
  { immediate: true },
);

interface ClipTimestampInfo {
  rawMs: number;
  effectiveMs: number;
  offsetSecs: number;
}

function getClipTimestampInfo(clip: Clip | null): ClipTimestampInfo | null {
  const raw = clip?.metadata?.creationTime;
  if (!clip || !raw) {
    return null;
  }
  const rawMs = Date.parse(raw);
  if (Number.isNaN(rawMs)) {
    return null;
  }
  const cameraKey = normalizeCameraKey(clip.metadata?.cameraModel);
  const offsetSecs = getDraftOffsetSecs(cameraKey);
  return {
    rawMs,
    effectiveMs: rawMs + offsetSecs * 1000,
    offsetSecs,
  };
}

const refClipTimestamps = computed<ClipTimestampInfo | null>(() =>
  getClipTimestampInfo(refClip.value),
);

const targetClipTimestamps = computed<ClipTimestampInfo | null>(() =>
  getClipTimestampInfo(targetClip.value),
);

const calculatedPairOffsetSecs = computed<number | null>(() => {
  if (!refClipTimestamps.value || !targetClipTimestamps.value) {
    return null;
  }
  return Math.round(
    (refClipTimestamps.value.effectiveMs - targetClipTimestamps.value.rawMs) / 1000,
  );
});

function applyPairSyncOffset(): void {
  if (targetCameraKey.value === null || calculatedPairOffsetSecs.value === null) {
    return;
  }
  setDraftOffsetSecs(targetCameraKey.value, calculatedPairOffsetSecs.value);
}
</script>

<template>
  <section class="card card-border bg-base-200" aria-label="Kamera-Zeitversatz">
    <div class="card-body gap-4 p-4">
      <!-- Einklappbare Kopfzeile -->
      <div class="flex flex-wrap items-center justify-between gap-2">
        <button
          type="button"
          class="flex min-w-0 flex-1 items-center gap-2 text-left"
          :aria-expanded="isExpanded"
          @click="toggleExpanded"
        >
          <span class="text-sm font-semibold">Kamera-Zeitversatz &amp; Synchronisation</span>
          <span class="badge badge-sm badge-soft">
            {{ summaries.length }} {{ summaries.length === 1 ? 'Kamera' : 'Kameras' }}
          </span>
          <span v-if="activeOffsetCount > 0" class="badge badge-sm badge-primary badge-soft">
            {{ activeOffsetCount }} {{ activeOffsetCount === 1 ? 'Versatz' : 'Versätze' }} aktiv
          </span>
          <span v-if="pendingSuggestionCount > 0" class="badge badge-sm badge-warning badge-soft">
            Vorschlag verfügbar
          </span>
          <span v-if="isDirty" class="badge badge-sm badge-warning">Ungespeichert</span>
        </button>

        <button
          type="button"
          class="btn btn-xs btn-ghost shrink-0"
          :aria-expanded="isExpanded"
          @click="toggleExpanded"
        >
          {{ isExpanded ? 'Zuklappen' : 'Aufklappen' }}
        </button>
      </div>

      <!-- Inhalt -->
      <div v-if="isExpanded" class="space-y-4 border-t border-base-300 pt-4">
        <p class="text-xs leading-relaxed text-base-content/70">
          Korrigieren Sie Uhrzeit- oder Zeitzonenabweichungen einzelner Kameras. Positive Werte
          verschieben die Aufnahmezeit nach vorne, negative Werte nach hinten.
        </p>

        <!-- Kameratabelle -->
        <div v-if="summaries.length > 0" class="overflow-x-auto">
          <table class="table table-sm">
            <thead>
              <tr>
                <th>Kamera</th>
                <th class="text-right">Clips</th>
                <th>Original-Zeitraum</th>
                <th>Zeitversatz (±HH:MM:SS)</th>
                <th>Vollstunden-Vorschlag</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="summary in summaries" :key="summary.cameraKey">
                <td class="font-medium">{{ summary.cameraKey }}</td>
                <td class="text-right font-mono tabular-nums">{{ summary.clipCount }}</td>
                <td class="text-xs text-base-content/70">
                  {{ formatDateRange(summary) }}
                </td>
                <td>
                  <div class="flex flex-wrap items-center gap-1.5">
                    <div class="join items-center">
                      <button
                        type="button"
                        class="btn btn-xs join-item w-8 font-mono"
                        :class="getDraft(summary.cameraKey).negative ? 'btn-warning' : 'btn-soft'"
                        :aria-label="`Vorzeichen für ${summary.cameraKey} umschalten`"
                        :disabled="store.isBusy || isSaving"
                        @click="toggleSign(summary.cameraKey)"
                      >
                        {{ getDraft(summary.cameraKey).negative ? '-' : '+' }}
                      </button>
                      <input
                        type="number"
                        min="0"
                        max="99"
                        step="1"
                        class="input input-xs join-item w-14 text-center font-mono tabular-nums"
                        :value="getDraft(summary.cameraKey).hours"
                        :aria-label="`Stunden für ${summary.cameraKey}`"
                        :disabled="store.isBusy || isSaving"
                        @input="updateHours(summary.cameraKey, $event)"
                      />
                      <span class="px-0.5 font-mono text-xs text-base-content/60">:</span>
                      <input
                        type="number"
                        min="0"
                        max="59"
                        step="1"
                        class="input input-xs join-item w-14 text-center font-mono tabular-nums"
                        :value="getDraft(summary.cameraKey).minutes"
                        :aria-label="`Minuten für ${summary.cameraKey}`"
                        :disabled="store.isBusy || isSaving"
                        @input="updateMinutes(summary.cameraKey, $event)"
                      />
                      <span class="px-0.5 font-mono text-xs text-base-content/60">:</span>
                      <input
                        type="number"
                        min="0"
                        max="59"
                        step="1"
                        class="input input-xs join-item w-14 text-center font-mono tabular-nums"
                        :value="getDraft(summary.cameraKey).seconds"
                        :aria-label="`Sekunden für ${summary.cameraKey}`"
                        :disabled="store.isBusy || isSaving"
                        @input="updateSeconds(summary.cameraKey, $event)"
                      />
                    </div>

                    <button
                      v-if="getDraftOffsetSecs(summary.cameraKey) !== 0"
                      type="button"
                      class="btn btn-xs btn-ghost font-mono"
                      title="Zeitversatz auf 0 zurücksetzen"
                      :disabled="store.isBusy || isSaving"
                      @click="resetCameraDraft(summary.cameraKey)"
                    >
                      0
                    </button>
                  </div>
                </td>
                <td>
                  <div
                    v-if="summary.suggestedOffsetSecs !== null && summary.suggestedOffsetSecs !== 0"
                    class="flex flex-wrap items-center gap-2"
                  >
                    <span class="badge badge-xs badge-warning badge-soft font-mono">
                      {{ formatOffsetSecs(summary.suggestedOffsetSecs) }}
                    </span>
                    <button
                      v-if="getDraftOffsetSecs(summary.cameraKey) !== summary.suggestedOffsetSecs"
                      type="button"
                      class="btn btn-xs btn-secondary"
                      :disabled="store.isBusy || isSaving"
                      @click="setDraftOffsetSecs(summary.cameraKey, summary.suggestedOffsetSecs)"
                    >
                      Vorschlag {{ formatOffsetSecs(summary.suggestedOffsetSecs) }} übernehmen
                    </button>
                    <span v-else class="badge badge-xs badge-success badge-soft">Übernommen</span>
                  </div>
                  <span v-else class="text-xs text-base-content/50">–</span>
                </td>
              </tr>
            </tbody>
          </table>
        </div>

        <p v-else class="text-xs leading-relaxed text-base-content/70">
          Noch keine Kameragruppen verfügbar. Im Desktop-Modus werden Kameras automatisch nach ihren
          Metadaten gruppiert.
        </p>

        <!-- "2 Clips gleichzeitig"-Abgleich (Pair Sync) -->
        <div
          v-if="canPairSync"
          class="rounded-box border border-base-300 bg-base-100/60 p-3 space-y-3"
        >
          <div class="flex flex-wrap items-center justify-between gap-2">
            <div class="min-w-0">
              <h3 class="text-sm font-semibold">„2 Clips gleichzeitig“-Abgleich</h3>
              <p class="text-xs leading-relaxed text-base-content/70">
                Wählen Sie zwei gleichzeitig aufgenommene Clips verschiedener Kameras, um den
                exakten Zeitversatz automatisch zu berechnen.
              </p>
            </div>
            <button
              type="button"
              class="btn btn-xs btn-outline shrink-0"
              :aria-expanded="isPairSyncOpen"
              @click="isPairSyncOpen = !isPairSyncOpen"
            >
              {{ isPairSyncOpen ? 'Abgleich ausblenden' : 'Clip-Paar vergleichen' }}
            </button>
          </div>

          <div v-if="isPairSyncOpen" class="space-y-4 border-t border-base-300 pt-3">
            <div class="grid grid-cols-1 gap-4 md:grid-cols-2">
              <!-- Referenz-Clip (Kamera A) -->
              <fieldset class="fieldset min-w-0 gap-2">
                <legend class="fieldset-legend text-xs">Referenz-Clip (Kamera A)</legend>
                <select
                  v-model="refClipId"
                  class="select select-sm w-full"
                  aria-label="Referenz-Clip auswählen"
                >
                  <option value="">Referenz-Clip wählen…</option>
                  <option v-for="clip in timestampedClips" :key="clip.id" :value="clip.id">
                    {{ getClipOptionLabel(clip) }}
                  </option>
                </select>

                <div
                  v-if="refClip && refClipTimestamps"
                  class="rounded-box border border-base-300 bg-base-200 p-3 space-y-2"
                >
                  <div class="aspect-video w-full overflow-hidden rounded-field bg-base-300">
                    <img
                      v-if="getClipThumbUrl(refClip)"
                      :src="getClipThumbUrl(refClip)"
                      :alt="`Vorschau für ${getClipFileName(refClip)}`"
                      class="h-full w-full object-cover"
                    />
                    <div
                      v-else
                      class="flex h-full w-full items-center justify-center text-xs text-base-content/50"
                    >
                      Keine Vorschau verfügbar
                    </div>
                  </div>
                  <div class="min-w-0 space-y-1 text-xs">
                    <p class="truncate font-semibold">{{ refCameraKey }}</p>
                    <p class="text-base-content/70">
                      Original: {{ formatTimestampMs(refClipTimestamps.rawMs) }}
                    </p>
                    <p class="flex flex-wrap items-center gap-1.5">
                      <span
                        >Korrigiert: {{ formatTimestampMs(refClipTimestamps.effectiveMs) }}</span
                      >
                      <span
                        v-if="refClipTimestamps.offsetSecs !== 0"
                        class="badge badge-xs badge-primary badge-soft font-mono"
                      >
                        {{ formatOffsetSecs(refClipTimestamps.offsetSecs) }}
                      </span>
                    </p>
                  </div>
                </div>
              </fieldset>

              <!-- Ziel-Clip (Kamera B) -->
              <fieldset class="fieldset min-w-0 gap-2">
                <legend class="fieldset-legend text-xs">Ziel-Clip (Kamera B)</legend>
                <select
                  v-model="targetClipId"
                  class="select select-sm w-full"
                  aria-label="Ziel-Clip auswählen"
                >
                  <option value="">Ziel-Clip wählen…</option>
                  <option v-for="clip in targetClipOptions" :key="clip.id" :value="clip.id">
                    {{ getClipOptionLabel(clip) }}
                  </option>
                </select>

                <div
                  v-if="targetClip && targetClipTimestamps"
                  class="rounded-box border border-base-300 bg-base-200 p-3 space-y-2"
                >
                  <div class="aspect-video w-full overflow-hidden rounded-field bg-base-300">
                    <img
                      v-if="getClipThumbUrl(targetClip)"
                      :src="getClipThumbUrl(targetClip)"
                      :alt="`Vorschau für ${getClipFileName(targetClip)}`"
                      class="h-full w-full object-cover"
                    />
                    <div
                      v-else
                      class="flex h-full w-full items-center justify-center text-xs text-base-content/50"
                    >
                      Keine Vorschau verfügbar
                    </div>
                  </div>
                  <div class="min-w-0 space-y-1 text-xs">
                    <p class="truncate font-semibold">{{ targetCameraKey }}</p>
                    <p class="text-base-content/70">
                      Original: {{ formatTimestampMs(targetClipTimestamps.rawMs) }}
                    </p>
                    <p class="flex flex-wrap items-center gap-1.5">
                      <span>
                        Korrigiert: {{ formatTimestampMs(targetClipTimestamps.effectiveMs) }}
                      </span>
                      <span
                        v-if="targetClipTimestamps.offsetSecs !== 0"
                        class="badge badge-xs badge-primary badge-soft font-mono"
                      >
                        {{ formatOffsetSecs(targetClipTimestamps.offsetSecs) }}
                      </span>
                    </p>
                  </div>
                </div>
              </fieldset>
            </div>

            <!-- Live-Berechnung & Übernehmen -->
            <div
              v-if="calculatedPairOffsetSecs !== null && targetCameraKey"
              class="flex flex-wrap items-center justify-between gap-3 rounded-box border border-base-300 bg-base-200 px-3 py-2.5"
            >
              <div class="flex flex-wrap items-center gap-2 text-xs">
                <span class="text-base-content/70">Berechneter Versatz für</span>
                <span class="font-semibold">{{ targetCameraKey }}:</span>
                <span class="badge badge-sm badge-info badge-soft font-mono">
                  {{ formatOffsetSecs(calculatedPairOffsetSecs) }}
                </span>
              </div>
              <button
                type="button"
                class="btn btn-sm btn-secondary"
                :disabled="store.isBusy || isSaving"
                @click="applyPairSyncOffset"
              >
                Offset für {{ targetCameraKey }} übernehmen
              </button>
            </div>
          </div>
        </div>

        <!-- Fußzeile mit Aktionen -->
        <div
          v-if="summaries.length > 0"
          class="flex flex-wrap items-center justify-end gap-2 border-t border-base-300 pt-3"
        >
          <button
            type="button"
            class="btn btn-sm btn-ghost"
            :disabled="!isDirty || store.isBusy || isSaving"
            @click="resetAllDrafts"
          >
            Zurücksetzen
          </button>
          <button
            type="button"
            class="btn btn-sm btn-primary"
            :disabled="!isDirty || store.isBusy || isSaving"
            @click="saveOffsets"
          >
            {{ isSaving ? 'Speichere…' : 'Offsets speichern' }}
          </button>
        </div>
      </div>
    </div>
  </section>
</template>
