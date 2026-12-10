<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import TimelineCanvas from '@/components/TimelineCanvas.vue';
import { computeDuckingCurve, PlaybackEngine, type PlaybackState } from '@/services/playbackEngine';
import { formatIpcError, pickMusicFiles } from '@/services/tauri';
import { useProjectStore } from '@/stores/projectStore';
import type { Clip, CutPlan, MusicRules, MusicTrack } from '@/types/project';

const store = useProjectStore();

const videoARef = ref<HTMLVideoElement | null>(null);
const videoBRef = ref<HTMLVideoElement | null>(null);
const selectedEntryIndex = ref<number | null>(null);

const playbackState = ref<PlaybackState>({
  isPlaying: false,
  currentTimeSecs: 0,
  durationSecs: 0,
  playbackRate: 1,
  activeVideoSlot: 0,
  activeEntryIndex: null,
  clipAudioMuted: false,
  musicMuted: false,
  usingProxy: false,
});

const engine = new PlaybackEngine({
  onStateChange: (nextState) => {
    playbackState.value = nextState;
  },
  onError: (message) => {
    store.setError(message);
  },
});

const cutPlan = computed<CutPlan | null>(() => store.project?.lastCutPlan ?? null);

const clipsById = computed<Record<string, Clip>>(() => {
  const map: Record<string, Clip> = {};
  for (const clip of store.project?.clips ?? []) {
    map[clip.id] = clip;
  }
  return map;
});

const musicTracks = computed<MusicTrack[]>(() => store.project?.musicTracks ?? []);
const musicRules = computed<MusicRules | undefined>(() => store.project?.rules.music);

const duckingCurve = computed(() =>
  computeDuckingCurve(cutPlan.value, clipsById.value, musicRules.value),
);

const timelineFps = computed(() => {
  const tl = cutPlan.value?.timeline;
  if (!tl || tl.fpsNum <= 0 || tl.fpsDen <= 0) {
    return 25;
  }
  return tl.fpsNum / tl.fpsDen;
});

const uniqueCutPlanClipIds = computed<string[]>(() => {
  const entries = cutPlan.value?.entries ?? [];
  const unique = new Set<string>();
  for (const entry of entries) {
    unique.add(entry.clipId);
  }
  return Array.from(unique);
});

const readyProxyCount = computed(() => {
  let count = 0;
  for (const clipId of uniqueCutPlanClipIds.value) {
    if (store.proxyPathsByClipId[clipId]) {
      count += 1;
    }
  }
  return count;
});

const allProxiesReady = computed(
  () =>
    uniqueCutPlanClipIds.value.length > 0 &&
    readyProxyCount.value >= uniqueCutPlanClipIds.value.length,
);

const activeClipName = computed(() => {
  const plan = cutPlan.value;
  if (!plan || plan.entries.length === 0) {
    return null;
  }
  const idx = playbackState.value.activeEntryIndex ?? selectedEntryIndex.value;
  if (idx === null || idx < 0 || idx >= plan.entries.length) {
    return null;
  }
  const entry = plan.entries[idx];
  if (!entry) {
    return null;
  }
  const clip = clipsById.value[entry.clipId];
  return extractFileName(clip?.sourcePath ?? entry.sourcePath);
});

const showSpeedBadge = computed(
  () => playbackState.value.playbackRate !== 0 && playbackState.value.playbackRate !== 1,
);

const speedBadgeLabel = computed(() => `${playbackState.value.playbackRate}×`);

function extractFileName(sourcePath: string): string {
  const parts = sourcePath.split(/[/\\]/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? sourcePath;
}

function pad2(n: number): string {
  return String(Math.max(0, Math.floor(n))).padStart(2, '0');
}

function formatTimecode(secs: number, fps: number): string {
  const safeSecs = Math.max(0, Number.isFinite(secs) ? secs : 0);
  const roundedFps = Math.max(1, Math.round(fps));
  const totalFrames = Math.round(safeSecs * roundedFps);
  const frames = totalFrames % roundedFps;
  const totalSeconds = Math.floor(totalFrames / roundedFps);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${pad2(minutes)}:${pad2(seconds)}:${pad2(frames)}`;
}

function formatShortDuration(secs: number): string {
  const safeSecs = Math.max(0, Number.isFinite(secs) ? secs : 0);
  const totalSeconds = Math.round(safeSecs);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${pad2(seconds)}`;
}

const currentTimecode = computed(() =>
  formatTimecode(playbackState.value.currentTimeSecs, timelineFps.value),
);

const totalTimecode = computed(() =>
  formatTimecode(playbackState.value.durationSecs, timelineFps.value),
);

async function handleGenerateProxies(): Promise<void> {
  await store.generateProxies();
}

async function handleAddMusic(): Promise<void> {
  try {
    const paths = await pickMusicFiles();
    if (paths.length > 0) {
      await store.importMusicFiles(paths);
    }
  } catch (err) {
    store.setError(formatIpcError(err));
  }
}

function handleSeek(timeSecs: number): void {
  engine.seek(timeSecs);
}

function handleSelectEntry(index: number | null): void {
  selectedEntryIndex.value = index;
}

function handleRequestPeaks(targetId: string): void {
  if (!store.isTauri) {
    return;
  }
  void store.loadAudioPeaks(targetId);
}

function toggleClipAudioMute(): void {
  engine.setClipAudioMuted(!playbackState.value.clipAudioMuted);
}

function toggleMusicMute(): void {
  engine.setMusicMuted(!playbackState.value.musicMuted);
}

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }
  const tag = target.tagName.toLowerCase();
  return tag === 'input' || tag === 'textarea' || tag === 'select' || target.isContentEditable;
}

function handleWindowKeydown(event: KeyboardEvent): void {
  if (!store.hasProject || !store.hasCutPlan) {
    return;
  }
  if (event.ctrlKey || event.metaKey || event.altKey) {
    return;
  }
  if (isEditableTarget(event.target)) {
    return;
  }

  if (event.code === 'Space' || event.key === ' ') {
    event.preventDefault();
    engine.togglePlay();
    return;
  }

  const key = event.key.toLowerCase();
  if (key === 'j') {
    event.preventDefault();
    engine.shuttle('j');
  } else if (key === 'k') {
    event.preventDefault();
    engine.shuttle('k');
  } else if (key === 'l') {
    event.preventDefault();
    engine.shuttle('l');
  } else if (event.key === 'ArrowLeft') {
    event.preventDefault();
    engine.stepToPrevCut();
  } else if (event.key === 'ArrowRight') {
    event.preventDefault();
    engine.stepToNextCut();
  }
}

watch(
  [videoARef, videoBRef],
  ([videoA, videoB]) => {
    if (videoA && videoB) {
      engine.attachVideoElements(videoA, videoB);
    } else {
      engine.detachVideoElements();
    }
  },
  { immediate: true, flush: 'post' },
);

watch(
  [cutPlan, clipsById, musicTracks, musicRules, () => store.proxyPathsByClipId],
  ([plan, clips, tracks, rules]) => {
    engine.setTimelineData(plan, clips, tracks, rules, (clipId) =>
      store.getProxyPathForClip(clipId),
    );
    if (!plan || plan.entries.length === 0) {
      selectedEntryIndex.value = null;
    } else if (
      selectedEntryIndex.value !== null &&
      selectedEntryIndex.value >= plan.entries.length
    ) {
      selectedEntryIndex.value = null;
    }
  },
  { immediate: true },
);

onMounted(() => {
  window.addEventListener('keydown', handleWindowKeydown);
});

onUnmounted(() => {
  window.removeEventListener('keydown', handleWindowKeydown);
  engine.dispose();
});
</script>

<template>
  <div class="space-y-4">
    <!-- Leerzustand: Kein Projekt -->
    <section v-if="!store.hasProject" class="card card-border bg-base-200">
      <div class="card-body items-start gap-3">
        <h2 class="card-title">Kein Projekt geöffnet</h2>
        <p class="text-sm text-base-content/75">
          Legen Sie zuerst ein Projekt an oder öffnen Sie ein bestehendes Projekt, um die Timeline
          und die Videovorschau zu nutzen.
        </p>
        <div class="card-actions pt-1">
          <button type="button" class="btn btn-primary" @click="store.setActiveTab('import')">
            Zu 1. Projekt &amp; Import
          </button>
        </div>
      </div>
    </section>

    <!-- Leerzustand: Kein Schnittplan -->
    <section v-else-if="!store.hasCutPlan" class="card card-border bg-base-200">
      <div class="card-body items-start gap-3">
        <h2 class="card-title">Noch kein Schnittplan vorhanden</h2>
        <p class="text-sm text-base-content/75">
          Berechnen Sie zuerst im Schritt „3. Schnittregeln“ einen Schnittplan, bevor Sie die
          Timeline prüfen und Musik hinzufügen.
        </p>
        <div class="card-actions pt-1">
          <button type="button" class="btn btn-primary" @click="store.setActiveTab('rules')">
            Zu 3. Schnittregeln
          </button>
        </div>
      </div>
    </section>

    <!-- Aktive Timeline-Ansicht -->
    <template v-else>
      <!-- Kopf- & Steuerkarte -->
      <section class="card card-border bg-base-200">
        <div class="card-body gap-3 py-4">
          <div class="flex flex-wrap items-center justify-between gap-3">
            <div class="flex flex-wrap items-center gap-2">
              <span
                class="badge badge-sm tabular-nums"
                :class="allProxiesReady ? 'badge-soft badge-success' : 'badge-soft badge-info'"
              >
                Proxys: {{ readyProxyCount }} / {{ uniqueCutPlanClipIds.length }}
              </span>
              <button
                type="button"
                class="btn btn-sm btn-secondary"
                :disabled="store.isBusy"
                @click="handleGenerateProxies"
              >
                Vorschau-Proxys erstellen
              </button>
              <button
                type="button"
                class="btn btn-sm btn-outline"
                :disabled="store.isBusy"
                @click="handleAddMusic"
              >
                Musik hinzufügen
              </button>
            </div>

            <div class="aura aura-dual aura-sm text-primary bg-accent">
              <button
                type="button"
                class="btn btn-sm btn-primary"
                :disabled="store.isBusy"
                @click="store.setActiveTab('export')"
              >
                Weiter zu 5. Export
              </button>
            </div>
          </div>

          <div v-if="musicTracks.length > 0" class="flex flex-wrap items-center gap-2 pt-1">
            <span class="text-xs font-medium text-base-content/70">Musikspur:</span>
            <span
              v-for="track in musicTracks"
              :key="track.id"
              class="badge badge-soft badge-accent badge-sm gap-1.5"
              :title="track.sourcePath"
            >
              <span class="max-w-48 truncate">{{ extractFileName(track.sourcePath) }}</span>
              <span class="font-mono text-[11px] opacity-80 tabular-nums">
                {{ formatShortDuration(track.durationSecs) }}
              </span>
            </span>
          </div>
        </div>
      </section>

      <!-- Dual-Video-Vorschau & Transportleiste -->
      <section class="card card-border bg-base-200">
        <div class="card-body gap-3 p-4">
          <!-- Dual-<video> Player -->
          <div
            class="relative mx-auto aspect-video w-full max-w-4xl overflow-hidden rounded-box bg-base-300"
          >
            <video
              ref="videoARef"
              playsinline
              preload="auto"
              class="absolute inset-0 h-full w-full object-contain transition-opacity duration-75"
              :class="
                playbackState.activeVideoSlot === 0
                  ? 'z-10 opacity-100'
                  : 'pointer-events-none z-0 opacity-0'
              "
            />
            <video
              ref="videoBRef"
              playsinline
              preload="auto"
              class="absolute inset-0 h-full w-full object-contain transition-opacity duration-75"
              :class="
                playbackState.activeVideoSlot === 1
                  ? 'z-10 opacity-100'
                  : 'pointer-events-none z-0 opacity-0'
              "
            />

            <!-- Top-Right Overlay: Proxy/Original & Clip-Name -->
            <div
              class="pointer-events-none absolute top-2.5 right-2.5 z-20 flex max-w-[80%] items-center gap-2"
            >
              <span
                v-if="activeClipName"
                class="badge badge-sm max-w-64 truncate border-base-300 bg-base-100/80 text-base-content"
              >
                {{ activeClipName }}
              </span>
              <span
                class="badge badge-sm"
                :class="
                  playbackState.usingProxy
                    ? 'badge-primary'
                    : 'border-base-300 bg-base-100/80 text-base-content/85'
                "
              >
                {{ playbackState.usingProxy ? 'Proxy' : 'Original' }}
              </span>
            </div>
          </div>

          <!-- Transport-Steuerleiste -->
          <div class="flex flex-wrap items-center justify-between gap-3 pt-1">
            <div class="flex flex-wrap items-center gap-1.5">
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                title="Vorheriger Schnitt (←)"
                @click="engine.stepToPrevCut()"
              >
                ⏮ Vorheriger Schnitt
              </button>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                title="Rückwärts (J)"
                @click="engine.shuttle('j')"
              >
                ⏪ J
              </button>
              <button
                type="button"
                class="btn btn-sm btn-primary"
                title="Wiedergabe / Pause (Leertaste)"
                @click="engine.togglePlay()"
              >
                {{ playbackState.isPlaying ? '⏸ Pause' : '▶ Abspielen' }}
              </button>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                title="Stopp (K)"
                @click="engine.shuttle('k')"
              >
                ⏹ K
              </button>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                title="Vorwärts (L)"
                @click="engine.shuttle('l')"
              >
                ⏩ L
              </button>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                title="Nächster Schnitt (→)"
                @click="engine.stepToNextCut()"
              >
                Nächster Schnitt ⏭
              </button>

              <span
                v-if="showSpeedBadge"
                class="badge badge-accent badge-sm font-mono tabular-nums"
              >
                {{ speedBadgeLabel }}
              </span>
            </div>

            <div class="flex flex-wrap items-center gap-3">
              <div class="font-mono text-sm tabular-nums">
                <span class="font-semibold text-base-content">{{ currentTimecode }}</span>
                <span class="mx-1 text-base-content/50">/</span>
                <span class="text-base-content/75">{{ totalTimecode }}</span>
              </div>

              <div class="flex items-center gap-1.5">
                <button
                  type="button"
                  class="btn btn-xs"
                  :class="playbackState.clipAudioMuted ? 'btn-warning btn-outline' : 'btn-ghost'"
                  :aria-pressed="playbackState.clipAudioMuted"
                  @click="toggleClipAudioMute"
                >
                  {{ playbackState.clipAudioMuted ? 'Clip-Ton: Stumm' : 'Clip-Ton: An' }}
                </button>
                <button
                  type="button"
                  class="btn btn-xs"
                  :class="playbackState.musicMuted ? 'btn-warning btn-outline' : 'btn-ghost'"
                  :aria-pressed="playbackState.musicMuted"
                  @click="toggleMusicMute"
                >
                  {{ playbackState.musicMuted ? 'Musik: Stumm' : 'Musik: An' }}
                </button>
              </div>
            </div>
          </div>
        </div>
      </section>

      <!-- Canvas-Timeline -->
      <section class="card card-border bg-base-200">
        <div class="card-body p-3">
          <TimelineCanvas
            :cut-plan="cutPlan"
            :clips-by-id="clipsById"
            :music-tracks="musicTracks"
            :music-rules="musicRules"
            :audio-peaks-by-id="store.audioPeaksById"
            :current-time-secs="playbackState.currentTimeSecs"
            :selected-entry-index="selectedEntryIndex"
            :ducking-curve="duckingCurve"
            @seek="handleSeek"
            @select-entry="handleSelectEntry"
            @request-peaks="handleRequestPeaks"
          />
        </div>
      </section>
    </template>
  </div>
</template>
