<script setup lang="ts">
import { computed, reactive, ref, watch } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import {
  createDefaultCutRules,
  createDefaultTimelineSettings,
  type CutRules,
  type TimelineSettings,
} from '@/types/project';

const store = useProjectStore();

const rulesForm = reactive<CutRules>(createDefaultCutRules());
const timelineForm = reactive<TimelineSettings>(createDefaultTimelineSettings());
const unlimitedMaxLength = ref(false);
const maxLengthInput = ref(15);
const savedNotice = ref<string | null>(null);

function syncFromStore(): void {
  const srcRules = store.project?.rules ?? createDefaultCutRules();
  const srcTimeline = store.project?.timeline ?? createDefaultTimelineSettings();

  rulesForm.trimMode = srcRules.trimMode;
  rulesForm.minClipDurationSecs = srcRules.minClipDurationSecs;
  rulesForm.maxClipDurationSecs = srcRules.maxClipDurationSecs;
  rulesForm.minQualityScore = srcRules.minQualityScore;
  rulesForm.sortOrder = srcRules.sortOrder;
  rulesForm.seed = srcRules.seed;
  rulesForm.audioTrim = { ...srcRules.audioTrim };
  rulesForm.audioNormalization = { ...srcRules.audioNormalization };

  unlimitedMaxLength.value = srcRules.maxClipDurationSecs === null;
  maxLengthInput.value = srcRules.maxClipDurationSecs ?? 15;

  timelineForm.fpsNum = srcTimeline.fpsNum;
  timelineForm.fpsDen = srcTimeline.fpsDen;
  timelineForm.width = srcTimeline.width;
  timelineForm.height = srcTimeline.height;
  timelineForm.fcpxmlVersion = srcTimeline.fcpxmlVersion;
}

watch(
  () => store.project,
  () => {
    syncFromStore();
  },
  { immediate: true },
);

const resolutionPreset = computed({
  get(): string {
    return `${timelineForm.width}x${timelineForm.height}`;
  },
  set(value: string): void {
    const [w, h] = value.split('x').map((part) => Number.parseInt(part, 10));
    if (Number.isFinite(w) && Number.isFinite(h) && w && h) {
      timelineForm.width = w;
      timelineForm.height = h;
    }
  },
});

const fpsPreset = computed({
  get(): string {
    return `${timelineForm.fpsNum}/${timelineForm.fpsDen}`;
  },
  set(value: string): void {
    const [num, den] = value.split('/').map((part) => Number.parseInt(part, 10));
    if (Number.isFinite(num) && Number.isFinite(den) && num && den) {
      timelineForm.fpsNum = num;
      timelineForm.fpsDen = den;
    }
  },
});

async function saveSettings(): Promise<boolean> {
  const rulesPayload: CutRules = {
    trimMode: rulesForm.trimMode,
    minClipDurationSecs: Number(rulesForm.minClipDurationSecs),
    maxClipDurationSecs: unlimitedMaxLength.value ? null : Number(maxLengthInput.value),
    minQualityScore: Number(rulesForm.minQualityScore),
    sortOrder: rulesForm.sortOrder,
    audioTrim: {
      enabled: rulesForm.audioTrim.enabled,
      speechPreRollSecs: Number(rulesForm.audioTrim.speechPreRollSecs),
      speechSearchWindowSecs: Number(rulesForm.audioTrim.speechSearchWindowSecs),
      removeEndClicks: rulesForm.audioTrim.removeEndClicks,
      protectSpeech: rulesForm.audioTrim.protectSpeech,
    },
    audioNormalization: {
      enabled: rulesForm.audioNormalization.enabled,
      targetRmsDb: Number(rulesForm.audioNormalization.targetRmsDb),
      maxGainDb: Number(rulesForm.audioNormalization.maxGainDb),
    },
    seed: Number(rulesForm.seed),
  };

  const timelinePayload: TimelineSettings = {
    fpsNum: Number(timelineForm.fpsNum),
    fpsDen: Number(timelineForm.fpsDen),
    width: Number(timelineForm.width),
    height: Number(timelineForm.height),
    fcpxmlVersion: timelineForm.fcpxmlVersion,
  };

  const rulesOk = await store.updateRules(rulesPayload);
  if (!rulesOk) {
    return false;
  }

  return store.updateTimeline(timelinePayload);
}

async function handleSave(): Promise<void> {
  savedNotice.value = null;
  const saved = await saveSettings();
  if (saved) {
    savedNotice.value = 'Schnittregeln und Timeline-Einstellungen wurden gespeichert.';
  }
}

async function handleGenerateCutPlan(): Promise<void> {
  savedNotice.value = null;
  const saved = await saveSettings();
  if (!saved) {
    return;
  }

  const ok = await store.generateCutPlan();
  if (ok && store.project?.lastCutPlan) {
    const entriesCount = store.project.lastCutPlan.entries.length;
    const excludedCount = store.project.lastCutPlan.excludedClipIds.length;
    savedNotice.value = `Schnittplan erstellt: ${entriesCount} Clips übernommen, ${excludedCount} ausgeschlossen.`;
  }
}
</script>

<template>
  <form class="space-y-6" @submit.prevent="handleSave">
    <div
      v-if="!store.hasProject"
      role="alert"
      class="alert alert-warning alert-soft sm:alert-horizontal"
    >
      <span>
        Kein Projekt geöffnet. Sie können die Standardwerte einsehen, zum Speichern bitte zuerst im
        Schritt „1. Projekt &amp; Import“ ein Projekt anlegen oder öffnen.
      </span>
    </div>

    <div v-if="savedNotice" role="alert" class="alert alert-success alert-soft sm:alert-horizontal">
      <span>{{ savedNotice }}</span>
      <button type="button" class="btn btn-sm btn-ghost" @click="savedNotice = null">
        Schließen
      </button>
    </div>

    <div class="grid grid-cols-1 gap-6 lg:grid-cols-2">
      <!-- Schnitt- & Qualitätsregeln -->
      <section class="card card-border bg-base-200">
        <div class="card-body space-y-4">
          <h2 class="card-title">Schnitt- &amp; Qualitätsregeln</h2>

          <fieldset class="fieldset">
            <legend class="fieldset-legend">Trimm-Modus</legend>
            <select v-model="rulesForm.trimMode" class="select w-full">
              <option value="cleanEdges">Anfang &amp; Ende säubern</option>
              <option value="bestWindow">Bestes Fenster</option>
            </select>
            <p class="label">
              „Anfang &amp; Ende säubern“ behält den gesamten guten Clip; „Bestes Fenster“ wählt den
              stärksten zusammenhängenden Ausschnitt.
            </p>
          </fieldset>

          <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <fieldset class="fieldset">
              <legend class="fieldset-legend">Min. Cliplänge (Sek.)</legend>
              <input
                v-model.number="rulesForm.minClipDurationSecs"
                type="number"
                min="0.5"
                max="60"
                step="0.5"
                class="input w-full"
              />
            </fieldset>

            <fieldset class="fieldset">
              <legend class="fieldset-legend">Max. Cliplänge (Sek.)</legend>
              <input
                v-model.number="maxLengthInput"
                type="number"
                min="1"
                max="600"
                step="1"
                class="input w-full"
                :disabled="unlimitedMaxLength"
              />
              <label class="label cursor-pointer justify-start gap-2">
                <input v-model="unlimitedMaxLength" type="checkbox" class="toggle toggle-sm" />
                <span>Unbegrenzt</span>
              </label>
            </fieldset>
          </div>

          <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <fieldset class="fieldset">
              <legend class="fieldset-legend">
                Min. Qualitäts-Score ({{ rulesForm.minQualityScore.toFixed(2) }})
              </legend>
              <input
                v-model.number="rulesForm.minQualityScore"
                type="number"
                min="0"
                max="1"
                step="0.05"
                class="input w-full"
              />
              <p class="label">Wertebereich 0,00 bis 1,00 (Standard: 0,35).</p>
            </fieldset>

            <fieldset class="fieldset">
              <legend class="fieldset-legend">Sortierung in der Timeline</legend>
              <select v-model="rulesForm.sortOrder" class="select w-full">
                <option value="chronological">Aufnahmezeit (chronologisch)</option>
                <option value="timelineOrder">Timeline-Reihenfolge (Resolve-Import)</option>
                <option value="score">Qualitäts-Score (absteigend)</option>
              </select>
            </fieldset>
          </div>
        </div>
      </section>

      <!-- Audio-bewusstes Trimmen & O-Ton-Normalisierung -->
      <section class="card card-border bg-base-200">
        <div class="card-body space-y-4">
          <h2 class="card-title">Audio-Trimmen &amp; O-Ton-Normalisierung</h2>

          <fieldset class="fieldset space-y-2">
            <legend class="fieldset-legend">Audio-bewusstes Trimmen</legend>

            <label class="flex cursor-pointer items-center justify-between gap-4 py-1">
              <span class="text-sm">Audio-Analyse beim Trimmen berücksichtigen</span>
              <input v-model="rulesForm.audioTrim.enabled" type="checkbox" class="toggle" />
            </label>

            <label class="flex cursor-pointer items-center justify-between gap-4 py-1">
              <span class="text-sm">Sprache schützen (nicht in Kommentare schneiden)</span>
              <input
                v-model="rulesForm.audioTrim.protectSpeech"
                type="checkbox"
                class="toggle"
                :disabled="!rulesForm.audioTrim.enabled"
              />
            </label>

            <label class="flex cursor-pointer items-center justify-between gap-4 py-1">
              <span class="text-sm">End-Klicks entfernen (Kamera-Stopp-Geräusch)</span>
              <input
                v-model="rulesForm.audioTrim.removeEndClicks"
                type="checkbox"
                class="toggle"
                :disabled="!rulesForm.audioTrim.enabled"
              />
            </label>

            <div class="grid grid-cols-1 gap-4 pt-1 sm:grid-cols-2">
              <fieldset class="fieldset">
                <legend class="fieldset-legend">Sprach-Vorlauf (Sek.)</legend>
                <input
                  v-model.number="rulesForm.audioTrim.speechPreRollSecs"
                  type="number"
                  min="0"
                  max="5"
                  step="0.25"
                  class="input w-full"
                  :disabled="!rulesForm.audioTrim.enabled"
                />
                <p class="label">Standard: 1,0 s vor Sprache.</p>
              </fieldset>

              <fieldset class="fieldset">
                <legend class="fieldset-legend">Suchfenster am Clip-Anfang (Sek.)</legend>
                <input
                  v-model.number="rulesForm.audioTrim.speechSearchWindowSecs"
                  type="number"
                  min="1"
                  max="15"
                  step="0.5"
                  class="input w-full"
                  :disabled="!rulesForm.audioTrim.enabled"
                />
                <p class="label">Standard: erste 6,0 s.</p>
              </fieldset>
            </div>
          </fieldset>

          <div class="divider my-0"></div>

          <fieldset class="fieldset space-y-3">
            <legend class="fieldset-legend">O-Ton-Normalisierung</legend>

            <label class="flex cursor-pointer items-center justify-between gap-4">
              <span class="text-sm">O-Ton-Pegel zwischen Clips angleichen</span>
              <input
                v-model="rulesForm.audioNormalization.enabled"
                type="checkbox"
                class="toggle"
              />
            </label>

            <div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <fieldset class="fieldset">
                <legend class="fieldset-legend">Zielpegel (dBFS)</legend>
                <input
                  v-model.number="rulesForm.audioNormalization.targetRmsDb"
                  type="number"
                  min="-36"
                  max="-6"
                  step="1"
                  class="input w-full"
                  :disabled="!rulesForm.audioNormalization.enabled"
                />
                <p class="label">Empfohlen: -18 dB.</p>
              </fieldset>

              <fieldset class="fieldset">
                <legend class="fieldset-legend">Max. Verstärkung / Gain (dB)</legend>
                <input
                  v-model.number="rulesForm.audioNormalization.maxGainDb"
                  type="number"
                  min="0"
                  max="24"
                  step="1"
                  class="input w-full"
                  :disabled="!rulesForm.audioNormalization.enabled"
                />
                <p class="label">Begrenzt Grundrauschen (Standard: 15 dB).</p>
              </fieldset>
            </div>
          </fieldset>
        </div>
      </section>
    </div>

    <!-- Timeline- & Export-Einstellungen -->
    <section class="card card-border bg-base-200">
      <div class="card-body">
        <h2 class="card-title">Timeline- &amp; FCPXML-Einstellungen</h2>
        <div class="grid grid-cols-1 gap-4 md:grid-cols-3">
          <fieldset class="fieldset">
            <legend class="fieldset-legend">Timeline-FPS</legend>
            <select v-model="fpsPreset" class="select w-full">
              <option value="24/1">24 fps</option>
              <option value="25/1">25 fps (PAL / EU)</option>
              <option value="30000/1001">29,97 fps</option>
              <option value="30/1">30 fps</option>
              <option value="50/1">50 fps</option>
              <option value="60/1">60 fps</option>
            </select>
          </fieldset>

          <fieldset class="fieldset">
            <legend class="fieldset-legend">Auflösung</legend>
            <select v-model="resolutionPreset" class="select w-full">
              <option value="3840x2160">3840 × 2160 (4K UHD)</option>
              <option value="1920x1080">1920 × 1080 (Full HD)</option>
              <option value="2560x1440">2560 × 1440 (QHD)</option>
            </select>
          </fieldset>

          <fieldset class="fieldset">
            <legend class="fieldset-legend">FCPXML-Version</legend>
            <select v-model="timelineForm.fcpxmlVersion" class="select w-full">
              <option value="1.9">FCPXML 1.9 (DaVinci Resolve 21)</option>
              <option value="1.10">FCPXML 1.10</option>
              <option value="1.11">FCPXML 1.11</option>
            </select>
          </fieldset>
        </div>

        <div class="card-actions flex-wrap justify-end gap-2 pt-4">
          <button
            type="button"
            class="btn btn-secondary"
            :disabled="!store.hasProject || store.isBusy"
            @click="handleGenerateCutPlan"
          >
            Schnittplan berechnen
          </button>
          <button
            type="submit"
            class="btn btn-primary"
            :disabled="!store.hasProject || store.isBusy"
          >
            Regeln &amp; Timeline speichern
          </button>
        </div>
      </div>
    </section>
  </form>
</template>
