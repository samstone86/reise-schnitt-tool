<script setup lang="ts">
import { computed, ref } from 'vue';
import ClipCard from '@/components/ClipCard.vue';
import { useProjectStore } from '@/stores/projectStore';
import type { Clip, ClipDecision, SortOrder } from '@/types/project';

type ClipFilter = 'all' | 'keep' | 'rejected' | 'favorite' | 'portrait';

const store = useProjectStore();

const selectedFilter = ref<ClipFilter>('all');
const selectedSort = ref<SortOrder>('chronological');
const updatingClipId = ref<string | null>(null);

const clips = computed(() => store.project?.clips ?? []);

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

function getChronologicalTimestamp(clip: Clip): number {
  const raw = clip.metadata?.creationTime;
  if (raw) {
    const ms = Date.parse(raw);
    if (!Number.isNaN(ms)) {
      return ms;
    }
  }
  return clip.modifiedUnixSecs * 1000;
}

const displayedClips = computed(() => {
  const filtered = clips.value.filter((clip) => {
    switch (selectedFilter.value) {
      case 'keep':
        return clip.decision === 'keep' || clip.decision === 'favorite';
      case 'rejected':
        return clip.decision === 'rejected';
      case 'favorite':
        return clip.decision === 'favorite';
      case 'portrait':
        return clip.metadata?.orientation === 'portrait';
      case 'all':
      default:
        return true;
    }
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

async function handleClipDecision(clipId: string, decision: ClipDecision): Promise<void> {
  updatingClipId.value = clipId;
  try {
    await store.setClipDecision(clipId, decision);
  } finally {
    updatingClipId.value = null;
  }
}
</script>

<template>
  <div class="space-y-6">
    <!-- Filter- und Sortierleiste -->
    <section class="card card-border bg-base-200">
      <div class="card-body gap-4 sm:flex-row sm:items-center sm:justify-between">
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
          <select id="review-sort" v-model="selectedSort" class="select select-sm w-60">
            <option value="chronological">Aufnahmezeit (chronologisch)</option>
            <option value="timelineOrder">Timeline-Reihenfolge</option>
            <option value="score">Score</option>
          </select>
        </div>
      </div>
    </section>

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

    <!-- Clip-Karten-Grid -->
    <section
      v-if="displayedClips.length > 0"
      class="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-3"
      aria-label="Clip-Übersicht"
    >
      <ClipCard
        v-for="clip in displayedClips"
        :key="clip.id"
        :clip="clip"
        :disabled="store.isBusy || updatingClipId === clip.id"
        @decide="handleClipDecision"
      />
    </section>

    <!-- Filter-Leerzustand -->
    <section v-else-if="clips.length > 0" class="card card-dash bg-base-200">
      <div class="card-body items-center py-12 text-center">
        <h2 class="card-title text-base">Keine Clips für diesen Filter</h2>
        <p class="max-w-md text-sm text-base-content/70">
          Im aktuellen Filter wurden keine passenden Clips gefunden.
        </p>
        <div class="card-actions pt-2">
          <button type="button" class="btn btn-sm" @click="selectedFilter = 'all'">
            Alle Clips anzeigen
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
