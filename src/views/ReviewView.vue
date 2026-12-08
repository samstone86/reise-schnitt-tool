<script setup lang="ts">
import { computed, ref } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import type { SortOrder } from '@/types/project';

type ClipFilter = 'all' | 'keep' | 'rejected' | 'favorite';

const store = useProjectStore();

const selectedFilter = ref<ClipFilter>('all');
const selectedSort = ref<SortOrder>('chronological');

const clips = computed(() => store.project?.clips ?? []);

const counts = computed(() => {
  const list = clips.value;
  return {
    all: list.length,
    keep: list.filter((c) => c.decision === 'keep' || c.decision === 'favorite').length,
    rejected: list.filter((c) => c.decision === 'rejected').length,
    favorite: list.filter((c) => c.decision === 'favorite').length,
  };
});

const filterOptions: Array<{ id: ClipFilter; label: string }> = [
  { id: 'all', label: 'Alle' },
  { id: 'keep', label: 'Gut' },
  { id: 'rejected', label: 'Aussortiert' },
  { id: 'favorite', label: 'Favoriten' },
];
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

        <div class="flex items-center gap-2">
          <label for="review-sort" class="text-sm text-base-content/70">Sortierung:</label>
          <select id="review-sort" v-model="selectedSort" class="select select-sm w-56">
            <option value="chronological">Aufnahmezeit</option>
            <option value="timelineOrder">Timeline-Reihenfolge</option>
            <option value="score">Score</option>
          </select>
        </div>
      </div>
    </section>

    <!-- Leerzustand bereit für M3/M6 Clip-Karten -->
    <section class="card card-dash bg-base-200">
      <div class="card-body items-center py-16 text-center">
        <h2 class="card-title">
          {{ store.hasProject ? 'Noch keine Clips zum Sichten' : 'Kein Projekt geöffnet' }}
        </h2>
        <p class="max-w-lg text-sm text-base-content/70">
          <template v-if="store.hasProject">
            Sobald Medienordner oder eine DaVinci-Resolve-FCPXML-Timeline importiert und analysiert
            wurden (Meilenstein 3 &amp; 6), erscheinen hier die Clip-Karten mit Hover-Vorschau,
            Qualitäts-Score, Hochformat-Hinweis und Schnell-Tasten zum Behalten oder Aussortieren.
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
