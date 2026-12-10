<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import type { AppTab } from '@/types/project';
import ImportView from '@/views/ImportView.vue';
import ReviewView from '@/views/ReviewView.vue';
import RulesView from '@/views/RulesView.vue';
import TimelineView from '@/views/TimelineView.vue';
import ExportView from '@/views/ExportView.vue';
import logoUrl from '@/assets/logo.png';

const store = useProjectStore();
const licenseModalRef = ref<HTMLDialogElement | null>(null);
const sidecarWarningDismissed = ref<boolean>(false);

const steps: Array<{ id: AppTab; number: string; label: string }> = [
  { id: 'import', number: '1', label: 'Projekt & Import' },
  { id: 'review', number: '2', label: 'Sichten & Sync' },
  { id: 'rules', number: '3', label: 'Schnittregeln' },
  { id: 'timeline', number: '4', label: 'Timeline & Musik' },
  { id: 'export', number: '5', label: 'Export' },
];

const stepCompleted = computed<Record<AppTab, boolean>>(() => {
  const importReady =
    store.hasProject &&
    store.totalClipCount > 0 &&
    store.probedClipCount > 0 &&
    store.pendingAnalysisCount === 0;
  const reviewReady = importReady && store.activeClipCount > 0;
  const rulesReady = store.hasProject && store.hasCutPlan;
  return {
    import: importReady,
    review: reviewReady,
    rules: rulesReady,
    timeline: rulesReady,
    export: false,
  };
});

function stepItemClass(stepId: AppTab): string {
  if (store.activeTab === stepId) {
    return 'step-accent';
  }
  if (stepCompleted.value[stepId]) {
    return 'step-primary';
  }
  return '';
}

function stepDataContent(step: { id: AppTab; number: string }): string {
  if (stepCompleted.value[step.id] && store.activeTab !== step.id) {
    return '✓';
  }
  return step.number;
}

const JOB_TYPE_LABELS: Record<string, string> = {
  probing: 'Metadaten & Vorschaubilder werden geladen…',
  analysis: 'Bild- & Tonanalyse läuft…',
  proxies: 'Vorschau-Proxys werden erstellt…',
};

const progressLabel = computed(() => {
  const jobType = store.progress?.jobType;
  if (jobType && jobType in JOB_TYPE_LABELS) {
    return JOB_TYPE_LABELS[jobType];
  }
  return store.busyLabel || jobType || 'Verarbeitung läuft…';
});

const progressPercent = computed(() => {
  const p = store.progress;
  if (!p || p.total <= 0) {
    return 0;
  }
  return Math.min(100, Math.round((p.done / p.total) * 100));
});

function openLicenseModal(): void {
  licenseModalRef.value?.showModal();
}

onMounted(() => {
  void store.init();
});

onUnmounted(() => {
  store.dispose();
});
</script>

<template>
  <div data-theme="leonardo-dark" class="flex min-h-screen flex-col bg-base-100 text-base-content">
    <!-- Header -->
    <header class="navbar border-b border-base-300 bg-base-200 px-4">
      <div class="navbar-start gap-3">
        <div class="flex items-center gap-2.5">
          <img
            :src="logoUrl"
            alt="Leonardo PreCut Logo"
            class="h-8 w-8 rounded-lg object-cover shadow-sm"
          />
          <span class="text-lg font-semibold tracking-tight">Leonardo PreCut</span>
        </div>
        <span
          class="badge badge-sm max-w-48 truncate sm:max-w-xs"
          :class="
            store.project
              ? 'badge-soft badge-primary'
              : 'badge-outline border-base-300 text-base-content/75'
          "
          :title="store.project?.name ?? 'Kein Projekt geöffnet'"
        >
          {{ store.project ? store.project.name : 'Kein Projekt geöffnet' }}
        </span>
      </div>

      <div class="navbar-end gap-2">
        <span v-if="!store.isTauri" class="badge badge-soft badge-warning badge-sm">
          Browser-Modus
        </span>
      </div>
    </header>

    <!-- 5-Schritt-Prozessleiste (daisyUI steps) -->
    <nav
      class="border-b border-base-300 bg-base-200/60 px-2 py-3 sm:px-4"
      aria-label="Arbeitsschritte"
    >
      <div class="mx-auto max-w-6xl overflow-x-auto">
        <ul class="steps steps-horizontal min-w-max w-full">
          <li
            v-for="step in steps"
            :key="step.id"
            class="step"
            :class="stepItemClass(step.id)"
            :data-content="stepDataContent(step)"
          >
            <button
              type="button"
              class="btn btn-ghost btn-sm gap-1.5"
              :class="
                store.activeTab === step.id
                  ? 'font-semibold text-accent'
                  : stepCompleted[step.id]
                    ? 'text-primary'
                    : 'text-base-content/75'
              "
              :aria-current="store.activeTab === step.id ? 'step' : undefined"
              @click="store.setActiveTab(step.id)"
            >
              <span>{{ step.label }}</span>
              <span
                v-if="step.id === 'review' && store.totalClipCount > 0"
                class="badge badge-xs badge-soft"
              >
                {{ store.totalClipCount }}
              </span>
              <span
                v-else-if="step.id === 'timeline' && store.hasCutPlan"
                class="badge badge-xs badge-soft badge-primary"
              >
                {{ store.project?.lastCutPlan?.entries.length ?? 0 }}
              </span>
            </button>
          </li>
        </ul>
      </div>
    </nav>

    <!-- Hauptbereich -->
    <main class="mx-auto w-full max-w-6xl flex-1 space-y-4 px-4 py-6">
      <!-- Sidecar-Warnung -->
      <div
        v-if="
          store.appInfoLoaded &&
          store.isTauri &&
          !store.appInfo.sidecarAvailable &&
          !sidecarWarningDismissed
        "
        role="alert"
        class="alert alert-warning sm:alert-horizontal"
      >
        <span>
          FFmpeg- und FFprobe-Sidecars wurden nicht gefunden. Metadaten-Auslesung, Vorschaubilder
          und Bild-/Tonanalyse können erst ausgeführt werden, nachdem die Binaries installiert
          wurden.
        </span>
        <div class="flex items-center gap-2">
          <button type="button" class="btn btn-sm btn-outline" @click="openLicenseModal">
            FFmpeg-Hinweise
          </button>
          <button
            type="button"
            class="btn btn-sm btn-ghost"
            @click="sidecarWarningDismissed = true"
          >
            Schließen
          </button>
        </div>
      </div>

      <!-- Fehler-Banner -->
      <div v-if="store.errorMessage" role="alert" class="alert alert-error sm:alert-horizontal">
        <span>{{ store.errorMessage }}</span>
        <button type="button" class="btn btn-sm btn-ghost" @click="store.clearError()">
          Schließen
        </button>
      </div>

      <!-- Status-Banner -->
      <div v-if="store.statusMessage" role="alert" class="alert alert-success sm:alert-horizontal">
        <span>{{ store.statusMessage }}</span>
        <button type="button" class="btn btn-sm btn-ghost" @click="store.clearStatus()">
          Schließen
        </button>
      </div>

      <!-- Globaler Fortschrittsbalken -->
      <div v-if="store.isBusy" class="card card-border bg-base-200" aria-live="polite">
        <div class="card-body gap-3 py-4 sm:flex-row sm:items-center sm:justify-between">
          <div class="flex-1 space-y-1.5">
            <div class="flex items-center justify-between text-sm">
              <span class="font-medium">
                {{ progressLabel }}
              </span>
              <span v-if="store.progress && store.progress.total > 0" class="text-base-content/70">
                {{ store.progress.done }} / {{ store.progress.total }} ({{ progressPercent }} %)
              </span>
            </div>
            <progress
              class="progress progress-primary w-full"
              :value="store.progress && store.progress.total > 0 ? store.progress.done : undefined"
              :max="store.progress && store.progress.total > 0 ? store.progress.total : 100"
            ></progress>
            <p v-if="store.progress?.currentFile" class="truncate text-xs text-base-content/70">
              {{ store.progress.currentFile }}
            </p>
          </div>
          <button
            v-if="store.progress !== null"
            type="button"
            class="btn btn-sm btn-outline"
            :disabled="store.isCancelling"
            @click="store.cancelJob()"
          >
            {{ store.isCancelling ? 'Abbruch läuft…' : 'Abbrechen' }}
          </button>
        </div>
      </div>

      <!-- Aktive Ansicht -->
      <ImportView v-if="store.activeTab === 'import'" />
      <ReviewView v-else-if="store.activeTab === 'review'" />
      <RulesView v-else-if="store.activeTab === 'rules'" />
      <TimelineView v-else-if="store.activeTab === 'timeline'" />
      <ExportView v-else />
    </main>

    <!-- Kompakter Footer -->
    <footer
      class="footer sm:footer-horizontal items-center justify-between border-t border-base-300 bg-base-200 px-4 py-3 text-xs text-base-content/70"
    >
      <div class="flex flex-wrap items-center gap-3">
        <span>Version {{ store.appInfo.version }}</span>
        <span
          class="badge badge-xs"
          :class="store.appInfo.sidecarAvailable ? 'badge-success' : 'badge-warning'"
        >
          {{ store.appInfo.sidecarAvailable ? 'FFmpeg bereit' : 'FFmpeg nicht erkannt' }}
        </span>
      </div>
      <nav>
        <button type="button" class="link link-hover" @click="openLicenseModal">
          FFmpeg-Lizenzhinweis (LGPL)
        </button>
      </nav>
    </footer>

    <!-- FFmpeg LGPL Lizenz-Modal -->
    <dialog id="ffmpeg_license_modal" ref="licenseModalRef" class="modal">
      <div class="modal-box">
        <h3 class="text-lg font-bold">FFmpeg-Lizenzhinweis (LGPL)</h3>
        <p class="py-4 text-sm leading-relaxed text-base-content/80">
          {{ store.appInfo.ffmpegLicenseNotice }}
        </p>
        <div class="modal-action">
          <form method="dialog">
            <button type="submit" class="btn">Schließen</button>
          </form>
        </div>
      </div>
      <form method="dialog" class="modal-backdrop">
        <button type="submit">Schließen</button>
      </form>
    </dialog>
  </div>
</template>
