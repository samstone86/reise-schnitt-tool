<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { rationalToFrames, secondsToFrames, snapTime, type SnapResult } from '@/services/snapping';
import { toThumbnailUrl } from '@/services/tauri';
import type {
  AudioPeaks,
  Clip,
  CutEntry,
  CutPlan,
  MusicRules,
  MusicTrack,
  RationalTime,
} from '@/types/project';

export interface DuckingPoint {
  timeSecs: number;
  gainLinear: number;
}

const props = withDefaults(
  defineProps<{
    cutPlan: CutPlan | null;
    clipsById: Record<string, Clip>;
    musicTracks: MusicTrack[];
    musicRules?: MusicRules;
    audioPeaksById: Record<string, AudioPeaks>;
    currentTimeSecs: number;
    selectedEntryIndex: number | null;
    duckingCurve?: DuckingPoint[];
    editMode?: 'select' | 'slip';
    fpsNum?: number;
    fpsDen?: number;
  }>(),
  {
    musicRules: undefined,
    duckingCurve: undefined,
    editMode: 'select',
    fpsNum: 30,
    fpsDen: 1,
  },
);

const emit = defineEmits<{
  seek: [timeSecs: number];
  'select-entry': [index: number | null];
  'request-peaks': [targetId: string];
  'trim-entry': [
    payload: {
      entryIndex: number;
      newInFrames: number;
      newOutFrames: number;
      minBoundFrames: number;
      maxBoundFrames: number;
    },
  ];
  'slip-entry': [
    payload: {
      entryIndex: number;
      deltaFrames: number;
      minBoundFrames: number;
      maxBoundFrames: number;
    },
  ];
  'reorder-entry': [payload: { fromIndex: number; toIndex: number }];
  'adjust-jl-cut': [payload: { entryIndex: number; jCutFrames: number; lCutFrames: number }];
}>();

interface ThemePalette {
  base100: string;
  base200: string;
  base300: string;
  baseContent: string;
  primary: string;
  secondary: string;
  accent: string;
  warning: string;
  info: string;
}

interface ResolvedEntry {
  index: number;
  entry: CutEntry;
  clip: Clip | undefined;
  startSecs: number;
  endSecs: number;
  durationSecs: number;
  inSecs: number;
  audioStartSecs: number;
  audioEndSecs: number;
  audioInSecs: number;
  jCutSecs: number;
  lCutSecs: number;
  fileName: string;
  isPortrait: boolean;
  thumbnailPath: string;
}

interface ResolvedMusicBlock {
  index: number;
  track: MusicTrack;
  startSecs: number;
  endSecs: number;
  sourceOffsetSecs: number;
  fileName: string;
}

const MIN_PPS = 8;
const MAX_PPS = 400;
const DEFAULT_PPS = 40;
const ZOOM_STEP_FACTOR = 1.25;

const GUTTER_WIDTH = 84;
const RULER_HEIGHT = 28;
const VIDEO_HEIGHT = 76;
const AUDIO_HEIGHT = 58;
const MUSIC_HEIGHT = 58;
const CANVAS_HEIGHT = RULER_HEIGHT + VIDEO_HEIGHT + AUDIO_HEIGHT + MUSIC_HEIGHT;

const VIDEO_TOP = RULER_HEIGHT;
const AUDIO_TOP = VIDEO_TOP + VIDEO_HEIGHT;
const MUSIC_TOP = AUDIO_TOP + AUDIO_HEIGHT;

const EDGE_HIT_PX = 8;
const PLAYHEAD_HIT_PX = 7;
const REORDER_DRAG_THRESHOLD_PX = 5;
const MAX_JL_CUT_FRAMES = 120;

type HitTarget =
  | { kind: 'gutter' }
  | { kind: 'playhead' }
  | { kind: 'ruler' }
  | { kind: 'video-trim-in'; entryIndex: number }
  | { kind: 'video-trim-out'; entryIndex: number }
  | { kind: 'video-body'; entryIndex: number }
  | { kind: 'audio-j-edge'; entryIndex: number }
  | { kind: 'audio-l-edge'; entryIndex: number }
  | { kind: 'audio-body'; entryIndex: number }
  | { kind: 'empty' };

type DragState =
  | { kind: 'scrub' }
  | {
      kind: 'trim-in' | 'trim-out';
      entryIndex: number;
      startX: number;
      origStartSecs: number;
      origEndSecs: number;
      origInFrames: number;
      origOutFrames: number;
      minBoundFrames: number;
      maxBoundFrames: number;
      currentInFrames: number;
      currentOutFrames: number;
      ghostStartSecs: number;
      ghostEndSecs: number;
      deltaFrames: number;
      snapResult: SnapResult | null;
    }
  | {
      kind: 'slip';
      entryIndex: number;
      startX: number;
      origInFrames: number;
      origOutFrames: number;
      minBoundFrames: number;
      maxBoundFrames: number;
      deltaFrames: number;
    }
  | {
      kind: 'reorder';
      fromIndex: number;
      toIndex: number;
      insertSlot: number;
      startX: number;
      currentX: number;
      pointerOffsetPx: number;
      blockWidthPx: number;
      isDragging: boolean;
    }
  | {
      kind: 'jl-j' | 'jl-l';
      entryIndex: number;
      startX: number;
      origJFrames: number;
      origLFrames: number;
      currentJFrames: number;
      currentLFrames: number;
      maxJFrames: number;
      maxLFrames: number;
    };

const FALLBACK_THEME: ThemePalette = {
  base100: '#0d131f',
  base200: '#151d2e',
  base300: '#222d42',
  baseContent: '#e6ebf2',
  primary: '#1cc4bf',
  secondary: '#4ba3d9',
  accent: '#f2b238',
  warning: '#f5be3b',
  info: '#4ca8eb',
};

const RULER_STEPS = [0.25, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600];

const canvasWrapperRef = ref<HTMLDivElement | null>(null);
const canvasRef = ref<HTMLCanvasElement | null>(null);

const viewportWidth = ref(800);
const pixelsPerSec = ref(DEFAULT_PPS);
const scrollLeftSecs = ref(0);
const isScrubbing = ref(false);
const canvasCursor = ref('default');
const isShiftHeld = ref(false);

let dragState: DragState | null = null;
let hoverTarget: HitTarget = { kind: 'empty' };
let lastPointerCoords: { x: number; y: number } | null = null;

const thumbnailCache = new Map<string, HTMLImageElement>();
const thumbnailFailed = new Set<string>();
const requestedPeakIds = new Set<string>();

let theme: ThemePalette = { ...FALLBACK_THEME };
let resizeObserver: ResizeObserver | null = null;
let rafId: number | null = null;
let isUnmounted = false;
let hasInitializedFit = false;

function rationalToSecs(rt: RationalTime): number {
  if (!Number.isFinite(rt.num) || !Number.isFinite(rt.den) || rt.den === 0) {
    return 0;
  }
  return rt.num / rt.den;
}

function clamp(value: number, min: number, max: number): number {
  if (value < min) return min;
  if (value > max) return max;
  return value;
}

function extractFileName(sourcePath: string): string {
  const parts = sourcePath.split(/[/\\]/);
  return parts[parts.length - 1] || sourcePath;
}

function pad2(n: number): string {
  return String(Math.max(0, Math.floor(n))).padStart(2, '0');
}

function formatTimecode(secs: number, fps: number, showFrames: boolean): string {
  const safeSecs = Math.max(0, Number.isFinite(secs) ? secs : 0);
  if (showFrames) {
    const roundedFps = Math.max(1, Math.round(fps));
    const totalFrames = Math.round(safeSecs * roundedFps);
    const frames = totalFrames % roundedFps;
    const totalSeconds = Math.floor(totalFrames / roundedFps);
    const minutes = Math.floor(totalSeconds / 60);
    const seconds = totalSeconds % 60;
    return `${pad2(minutes)}:${pad2(seconds)}:${pad2(frames)}`;
  }
  const totalSeconds = Math.floor(safeSecs + 1e-6);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${pad2(minutes)}:${pad2(seconds)}`;
}

const activeFpsNum = computed(() => {
  const tl = props.cutPlan?.timeline;
  if (tl && tl.fpsNum > 0 && tl.fpsDen > 0) {
    return tl.fpsNum;
  }
  return props.fpsNum > 0 ? props.fpsNum : 30;
});

const activeFpsDen = computed(() => {
  const tl = props.cutPlan?.timeline;
  if (tl && tl.fpsNum > 0 && tl.fpsDen > 0) {
    return tl.fpsDen;
  }
  return props.fpsDen > 0 ? props.fpsDen : 1;
});

const timelineFps = computed(() => activeFpsNum.value / activeFpsDen.value);

const cutPlanDurationSecs = computed(() => {
  if (!props.cutPlan) {
    return 0;
  }
  const declared = rationalToSecs(props.cutPlan.totalDuration);
  if (declared > 0) {
    return declared;
  }
  let maxEnd = 0;
  for (const entry of props.cutPlan.entries) {
    const end = rationalToSecs(entry.timelineOffset) + rationalToSecs(entry.duration);
    if (end > maxEnd) {
      maxEnd = end;
    }
  }
  return maxEnd;
});

const resolvedEntries = computed<ResolvedEntry[]>(() => {
  if (!props.cutPlan) {
    return [];
  }
  const fps = timelineFps.value;
  return props.cutPlan.entries.map((entry, index) => {
    const clip = props.clipsById[entry.clipId];
    const startSecs = Math.max(0, rationalToSecs(entry.timelineOffset));
    const durationSecs = Math.max(0, rationalToSecs(entry.duration));
    const endSecs = startSecs + durationSecs;
    const inSecs = Math.max(0, rationalToSecs(entry.inPoint));

    const rawJSecs = entry.jCutFrames && entry.jCutFrames > 0 ? entry.jCutFrames / fps : 0;
    const rawLSecs = entry.lCutFrames && entry.lCutFrames > 0 ? entry.lCutFrames / fps : 0;
    const jCutSecs = Math.min(rawJSecs, startSecs, inSecs);
    const lCutSecs = rawLSecs;

    const audioStartSecs = startSecs - jCutSecs;
    const audioEndSecs = endSecs + lCutSecs;
    const audioInSecs = inSecs - jCutSecs;

    const thumbs = clip?.thumbnails ?? [];
    const midThumb = thumbs.length > 0 ? (thumbs[Math.floor(thumbs.length / 2)] ?? '') : '';

    return {
      index,
      entry,
      clip,
      startSecs,
      endSecs,
      durationSecs,
      inSecs,
      audioStartSecs,
      audioEndSecs,
      audioInSecs,
      jCutSecs,
      lCutSecs,
      fileName: extractFileName(clip?.sourcePath ?? entry.sourcePath),
      isPortrait: clip?.metadata?.orientation === 'portrait',
      thumbnailPath: midThumb,
    };
  });
});

const resolvedMusicBlocks = computed<ResolvedMusicBlock[]>(() => {
  if (props.musicTracks.length === 0) {
    return [];
  }
  const blocks: ResolvedMusicBlock[] = [];
  const capSecs = cutPlanDurationSecs.value;
  const crossfade = Math.max(0, props.musicRules?.crossfadeSecs ?? 0);
  let cursor = 0;

  for (let i = 0; i < props.musicTracks.length; i += 1) {
    const track = props.musicTracks[i];
    if (!track) {
      continue;
    }
    const dur = Math.max(0, track.durationSecs);
    if (dur <= 0) {
      continue;
    }
    if (capSecs > 0 && cursor >= capSecs) {
      break;
    }
    const startSecs = cursor;
    const rawEnd = startSecs + dur;
    const endSecs = capSecs > 0 ? Math.min(rawEnd, capSecs) : rawEnd;

    blocks.push({
      index: i,
      track,
      startSecs,
      endSecs,
      sourceOffsetSecs: 0,
      fileName: extractFileName(track.sourcePath),
    });

    if (i < props.musicTracks.length - 1) {
      const effectiveCrossfade = Math.min(crossfade, dur * 0.5);
      cursor = Math.max(startSecs + 0.1, rawEnd - effectiveCrossfade);
    } else {
      cursor = rawEnd;
    }
  }

  return blocks;
});

const timelineDurationSecs = computed(() => {
  let total = cutPlanDurationSecs.value;
  if (total <= 0 && resolvedMusicBlocks.value.length > 0) {
    const last = resolvedMusicBlocks.value[resolvedMusicBlocks.value.length - 1];
    if (last) {
      total = last.endSecs;
    }
  }
  return Math.max(total, 0);
});

const timelineViewportWidth = computed(() => Math.max(1, viewportWidth.value - GUTTER_WIDTH));

const visibleDurationSecs = computed(() => timelineViewportWidth.value / pixelsPerSec.value);

const maxScrollSecs = computed(() => {
  const contentSecs = timelineDurationSecs.value;
  const visibleSecs = visibleDurationSecs.value;
  return Math.max(0, contentSecs - visibleSecs + 16 / pixelsPerSec.value);
});

const playheadLabel = computed(() =>
  formatTimecode(props.currentTimeSecs, timelineFps.value, true),
);

const totalDurationLabel = computed(() =>
  formatTimecode(timelineDurationSecs.value, timelineFps.value, false),
);

const zoomReadoutLabel = computed(() => `${Math.round(pixelsPerSec.value)} px/s`);

function resolveThemeColors(): void {
  const canvas = canvasRef.value;
  if (!canvas || typeof window === 'undefined') {
    theme = { ...FALLBACK_THEME };
    return;
  }
  const style = window.getComputedStyle(canvas);
  const readVar = (name: string, fallback: string): string => {
    const val = style.getPropertyValue(name).trim();
    return val.length > 0 ? val : fallback;
  };
  theme = {
    base100: readVar('--color-base-100', FALLBACK_THEME.base100),
    base200: readVar('--color-base-200', FALLBACK_THEME.base200),
    base300: readVar('--color-base-300', FALLBACK_THEME.base300),
    baseContent: readVar('--color-base-content', FALLBACK_THEME.baseContent),
    primary: readVar('--color-primary', FALLBACK_THEME.primary),
    secondary: readVar('--color-secondary', FALLBACK_THEME.secondary),
    accent: readVar('--color-accent', FALLBACK_THEME.accent),
    warning: readVar('--color-warning', FALLBACK_THEME.warning),
    info: readVar('--color-info', FALLBACK_THEME.info),
  };
}

function timeToX(secs: number): number {
  return GUTTER_WIDTH + (secs - scrollLeftSecs.value) * pixelsPerSec.value;
}

function xToTime(x: number): number {
  const raw = scrollLeftSecs.value + (x - GUTTER_WIDTH) / pixelsPerSec.value;
  return clamp(raw, 0, timelineDurationSecs.value);
}

function clampScroll(secs: number): number {
  return clamp(secs, 0, maxScrollSecs.value);
}

function requestPeaksOnce(targetId: string): void {
  if (!targetId || props.audioPeaksById[targetId] || requestedPeakIds.has(targetId)) {
    return;
  }
  requestedPeakIds.add(targetId);
  emit('request-peaks', targetId);
}

function getOrLoadThumbnail(thumbnailPath: string): HTMLImageElement | null {
  if (!thumbnailPath) {
    return null;
  }
  const url = toThumbnailUrl(thumbnailPath);
  if (!url || thumbnailFailed.has(url)) {
    return null;
  }
  const existing = thumbnailCache.get(url);
  if (existing) {
    return existing.complete && existing.naturalWidth > 0 ? existing : null;
  }

  const img = new Image();
  img.decoding = 'async';
  img.onload = () => {
    if (!isUnmounted) {
      scheduleDraw();
    }
  };
  img.onerror = () => {
    thumbnailFailed.add(url);
    thumbnailCache.delete(url);
  };
  thumbnailCache.set(url, img);
  img.src = url;
  return null;
}

function scheduleDraw(): void {
  if (rafId !== null || isUnmounted) {
    return;
  }
  rafId = window.requestAnimationFrame(() => {
    rafId = null;
    drawCanvas();
  });
}

function findFirstVisibleEntryIndex(entries: ResolvedEntry[], visibleStart: number): number {
  let lo = 0;
  let hi = entries.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    const item = entries[mid];
    if (item && item.endSecs < visibleStart) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  // Back up slightly to catch entries whose L-cut audio extends past their video end
  return Math.max(0, lo - 2);
}

function drawTruncatedText(
  ctx: CanvasRenderingContext2D,
  text: string,
  x: number,
  y: number,
  maxWidth: number,
): void {
  if (maxWidth <= 8 || !text) {
    return;
  }
  if (ctx.measureText(text).width <= maxWidth) {
    ctx.fillText(text, x, y);
    return;
  }
  const ellipsis = '…';
  const ellipsisWidth = ctx.measureText(ellipsis).width;
  if (ellipsisWidth >= maxWidth) {
    return;
  }
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >>> 1;
    if (ctx.measureText(text.slice(0, mid)).width + ellipsisWidth <= maxWidth) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  ctx.fillText(text.slice(0, lo) + ellipsis, x, y);
}

function drawBadge(
  ctx: CanvasRenderingContext2D,
  label: string,
  x: number,
  y: number,
  bgColor: string,
  textColor: string,
): number {
  ctx.save();
  ctx.font = '600 9px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  const textW = ctx.measureText(label).width;
  const padX = 4;
  const h = 14;
  const w = textW + padX * 2;
  ctx.fillStyle = bgColor;
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, 3);
  ctx.fill();
  ctx.fillStyle = textColor;
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';
  ctx.fillText(label, x + padX, y + h / 2 + 0.5);
  ctx.restore();
  return w;
}

function drawLockIcon(ctx: CanvasRenderingContext2D, x: number, y: number, color: string): void {
  ctx.save();
  ctx.strokeStyle = color;
  ctx.fillStyle = color;
  ctx.lineWidth = 1.4;
  // Shackle
  ctx.beginPath();
  ctx.arc(x + 5, y + 4.5, 3, Math.PI, 0);
  ctx.stroke();
  // Body
  ctx.beginPath();
  ctx.roundRect(x + 1.5, y + 5, 7, 5.5, 1.5);
  ctx.fill();
  ctx.restore();
}

function drawWaveformBars(
  ctx: CanvasRenderingContext2D,
  peaks: AudioPeaks,
  blockTimelineStart: number,
  blockSourceStart: number,
  drawX0: number,
  drawX1: number,
  trackTop: number,
  trackHeight: number,
  barColor: string,
  barAlpha: number,
): void {
  if (peaks.values.length === 0 || peaks.peaksPerSec <= 0 || drawX1 <= drawX0) {
    return;
  }
  const pps = pixelsPerSec.value;
  const barStep = 3;
  const barWidth = 2;
  const centerY = trackTop + trackHeight / 2;
  const maxHalfH = Math.max(2, trackHeight / 2 - 5);
  const alignedStart = Math.floor(drawX0 / barStep) * barStep;

  ctx.save();
  ctx.fillStyle = barColor;
  ctx.globalAlpha = barAlpha;

  for (let px = alignedStart; px < drawX1; px += barStep) {
    if (px + barWidth <= drawX0) {
      continue;
    }
    const tTimeline = scrollLeftSecs.value + (px - GUTTER_WIDTH) / pps;
    const srcStart = blockSourceStart + (tTimeline - blockTimelineStart);
    const srcEnd = srcStart + barStep / pps;
    if (srcEnd < 0) {
      continue;
    }
    const idx0 = Math.max(0, Math.floor(srcStart * peaks.peaksPerSec));
    const idx1 = Math.min(
      peaks.values.length - 1,
      Math.max(idx0, Math.floor(srcEnd * peaks.peaksPerSec)),
    );
    if (idx0 >= peaks.values.length) {
      break;
    }
    let peak = 0;
    for (let k = idx0; k <= idx1; k += 1) {
      const val = peaks.values[k] ?? 0;
      if (val > peak) {
        peak = val;
      }
    }
    const clampedPeak = clamp(peak, 0, 1);
    const halfH = Math.max(1, clampedPeak * maxHalfH);
    const barX = Math.max(drawX0, px);
    const barW = Math.min(barWidth, drawX1 - barX);
    if (barW > 0) {
      ctx.fillRect(barX, centerY - halfH, barW, halfH * 2);
    }
  }

  ctx.restore();
}

function drawRuler(
  ctx: CanvasRenderingContext2D,
  width: number,
  visibleStart: number,
  visibleEnd: number,
): void {
  const pps = pixelsPerSec.value;
  const fps = timelineFps.value;

  ctx.fillStyle = theme.base200;
  ctx.fillRect(GUTTER_WIDTH, 0, width - GUTTER_WIDTH, RULER_HEIGHT);

  let majorStep = RULER_STEPS[RULER_STEPS.length - 1] ?? 60;
  for (const candidate of RULER_STEPS) {
    if (candidate * pps >= 84) {
      majorStep = candidate;
      break;
    }
  }

  const subdivisions = majorStep === 15 ? 3 : majorStep === 2 ? 4 : majorStep >= 30 ? 6 : 5;
  const minorStep = majorStep / subdivisions;
  const showFrames = majorStep < 2 || pps >= 60;

  const firstMinor = Math.max(0, Math.floor(visibleStart / minorStep) * minorStep);
  const maxSteps = Math.ceil((visibleEnd - firstMinor) / minorStep) + 2;

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, 0, width - GUTTER_WIDTH, RULER_HEIGHT);
  ctx.clip();

  ctx.font = '500 10px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  ctx.textBaseline = 'top';
  ctx.textAlign = 'left';

  for (let i = 0; i <= maxSteps; i += 1) {
    const t = firstMinor + i * minorStep;
    const x = Math.round(timeToX(t)) + 0.5;
    if (x < GUTTER_WIDTH - 40) {
      continue;
    }
    if (x > width + 40) {
      break;
    }
    const nearestMajor = Math.round(t / majorStep) * majorStep;
    const isMajor = Math.abs(t - nearestMajor) < minorStep * 0.15;

    ctx.strokeStyle = theme.baseContent;
    ctx.globalAlpha = isMajor ? 0.5 : 0.2;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(x, isMajor ? RULER_HEIGHT - 11 : RULER_HEIGHT - 6);
    ctx.lineTo(x, RULER_HEIGHT);
    ctx.stroke();

    if (isMajor && x >= GUTTER_WIDTH - 4) {
      ctx.fillStyle = theme.baseContent;
      ctx.globalAlpha = 0.78;
      ctx.fillText(formatTimecode(nearestMajor, fps, showFrames), x + 4, 4);
    }
  }

  ctx.restore();
}

function drawVideoTrack(
  ctx: CanvasRenderingContext2D,
  width: number,
  visibleStart: number,
  visibleEnd: number,
): void {
  const entries = resolvedEntries.value;
  if (entries.length === 0) {
    return;
  }

  const startIdx = findFirstVisibleEntryIndex(entries, visibleStart);
  const blockY = VIDEO_TOP + 5;
  const blockH = VIDEO_HEIGHT - 10;

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, VIDEO_TOP, width - GUTTER_WIDTH, VIDEO_HEIGHT);
  ctx.clip();

  for (let i = startIdx; i < entries.length; i += 1) {
    const item = entries[i];
    if (!item) {
      continue;
    }
    if (item.startSecs > visibleEnd) {
      break;
    }
    if (item.endSecs < visibleStart) {
      continue;
    }

    const rawX0 = timeToX(item.startSecs);
    const rawX1 = timeToX(item.endSecs);
    const blockW = Math.max(2, rawX1 - rawX0 - 1);
    const isSelected = item.index === props.selectedEntryIndex;

    // Clip card background
    ctx.save();
    ctx.beginPath();
    ctx.roundRect(rawX0, blockY, blockW, blockH, 5);
    ctx.clip();

    ctx.fillStyle = theme.base200;
    ctx.fillRect(rawX0, blockY, blockW, blockH);

    // Subtle primary/base tint
    ctx.fillStyle = isSelected ? theme.accent : theme.primary;
    ctx.globalAlpha = isSelected ? 0.16 : 0.1;
    ctx.fillRect(rawX0, blockY, blockW, blockH);
    ctx.globalAlpha = 1;

    // Thumbnail cover
    if (blockW >= 18) {
      const thumbImg = getOrLoadThumbnail(item.thumbnailPath);
      if (thumbImg) {
        const imgAspect = thumbImg.naturalWidth / Math.max(1, thumbImg.naturalHeight);
        const targetH = blockH;
        const targetW = Math.min(blockW, Math.max(targetH * imgAspect, 48));
        // Tile thumbnail subtly across wide blocks, or cover-fit for narrow blocks
        const drawThumbW = targetH * imgAspect;
        const repeatCount = Math.min(4, Math.ceil(blockW / Math.max(24, drawThumbW)));
        ctx.globalAlpha = 0.85;
        if (repeatCount <= 1 || blockW <= drawThumbW * 1.15) {
          const scale = Math.max(blockW / thumbImg.naturalWidth, blockH / thumbImg.naturalHeight);
          const sw = blockW / scale;
          const sh = blockH / scale;
          const sx = (thumbImg.naturalWidth - sw) / 2;
          const sy = (thumbImg.naturalHeight - sh) / 2;
          ctx.drawImage(thumbImg, sx, sy, sw, sh, rawX0, blockY, blockW, blockH);
        } else {
          for (let tile = 0; tile < repeatCount; tile += 1) {
            const tileX = rawX0 + tile * targetW;
            if (tileX >= rawX0 + blockW) {
              break;
            }
            ctx.drawImage(thumbImg, tileX, blockY, drawThumbW, targetH);
          }
        }
        ctx.globalAlpha = 1;

        // Bottom gradient scrim for legible filename label
        const scrim = ctx.createLinearGradient(0, blockY + blockH - 26, 0, blockY + blockH);
        scrim.addColorStop(0, 'rgba(0, 0, 0, 0)');
        scrim.addColorStop(1, 'rgba(0, 0, 0, 0.78)');
        ctx.fillStyle = scrim;
        ctx.fillRect(rawX0, blockY + blockH - 26, blockW, 26);
      }
    }

    // Badges (top row) when block is wide enough
    if (blockW >= 34) {
      let badgeX = Math.max(rawX0 + 4, GUTTER_WIDTH + 4);
      const maxBadgeRight = rawX0 + blockW - 4;
      const badgeY = blockY + 4;

      if (item.isPortrait && badgeX + 28 <= maxBadgeRight) {
        badgeX += drawBadge(ctx, '9:16', badgeX, badgeY, theme.secondary, theme.base100) + 3;
      }

      const hasJ = (item.entry.jCutFrames ?? 0) > 0;
      const hasL = (item.entry.lCutFrames ?? 0) > 0;
      if ((hasJ || hasL) && badgeX + 20 <= maxBadgeRight) {
        const jlLabel = hasJ && hasL ? 'J/L' : hasJ ? 'J' : 'L';
        badgeX += drawBadge(ctx, jlLabel, badgeX, badgeY, theme.info, theme.base100) + 3;
      }

      if (item.entry.locked && rawX0 + blockW - 16 >= badgeX) {
        ctx.fillStyle = theme.base100;
        ctx.globalAlpha = 0.75;
        ctx.beginPath();
        ctx.roundRect(rawX0 + blockW - 16, badgeY, 13, 14, 3);
        ctx.fill();
        ctx.globalAlpha = 1;
        drawLockIcon(ctx, rawX0 + blockW - 14.5, badgeY + 1.5, theme.warning);
      }
    }

    // Filename label (bottom row)
    if (blockW >= 28) {
      const labelX = Math.max(rawX0 + 5, GUTTER_WIDTH + 5);
      const availableW = rawX0 + blockW - labelX - 5;
      if (availableW > 14) {
        ctx.font = '500 10.5px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
        ctx.fillStyle = theme.baseContent;
        ctx.textBaseline = 'bottom';
        ctx.textAlign = 'left';
        drawTruncatedText(ctx, item.fileName, labelX, blockY + blockH - 4, availableW);
      }
    }

    ctx.restore();

    // Outer border (accent when selected, subtle base300 otherwise)
    ctx.save();
    ctx.beginPath();
    ctx.roundRect(rawX0 + 0.5, blockY + 0.5, Math.max(1, blockW - 1), blockH - 1, 5);
    ctx.strokeStyle = isSelected ? theme.accent : theme.base300;
    ctx.lineWidth = isSelected ? 2 : 1;
    ctx.stroke();
    ctx.restore();
  }

  ctx.restore();
}

function drawClipAudioTrack(
  ctx: CanvasRenderingContext2D,
  width: number,
  visibleStart: number,
  visibleEnd: number,
): void {
  const entries = resolvedEntries.value;
  if (entries.length === 0) {
    return;
  }

  const startIdx = findFirstVisibleEntryIndex(entries, visibleStart);
  const blockY = AUDIO_TOP + 5;
  const blockH = AUDIO_HEIGHT - 10;

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, AUDIO_TOP, width - GUTTER_WIDTH, AUDIO_HEIGHT);
  ctx.clip();

  for (let i = startIdx; i < entries.length; i += 1) {
    const item = entries[i];
    if (!item) {
      continue;
    }
    if (item.audioStartSecs > visibleEnd) {
      break;
    }
    if (item.audioEndSecs < visibleStart) {
      continue;
    }

    requestPeaksOnce(item.entry.clipId);

    const videoX0 = timeToX(item.startSecs);
    const videoX1 = timeToX(item.endSecs);
    const audioX0 = timeToX(item.audioStartSecs);
    const audioX1 = timeToX(item.audioEndSecs);
    const audioW = Math.max(2, audioX1 - audioX0 - 1);
    const isSelected = item.index === props.selectedEntryIndex;

    // Main audio block container
    ctx.save();
    ctx.beginPath();
    ctx.roundRect(audioX0, blockY, audioW, blockH, 4);
    ctx.clip();

    ctx.fillStyle = theme.base200;
    ctx.fillRect(audioX0, blockY, audioW, blockH);

    // Subtle primary tint for main audio body
    ctx.fillStyle = theme.primary;
    ctx.globalAlpha = 0.1;
    ctx.fillRect(audioX0, blockY, audioW, blockH);
    ctx.globalAlpha = 1;

    // J-cut extension highlight (before video start)
    if (item.jCutSecs > 0 && videoX0 > audioX0) {
      ctx.fillStyle = theme.info;
      ctx.globalAlpha = 0.2;
      ctx.fillRect(audioX0, blockY, videoX0 - audioX0, blockH);
      ctx.globalAlpha = 0.7;
      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 1;
      ctx.setLineDash([3, 2]);
      ctx.beginPath();
      ctx.moveTo(videoX0 + 0.5, blockY);
      ctx.lineTo(videoX0 + 0.5, blockY + blockH);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;
    }

    // L-cut extension highlight (after video end)
    if (item.lCutSecs > 0 && audioX1 > videoX1) {
      ctx.fillStyle = theme.info;
      ctx.globalAlpha = 0.2;
      ctx.fillRect(videoX1, blockY, audioX1 - videoX1, blockH);
      ctx.globalAlpha = 0.7;
      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 1;
      ctx.setLineDash([3, 2]);
      ctx.beginPath();
      ctx.moveTo(videoX1 + 0.5, blockY);
      ctx.lineTo(videoX1 + 0.5, blockY + blockH);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;
    }

    // Speech-activity overlays in accent tint
    const windows = item.clip?.analysis?.windows;
    if (windows && windows.length > 0) {
      const audioSourceEnd = item.audioInSecs + (item.audioEndSecs - item.audioStartSecs);
      for (const win of windows) {
        if (!win.speechActivity) {
          continue;
        }
        const overlapStart = Math.max(win.startSecs, item.audioInSecs);
        const overlapEnd = Math.min(win.endSecs, audioSourceEnd);
        if (overlapEnd <= overlapStart) {
          continue;
        }
        const tlStart = item.audioStartSecs + (overlapStart - item.audioInSecs);
        const tlEnd = item.audioStartSecs + (overlapEnd - item.audioInSecs);
        const sx0 = timeToX(tlStart);
        const sx1 = timeToX(tlEnd);
        const sw = Math.max(1.5, sx1 - sx0);
        ctx.fillStyle = theme.accent;
        ctx.globalAlpha = 0.24;
        ctx.fillRect(sx0, blockY, sw, blockH);
        ctx.globalAlpha = 0.85;
        ctx.fillRect(sx0, blockY, sw, 2.5);
        ctx.globalAlpha = 1;
      }
    }

    // Audio peaks waveform
    const peaks = props.audioPeaksById[item.entry.clipId];
    if (peaks) {
      const drawX0 = Math.max(GUTTER_WIDTH, audioX0);
      const drawX1 = Math.min(width, audioX0 + audioW);
      drawWaveformBars(
        ctx,
        peaks,
        item.audioStartSecs,
        item.audioInSecs,
        drawX0,
        drawX1,
        blockY,
        blockH,
        theme.primary,
        0.85,
      );
    } else {
      // Subtle center baseline while peaks load
      ctx.strokeStyle = theme.primary;
      ctx.globalAlpha = 0.3;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(audioX0, blockY + blockH / 2);
      ctx.lineTo(audioX0 + audioW, blockY + blockH / 2);
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    ctx.restore();

    // Audio block border
    ctx.save();
    ctx.beginPath();
    ctx.roundRect(audioX0 + 0.5, blockY + 0.5, Math.max(1, audioW - 1), blockH - 1, 4);
    ctx.strokeStyle = isSelected ? theme.accent : theme.base300;
    ctx.lineWidth = isSelected ? 1.5 : 1;
    ctx.stroke();
    ctx.restore();
  }

  ctx.restore();
}

function drawMusicTrack(
  ctx: CanvasRenderingContext2D,
  width: number,
  visibleStart: number,
  visibleEnd: number,
): void {
  const blocks = resolvedMusicBlocks.value;
  const blockY = MUSIC_TOP + 5;
  const blockH = MUSIC_HEIGHT - 10;

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, MUSIC_TOP, width - GUTTER_WIDTH, MUSIC_HEIGHT);
  ctx.clip();

  if (blocks.length === 0) {
    ctx.font = '400 11px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
    ctx.fillStyle = theme.baseContent;
    ctx.globalAlpha = 0.35;
    ctx.textBaseline = 'middle';
    ctx.textAlign = 'left';
    ctx.fillText('Keine Musikspur hinzugefügt', GUTTER_WIDTH + 12, MUSIC_TOP + MUSIC_HEIGHT / 2);
    ctx.restore();
    return;
  }

  for (const block of blocks) {
    if (block.startSecs > visibleEnd) {
      break;
    }
    if (block.endSecs < visibleStart) {
      continue;
    }

    requestPeaksOnce(block.track.id);

    const x0 = timeToX(block.startSecs);
    const x1 = timeToX(block.endSecs);
    const w = Math.max(2, x1 - x0 - 1);

    ctx.save();
    ctx.beginPath();
    ctx.roundRect(x0, blockY, w, blockH, 4);
    ctx.clip();

    ctx.fillStyle = theme.base200;
    ctx.fillRect(x0, blockY, w, blockH);

    ctx.fillStyle = theme.secondary;
    ctx.globalAlpha = 0.14;
    ctx.fillRect(x0, blockY, w, blockH);
    ctx.globalAlpha = 1;

    const peaks = props.audioPeaksById[block.track.id];
    if (peaks) {
      const drawX0 = Math.max(GUTTER_WIDTH, x0);
      const drawX1 = Math.min(width, x0 + w);
      drawWaveformBars(
        ctx,
        peaks,
        block.startSecs,
        block.sourceOffsetSecs,
        drawX0,
        drawX1,
        blockY,
        blockH,
        theme.secondary,
        0.75,
      );
    } else {
      ctx.strokeStyle = theme.secondary;
      ctx.globalAlpha = 0.3;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(x0, blockY + blockH / 2);
      ctx.lineTo(x0 + w, blockY + blockH / 2);
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    // Track title label
    const labelX = Math.max(x0 + 5, GUTTER_WIDTH + 5);
    const availableW = x0 + w - labelX - 5;
    if (availableW > 24) {
      ctx.font = '500 10px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
      ctx.fillStyle = theme.baseContent;
      ctx.globalAlpha = 0.85;
      ctx.textBaseline = 'top';
      ctx.textAlign = 'left';
      drawTruncatedText(ctx, block.fileName, labelX, blockY + 3, availableW);
      ctx.globalAlpha = 1;
    }

    ctx.restore();

    ctx.save();
    ctx.beginPath();
    ctx.roundRect(x0 + 0.5, blockY + 0.5, Math.max(1, w - 1), blockH - 1, 4);
    ctx.strokeStyle = theme.secondary;
    ctx.globalAlpha = 0.45;
    ctx.lineWidth = 1;
    ctx.stroke();
    ctx.restore();
  }

  // Ducking / fade volume curve overlay
  const lastBlock = blocks[blocks.length - 1];
  const musicSpanEnd = lastBlock ? lastBlock.endSecs : 0;
  let curvePoints: DuckingPoint[] = [];

  if (props.duckingCurve && props.duckingCurve.length > 0) {
    curvePoints = props.duckingCurve;
  } else if (musicSpanEnd > 0) {
    const fadeIn = Math.min(Math.max(0, props.musicRules?.fadeInSecs ?? 0), musicSpanEnd * 0.5);
    const fadeOut = Math.min(Math.max(0, props.musicRules?.fadeOutSecs ?? 0), musicSpanEnd * 0.5);
    if (fadeIn > 0) {
      curvePoints.push({ timeSecs: 0, gainLinear: 0 });
      curvePoints.push({ timeSecs: fadeIn, gainLinear: 1 });
    } else {
      curvePoints.push({ timeSecs: 0, gainLinear: 1 });
    }
    if (fadeOut > 0) {
      curvePoints.push({ timeSecs: Math.max(fadeIn, musicSpanEnd - fadeOut), gainLinear: 1 });
      curvePoints.push({ timeSecs: musicSpanEnd, gainLinear: 0 });
    } else {
      curvePoints.push({ timeSecs: musicSpanEnd, gainLinear: 1 });
    }
  }

  if (curvePoints.length >= 2) {
    const curveTop = blockY + 5;
    const curveBottom = blockY + blockH - 4;
    const curveSpanY = Math.max(4, curveBottom - curveTop);
    const gainToY = (gain: number): number =>
      curveBottom - clamp(gain, 0, 1.15) * (curveSpanY / 1.15);

    ctx.save();
    ctx.strokeStyle = theme.info;
    ctx.lineWidth = 1.75;
    ctx.lineJoin = 'round';
    ctx.beginPath();

    let started = false;
    for (let i = 0; i < curvePoints.length; i += 1) {
      const pt = curvePoints[i];
      if (!pt) {
        continue;
      }
      const nextPt = curvePoints[i + 1];
      const prevPt = curvePoints[i - 1];
      if (nextPt && nextPt.timeSecs < visibleStart) {
        continue;
      }
      if (prevPt && prevPt.timeSecs > visibleEnd) {
        break;
      }
      const px = timeToX(pt.timeSecs);
      const py = gainToY(pt.gainLinear);
      if (!started) {
        ctx.moveTo(px, py);
        started = true;
      } else {
        ctx.lineTo(px, py);
      }
    }

    if (started) {
      ctx.stroke();
    }
    ctx.restore();
  }

  ctx.restore();
}

function drawTrackHeaders(ctx: CanvasRenderingContext2D): void {
  const headers: Array<{ label: string; top: number; height: number; accentColor?: string }> = [
    { label: 'Zeit', top: 0, height: RULER_HEIGHT },
    { label: 'Video', top: VIDEO_TOP, height: VIDEO_HEIGHT, accentColor: theme.primary },
    { label: 'Clip-Ton', top: AUDIO_TOP, height: AUDIO_HEIGHT, accentColor: theme.accent },
    { label: 'Musik', top: MUSIC_TOP, height: MUSIC_HEIGHT, accentColor: theme.secondary },
  ];

  ctx.save();
  ctx.fillStyle = theme.base200;
  ctx.fillRect(0, 0, GUTTER_WIDTH, CANVAS_HEIGHT);

  ctx.font = '600 11px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';

  for (const h of headers) {
    if (h.accentColor) {
      ctx.fillStyle = h.accentColor;
      ctx.fillRect(0, h.top + 6, 3, h.height - 12);
    }
    ctx.fillStyle = theme.baseContent;
    ctx.globalAlpha = h.accentColor ? 0.9 : 0.65;
    ctx.fillText(h.label, 12, h.top + h.height / 2);
    ctx.globalAlpha = 1;

    ctx.strokeStyle = theme.base300;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, h.top + h.height + 0.5);
    ctx.lineTo(GUTTER_WIDTH, h.top + h.height + 0.5);
    ctx.stroke();
  }

  // Right divider of gutter
  ctx.strokeStyle = theme.base300;
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(GUTTER_WIDTH - 0.5, 0);
  ctx.lineTo(GUTTER_WIDTH - 0.5, CANVAS_HEIGHT);
  ctx.stroke();
  ctx.restore();
}

function formatSignedFrames(deltaFrames: number): string {
  if (deltaFrames > 0) {
    return `+${deltaFrames}f`;
  }
  return `${deltaFrames}f`;
}

function drawClampedTooltipBadge(
  ctx: CanvasRenderingContext2D,
  label: string,
  anchorX: number,
  y: number,
  width: number,
  bgColor: string,
  textColor: string,
): void {
  ctx.save();
  ctx.font = '600 9px ui-monospace, SFMono-Regular, Menlo, Consolas, monospace';
  const approxW = ctx.measureText(label).width + 8;
  ctx.restore();
  const clampedX = clamp(
    anchorX - approxW / 2,
    GUTTER_WIDTH + 4,
    Math.max(GUTTER_WIDTH + 4, width - approxW - 4),
  );
  drawBadge(ctx, label, clampedX, y, bgColor, textColor);
}

function drawEditOverlay(ctx: CanvasRenderingContext2D, width: number): void {
  const entries = resolvedEntries.value;
  const videoBlockY = VIDEO_TOP + 5;
  const videoBlockH = VIDEO_HEIGHT - 10;
  const audioBlockY = AUDIO_TOP + 5;
  const audioBlockH = AUDIO_HEIGHT - 10;

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, RULER_HEIGHT, width - GUTTER_WIDTH, CANVAS_HEIGHT - RULER_HEIGHT);
  ctx.clip();

  // Subtle hover handle affordance when idle
  if (!dragState) {
    if (hoverTarget.kind === 'video-trim-in' || hoverTarget.kind === 'video-trim-out') {
      const item = entries[hoverTarget.entryIndex];
      if (item) {
        const edgeX =
          hoverTarget.kind === 'video-trim-in'
            ? timeToX(item.startSecs) + 1.5
            : timeToX(item.endSecs) - 3.5;
        ctx.fillStyle = theme.accent;
        ctx.globalAlpha = 0.85;
        ctx.beginPath();
        ctx.roundRect(edgeX, videoBlockY + 6, 2.5, videoBlockH - 12, 1.5);
        ctx.fill();
        ctx.globalAlpha = 1;
      }
    } else if (hoverTarget.kind === 'audio-j-edge' || hoverTarget.kind === 'audio-l-edge') {
      const item = entries[hoverTarget.entryIndex];
      if (item) {
        const edgeX =
          hoverTarget.kind === 'audio-j-edge'
            ? timeToX(item.audioStartSecs) + 1.5
            : timeToX(item.audioEndSecs) - 3.5;
        ctx.fillStyle = theme.info;
        ctx.globalAlpha = 0.9;
        ctx.beginPath();
        ctx.roundRect(edgeX, audioBlockY + 6, 2.5, audioBlockH - 12, 1.5);
        ctx.fill();
        ctx.globalAlpha = 1;
      }
    }
    ctx.restore();
    return;
  }

  if (dragState.kind === 'trim-in' || dragState.kind === 'trim-out') {
    const gx0 = timeToX(dragState.ghostStartSecs);
    const gx1 = timeToX(dragState.ghostEndSecs);
    const gw = Math.max(2, gx1 - gx0 - 1);

    // Ghost outline of trimmed video block
    ctx.fillStyle = theme.primary;
    ctx.globalAlpha = 0.22;
    ctx.beginPath();
    ctx.roundRect(gx0, videoBlockY, gw, videoBlockH, 5);
    ctx.fill();
    ctx.globalAlpha = 1;

    ctx.strokeStyle = theme.accent;
    ctx.lineWidth = 2;
    ctx.setLineDash([4, 3]);
    ctx.beginPath();
    ctx.roundRect(gx0 + 0.5, videoBlockY + 0.5, Math.max(1, gw - 1), videoBlockH - 1, 5);
    ctx.stroke();
    ctx.setLineDash([]);

    // Active edge handle bar
    const handleX = dragState.kind === 'trim-in' ? gx0 : gx0 + gw - 3;
    ctx.fillStyle = theme.accent;
    ctx.fillRect(handleX, videoBlockY + 2, 3, videoBlockH - 4);

    // Vertical dashed snap guide line
    if (dragState.snapResult?.snapped && dragState.snapResult.snapPointSecs !== null) {
      const snapX = Math.round(timeToX(dragState.snapResult.snapPointSecs)) + 0.5;
      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 1.5;
      ctx.setLineDash([4, 3]);
      ctx.beginPath();
      ctx.moveTo(snapX, RULER_HEIGHT);
      ctx.lineTo(snapX, CANVAS_HEIGHT);
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // Frame-delta tooltip
    const prefix = dragState.kind === 'trim-in' ? 'In' : 'Out';
    const label = `${prefix} ${formatSignedFrames(dragState.deltaFrames)}`;
    const anchorX = dragState.kind === 'trim-in' ? gx0 : gx1;
    drawClampedTooltipBadge(
      ctx,
      label,
      anchorX,
      videoBlockY + 4,
      width,
      theme.accent,
      theme.base100,
    );
  } else if (dragState.kind === 'slip') {
    const item = entries[dragState.entryIndex];
    if (item) {
      const x0 = timeToX(item.startSecs);
      const x1 = timeToX(item.endSecs);
      const w = Math.max(2, x1 - x0 - 1);

      ctx.fillStyle = theme.info;
      ctx.globalAlpha = 0.2;
      ctx.beginPath();
      ctx.roundRect(x0, videoBlockY, w, videoBlockH, 5);
      ctx.fill();
      ctx.globalAlpha = 1;

      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.roundRect(x0 + 0.5, videoBlockY + 0.5, Math.max(1, w - 1), videoBlockH - 1, 5);
      ctx.stroke();

      const label = `Slip ${formatSignedFrames(dragState.deltaFrames)}`;
      drawClampedTooltipBadge(
        ctx,
        label,
        (x0 + x1) * 0.5,
        videoBlockY + videoBlockH / 2 - 7,
        width,
        theme.info,
        theme.base100,
      );
    }
  } else if (dragState.kind === 'reorder' && dragState.isDragging) {
    const origItem = entries[dragState.fromIndex];
    if (origItem) {
      // Dim original slot
      const ox0 = timeToX(origItem.startSecs);
      const ox1 = timeToX(origItem.endSecs);
      const ow = Math.max(2, ox1 - ox0 - 1);
      ctx.fillStyle = theme.base100;
      ctx.globalAlpha = 0.55;
      ctx.beginPath();
      ctx.roundRect(ox0, videoBlockY, ow, videoBlockH, 5);
      ctx.fill();
      ctx.globalAlpha = 1;

      // Translucent ghost block following pointer
      const ghostX = dragState.currentX - dragState.pointerOffsetPx;
      const ghostW = dragState.blockWidthPx;
      ctx.fillStyle = theme.accent;
      ctx.globalAlpha = 0.22;
      ctx.beginPath();
      ctx.roundRect(ghostX, videoBlockY, ghostW, videoBlockH, 5);
      ctx.fill();
      ctx.globalAlpha = 0.9;
      ctx.strokeStyle = theme.accent;
      ctx.lineWidth = 1.75;
      ctx.setLineDash([4, 3]);
      ctx.beginPath();
      ctx.roundRect(ghostX + 0.5, videoBlockY + 0.5, Math.max(1, ghostW - 1), videoBlockH - 1, 5);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.globalAlpha = 1;

      if (ghostW >= 32) {
        ctx.font = '500 10.5px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
        ctx.fillStyle = theme.baseContent;
        ctx.textBaseline = 'middle';
        ctx.textAlign = 'left';
        drawTruncatedText(
          ctx,
          origItem.fileName,
          ghostX + 6,
          videoBlockY + videoBlockH / 2,
          ghostW - 12,
        );
      }

      // Crisp vertical accent insertion bar at target boundary
      if (dragState.toIndex !== dragState.fromIndex && entries.length > 0) {
        let boundarySecs = 0;
        if (dragState.insertSlot < entries.length) {
          boundarySecs = entries[dragState.insertSlot]?.startSecs ?? 0;
        } else {
          boundarySecs = entries[entries.length - 1]?.endSecs ?? 0;
        }
        const barX = Math.round(timeToX(boundarySecs)) + 0.5;
        ctx.strokeStyle = theme.accent;
        ctx.lineWidth = 2.5;
        ctx.beginPath();
        ctx.moveTo(barX, VIDEO_TOP + 2);
        ctx.lineTo(barX, AUDIO_TOP - 2);
        ctx.stroke();

        // Top & bottom indicator caps
        ctx.fillStyle = theme.accent;
        ctx.beginPath();
        ctx.moveTo(barX - 4, VIDEO_TOP + 2);
        ctx.lineTo(barX + 4, VIDEO_TOP + 2);
        ctx.lineTo(barX, VIDEO_TOP + 7);
        ctx.closePath();
        ctx.fill();

        ctx.beginPath();
        ctx.moveTo(barX - 4, AUDIO_TOP - 2);
        ctx.lineTo(barX + 4, AUDIO_TOP - 2);
        ctx.lineTo(barX, AUDIO_TOP - 7);
        ctx.closePath();
        ctx.fill();
      }
    }
  } else if (dragState.kind === 'jl-j' || dragState.kind === 'jl-l') {
    const item = entries[dragState.entryIndex];
    if (item) {
      const fps = timelineFps.value;
      const liveAudioStart = item.startSecs - dragState.currentJFrames / fps;
      const liveAudioEnd = item.endSecs + dragState.currentLFrames / fps;
      const ax0 = timeToX(liveAudioStart);
      const ax1 = timeToX(liveAudioEnd);
      const aw = Math.max(2, ax1 - ax0 - 1);
      const vx0 = timeToX(item.startSecs);
      const vx1 = timeToX(item.endSecs);

      // Live audio block highlight
      ctx.fillStyle = theme.info;
      ctx.globalAlpha = 0.25;
      ctx.beginPath();
      ctx.roundRect(ax0, audioBlockY, aw, audioBlockH, 4);
      ctx.fill();
      ctx.globalAlpha = 1;

      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 1.75;
      ctx.beginPath();
      ctx.roundRect(ax0 + 0.5, audioBlockY + 0.5, Math.max(1, aw - 1), audioBlockH - 1, 4);
      ctx.stroke();

      // Dashed video cut-boundary line inside audio block
      const cutX = dragState.kind === 'jl-j' ? vx0 : vx1;
      ctx.strokeStyle = theme.info;
      ctx.lineWidth = 1;
      ctx.setLineDash([3, 2]);
      ctx.beginPath();
      ctx.moveTo(Math.round(cutX) + 0.5, audioBlockY);
      ctx.lineTo(Math.round(cutX) + 0.5, audioBlockY + audioBlockH);
      ctx.stroke();
      ctx.setLineDash([]);

      const label =
        dragState.kind === 'jl-j'
          ? `J:${dragState.currentJFrames}f`
          : `L:${dragState.currentLFrames}f`;
      const anchorX = dragState.kind === 'jl-j' ? ax0 : ax1;
      drawClampedTooltipBadge(
        ctx,
        label,
        anchorX,
        audioBlockY + 4,
        width,
        theme.info,
        theme.base100,
      );
    }
  }

  ctx.restore();
}

function drawPlayhead(ctx: CanvasRenderingContext2D, width: number): void {
  const x = timeToX(props.currentTimeSecs);
  if (x < GUTTER_WIDTH - 8 || x > width + 8) {
    return;
  }

  ctx.save();
  ctx.beginPath();
  ctx.rect(GUTTER_WIDTH, 0, width - GUTTER_WIDTH, CANVAS_HEIGHT);
  ctx.clip();

  const crispX = Math.round(x) + 0.5;

  // Vertical accent line
  ctx.strokeStyle = theme.accent;
  ctx.lineWidth = 1.75;
  ctx.beginPath();
  ctx.moveTo(crispX, 10);
  ctx.lineTo(crispX, CANVAS_HEIGHT);
  ctx.stroke();

  // Top draggable cap handle
  ctx.fillStyle = theme.accent;
  ctx.beginPath();
  ctx.moveTo(crispX - 6, 1);
  ctx.lineTo(crispX + 6, 1);
  ctx.lineTo(crispX + 6, 9);
  ctx.lineTo(crispX, 15);
  ctx.lineTo(crispX - 6, 9);
  ctx.closePath();
  ctx.fill();

  ctx.restore();
}

function drawCanvas(): void {
  const canvas = canvasRef.value;
  if (!canvas) {
    return;
  }
  const ctx = canvas.getContext('2d');
  if (!ctx) {
    return;
  }

  const width = viewportWidth.value;
  const dpr = Math.max(1, window.devicePixelRatio || 1);
  const targetPixelW = Math.round(width * dpr);
  const targetPixelH = Math.round(CANVAS_HEIGHT * dpr);

  if (canvas.width !== targetPixelW || canvas.height !== targetPixelH) {
    canvas.width = targetPixelW;
    canvas.height = targetPixelH;
  }

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

  // Background fill
  ctx.fillStyle = theme.base100;
  ctx.fillRect(0, 0, width, CANVAS_HEIGHT);

  // Track horizontal dividers
  ctx.strokeStyle = theme.base300;
  ctx.lineWidth = 1;
  for (const y of [VIDEO_TOP, AUDIO_TOP, MUSIC_TOP]) {
    ctx.beginPath();
    ctx.moveTo(GUTTER_WIDTH, y + 0.5);
    ctx.lineTo(width, y + 0.5);
    ctx.stroke();
  }

  const visibleStart = scrollLeftSecs.value;
  const visibleEnd = scrollLeftSecs.value + timelineViewportWidth.value / pixelsPerSec.value;

  drawRuler(ctx, width, visibleStart, visibleEnd);

  if (resolvedEntries.value.length === 0 && resolvedMusicBlocks.value.length === 0) {
    ctx.save();
    ctx.font = '500 12px system-ui, -apple-system, Segoe UI, Roboto, sans-serif';
    ctx.fillStyle = theme.baseContent;
    ctx.globalAlpha = 0.45;
    ctx.textBaseline = 'middle';
    ctx.textAlign = 'center';
    ctx.fillText(
      'Noch kein Schnittplan vorhanden.',
      GUTTER_WIDTH + (width - GUTTER_WIDTH) / 2,
      VIDEO_TOP + VIDEO_HEIGHT / 2,
    );
    ctx.restore();
  } else {
    drawVideoTrack(ctx, width, visibleStart, visibleEnd);
    drawClipAudioTrack(ctx, width, visibleStart, visibleEnd);
  }

  drawMusicTrack(ctx, width, visibleStart, visibleEnd);
  drawEditOverlay(ctx, width);
  drawTrackHeaders(ctx);
  drawPlayhead(ctx, width);
}

function zoomAroundCanvasX(newPps: number, anchorX: number): void {
  const clampedPps = clamp(newPps, MIN_PPS, MAX_PPS);
  const effectiveAnchorX = Math.max(GUTTER_WIDTH, anchorX);
  const timeAtAnchor =
    scrollLeftSecs.value + (effectiveAnchorX - GUTTER_WIDTH) / pixelsPerSec.value;
  pixelsPerSec.value = clampedPps;
  scrollLeftSecs.value = clampScroll(timeAtAnchor - (effectiveAnchorX - GUTTER_WIDTH) / clampedPps);
  scheduleDraw();
}

function zoomIn(): void {
  const center = GUTTER_WIDTH + timelineViewportWidth.value / 2;
  zoomAroundCanvasX(pixelsPerSec.value * ZOOM_STEP_FACTOR, center);
}

function zoomOut(): void {
  const center = GUTTER_WIDTH + timelineViewportWidth.value / 2;
  zoomAroundCanvasX(pixelsPerSec.value / ZOOM_STEP_FACTOR, center);
}

function zoomToFit(): void {
  const duration = timelineDurationSecs.value;
  if (duration <= 0) {
    pixelsPerSec.value = DEFAULT_PPS;
    scrollLeftSecs.value = 0;
    scheduleDraw();
    return;
  }
  const availablePx = Math.max(40, timelineViewportWidth.value - 16);
  pixelsPerSec.value = clamp(availablePx / duration, MIN_PPS, MAX_PPS);
  scrollLeftSecs.value = 0;
  scheduleDraw();
}

function scrollToTime(timeSecs: number): void {
  const safeTime = clamp(timeSecs, 0, timelineDurationSecs.value);
  const targetOffset = visibleDurationSecs.value * 0.25;
  scrollLeftSecs.value = clampScroll(safeTime - targetOffset);
  scheduleDraw();
}

function getEntrySourceBoundsFrames(item: ResolvedEntry): {
  inFrames: number;
  outFrames: number;
  durationFrames: number;
  minBoundFrames: number;
  maxBoundFrames: number;
} {
  const fpsN = activeFpsNum.value;
  const fpsD = activeFpsDen.value;
  const inFrames = Math.max(0, rationalToFrames(item.entry.inPoint, fpsN, fpsD));
  const durationFrames = Math.max(1, rationalToFrames(item.entry.duration, fpsN, fpsD));
  const outFrames = inFrames + durationFrames;

  const clipDurationSecs = item.clip?.metadata?.durationSecs;
  const minBoundFrames = 0;
  const rawMax =
    clipDurationSecs !== undefined && Number.isFinite(clipDurationSecs) && clipDurationSecs > 0
      ? secondsToFrames(clipDurationSecs, fpsN, fpsD)
      : outFrames;
  const maxBoundFrames = Math.max(rawMax, outFrames);

  return {
    inFrames,
    outFrames,
    durationFrames,
    minBoundFrames,
    maxBoundFrames,
  };
}

function hitTestCanvas(x: number, y: number): HitTarget {
  if (x < GUTTER_WIDTH) {
    return { kind: 'gutter' };
  }

  if (y >= 0 && y < RULER_HEIGHT) {
    const playheadX = timeToX(props.currentTimeSecs);
    if (Math.abs(x - playheadX) <= PLAYHEAD_HIT_PX) {
      return { kind: 'playhead' };
    }
    return { kind: 'ruler' };
  }

  const entries = resolvedEntries.value;
  if (entries.length === 0) {
    return { kind: 'empty' };
  }

  const visibleStart = scrollLeftSecs.value;
  const visibleEnd = scrollLeftSecs.value + timelineViewportWidth.value / pixelsPerSec.value;
  const startIdx = findFirstVisibleEntryIndex(entries, visibleStart);

  if (y >= VIDEO_TOP && y < AUDIO_TOP) {
    for (let i = startIdx; i < entries.length; i += 1) {
      const item = entries[i];
      if (!item) {
        continue;
      }
      if (item.startSecs > visibleEnd) {
        break;
      }
      const x0 = timeToX(item.startSecs);
      const x1 = timeToX(item.endSecs);
      if (x < x0 || x > x1) {
        continue;
      }
      const blockW = Math.max(2, x1 - x0 - 1);
      const edgeZone = Math.min(EDGE_HIT_PX, blockW * 0.35);
      if (x <= x0 + edgeZone) {
        return { kind: 'video-trim-in', entryIndex: item.index };
      }
      if (x >= x1 - 1 - edgeZone) {
        return { kind: 'video-trim-out', entryIndex: item.index };
      }
      return { kind: 'video-body', entryIndex: item.index };
    }
    return { kind: 'empty' };
  }

  if (y >= AUDIO_TOP && y < MUSIC_TOP) {
    // Collect visible audio candidates; prefer selected entry, then top-most (last drawn)
    const candidates: ResolvedEntry[] = [];
    for (let i = startIdx; i < entries.length; i += 1) {
      const item = entries[i];
      if (!item) {
        continue;
      }
      if (item.audioStartSecs > visibleEnd) {
        break;
      }
      if (item.audioEndSecs < visibleStart) {
        continue;
      }
      const ax0 = timeToX(item.audioStartSecs);
      const ax1 = timeToX(item.audioEndSecs);
      if (x >= ax0 - 2 && x <= ax1 + 2) {
        candidates.push(item);
      }
    }

    if (candidates.length > 0) {
      // Check selected entry first, then iterate backwards (top-most drawn)
      const ordered = [...candidates].sort((a, b) => {
        if (a.index === props.selectedEntryIndex) return -1;
        if (b.index === props.selectedEntryIndex) return 1;
        return b.index - a.index;
      });
      for (const item of ordered) {
        const ax0 = timeToX(item.audioStartSecs);
        const ax1 = timeToX(item.audioEndSecs);
        const audioW = Math.max(2, ax1 - ax0 - 1);
        const edgeZone = Math.min(EDGE_HIT_PX, audioW * 0.35);
        if (x <= ax0 + edgeZone) {
          return { kind: 'audio-j-edge', entryIndex: item.index };
        }
        if (x >= ax1 - 1 - edgeZone) {
          return { kind: 'audio-l-edge', entryIndex: item.index };
        }
        return { kind: 'audio-body', entryIndex: item.index };
      }
    }
    return { kind: 'empty' };
  }

  return { kind: 'empty' };
}

function cursorForHit(hit: HitTarget, shiftKey: boolean): string {
  switch (hit.kind) {
    case 'playhead':
      return 'col-resize';
    case 'ruler':
      return 'pointer';
    case 'video-trim-in':
    case 'video-trim-out':
    case 'audio-j-edge':
    case 'audio-l-edge':
      return 'ew-resize';
    case 'video-body':
      return props.editMode === 'slip' || shiftKey ? 'ew-resize' : 'grab';
    case 'audio-body':
      return 'pointer';
    case 'gutter':
    case 'empty':
      return 'default';
  }
}

function cursorForDrag(drag: DragState): string {
  switch (drag.kind) {
    case 'scrub':
      return 'col-resize';
    case 'trim-in':
    case 'trim-out':
    case 'slip':
    case 'jl-j':
    case 'jl-l':
      return 'ew-resize';
    case 'reorder':
      return drag.isDragging ? 'grabbing' : 'grab';
  }
}

function isSameHitTarget(a: HitTarget, b: HitTarget): boolean {
  if (a.kind !== b.kind) {
    return false;
  }
  if ('entryIndex' in a && 'entryIndex' in b) {
    return a.entryIndex === b.entryIndex;
  }
  return true;
}

function refreshHoverAt(x: number, y: number, shiftKey: boolean): void {
  const nextHit = hitTestCanvas(x, y);
  const changed = !isSameHitTarget(hoverTarget, nextHit);
  hoverTarget = nextHit;
  canvasCursor.value = cursorForHit(nextHit, shiftKey);
  if (changed) {
    scheduleDraw();
  }
}

function getCanvasPointerCoords(event: PointerEvent): { x: number; y: number } {
  const canvas = canvasRef.value;
  if (!canvas) {
    return { x: 0, y: 0 };
  }
  const rect = canvas.getBoundingClientRect();
  return {
    x: event.clientX - rect.left,
    y: event.clientY - rect.top,
  };
}

function onPointerDown(event: PointerEvent): void {
  if (event.button !== 0) {
    return;
  }
  const { x, y } = getCanvasPointerCoords(event);
  lastPointerCoords = { x, y };
  isShiftHeld.value = event.shiftKey;

  if (x < GUTTER_WIDTH) {
    return;
  }

  const hit = hitTestCanvas(x, y);
  const entries = resolvedEntries.value;

  if (hit.kind === 'video-trim-in' || hit.kind === 'video-trim-out') {
    const item = entries[hit.entryIndex];
    if (!item) {
      return;
    }
    emit('select-entry', item.index);
    const bounds = getEntrySourceBoundsFrames(item);
    dragState = {
      kind: hit.kind === 'video-trim-in' ? 'trim-in' : 'trim-out',
      entryIndex: item.index,
      startX: x,
      origStartSecs: item.startSecs,
      origEndSecs: item.endSecs,
      origInFrames: bounds.inFrames,
      origOutFrames: bounds.outFrames,
      minBoundFrames: bounds.minBoundFrames,
      maxBoundFrames: bounds.maxBoundFrames,
      currentInFrames: bounds.inFrames,
      currentOutFrames: bounds.outFrames,
      ghostStartSecs: item.startSecs,
      ghostEndSecs: item.endSecs,
      deltaFrames: 0,
      snapResult: null,
    };
    canvasCursor.value = cursorForDrag(dragState);
    canvasRef.value?.setPointerCapture(event.pointerId);
    scheduleDraw();
    return;
  }

  if (hit.kind === 'video-body') {
    const item = entries[hit.entryIndex];
    if (!item) {
      return;
    }
    emit('select-entry', item.index);
    const bounds = getEntrySourceBoundsFrames(item);

    if (props.editMode === 'slip' || event.shiftKey) {
      dragState = {
        kind: 'slip',
        entryIndex: item.index,
        startX: x,
        origInFrames: bounds.inFrames,
        origOutFrames: bounds.outFrames,
        minBoundFrames: bounds.minBoundFrames,
        maxBoundFrames: bounds.maxBoundFrames,
        deltaFrames: 0,
      };
    } else {
      const x0 = timeToX(item.startSecs);
      const x1 = timeToX(item.endSecs);
      dragState = {
        kind: 'reorder',
        fromIndex: item.index,
        toIndex: item.index,
        insertSlot: item.index,
        startX: x,
        currentX: x,
        pointerOffsetPx: x - x0,
        blockWidthPx: Math.max(8, x1 - x0 - 1),
        isDragging: false,
      };
    }
    canvasCursor.value = cursorForDrag(dragState);
    canvasRef.value?.setPointerCapture(event.pointerId);
    scheduleDraw();
    return;
  }

  if (hit.kind === 'audio-j-edge' || hit.kind === 'audio-l-edge') {
    const item = entries[hit.entryIndex];
    if (!item) {
      return;
    }
    emit('select-entry', item.index);
    const bounds = getEntrySourceBoundsFrames(item);
    const origJFrames = Math.max(0, item.entry.jCutFrames ?? 0);
    const origLFrames = Math.max(0, item.entry.lCutFrames ?? 0);
    const timelineStartFrames = secondsToFrames(
      item.startSecs,
      activeFpsNum.value,
      activeFpsDen.value,
    );
    const availablePreRoll = Math.max(0, bounds.inFrames - bounds.minBoundFrames);
    const availablePostRoll = Math.max(0, bounds.maxBoundFrames - bounds.outFrames);
    const maxJFrames = Math.max(
      origJFrames,
      Math.min(MAX_JL_CUT_FRAMES, availablePreRoll, timelineStartFrames),
    );
    const maxLFrames = Math.max(origLFrames, Math.min(MAX_JL_CUT_FRAMES, availablePostRoll));

    dragState = {
      kind: hit.kind === 'audio-j-edge' ? 'jl-j' : 'jl-l',
      entryIndex: item.index,
      startX: x,
      origJFrames,
      origLFrames,
      currentJFrames: origJFrames,
      currentLFrames: origLFrames,
      maxJFrames,
      maxLFrames,
    };
    canvasCursor.value = cursorForDrag(dragState);
    canvasRef.value?.setPointerCapture(event.pointerId);
    scheduleDraw();
    return;
  }

  // Ruler, playhead, audio body, or empty area -> playhead scrubbing
  if (hit.kind === 'audio-body') {
    emit('select-entry', hit.entryIndex);
  }
  dragState = { kind: 'scrub' };
  isScrubbing.value = true;
  canvasCursor.value = cursorForDrag(dragState);
  canvasRef.value?.setPointerCapture(event.pointerId);
  emit('seek', xToTime(x));
}

function onPointerMove(event: PointerEvent): void {
  const { x, y } = getCanvasPointerCoords(event);
  lastPointerCoords = { x, y };
  isShiftHeld.value = event.shiftKey;

  if (!dragState) {
    refreshHoverAt(x, y, event.shiftKey);
    return;
  }

  const pps = pixelsPerSec.value;
  const fpsN = activeFpsNum.value;
  const fpsD = activeFpsDen.value;
  const fps = fpsN / fpsD;

  if (dragState.kind === 'scrub') {
    emit('seek', xToTime(x));
    return;
  }

  if (dragState.kind === 'trim-in' || dragState.kind === 'trim-out') {
    const deltaSecsRaw = (x - dragState.startX) / pps;
    const rawEdgeTimeSecs =
      dragState.kind === 'trim-in'
        ? dragState.origStartSecs + deltaSecsRaw
        : dragState.origEndSecs + deltaSecsRaw;

    const snap = props.cutPlan
      ? snapTime(
          rawEdgeTimeSecs,
          {
            cutPlan: props.cutPlan,
            clipsById: props.clipsById,
            playheadSecs: props.currentTimeSecs,
            excludeEntryIndex: dragState.entryIndex,
          },
          {
            thresholdSecs: 10 / pps,
            disabled: event.altKey,
          },
        )
      : null;

    const effectiveEdgeTimeSecs = snap?.snapped ? snap.snappedTimeSecs : rawEdgeTimeSecs;

    if (dragState.kind === 'trim-in') {
      const effectiveDeltaSecs = effectiveEdgeTimeSecs - dragState.origStartSecs;
      const deltaFramesRaw = secondsToFrames(effectiveDeltaSecs, fpsN, fpsD);
      const newInFrames = clamp(
        dragState.origInFrames + deltaFramesRaw,
        dragState.minBoundFrames,
        dragState.origOutFrames - 1,
      );
      dragState.currentInFrames = newInFrames;
      dragState.currentOutFrames = dragState.origOutFrames;
      dragState.deltaFrames = newInFrames - dragState.origInFrames;
      dragState.ghostStartSecs = dragState.origStartSecs + dragState.deltaFrames / fps;
      dragState.ghostEndSecs = dragState.origEndSecs;
      dragState.snapResult =
        snap?.snapped && Math.abs(dragState.ghostStartSecs - snap.snappedTimeSecs) < 1 / fps + 1e-4
          ? snap
          : null;
    } else {
      const effectiveDeltaSecs = effectiveEdgeTimeSecs - dragState.origEndSecs;
      const deltaFramesRaw = secondsToFrames(effectiveDeltaSecs, fpsN, fpsD);
      const newOutFrames = clamp(
        dragState.origOutFrames + deltaFramesRaw,
        dragState.origInFrames + 1,
        dragState.maxBoundFrames,
      );
      dragState.currentInFrames = dragState.origInFrames;
      dragState.currentOutFrames = newOutFrames;
      dragState.deltaFrames = newOutFrames - dragState.origOutFrames;
      dragState.ghostStartSecs = dragState.origStartSecs;
      dragState.ghostEndSecs = dragState.origEndSecs + dragState.deltaFrames / fps;
      dragState.snapResult =
        snap?.snapped && Math.abs(dragState.ghostEndSecs - snap.snappedTimeSecs) < 1 / fps + 1e-4
          ? snap
          : null;
    }

    scheduleDraw();
    return;
  }

  if (dragState.kind === 'slip') {
    const deltaSecs = (x - dragState.startX) / pps;
    const rawDeltaFrames = secondsToFrames(deltaSecs, fpsN, fpsD);
    const minDelta = dragState.minBoundFrames - dragState.origInFrames;
    const maxDelta = dragState.maxBoundFrames - dragState.origOutFrames;
    dragState.deltaFrames = clamp(rawDeltaFrames, minDelta, maxDelta);
    scheduleDraw();
    return;
  }

  if (dragState.kind === 'reorder') {
    dragState.currentX = x;
    if (!dragState.isDragging && Math.abs(x - dragState.startX) > REORDER_DRAG_THRESHOLD_PX) {
      dragState.isDragging = true;
      canvasCursor.value = cursorForDrag(dragState);
    }
    if (dragState.isDragging) {
      const entries = resolvedEntries.value;
      let insertSlot = entries.length;
      for (let i = 0; i < entries.length; i += 1) {
        const item = entries[i];
        if (!item) {
          continue;
        }
        const midX = timeToX((item.startSecs + item.endSecs) * 0.5);
        if (x < midX) {
          insertSlot = i;
          break;
        }
      }
      dragState.insertSlot = insertSlot;
      if (insertSlot === dragState.fromIndex || insertSlot === dragState.fromIndex + 1) {
        dragState.toIndex = dragState.fromIndex;
      } else if (insertSlot < dragState.fromIndex) {
        dragState.toIndex = insertSlot;
      } else {
        dragState.toIndex = insertSlot - 1;
      }
      scheduleDraw();
    }
    return;
  }

  if (dragState.kind === 'jl-j' || dragState.kind === 'jl-l') {
    const deltaSecs = (x - dragState.startX) / pps;
    const deltaFrames = secondsToFrames(deltaSecs, fpsN, fpsD);
    if (dragState.kind === 'jl-j') {
      dragState.currentJFrames = clamp(
        dragState.origJFrames - deltaFrames,
        0,
        dragState.maxJFrames,
      );
    } else {
      dragState.currentLFrames = clamp(
        dragState.origLFrames + deltaFrames,
        0,
        dragState.maxLFrames,
      );
    }
    scheduleDraw();
  }
}

function finishDrag(event: PointerEvent, cancelled: boolean): void {
  const active = dragState;
  if (!active) {
    return;
  }
  dragState = null;
  isScrubbing.value = false;

  if (canvasRef.value?.hasPointerCapture(event.pointerId)) {
    canvasRef.value.releasePointerCapture(event.pointerId);
  }

  const { x, y } = getCanvasPointerCoords(event);

  if (!cancelled) {
    if (active.kind === 'trim-in' || active.kind === 'trim-out') {
      if (
        active.currentInFrames !== active.origInFrames ||
        active.currentOutFrames !== active.origOutFrames
      ) {
        emit('trim-entry', {
          entryIndex: active.entryIndex,
          newInFrames: active.currentInFrames,
          newOutFrames: active.currentOutFrames,
          minBoundFrames: active.minBoundFrames,
          maxBoundFrames: active.maxBoundFrames,
        });
      }
    } else if (active.kind === 'slip') {
      if (active.deltaFrames !== 0) {
        emit('slip-entry', {
          entryIndex: active.entryIndex,
          deltaFrames: active.deltaFrames,
          minBoundFrames: active.minBoundFrames,
          maxBoundFrames: active.maxBoundFrames,
        });
      }
    } else if (active.kind === 'reorder') {
      if (active.isDragging && active.toIndex !== active.fromIndex) {
        emit('reorder-entry', {
          fromIndex: active.fromIndex,
          toIndex: active.toIndex,
        });
      } else if (!active.isDragging) {
        emit('seek', xToTime(x));
      }
    } else if (active.kind === 'jl-j' || active.kind === 'jl-l') {
      if (
        active.currentJFrames !== active.origJFrames ||
        active.currentLFrames !== active.origLFrames
      ) {
        emit('adjust-jl-cut', {
          entryIndex: active.entryIndex,
          jCutFrames: active.currentJFrames,
          lCutFrames: active.currentLFrames,
        });
      }
    }
  }

  refreshHoverAt(x, y, event.shiftKey);
  scheduleDraw();
}

function onPointerUp(event: PointerEvent): void {
  finishDrag(event, false);
}

function onPointerCancel(event: PointerEvent): void {
  finishDrag(event, true);
}

function onPointerLeave(): void {
  lastPointerCoords = null;
  if (!dragState) {
    const hadHover = hoverTarget.kind !== 'empty';
    hoverTarget = { kind: 'empty' };
    canvasCursor.value = 'default';
    if (hadHover) {
      scheduleDraw();
    }
  }
}

function onWindowKeyChange(event: KeyboardEvent): void {
  if (event.key !== 'Shift') {
    return;
  }
  const nextShift = event.shiftKey;
  if (nextShift === isShiftHeld.value) {
    return;
  }
  isShiftHeld.value = nextShift;
  if (!dragState && lastPointerCoords) {
    refreshHoverAt(lastPointerCoords.x, lastPointerCoords.y, nextShift);
  }
}

function onWheel(event: WheelEvent): void {
  const canvas = canvasRef.value;
  if (!canvas) {
    return;
  }
  const rect = canvas.getBoundingClientRect();
  const pointerX = event.clientX - rect.left;

  if (event.ctrlKey || event.metaKey) {
    event.preventDefault();
    const zoomFactor = Math.exp(-event.deltaY * 0.0025);
    zoomAroundCanvasX(pixelsPerSec.value * zoomFactor, pointerX);
    return;
  }

  const deltaPx = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.deltaY;
  if (deltaPx === 0) {
    return;
  }
  if (maxScrollSecs.value > 0) {
    event.preventDefault();
    scrollLeftSecs.value = clampScroll(scrollLeftSecs.value + deltaPx / pixelsPerSec.value);
    scheduleDraw();
  }
}

function onScrollbarInput(event: Event): void {
  const target = event.target as HTMLInputElement | null;
  if (!target) {
    return;
  }
  const val = Number.parseFloat(target.value);
  if (Number.isFinite(val)) {
    scrollLeftSecs.value = clampScroll(val);
    scheduleDraw();
  }
}

// Gentle auto-scroll when playhead advances past 90% of visible viewport width
watch(
  () => props.currentTimeSecs,
  (newTime) => {
    if (!isScrubbing.value && maxScrollSecs.value > 0) {
      const relX = (newTime - scrollLeftSecs.value) * pixelsPerSec.value;
      const viewW = timelineViewportWidth.value;
      if (relX > viewW * 0.9) {
        scrollLeftSecs.value = clampScroll(newTime - visibleDurationSecs.value * 0.15);
      } else if (relX < 0) {
        scrollLeftSecs.value = clampScroll(newTime - visibleDurationSecs.value * 0.1);
      }
    }
    scheduleDraw();
  },
);

watch(
  () => props.editMode,
  () => {
    if (!dragState && lastPointerCoords) {
      refreshHoverAt(lastPointerCoords.x, lastPointerCoords.y, isShiftHeld.value);
    }
  },
);

watch(
  () => [
    props.cutPlan,
    props.clipsById,
    Object.keys(props.clipsById).length,
    props.musicTracks,
    props.musicTracks.length,
    props.musicRules,
    props.audioPeaksById,
    Object.keys(props.audioPeaksById).length,
    props.selectedEntryIndex,
    props.duckingCurve,
    props.duckingCurve?.length ?? 0,
  ],
  () => {
    scrollLeftSecs.value = clampScroll(scrollLeftSecs.value);
    if (
      !hasInitializedFit &&
      timelineDurationSecs.value > 0 &&
      viewportWidth.value > GUTTER_WIDTH
    ) {
      hasInitializedFit = true;
      zoomToFit();
      return;
    }
    scheduleDraw();
  },
  { deep: false },
);

onMounted(() => {
  resolveThemeColors();
  window.addEventListener('keydown', onWindowKeyChange);
  window.addEventListener('keyup', onWindowKeyChange);
  const wrapper = canvasWrapperRef.value;
  if (wrapper) {
    viewportWidth.value = Math.max(200, Math.floor(wrapper.clientWidth));
    resizeObserver = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const nextW = Math.max(200, Math.floor(entry.contentRect.width));
        if (nextW !== viewportWidth.value) {
          viewportWidth.value = nextW;
          scrollLeftSecs.value = clampScroll(scrollLeftSecs.value);
          resolveThemeColors();
          scheduleDraw();
        }
      }
    });
    resizeObserver.observe(wrapper);
  }
  if (timelineDurationSecs.value > 0) {
    hasInitializedFit = true;
    zoomToFit();
  } else {
    scheduleDraw();
  }
});

onBeforeUnmount(() => {
  isUnmounted = true;
  dragState = null;
  window.removeEventListener('keydown', onWindowKeyChange);
  window.removeEventListener('keyup', onWindowKeyChange);
  if (rafId !== null) {
    window.cancelAnimationFrame(rafId);
    rafId = null;
  }
  if (resizeObserver) {
    resizeObserver.disconnect();
    resizeObserver = null;
  }
  thumbnailCache.clear();
  thumbnailFailed.clear();
});

defineExpose({
  zoomIn,
  zoomOut,
  zoomToFit,
  scrollToTime,
});
</script>

<template>
  <div class="flex flex-col gap-1.5 rounded-box border border-base-300 bg-base-200 p-2 select-none">
    <!-- Top toolbar: timecode readout & compact zoom controls -->
    <div class="flex flex-wrap items-center justify-between gap-2 px-1">
      <div class="flex items-center gap-2 text-xs text-base-content/80">
        <span class="font-mono font-semibold text-accent tabular-nums">{{ playheadLabel }}</span>
        <span class="text-base-content/40">/</span>
        <span class="font-mono tabular-nums text-base-content/70">{{ totalDurationLabel }}</span>
        <span v-if="cutPlan" class="text-base-content/50">
          · {{ cutPlan.entries.length }} Clips
        </span>
      </div>

      <div class="flex items-center gap-1">
        <span class="mr-1 text-xs text-base-content/70">
          Zoom
          <span class="font-mono tabular-nums text-base-content/90">{{ zoomReadoutLabel }}</span>
        </span>
        <button
          type="button"
          class="btn btn-xs btn-ghost"
          aria-label="Herauszoomen"
          title="Herauszoomen"
          @click="zoomOut"
        >
          -
        </button>
        <button
          type="button"
          class="btn btn-xs btn-outline"
          aria-label="Timeline einpassen"
          title="Gesamte Timeline einpassen"
          @click="zoomToFit"
        >
          Einpassen
        </button>
        <button
          type="button"
          class="btn btn-xs btn-ghost"
          aria-label="Hineinzoomen"
          title="Hineinzoomen"
          @click="zoomIn"
        >
          +
        </button>
      </div>
    </div>

    <!-- Pure canvas timeline viewport -->
    <div
      ref="canvasWrapperRef"
      class="relative w-full overflow-hidden rounded-field border border-base-300 bg-base-100"
      :style="{ height: `${CANVAS_HEIGHT}px` }"
    >
      <canvas
        ref="canvasRef"
        class="block h-full w-full touch-none"
        :style="{ cursor: canvasCursor }"
        @pointerdown="onPointerDown"
        @pointermove="onPointerMove"
        @pointerup="onPointerUp"
        @pointercancel="onPointerCancel"
        @pointerleave="onPointerLeave"
        @wheel="onWheel"
      />
    </div>

    <!-- Synchronized horizontal scrollbar when content exceeds viewport -->
    <div v-if="maxScrollSecs > 0.01" class="flex items-center gap-2 px-1">
      <input
        type="range"
        class="range range-xs range-primary w-full"
        min="0"
        :max="maxScrollSecs"
        step="0.05"
        :value="scrollLeftSecs"
        aria-label="Timeline horizontal scrollen"
        @input="onScrollbarInput"
      />
    </div>
  </div>
</template>
