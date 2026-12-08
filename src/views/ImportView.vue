<script setup lang="ts">
import { ref } from 'vue';
import { useProjectStore } from '@/stores/projectStore';
import { formatIpcError, pickFolder } from '@/services/tauri';

const store = useProjectStore();

const newProjectName = ref('');
const newProjectDir = ref('');
const openProjectDir = ref('');
const statusMessage = ref<string | null>(null);

async function browseNewProjectDir(): Promise<void> {
  store.clearError();
  statusMessage.value = null;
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
  statusMessage.value = null;
  const ok = await store.createProject(newProjectName.value, newProjectDir.value);
  if (ok) {
    statusMessage.value = `Projekt „${store.project?.name ?? ''}“ wurde erstellt.`;
    newProjectName.value = '';
    newProjectDir.value = '';
  }
}

async function browseOpenProjectDir(): Promise<void> {
  store.clearError();
  statusMessage.value = null;
  try {
    const selected = await pickFolder('Bestehenden Projektordner wählen');
    if (selected) {
      openProjectDir.value = selected;
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

async function handleOpenProject(): Promise<void> {
  statusMessage.value = null;
  const ok = await store.openProject(openProjectDir.value);
  if (ok) {
    statusMessage.value = `Projekt „${store.project?.name ?? ''}“ wurde geöffnet.`;
  }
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

    <div
      v-if="statusMessage"
      role="alert"
      class="alert alert-success alert-soft sm:alert-horizontal"
    >
      <span>{{ statusMessage }}</span>
      <button type="button" class="btn btn-sm btn-ghost" @click="statusMessage = null">
        Schließen
      </button>
    </div>

    <section class="grid grid-cols-1 gap-6 lg:grid-cols-2">
      <!-- Neues Projekt erstellen -->
      <div class="card card-border bg-base-200">
        <div class="card-body">
          <h2 class="card-title">Neues Projekt anlegen</h2>
          <p class="text-sm text-base-content/70">
            Legt eine <code>project.json</code> sowie den lokalen Cache-Ordner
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
              <p class="label">Wird bei Bedarf automatisch angelegt.</p>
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
            Öffnet ein vorhandenes Reise-Schnitt-Projekt anhand seines Projektordners mit
            gespeicherter <code>project.json</code>.
          </p>

          <form class="mt-2 space-y-3" @submit.prevent="handleOpenProject">
            <fieldset class="fieldset">
              <legend class="fieldset-legend">Projektordner</legend>
              <div class="flex flex-col gap-2 sm:flex-row">
                <input
                  v-model="openProjectDir"
                  type="text"
                  class="input w-full"
                  placeholder="Pfad zum bestehenden Projektordner"
                  required
                />
                <button
                  type="button"
                  class="btn shrink-0"
                  :disabled="store.isBusy"
                  @click="browseOpenProjectDir"
                >
                  Ordner wählen…
                </button>
              </div>
              <p class="label">Muss eine gültige project.json enthalten.</p>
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
      <div class="card-body">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 class="card-title">Aktives Projekt: {{ store.project.name }}</h2>
            <p class="text-sm text-base-content/70">{{ store.project.projectDir }}</p>
          </div>
          <div class="flex items-center gap-2">
            <span class="badge badge-soft">Schema v{{ store.project.schemaVersion }}</span>
            <span class="badge badge-soft">{{ store.project.clips.length }} Clips</span>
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
      </div>
    </section>

    <!-- Medien-Import Platzhalter für M2/M3 -->
    <section class="grid grid-cols-1 gap-6 lg:grid-cols-2">
      <div class="card card-dash bg-base-200">
        <div class="card-body">
          <div class="flex items-center justify-between gap-2">
            <h3 class="card-title text-base">Ordner-Import (Rohmaterial)</h3>
            <span class="badge badge-soft badge-info badge-sm">Ab Meilenstein 2</span>
          </div>
          <p class="text-sm text-base-content/70">
            Rekursiver Scan von Kamera-, Drohnen-, Smartphone- und Actioncam-Ordnern inkl.
            FFprobe-Metadaten (Auflösung, FPS, Hochformat, Aufnahmezeit, O-Ton).
          </p>
          <div class="card-actions justify-end pt-2">
            <button type="button" class="btn btn-sm" disabled>Medienordner importieren</button>
          </div>
        </div>
      </div>

      <div class="card card-dash bg-base-200">
        <div class="card-body">
          <div class="flex items-center justify-between gap-2">
            <h3 class="card-title text-base">DaVinci Resolve FCPXML-Import</h3>
            <span class="badge badge-soft badge-info badge-sm">Ab Meilenstein 2/3</span>
          </div>
          <p class="text-sm text-base-content/70">
            Übernimmt eine vorsortierte Timeline aus DaVinci Resolve 21 Free inklusive
            Clip-Reihenfolge, gesetzter In/Out-Bereiche sowie Timeline-FPS und Auflösung.
          </p>
          <div class="card-actions justify-end pt-2">
            <button type="button" class="btn btn-sm" disabled>FCPXML importieren</button>
          </div>
        </div>
      </div>
    </section>
  </div>
</template>
