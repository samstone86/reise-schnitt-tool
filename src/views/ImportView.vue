<script setup lang="ts">
import { computed, ref } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import {
  formatIpcError,
  pickFcpxmlFile,
  pickFolder,
  pickFolders,
  pickProjectFile,
} from '@/services/tauri';

const store = useProjectStore();

const newProjectName = ref('');
const newProjectDir = ref('');
const openProjectDir = ref('');

const importSources = computed(() => store.project?.importSources ?? []);
const activeClipsCount = computed(
  () => store.project?.clips.filter((clip) => clip.decision !== 'rejected').length ?? 0,
);
const isImportStepReady = computed(
  () =>
    store.hasProject &&
    store.totalClipCount > 0 &&
    store.probedClipCount > 0 &&
    store.pendingAnalysisCount === 0 &&
    !store.isBusy,
);

function getFileName(filePath: string): string {
  const parts = filePath.split(/[/\\]/);
  return parts[parts.length - 1] || filePath;
}

async function browseNewProjectDir(): Promise<void> {
  store.clearError();
  store.clearStatus();
  try {
    const selected = await pickFolder('Ordner für neues Projekt wählen');
    if (selected) {
      newProjectDir.value = selected;
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleCreateProject(): Promise<void> {
  store.clearStatus();
  const ok = await store.createProject(newProjectName.value, newProjectDir.value);
  if (ok) {
    newProjectName.value = '';
    newProjectDir.value = '';
  }
}

const previewProjectFileName = computed(() => {
  const slug = newProjectName.value
    .trim()
    .replace(/[^\p{L}\p{N}]+/gu, '-')
    .replace(/^[-_]+|[-_]+$/g, '');
  return slug ? `project-${slug}.json` : 'project-<Projektname>.json';
});

async function browseOpenProjectFile(): Promise<void> {
  store.clearError();
  store.clearStatus();
  try {
    const selected = await pickProjectFile();
    if (selected) {
      openProjectDir.value = selected;
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleOpenProject(): Promise<void> {
  store.clearStatus();
  await store.openProject(openProjectDir.value);
}

async function handleImportFcpxml(): Promise<void> {
  store.clearError();
  store.clearStatus();
  try {
    const selected = await pickFcpxmlFile();
    if (selected) {
      await store.importFcpxml(selected);
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleImportFolders(): Promise<void> {
  store.clearError();
  store.clearStatus();
  try {
    const selected = await pickFolders('Medienordner zum Importieren wählen');
    if (selected.length > 0) {
      await store.importFolders(selected);
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleProbeMissingClips(): Promise<void> {
  store.clearStatus();
  await store.probeMissingClips();
}

async function handleAnalyzeClips(): Promise<void> {
  store.clearStatus();
  await store.analyzeClips();
}
</script>

<template>
  <div class="space-y-6">
    <div v-if="!store.isTauri" role="alert" class="alert alert-info alert-soft sm:alert-horizontal">
      <span>
        Browser-Vorschaumodus aktiv: Projektordner-Dialoge und lokale Speicherung stehen in der
        Desktop-App (Tauri) zur Verfügung.
      </span>
    </div>

    <section class="grid grid-cols-1 gap-6 lg:grid-cols-2">
      <!-- Neues Projekt erstellen -->
      <div class="card card-border bg-base-200">
        <div class="card-body">
          <h2 class="card-title">Neues Projekt anlegen</h2>
          <p class="text-sm text-base-content/70">
            Legt <code>{{ previewProjectFileName }}</code> sowie den lokalen Cache-Ordner
            <code>.cutcache/</code> im gewählten Verzeichnis an. Quelldateien werden niemals
            verändert.
          </p>

          <form class="mt-2 space-y-3" @submit.prevent="handleCreateProject">
            <fieldset class="fieldset">
              <legend class="fieldset-legend">Projektname</legend>
              <input
                v-model="newProjectName"
                type="text"
                class="input w-full"
                placeholder="z. B. Norwegen-Reise 2026"
                :disabled="store.isBusy"
                required
              />
            </fieldset>

            <fieldset class="fieldset">
              <legend class="fieldset-legend">Projektordner</legend>
              <div class="flex flex-col gap-2 sm:flex-row">
                <input
                  v-model="newProjectDir"
                  type="text"
                  class="input w-full"
                  placeholder="Pfad zum Projektordner"
                  :disabled="store.isBusy"
                  required
                />
                <button
                  type="button"
                  class="btn shrink-0"
                  :disabled="store.isBusy"
                  @click="browseNewProjectDir"
                >
                  Ordner wählen…
                </button>
              </div>
              <p class="text-xs text-base-content/70">Wird bei Bedarf automatisch angelegt.</p>
            </fieldset>

            <div class="card-actions justify-end pt-2">
              <button type="submit" class="btn btn-primary" :disabled="store.isBusy">
                Projekt erstellen
              </button>
            </div>
          </form>
        </div>
      </div>

      <!-- Bestehendes Projekt öffnen -->
      <div class="card card-border bg-base-200">
        <div class="card-body">
          <h2 class="card-title">Bestehendes Projekt öffnen</h2>
          <p class="text-sm text-base-content/70">
            Öffnet ein vorhandenes Leonardo-PreCut-Projekt über seine
            <code>project-*.json</code>-Datei (oder über einen Projektordner mit gespeicherter
            Projektdatei).
          </p>

          <form class="mt-2 space-y-3" @submit.prevent="handleOpenProject">
            <fieldset class="fieldset min-w-0">
              <legend class="fieldset-legend">Projektdatei oder Projektordner</legend>
              <div class="flex flex-col gap-2 sm:flex-row">
                <input
                  v-model="openProjectDir"
                  type="text"
                  class="input w-full"
                  placeholder="Pfad zur project-*.json oder zum Projektordner"
                  :disabled="store.isBusy"
                  required
                />
                <button
                  type="button"
                  class="btn shrink-0"
                  :disabled="store.isBusy"
                  @click="browseOpenProjectFile"
                >
                  Datei wählen…
                </button>
              </div>
              <p class="text-xs text-base-content/70">
                Unterstützt <code>project-&lt;Projektname&gt;.json</code> sowie ältere
                <code>project.json</code>-Dateien.
              </p>
            </fieldset>

            <div class="card-actions justify-end pt-2">
              <button type="submit" class="btn" :disabled="store.isBusy">Projekt öffnen</button>
            </div>
          </form>
        </div>
      </div>
    </section>

    <!-- Aktives Projekt Übersicht -->
    <section v-if="store.project" class="card card-border bg-base-200">
      <div class="card-body space-y-3">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 class="card-title">Aktives Projekt: {{ store.project.name }}</h2>
            <p class="text-sm text-base-content/70">{{ store.project.projectDir }}</p>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <span class="badge badge-soft">Schema v{{ store.project.schemaVersion }}</span>
            <span class="badge badge-soft badge-primary">
              {{ store.project.clips.length }} Clips ({{ activeClipsCount }} aktiv)
            </span>
            <span
              v-if="store.probedClipCount > 0"
              class="badge badge-soft"
              :class="store.pendingAnalysisCount === 0 ? 'badge-success' : 'badge-info'"
            >
              {{ store.analyzedClipCount }} / {{ store.probedClipCount }} analysiert
            </span>
            <span class="badge badge-soft">{{ importSources.length }} Quellen</span>
            <button
              type="button"
              class="btn btn-sm"
              :class="
                store.probedClipCount > 0 && store.pendingAnalysisCount > 0 ? 'btn-primary' : ''
              "
              :disabled="store.probedClipCount === 0 || store.isBusy"
              @click="handleAnalyzeClips"
            >
              Clips analysieren
            </button>
            <button
              type="button"
              class="btn btn-sm"
              :disabled="store.isBusy"
              @click="store.saveProject()"
            >
              Projekt speichern
            </button>
          </div>
        </div>

        <div v-if="importSources.length > 0" class="space-y-2">
          <h3 class="text-xs font-semibold uppercase tracking-wide text-base-content/60">
            Importierte Quellen
          </h3>
          <ul class="list rounded-box border border-base-300 bg-base-100">
            <li
              v-for="(source, idx) in importSources"
              :key="`${source.type}-${source.path}-${idx}`"
              class="list-row items-center py-2.5"
            >
              <div>
                <span
                  class="badge badge-soft badge-sm"
                  :class="source.type === 'fcpxml' ? 'badge-primary' : 'badge-info'"
                >
                  {{ source.type === 'fcpxml' ? 'FCPXML' : 'Ordner' }}
                </span>
              </div>
              <div class="min-w-0 break-all font-mono text-xs text-base-content/80">
                {{ source.path }}
              </div>
            </li>
          </ul>
        </div>
        <p v-else class="text-xs text-base-content/60">
          Noch keine Medienordner oder FCPXML-Timelines importiert.
        </p>

        <!-- Fehlende Metadaten & Vorschaubilder nachladen -->
        <div
          v-if="store.unprobedClipCount > 0"
          role="alert"
          class="alert alert-info alert-soft sm:alert-horizontal"
        >
          <span>
            Für {{ store.unprobedClipCount }}
            {{ store.unprobedClipCount === 1 ? 'Clip fehlen' : 'Clips fehlen' }} noch
            FFprobe-Metadaten oder Vorschaubilder.
          </span>
          <button
            type="button"
            class="btn btn-primary btn-sm shrink-0"
            :disabled="store.isBusy"
            @click="handleProbeMissingClips"
          >
            Metadaten &amp; Vorschaubilder laden ({{ store.unprobedClipCount }} Clips)
          </button>
        </div>

        <!-- Einklappbare Warnung bei übersprungenen/defekten Dateien -->
        <details
          v-if="store.probeErrorClips.length > 0"
          class="collapse collapse-arrow border border-warning/40 bg-warning/10"
        >
          <summary class="collapse-title text-sm font-medium text-warning">
            {{ store.probeErrorClips.length }}
            {{
              store.probeErrorClips.length === 1
                ? 'Datei konnte nicht verarbeitet werden'
                : 'Dateien konnten nicht verarbeitet werden'
            }}
            (übersprungen / defekt)
          </summary>
          <div class="collapse-content">
            <ul class="list rounded-box border border-base-300 bg-base-100">
              <li
                v-for="clip in store.probeErrorClips"
                :key="clip.id"
                class="list-row flex-col gap-1 py-2.5 sm:flex-row sm:items-center sm:justify-between"
              >
                <div class="min-w-0">
                  <div class="truncate text-sm font-medium" :title="clip.sourcePath">
                    {{ getFileName(clip.sourcePath) }}
                  </div>
                  <div class="truncate font-mono text-xs text-base-content/60">
                    {{ clip.sourcePath }}
                  </div>
                </div>
                <div class="text-xs text-warning sm:max-w-md sm:text-right">
                  {{ clip.probeError }}
                </div>
              </li>
            </ul>
          </div>
        </details>

        <div v-if="store.project.clips.length > 0" class="card-actions justify-end pt-1">
          <div v-if="isImportStepReady" class="aura aura-dual aura-sm text-primary bg-accent">
            <button
              type="button"
              class="btn btn-primary btn-sm"
              @click="store.setActiveTab('review')"
            >
              Weiter zu 2. Sichten
            </button>
          </div>
          <button
            v-else
            type="button"
            class="btn btn-primary btn-sm"
            @click="store.setActiveTab('review')"
          >
            Weiter zu 2. Sichten
          </button>
        </div>
      </div>
    </section>

    <!-- Medien-Import -->
    <section class="grid grid-cols-1 gap-6 lg:grid-cols-2">
      <div class="card card-border bg-base-200">
        <div class="card-body">
          <div class="flex items-center justify-between gap-2">
            <h3 class="card-title text-base">Ordner-Import (Rohmaterial)</h3>
            <span
              class="badge badge-soft badge-sm"
              :class="store.hasProject ? 'badge-success' : 'badge-ghost'"
            >
              {{ store.hasProject ? 'Bereit' : 'Projekt erforderlich' }}
            </span>
          </div>
          <p class="text-sm text-base-content/70">
            Rekursiver Scan von Kamera-, Drohnen-, Smartphone- und Actioncam-Ordnern inkl.
            FFprobe-Metadaten (Auflösung, FPS, Hochformat, Aufnahmezeit, O-Ton) und Vorschaubildern.
          </p>
          <div class="card-actions items-center justify-between pt-2">
            <span v-if="!store.hasProject" class="text-xs text-base-content/60">
              Bitte erstellen oder öffnen Sie zuerst ein Projekt.
            </span>
            <span v-else class="text-xs text-base-content/60">
              Mehrfachauswahl möglich (rekursiver Scan)
            </span>
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="!store.hasProject || store.isBusy"
              @click="handleImportFolders"
            >
              Ordner importieren…
            </button>
          </div>
        </div>
      </div>

      <div class="card card-border bg-base-200">
        <div class="card-body">
          <div class="flex items-center justify-between gap-2">
            <h3 class="card-title text-base">Resolve-Timeline laden (FCPXML)</h3>
            <span
              class="badge badge-soft badge-sm"
              :class="store.hasProject ? 'badge-success' : 'badge-ghost'"
            >
              {{ store.hasProject ? 'Bereit' : 'Projekt erforderlich' }}
            </span>
          </div>
          <p class="text-sm text-base-content/70">
            Übernimmt eine vorsortierte Timeline aus DaVinci Resolve 21 Free inklusive
            Clip-Reihenfolge, gesetzter In/Out-Bereiche sowie Timeline-FPS und Auflösung.
          </p>
          <div class="card-actions items-center justify-between pt-2">
            <span v-if="!store.hasProject" class="text-xs text-base-content/60">
              Bitte erstellen oder öffnen Sie zuerst ein Projekt.
            </span>
            <span v-else class="text-xs text-base-content/60">
              Unterstützt DaVinci Resolve FCPXML 1.9 / 1.10
            </span>
            <button
              type="button"
              class="btn btn-primary btn-sm"
              :disabled="!store.hasProject || store.isBusy"
              @click="handleImportFcpxml"
            >
              FCPXML importieren…
            </button>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
