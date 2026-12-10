<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import TimelineCanvas from '@/components/TimelineCanvas.vue';
import { computeDuckingCurve, PlaybackEngine, type PlaybackState } from '@/services/playbackEngine';
import { formatIpcError, pickMusicFiles, toThumbnailUrl } from '@/services/tauri';
import { normalizeCameraKey, useProjectStore } from '@/stores/projectStore';
import {
  createAdjustJlCutCommand,
  createInsertClipCommand,
  createRemoveEntryCommand,
  createReorderEntryCommand,
  createReplaceClipCommand,
  createSlipEntryCommand,
  createToggleLockCommand,
  createTrimEntryCommand,
  useTimelineHistoryStore,
} from '@/stores/timelineHistoryStore';
import type { Clip, CutEntry, CutPlan, MusicRules, MusicTrack } from '@/types/project';

type EditMode = 'select' | 'slip';

interface TrimEntryPayload {
  entryIndex: number;
  newInFrames: number;
  newOutFrames: number;
  minBoundFrames: number;
  maxBoundFrames: number;
}

interface SlipEntryPayload {
  entryIndex: number;
  deltaFrames: number;
  minBoundFrames: number;
  maxBoundFrames: number;
}

interface ReorderEntryPayload {
  fromIndex: number;
  toIndex: number;
}

interface AdjustJlCutPayload {
  entryIndex: number;
  jCutFrames: number;
  lCutFrames: number;
}

interface AlternativeCandidate {
  clip: Clip;
  fileName: string;
  cameraLabel: string;
  thumbnailUrl: string;
  scorePercent: number | null;
  hasVarietyBonus: boolean;
  skipReason: string | null;
  rankScore: number;
}

const VARIETY_CAMERA_BONUS = 0.15;
const MIN_MUSIC_GAIN_DB = -24;
const MAX_MUSIC_GAIN_DB = 12;
const MIN_JL_CUT_FRAMES = 0;
const MAX_JL_CUT_FRAMES = 60;

const store = useProjectStore();
const history = useTimelineHistoryStore();

const videoARef = ref<HTMLVideoElement | null>(null);
const videoBRef = ref<HTMLVideoElement | null>(null);
const selectedEntryIndex = ref<number | null>(null);
const editMode = ref<EditMode>('select');
const showAlternatives = ref<boolean>(false);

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

const fpsNum = computed(() => {
  const tl = cutPlan.value?.timeline;
  return tl && tl.fpsNum > 0 ? tl.fpsNum : 25;
});

const fpsDen = computed(() => {
  const tl = cutPlan.value?.timeline;
  return tl && tl.fpsDen > 0 ? tl.fpsDen : 1;
});

const timelineFps = computed(() => fpsNum.value / fpsDen.value);

const selectedEntry = computed<CutEntry | null>(() => {
  const plan = cutPlan.value;
  const idx = selectedEntryIndex.value;
  if (!plan || idx === null || idx < 0 || idx >= plan.entries.length) {
    return null;
  }
  return plan.entries[idx] ?? null;
});

const isSelectedLocked = computed(() => Boolean(selectedEntry.value?.locked));

const selectedJCutFrames = computed<number>(() => selectedEntry.value?.jCutFrames ?? 0);
const selectedLCutFrames = computed<number>(() => selectedEntry.value?.lCutFrames ?? 0);

const musicStatusBadge = computed<{ label: string; badgeClass: string } | null>(() => {
  const rules = musicRules.value;
  if (!rules) {
    return null;
  }
  if (!rules.enabled) {
    return {
      label: 'Musik deaktiviert',
      badgeClass: 'badge-soft badge-warning',
    };
  }
  if (rules.duckingEnabled) {
    const duckAbs = Math.abs(Math.round(rules.duckDb * 10) / 10);
    return {
      label: `Ducking aktiv (-${duckAbs} dB)`,
      badgeClass: 'badge-soft badge-info',
    };
  }
  return {
    label: 'Ducking aus',
    badgeClass: 'badge-ghost',
  };
});

const undoTooltip = computed(() =>
  history.lastUndoLabel ? `${history.lastUndoLabel} (Strg+Z)` : 'Rückgängig (Strg+Z)',
);

const redoTooltip = computed(() =>
  history.lastRedoLabel ? `${history.lastRedoLabel} (Strg+Shift+Z)` : 'Wiederholen (Strg+Shift+Z)',
);

const alternativeCandidates = computed<AlternativeCandidate[]>(() => {
  const clips = store.project?.clips ?? [];
  const plan = cutPlan.value;
  const currentClipId = selectedEntry.value?.clipId ?? null;

  const adjacentCameras = new Set<string>();
  if (plan && selectedEntryIndex.value !== null) {
    const prevEntry = plan.entries[selectedEntryIndex.value - 1];
    const nextEntry = plan.entries[selectedEntryIndex.value + 1];
    for (const neighbor of [prevEntry, nextEntry]) {
      if (!neighbor) {
        continue;
      }
      const neighborModel = clipsById.value[neighbor.clipId]?.metadata?.cameraModel?.trim();
      if (neighborModel) {
        adjacentCameras.add(normalizeCameraKey(neighborModel));
      }
    }
  }

  const candidates: AlternativeCandidate[] = [];
  for (const clip of clips) {
    if (clip.decision === 'rejected' || clip.id === currentClipId) {
      continue;
    }
    const baseScore = clip.analysis?.overallScore ?? 0;
    const rawCamera = clip.metadata?.cameraModel?.trim() ?? '';
    const cameraLabel = normalizeCameraKey(rawCamera);
    const hasVarietyBonus =
      adjacentCameras.size > 0 && rawCamera.length > 0 && !adjacentCameras.has(cameraLabel);
    const rankScore = baseScore + (hasVarietyBonus ? VARIETY_CAMERA_BONUS : 0);
    const firstThumb = clip.thumbnails[0] ?? '';

    candidates.push({
      clip,
      fileName: extractFileName(clip.sourcePath),
      cameraLabel,
      thumbnailUrl: firstThumb ? toThumbnailUrl(firstThumb) : '',
      scorePercent: clip.analysis ? Math.round(clip.analysis.overallScore * 100) : null,
      hasVarietyBonus,
      skipReason: plan?.skippedClipReasons?.[clip.id] ?? null,
      rankScore,
    });
  }

  candidates.sort((a, b) => {
    if (b.rankScore !== a.rankScore) {
      return b.rankScore - a.rankScore;
    }
    return a.fileName.localeCompare(b.fileName);
  });

  return candidates;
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

function clampNumber(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function formatGainDb(gainDb: number): string {
  const safe = Number.isFinite(gainDb) ? Math.round(gainDb * 10) / 10 : 0;
  const sign = safe > 0 ? '+' : '';
  return `${sign}${safe.toFixed(1)} dB`;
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

async function handleMusicTrackGainChange(trackId: string, gainDb: number): Promise<void> {
  if (!Number.isFinite(gainDb)) {
    return;
  }
  const clamped = Math.round(clampNumber(gainDb, MIN_MUSIC_GAIN_DB, MAX_MUSIC_GAIN_DB) * 2) / 2;
  const current = musicTracks.value.find((track) => track.id === trackId);
  if (!current || current.gainDb === clamped) {
    return;
  }
  const nextTracks = musicTracks.value.map((track) =>
    track.id === trackId ? { ...track, gainDb: clamped } : { ...track },
  );
  await store.updateMusicTracks(nextTracks);
}

function onMusicGainInputChange(trackId: string, event: Event): void {
  const target = event.target;
  if (!(target instanceof HTMLInputElement)) {
    return;
  }
  const parsed = Number.parseFloat(target.value);
  if (!Number.isFinite(parsed)) {
    const existing = musicTracks.value.find((track) => track.id === trackId);
    target.value = String(existing?.gainDb ?? 0);
    return;
  }
  const clamped = Math.round(clampNumber(parsed, MIN_MUSIC_GAIN_DB, MAX_MUSIC_GAIN_DB) * 2) / 2;
  target.value = String(clamped);
  void handleMusicTrackGainChange(trackId, clamped);
}

async function handleMoveMusicTrack(index: number, direction: -1 | 1): Promise<void> {
  const targetIndex = index + direction;
  if (targetIndex < 0 || targetIndex >= musicTracks.value.length) {
    return;
  }
  const nextTracks = musicTracks.value.map((track) => ({ ...track }));
  const current = nextTracks[index];
  const target = nextTracks[targetIndex];
  if (!current || !target) {
    return;
  }
  nextTracks[index] = target;
  nextTracks[targetIndex] = current;
  await store.updateMusicTracks(nextTracks);
}

async function handleRemoveMusicTrack(trackId: string): Promise<void> {
  const nextTracks = musicTracks.value
    .filter((track) => track.id !== trackId)
    .map((track) => ({ ...track }));
  await store.updateMusicTracks(nextTracks);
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

function handleTrimEntry(payload: TrimEntryPayload): void {
  history.execute(
    createTrimEntryCommand(
      payload.entryIndex,
      payload.newInFrames,
      payload.newOutFrames,
      payload.minBoundFrames,
      payload.maxBoundFrames,
      fpsNum.value,
      fpsDen.value,
    ),
  );
}

function handleSlipEntry(payload: SlipEntryPayload): void {
  history.execute(
    createSlipEntryCommand(
      payload.entryIndex,
      payload.deltaFrames,
      payload.minBoundFrames,
      payload.maxBoundFrames,
      fpsNum.value,
      fpsDen.value,
    ),
  );
}

function handleReorderEntry(payload: ReorderEntryPayload): void {
  history.execute(
    createReorderEntryCommand(payload.fromIndex, payload.toIndex, fpsNum.value, fpsDen.value),
  );
  if (selectedEntryIndex.value === payload.fromIndex) {
    selectedEntryIndex.value = payload.toIndex;
  }
}

function handleAdjustJlCut(payload: AdjustJlCutPayload): void {
  history.execute(
    createAdjustJlCutCommand(payload.entryIndex, payload.jCutFrames, payload.lCutFrames),
  );
}

function commitSelectedJlCut(nextJFrames: number, nextLFrames: number): void {
  const idx = selectedEntryIndex.value;
  if (idx === null || !selectedEntry.value) {
    return;
  }
  const clampedJ = Math.round(clampNumber(nextJFrames, MIN_JL_CUT_FRAMES, MAX_JL_CUT_FRAMES));
  const clampedL = Math.round(clampNumber(nextLFrames, MIN_JL_CUT_FRAMES, MAX_JL_CUT_FRAMES));
  if (clampedJ === selectedJCutFrames.value && clampedL === selectedLCutFrames.value) {
    return;
  }
  handleAdjustJlCut({
    entryIndex: idx,
    jCutFrames: clampedJ,
    lCutFrames: clampedL,
  });
}

function onSelectedJCutChange(event: Event): void {
  const target = event.target;
  if (!(target instanceof HTMLInputElement)) {
    return;
  }
  const parsed = Number.parseInt(target.value, 10);
  if (!Number.isFinite(parsed)) {
    target.value = String(selectedJCutFrames.value);
    return;
  }
  const clamped = Math.round(clampNumber(parsed, MIN_JL_CUT_FRAMES, MAX_JL_CUT_FRAMES));
  target.value = String(clamped);
  commitSelectedJlCut(clamped, selectedLCutFrames.value);
}

function onSelectedLCutChange(event: Event): void {
  const target = event.target;
  if (!(target instanceof HTMLInputElement)) {
    return;
  }
  const parsed = Number.parseInt(target.value, 10);
  if (!Number.isFinite(parsed)) {
    target.value = String(selectedLCutFrames.value);
    return;
  }
  const clamped = Math.round(clampNumber(parsed, MIN_JL_CUT_FRAMES, MAX_JL_CUT_FRAMES));
  target.value = String(clamped);
  commitSelectedJlCut(selectedJCutFrames.value, clamped);
}

function handleToggleLockSelected(): void {
  if (selectedEntryIndex.value === null) {
    return;
  }
  history.execute(createToggleLockCommand(selectedEntryIndex.value));
}

function handleRemoveSelectedEntry(): void {
  const idx = selectedEntryIndex.value;
  if (idx === null) {
    return;
  }
  history.execute(createRemoveEntryCommand(idx, fpsNum.value, fpsDen.value));
  const nextCount = cutPlan.value?.entries.length ?? 0;
  if (nextCount === 0 || idx >= nextCount) {
    selectedEntryIndex.value = null;
  }
}

function handleReplaceWithCandidate(clip: Clip): void {
  const idx = selectedEntryIndex.value;
  const timeline = cutPlan.value?.timeline ?? store.project?.timeline;
  if (idx === null || !timeline) {
    return;
  }
  history.execute(createReplaceClipCommand(idx, clip, timeline));
}

function handleInsertCandidate(clip: Clip): void {
  const plan = cutPlan.value;
  const timeline = plan?.timeline ?? store.project?.timeline;
  if (!plan || !timeline) {
    return;
  }
  const insertIndex =
    selectedEntryIndex.value !== null ? selectedEntryIndex.value + 1 : plan.entries.length;
  history.execute(createInsertClipCommand(clip, insertIndex, timeline));
  selectedEntryIndex.value = insertIndex;
}

async function handleRecalculateCutPlan(): Promise<void> {
  await store.recalculateCutPlan();
  history.clear();
}

function scoreBadgeClass(scorePercent: number | null): string {
  if (scorePercent === null) {
    return 'badge-ghost';
  }
  if (scorePercent >= 70) {
    return 'badge-success badge-soft';
  }
  if (scorePercent >= 40) {
    return 'badge-warning badge-soft';
  }
  return 'badge-error badge-soft';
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
  if (isEditableTarget(event.target)) {
    return;
  }

  const key = event.key.toLowerCase();

  if ((event.ctrlKey || event.metaKey) && !event.altKey) {
    if (key === 'z') {
      event.preventDefault();
      if (event.shiftKey) {
        history.redo();
      } else {
        history.undo();
      }
      return;
    }
    if (key === 'y') {
      event.preventDefault();
      history.redo();
      return;
    }
    return;
  }

  if (event.altKey) {
    return;
  }

  if ((event.key === 'Delete' || event.key === 'Backspace') && selectedEntryIndex.value !== null) {
    event.preventDefault();
    handleRemoveSelectedEntry();
    return;
  }

  if (event.code === 'Space' || event.key === ' ') {
    event.preventDefault();
    engine.togglePlay();
    return;
  }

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

watch(
  () => store.project?.id ?? null,
  () => {
    history.clear();
  },
);

onMounted(() => {
  history.registerPlanPersister((plan) => {
    void store.saveCutPlan(plan);
  });
  window.addEventListener('keydown', handleWindowKeydown);
});

onUnmounted(() => {
  history.registerPlanPersister(null);
  window.removeEventListener('keydown', handleWindowKeydown);
  engine.dispose();
});
</script>

<template>
  <div class="space-y-4">
    <!-- Leerzustand: Kein Projekt -->
    <section v-if="!store.hasProject" class="card card-dash bg-base-200">
      <div class="card-body items-center gap-3 py-14 text-center">
        <h2 class="card-title">Kein Projekt geöffnet</h2>
        <p class="max-w-lg text-sm text-base-content/70">
          Legen Sie zuerst ein Projekt an oder öffnen Sie ein bestehendes Projekt, um die Timeline
          und die Videovorschau zu nutzen.
        </p>
        <div class="card-actions pt-2">
          <button
            type="button"
            class="btn btn-sm btn-primary"
            @click="store.setActiveTab('import')"
          >
            Zu 1. Projekt &amp; Import
          </button>
        </div>
      </div>
    </section>

    <!-- Leerzustand: Kein Schnittplan -->
    <section v-else-if="!store.hasCutPlan" class="card card-dash bg-base-200">
      <div class="card-body items-center gap-3 py-14 text-center">
        <h2 class="card-title">Noch kein Schnittplan vorhanden</h2>
        <p class="max-w-lg text-sm text-base-content/70">
          Berechnen Sie zuerst im Schritt „3. Schnittregeln“ einen Schnittplan, bevor Sie die
          Timeline prüfen und Musik hinzufügen.
        </p>
        <div class="card-actions pt-2">
          <button type="button" class="btn btn-sm btn-primary" @click="store.setActiveTab('rules')">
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

          <div
            v-if="musicTracks.length > 0"
            class="rounded-box border border-base-300 bg-base-100 p-2.5"
          >
            <div class="mb-2 flex flex-wrap items-center justify-between gap-2">
              <div class="flex flex-wrap items-center gap-2">
                <span class="text-xs font-semibold text-base-content">
                  Musikspur ({{ musicTracks.length }})
                </span>
                <span
                  v-if="musicStatusBadge"
                  class="badge badge-sm tabular-nums"
                  :class="musicStatusBadge.badgeClass"
                >
                  {{ musicStatusBadge.label }}
                </span>
              </div>
              <button
                type="button"
                class="btn btn-sm btn-ghost"
                @click="store.setActiveTab('rules')"
              >
                Regeln
              </button>
            </div>

            <ul class="flex flex-col gap-1.5" aria-label="Musik-Tracks">
              <li
                v-for="(track, index) in musicTracks"
                :key="track.id"
                class="flex flex-wrap items-center justify-between gap-2 rounded-field border border-base-300 bg-base-200 px-2.5 py-1.5"
              >
                <div class="flex min-w-0 flex-1 items-center gap-2">
                  <span class="font-mono text-xs text-base-content/70 tabular-nums">
                    {{ index + 1 }}.
                  </span>
                  <span
                    class="truncate text-xs font-medium text-base-content"
                    :title="track.sourcePath"
                  >
                    {{ extractFileName(track.sourcePath) }}
                  </span>
                  <span class="shrink-0 font-mono text-xs text-base-content/70 tabular-nums">
                    {{ formatShortDuration(track.durationSecs) }}
                  </span>
                </div>

                <div class="flex flex-wrap items-center gap-2">
                  <label class="flex items-center gap-1.5 text-xs text-base-content/75">
                    <span class="font-mono text-xs text-accent tabular-nums">
                      {{ formatGainDb(track.gainDb) }}
                    </span>
                    <input
                      type="number"
                      :min="MIN_MUSIC_GAIN_DB"
                      :max="MAX_MUSIC_GAIN_DB"
                      step="0.5"
                      class="input input-sm w-20 text-right font-mono tabular-nums"
                      :value="track.gainDb"
                      :disabled="store.isBusy"
                      :aria-label="`Pegel in dB für ${extractFileName(track.sourcePath)}`"
                      @change="onMusicGainInputChange(track.id, $event)"
                    />
                  </label>

                  <div class="join">
                    <button
                      type="button"
                      class="btn btn-sm btn-square btn-ghost join-item border border-base-300"
                      :disabled="index === 0 || store.isBusy"
                      title="Track nach oben verschieben"
                      :aria-label="`${extractFileName(track.sourcePath)} nach oben verschieben`"
                      @click="handleMoveMusicTrack(index, -1)"
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm btn-square btn-ghost join-item border border-base-300"
                      :disabled="index === musicTracks.length - 1 || store.isBusy"
                      title="Track nach unten verschieben"
                      :aria-label="`${extractFileName(track.sourcePath)} nach unten verschieben`"
                      @click="handleMoveMusicTrack(index, 1)"
                    >
                      ↓
                    </button>
                  </div>

                  <button
                    type="button"
                    class="btn btn-sm btn-square btn-ghost text-error"
                    :disabled="store.isBusy"
                    title="Track entfernen"
                    :aria-label="`${extractFileName(track.sourcePath)} entfernen`"
                    @click="handleRemoveMusicTrack(track.id)"
                  >
                    ✕
                  </button>
                </div>
              </li>
            </ul>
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
                <span class="mx-1 text-base-content/70">/</span>
                <span class="text-base-content/75">{{ totalTimecode }}</span>
              </div>

              <div class="flex items-center gap-1.5">
                <button
                  type="button"
                  class="btn btn-sm"
                  :class="playbackState.clipAudioMuted ? 'btn-warning btn-outline' : 'btn-ghost'"
                  :aria-pressed="playbackState.clipAudioMuted"
                  @click="toggleClipAudioMute"
                >
                  {{ playbackState.clipAudioMuted ? 'Clip-Ton: Stumm' : 'Clip-Ton: An' }}
                </button>
                <button
                  type="button"
                  class="btn btn-sm"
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

      <!-- Canvas-Timeline & Bearbeitungsleiste -->
      <section class="card card-border bg-base-200">
        <div class="card-body gap-3 p-3">
          <!-- Edit-Toolbar -->
          <div
            class="flex flex-wrap items-center justify-between gap-2 border-b border-base-300 pb-2.5"
          >
            <!-- Globale Timeline-Steuerung -->
            <div class="flex flex-wrap items-center gap-2">
              <!-- Undo / Redo -->
              <div class="join">
                <button
                  type="button"
                  class="btn btn-sm btn-ghost join-item border border-base-300"
                  :disabled="!history.canUndo || store.isBusy"
                  :title="undoTooltip"
                  @click="history.undo()"
                >
                  ↶ Rückgängig
                </button>
                <button
                  type="button"
                  class="btn btn-sm btn-ghost join-item border border-base-300"
                  :disabled="!history.canRedo || store.isBusy"
                  :title="redoTooltip"
                  @click="history.redo()"
                >
                  ↷ Wiederholen
                </button>
              </div>

              <!-- Edit-Modus -->
              <div class="join" role="group" aria-label="Bearbeitungsmodus">
                <button
                  type="button"
                  class="btn btn-sm join-item"
                  :class="
                    editMode === 'select' ? 'btn-primary' : 'btn-ghost border border-base-300'
                  "
                  :aria-pressed="editMode === 'select'"
                  @click="editMode = 'select'"
                >
                  Auswahl / Umordnen
                </button>
                <button
                  type="button"
                  class="btn btn-sm join-item"
                  :class="editMode === 'slip' ? 'btn-primary' : 'btn-ghost border border-base-300'"
                  :aria-pressed="editMode === 'slip'"
                  @click="editMode = 'slip'"
                >
                  Slip
                </button>
              </div>

              <button
                type="button"
                class="btn btn-sm btn-secondary"
                :disabled="store.isBusy"
                title="Ungesperrte Clips neu planen, gesperrte behalten"
                @click="handleRecalculateCutPlan"
              >
                Neu berechnen
              </button>

              <span class="text-xs text-base-content/70">Alt = Einrasten aus</span>
            </div>

            <div class="divider divider-horizontal mx-0 hidden sm:flex" aria-hidden="true"></div>

            <!-- Ausgewählter Clip -->
            <div class="flex flex-wrap items-center gap-2">
              <template v-if="selectedEntry !== null">
                <span
                  v-if="selectedEntry.skipOrMoveReason"
                  class="badge badge-soft badge-info badge-sm max-w-64"
                  :title="selectedEntry.skipOrMoveReason"
                >
                  <span class="truncate">{{ selectedEntry.skipOrMoveReason }}</span>
                </span>

                <!-- J/L-Cut Quick-Editor für ausgewählten Clip -->
                <div
                  class="flex flex-wrap items-center gap-2 rounded-field border border-base-300 bg-base-100 px-2 py-1"
                  role="group"
                  aria-label="J/L-Cut Frames für ausgewählten Clip"
                >
                  <label class="flex items-center gap-1.5 text-xs text-base-content/75">
                    <span class="whitespace-nowrap">J-Cut (Fr.)</span>
                    <input
                      type="number"
                      :min="MIN_JL_CUT_FRAMES"
                      :max="MAX_JL_CUT_FRAMES"
                      step="1"
                      class="input input-sm w-16 text-right font-mono tabular-nums"
                      :value="selectedJCutFrames"
                      :disabled="store.isBusy"
                      aria-label="J-Cut Frames"
                      @change="onSelectedJCutChange"
                    />
                  </label>
                  <label class="flex items-center gap-1.5 text-xs text-base-content/75">
                    <span class="whitespace-nowrap">L-Cut (Fr.)</span>
                    <input
                      type="number"
                      :min="MIN_JL_CUT_FRAMES"
                      :max="MAX_JL_CUT_FRAMES"
                      step="1"
                      class="input input-sm w-16 text-right font-mono tabular-nums"
                      :value="selectedLCutFrames"
                      :disabled="store.isBusy"
                      aria-label="L-Cut Frames"
                      @change="onSelectedLCutChange"
                    />
                  </label>
                </div>

                <!-- Ausgewählter Clip: Sperren, Alternativen, Entfernen -->
                <button
                  type="button"
                  class="btn btn-sm"
                  :class="isSelectedLocked ? 'btn-accent' : 'btn-outline'"
                  :disabled="store.isBusy"
                  @click="handleToggleLockSelected"
                >
                  {{ isSelectedLocked ? 'Entsperren' : 'Sperren' }}
                </button>
                <button
                  type="button"
                  class="btn btn-sm"
                  :class="showAlternatives ? 'btn-secondary' : 'btn-outline'"
                  :disabled="store.isBusy"
                  :aria-pressed="showAlternatives"
                  @click="showAlternatives = !showAlternatives"
                >
                  Alternativen
                </button>
                <button
                  type="button"
                  class="btn btn-sm btn-outline btn-error"
                  :disabled="store.isBusy"
                  title="Ausgewählten Clip entfernen (Entf)"
                  @click="handleRemoveSelectedEntry"
                >
                  Entfernen
                </button>
              </template>

              <template v-else>
                <span class="text-xs text-base-content/70">
                  Clip in der Timeline anklicken zum Bearbeiten
                </span>
                <button
                  v-if="showAlternatives"
                  type="button"
                  class="btn btn-sm btn-secondary"
                  :disabled="store.isBusy"
                  :aria-pressed="showAlternatives"
                  @click="showAlternatives = !showAlternatives"
                >
                  Alternativen
                </button>
              </template>
            </div>
          </div>

          <!-- Canvas + optionales Alternativen-Seitenpanel -->
          <div class="flex flex-col gap-3 lg:flex-row">
            <div class="min-w-0 flex-1">
              <TimelineCanvas
                :cut-plan="cutPlan"
                :clips-by-id="clipsById"
                :music-tracks="musicTracks"
                :music-rules="musicRules"
                :audio-peaks-by-id="store.audioPeaksById"
                :current-time-secs="playbackState.currentTimeSecs"
                :selected-entry-index="selectedEntryIndex"
                :ducking-curve="duckingCurve"
                :edit-mode="editMode"
                :fps-num="fpsNum"
                :fps-den="fpsDen"
                @seek="handleSeek"
                @select-entry="handleSelectEntry"
                @request-peaks="handleRequestPeaks"
                @trim-entry="handleTrimEntry"
                @slip-entry="handleSlipEntry"
                @reorder-entry="handleReorderEntry"
                @adjust-jl-cut="handleAdjustJlCut"
              />
            </div>

            <!-- Alternativen & Clip-Einfügen Panel -->
            <aside
              v-if="showAlternatives"
              class="flex w-full shrink-0 flex-col gap-2 rounded-box border border-base-300 bg-base-100 p-3 lg:w-80"
              aria-label="Alternativen und Clip einfügen"
            >
              <div class="flex items-center justify-between gap-2 border-b border-base-300 pb-2">
                <div>
                  <h3 class="text-sm font-semibold text-base-content">
                    Alternativen &amp; Einfügen
                  </h3>
                  <p class="text-xs text-base-content/70">
                    {{ alternativeCandidates.length }} verfügbare Clips
                  </p>
                </div>
                <button
                  type="button"
                  class="btn btn-sm btn-square btn-ghost"
                  aria-label="Alternativen schließen"
                  @click="showAlternatives = false"
                >
                  ✕
                </button>
              </div>

              <div v-if="selectedEntry?.skipOrMoveReason" class="flex items-center">
                <span
                  class="badge badge-soft badge-info badge-sm max-w-full"
                  :title="selectedEntry.skipOrMoveReason"
                >
                  <span class="truncate">{{ selectedEntry.skipOrMoveReason }}</span>
                </span>
              </div>

              <div
                v-if="alternativeCandidates.length === 0"
                class="py-6 text-center text-xs text-base-content/70"
              >
                Keine weiteren nicht-aussortierten Clips im Projekt verfügbar.
              </div>

              <div v-else class="flex max-h-80 flex-col gap-2 overflow-y-auto pr-1">
                <div
                  v-for="candidate in alternativeCandidates"
                  :key="candidate.clip.id"
                  class="flex items-center gap-2 rounded-field border border-base-300 bg-base-200 p-2"
                >
                  <div class="h-10 w-16 shrink-0 overflow-hidden rounded-field bg-base-300">
                    <img
                      v-if="candidate.thumbnailUrl"
                      :src="candidate.thumbnailUrl"
                      :alt="candidate.fileName"
                      class="h-full w-full object-cover"
                    />
                  </div>

                  <div class="min-w-0 flex-1">
                    <p
                      class="truncate text-xs font-medium text-base-content"
                      :title="candidate.clip.sourcePath"
                    >
                      {{ candidate.fileName }}
                    </p>
                    <div class="mt-0.5 flex flex-wrap items-center gap-1">
                      <span class="truncate text-[11px] text-base-content/70">
                        {{ candidate.cameraLabel }}
                      </span>
                      <span
                        class="badge badge-xs font-mono tabular-nums"
                        :class="scoreBadgeClass(candidate.scorePercent)"
                      >
                        {{
                          candidate.scorePercent !== null ? `Score ${candidate.scorePercent}` : '–'
                        }}
                      </span>
                      <span
                        v-if="candidate.hasVarietyBonus"
                        class="badge badge-xs badge-soft badge-accent"
                        title="Andere Kamera als benachbarte Clips"
                      >
                        Wechsel
                      </span>
                      <span
                        v-if="candidate.skipReason"
                        class="badge badge-soft badge-warning badge-xs max-w-full"
                        :title="candidate.skipReason"
                      >
                        <span class="truncate">{{ candidate.skipReason }}</span>
                      </span>
                    </div>
                  </div>

                  <div class="flex shrink-0 flex-col gap-1">
                    <button
                      type="button"
                      class="btn btn-sm btn-primary"
                      :disabled="selectedEntryIndex === null || store.isBusy"
                      @click="handleReplaceWithCandidate(candidate.clip)"
                    >
                      Tauschen
                    </button>
                    <button
                      type="button"
                      class="btn btn-sm btn-outline"
                      :disabled="store.isBusy"
                      @click="handleInsertCandidate(candidate.clip)"
                    >
                      Einfügen
                    </button>
                  </div>
                </div>
              </div>
            </aside>
          </div>
        </div>
      </section>
    </template>
  </div>
</template>
