<script setup lang="ts">
import { computed } from 'vue';
import { useProjectStore } from '@/stores/projectStore';

const store = useProjectStore();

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

const planEntriesCount = computed(() => store.project?.lastCutPlan?.entries.length ?? 0);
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
        <div class="stat-title">Schnittplan</div>
        <div class="stat-value text-xl">{{ planEntriesCount }} Clips</div>
        <div class="stat-desc">
          {{ store.project?.lastCutPlan ? 'Bereit für Export' : 'Noch kein Schnittplan erstellt' }}
        </div>
      </div>
    </section>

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
            <button type="button" class="btn btn-primary" disabled>FCPXML exportieren</button>
            <button type="button" class="btn" disabled>Im Ordner anzeigen</button>
          </div>
        </div>

        <div class="card card-dash bg-base-100">
          <div class="card-body items-center py-12 text-center">
            <span class="badge badge-soft badge-info mb-1">Ab Meilenstein 2 / 6</span>
            <h3 class="text-base font-semibold">Noch keine Schnittplan-Einträge vorhanden</h3>
            <p class="max-w-md text-sm text-base-content/70">
              Sobald ein Schnittplan berechnet wurde, werden hier alle übernommenen Clips mit
              In/Out-Punkten, Dauer, Sprachschutz- und Pegel-Hinweisen aufgelistet.
            </p>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
