<script setup lang="ts">
import { computed, onMounted, ref } from 'vue';
import CameraSyncPanel from '@/components/CameraSyncPanel.vue';
import ClipCard from '@/components/ClipCard.vue';
import { formatOffsetSecs, useProjectStore } from '@/stores/projectStore';
import { createInsertClipCommand, useTimelineHistoryStore } from '@/stores/timelineHistoryStore';
import type { Clip, ClipDecision, SortOrder } from '@/types/project';

type ClipFilter = 'all' | 'keep' | 'rejected' | 'favorite' | 'portrait';

const store = useProjectStore();
const history = useTimelineHistoryStore();

const selectedFilter = ref<ClipFilter>('all');
const selectedSort = ref<SortOrder>('chronological');
const searchQuery = ref('');
const updatingClipId = ref<string | null>(null);

const clips = computed(() => store.project?.clips ?? []);
const normalizedSearch = computed(() => searchQuery.value.trim().toLowerCase());
const hasActiveFilters = computed(
  () => selectedFilter.value !== 'all' || normalizedSearch.value.length > 0,
);

function resetFilters(): void {
  selectedFilter.value = 'all';
  searchQuery.value = '';
}

const counts = computed(() => {
  const list = clips.value;
  return {
    all: list.length,
    keep: list.filter((c) => c.decision === 'keep' || c.decision === 'favorite').length,
    rejected: list.filter((c) => c.decision === 'rejected').length,
    favorite: list.filter((c) => c.decision === 'favorite').length,
    portrait: list.filter((c) => c.metadata?.orientation === 'portrait').length,
  };
});

const filterOptions: Array<{ id: ClipFilter; label: string }> = [
  { id: 'all', label: 'Alle' },
  { id: 'keep', label: 'Gut' },
  { id: 'rejected', label: 'Aussortiert' },
  { id: 'favorite', label: 'Favoriten' },
  { id: 'portrait', label: 'Hochformat' },
];

const dateTimeFormatter = new Intl.DateTimeFormat('de-DE', {
  dateStyle: 'medium',
  timeStyle: 'short',
});

function getChronologicalTimestamp(clip: Clip): number {
  const effectiveMs = store.getEffectiveClipTimestampMs(clip);
  if (effectiveMs !== null) {
    return effectiveMs;
  }
  return clip.modifiedUnixSecs * 1000;
}

interface ClipSyncInfo {
  effectiveLabel: string;
  offsetLabel: string;
  tooltip: string;
}

interface ClipPlanReason {
  kind: 'skipped' | 'moved';
  text: string;
}

const cutPlanReasonByClipId = computed<Record<string, ClipPlanReason>>(() => {
  const plan = store.project?.lastCutPlan;
  if (!plan) {
    return {};
  }
  const map: Record<string, ClipPlanReason> = {};
  if (plan.skippedClipReasons) {
    for (const [clipId, reason] of Object.entries(plan.skippedClipReasons)) {
      if (reason) {
        map[clipId] = { kind: 'skipped', text: reason };
      }
    }
  }
  for (const entry of plan.entries) {
    if (entry.skipOrMoveReason) {
      map[entry.clipId] = { kind: 'moved', text: entry.skipOrMoveReason };
    } else {
      delete map[entry.clipId];
    }
  }
  return map;
});

function getClipSyncInfo(clip: Clip): ClipSyncInfo | null {
  const offsetSecs = store.getCameraOffsetSecs(clip.metadata?.cameraModel);
  if (offsetSecs === 0) {
    return null;
  }
  const effectiveMs = store.getEffectiveClipTimestampMs(clip);
  const raw = clip.metadata?.creationTime;
  if (effectiveMs === null || !raw) {
    return null;
  }
  const rawMs = Date.parse(raw);
  const originalLabel = Number.isNaN(rawMs) ? raw : dateTimeFormatter.format(new Date(rawMs));
  const effectiveLabel = dateTimeFormatter.format(new Date(effectiveMs));
  const offsetLabel = formatOffsetSecs(offsetSecs);
  return {
    effectiveLabel,
    offsetLabel,
    tooltip: `Originalzeit: ${originalLabel} (Versatz ${offsetLabel})`,
  };
}

onMounted(() => {
  if (store.hasProject) {
    void store.refreshCameraSummaries();
  }
});

const displayedClips = computed(() => {
  const query = normalizedSearch.value;
  const filtered = clips.value.filter((clip) => {
    let matchesFilter = true;
    switch (selectedFilter.value) {
      case 'keep':
        matchesFilter = clip.decision === 'keep' || clip.decision === 'favorite';
        break;
      case 'rejected':
        matchesFilter = clip.decision === 'rejected';
        break;
      case 'favorite':
        matchesFilter = clip.decision === 'favorite';
        break;
      case 'portrait':
        matchesFilter = clip.metadata?.orientation === 'portrait';
        break;
      case 'all':
      default:
        matchesFilter = true;
        break;
    }

    if (!matchesFilter) {
      return false;
    }

    if (query.length > 0) {
      const matchesPath = clip.sourcePath.toLowerCase().includes(query);
      const matchesCamera = (clip.metadata?.cameraModel ?? '').toLowerCase().includes(query);
      return matchesPath || matchesCamera;
    }

    return true;
  });

  return [...filtered].sort((a, b) => {
    if (selectedSort.value === 'timelineOrder') {
      const aIdx = a.timelineIndex;
      const bIdx = b.timelineIndex;
      if (aIdx !== null && bIdx !== null && aIdx !== bIdx) {
        return aIdx - bIdx;
      }
      if (aIdx !== null && bIdx === null) {
        return -1;
      }
      if (aIdx === null && bIdx !== null) {
        return 1;
      }
    } else if (selectedSort.value === 'score') {
      const aScore = a.analysis?.overallScore ?? null;
      const bScore = b.analysis?.overallScore ?? null;
      if (aScore !== null && bScore !== null && aScore !== bScore) {
        return bScore - aScore;
      }
      if (aScore !== null && bScore === null) {
        return -1;
      }
      if (aScore === null && bScore !== null) {
        return 1;
      }
    }

    const timeDiff = getChronologicalTimestamp(a) - getChronologicalTimestamp(b);
    if (timeDiff !== 0) {
      return timeDiff;
    }
    return a.sourcePath.localeCompare(b.sourcePath);
  });
});

const isReviewStepReady = computed(() => store.activeClipCount > 0 && !store.isBusy);

async function handleClipDecision(clipId: string, decision: ClipDecision): Promise<void> {
  updatingClipId.value = clipId;
  try {
    await store.setClipDecision(clipId, decision);
  } finally {
    updatingClipId.value = null;
  }
}

function extractFileName(sourcePath: string): string {
  const parts = sourcePath.split(/[/\\]/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? sourcePath;
}

function handleAddToTimeline(clip: Clip): void {
  const plan = store.project?.lastCutPlan;
  if (!plan) {
    return;
  }
  const timeline = plan.timeline ?? store.project?.timeline;
  if (!timeline) {
    return;
  }
  history.execute(createInsertClipCommand(clip, plan.entries.length, timeline));
  if (store.project?.lastCutPlan) {
    void store.saveCutPlan(store.project.lastCutPlan);
  }
  const fileName = extractFileName(clip.sourcePath);
  store.setStatus(`"${fileName}" zur Timeline hinzugefügt.`);
}
</script>

<template>
  <div class="space-y-6">
    <!-- Filter- und Sortierleiste -->
    <section class="card card-border bg-base-200">
      <div class="card-body gap-3">
        <div class="flex flex-col gap-3 lg:flex-row lg:items-center lg:justify-between">
          <div class="flex flex-wrap items-center gap-2" role="group" aria-label="Clip-Filter">
            <button
              v-for="option in filterOptions"
              :key="option.id"
              type="button"
              class="btn btn-sm"
              :class="selectedFilter === option.id ? 'btn-active' : 'btn-ghost'"
              @click="selectedFilter = option.id"
            >
              <span>{{ option.label }}</span>
              <span class="badge badge-sm badge-soft">{{ counts[option.id] }}</span>
            </button>
          </div>

          <div class="flex flex-wrap items-center gap-2">
            <input
              v-model="searchQuery"
              type="search"
              class="input input-sm w-full sm:w-56"
              placeholder="Dateiname oder Kamera suchen…"
              aria-label="Dateiname oder Kamera suchen"
            />
            <button
              v-if="hasActiveFilters"
              type="button"
              class="btn btn-sm btn-ghost"
              @click="resetFilters"
            >
              Filter zurücksetzen
            </button>
            <button
              v-if="store.hasProject && store.probedClipCount > 0"
              type="button"
              class="btn btn-sm"
              :class="store.pendingAnalysisCount > 0 ? 'btn-primary' : ''"
              :disabled="store.isBusy"
              @click="store.analyzeClips()"
            >
              <span>Clips analysieren</span>
              <span class="badge badge-sm badge-soft">
                {{ store.analyzedClipCount }} / {{ store.probedClipCount }}
              </span>
            </button>
            <label for="review-sort" class="text-sm text-base-content/70">Sortierung:</label>
            <select id="review-sort" v-model="selectedSort" class="select select-sm w-full sm:w-60">
              <option value="chronological">Aufnahmezeit (chronologisch)</option>
              <option value="timelineOrder">Timeline-Reihenfolge</option>
              <option value="score">Score</option>
            </select>
          </div>
        </div>
      </div>
    </section>

    <!-- Hinweis bei Score-Sortierung ohne Analyse -->
    <div
      v-if="clips.length > 0 && selectedSort === 'score' && store.analyzedClipCount === 0"
      role="alert"
      class="alert alert-info alert-soft py-2.5 text-sm sm:alert-horizontal"
    >
      <span>
        Noch keine Clips analysiert – Score-Sortierung verwendet aktuell die Aufnahmezeit.
      </span>
    </div>

    <!-- Zählerzeile & nächster Schritt -->
    <div
      v-if="clips.length > 0"
      class="flex flex-wrap items-center justify-between gap-2 text-sm text-base-content/70"
    >
      <span>{{ displayedClips.length }} von {{ clips.length }} Clips angezeigt</span>
      <div v-if="isReviewStepReady" class="aura aura-dual aura-sm text-primary bg-accent">
        <button type="button" class="btn btn-primary btn-sm" @click="store.setActiveTab('rules')">
          Weiter zu 3. Schnittregeln
        </button>
      </div>
      <button
        v-else
        type="button"
        class="btn btn-primary btn-sm"
        @click="store.setActiveTab('rules')"
      >
        Weiter zu 3. Schnittregeln
      </button>
    </div>

    <!-- Hinweis auf noch nicht geprobte Clips -->
    <div
      v-if="store.hasProject && store.unprobedClipCount > 0"
      role="alert"
      class="alert alert-info alert-soft sm:alert-horizontal"
    >
      <span>
        {{ store.unprobedClipCount }}
        {{ store.unprobedClipCount === 1 ? 'Clip hat' : 'Clips haben' }} noch keine Metadaten oder
        Vorschaubilder.
      </span>
      <button
        type="button"
        class="btn btn-primary btn-sm shrink-0"
        :disabled="store.isBusy"
        @click="store.probeMissingClips()"
      >
        Metadaten &amp; Vorschaubilder laden ({{ store.unprobedClipCount }} Clips)
      </button>
    </div>

    <!-- Kamera-Zeitversatz & Synchronisation -->
    <CameraSyncPanel v-if="store.probedClipCount > 0" />

    <!-- Clip-Karten-Grid -->
    <section
      v-if="displayedClips.length > 0"
      class="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3"
      aria-label="Clip-Übersicht"
    >
      <div v-for="clip in displayedClips" :key="clip.id" class="flex min-w-0 flex-col gap-1.5">
        <ClipCard
          class="flex-1"
          :clip="clip"
          :disabled="store.isBusy || updatingClipId === clip.id"
          @decide="handleClipDecision"
        />
        <div v-if="cutPlanReasonByClipId[clip.id]" class="flex items-center">
          <span
            class="badge badge-soft badge-xs max-w-full"
            :class="
              cutPlanReasonByClipId[clip.id]?.kind === 'skipped' ? 'badge-warning' : 'badge-info'
            "
            :title="cutPlanReasonByClipId[clip.id]?.text"
          >
            <span class="truncate">{{ cutPlanReasonByClipId[clip.id]?.text }}</span>
          </span>
        </div>
        <div
          v-if="getClipSyncInfo(clip)"
          class="flex items-center justify-between gap-2 rounded-field border border-primary/30 bg-base-200 px-3 py-1.5 text-xs"
          :title="getClipSyncInfo(clip)?.tooltip"
        >
          <span class="truncate text-base-content/80">
            Korrigiert: {{ getClipSyncInfo(clip)?.effectiveLabel }}
          </span>
          <span class="badge badge-xs badge-primary badge-soft shrink-0 font-mono">
            ({{ getClipSyncInfo(clip)?.offsetLabel }})
          </span>
        </div>
        <div v-if="store.hasCutPlan && clip.decision !== 'rejected'" class="flex justify-end">
          <button
            type="button"
            class="btn btn-sm btn-outline btn-secondary"
            :disabled="store.isBusy"
            @click="handleAddToTimeline(clip)"
          >
            + In Timeline
          </button>
        </div>
      </div>
    </section>

    <!-- Filter-Leerzustand -->
    <section v-else-if="clips.length > 0" class="card card-dash bg-base-200">
      <div class="card-body items-center py-12 text-center">
        <h2 class="card-title text-base">Keine Clips für die aktuelle Auswahl</h2>
        <p class="max-w-md text-sm text-base-content/70">
          Für den gewählten Filter oder Suchbegriff wurden keine passenden Clips gefunden.
        </p>
        <div class="card-actions pt-2">
          <button type="button" class="btn btn-sm" @click="resetFilters">
            Filter zurücksetzen
          </button>
        </div>
      </div>
    </section>

    <!-- Projekt-/Import-Leerzustand -->
    <section v-else class="card card-dash bg-base-200">
      <div class="card-body items-center py-16 text-center">
        <h2 class="card-title">
          {{ store.hasProject ? 'Noch keine Clips zum Sichten' : 'Kein Projekt geöffnet' }}
        </h2>
        <p class="max-w-lg text-sm text-base-content/70">
          <template v-if="store.hasProject">
            Importieren Sie im Schritt „1. Projekt &amp; Import“ Medienordner oder eine
            DaVinci-Resolve-FCPXML-Timeline, um hier die Clip-Karten mit Hover-Vorschau,
            Hochformat-Hinweis und Schnell-Aktionen zu sichten.
          </template>
          <template v-else>
            Legen Sie im Schritt „1. Projekt &amp; Import“ zuerst ein Projekt an oder öffnen Sie ein
            bestehendes Projekt.
          </template>
        </p>
        <div class="card-actions pt-2">
          <button type="button" class="btn btn-sm" @click="store.setActiveTab('import')">
            Zu Projekt &amp; Import
          </button>
        </div>
      </div>
    </section>
  </div>
</template>
