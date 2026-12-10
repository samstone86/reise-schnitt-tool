import { toMediaUrl } from '@/services/tauri';
import type {
  Clip,
  CutEntry,
  CutPlan,
  MusicRules,
  MusicTrack,
  RationalTime,
} from '@/types/project';

const PRELOAD_LEAD_SECS = 1.5;
const MAX_FRAME_DELTA_SECS = 0.1;
const VIDEO_DRIFT_RESYNC_SECS = 0.15;
const MUSIC_DRIFT_RESYNC_SECS = 0.2;
const REVERSE_SEEK_INTERVAL_MS = 50;
const CUT_STEP_EPSILON_SECS = 0.05;
const CURVE_EPSILON = 1e-4;
const ANTI_CLICK_RAMP_SECS = 0.015;
const MUSIC_SCHEDULE_HORIZON_SECS = 6.0;

export interface DuckingPoint {
  timeSecs: number;
  gainLinear: number;
}

export interface PlaybackState {
  isPlaying: boolean;
  currentTimeSecs: number;
  durationSecs: number;
  playbackRate: number;
  activeVideoSlot: 0 | 1;
  activeEntryIndex: number | null;
  clipAudioMuted: boolean;
  musicMuted: boolean;
  usingProxy: boolean;
}

export interface PlaybackEngineCallbacks {
  onStateChange: (state: PlaybackState) => void;
  onError?: (message: string) => void;
}

interface ResolvedCutEntry {
  index: number;
  entry: CutEntry;
  timelineStartSecs: number;
  timelineEndSecs: number;
  inPointSecs: number;
  durationSecs: number;
  fadeInSecs: number;
  fadeOutSecs: number;
  jCutSecs: number;
  lCutSecs: number;
  hasSpeech: boolean;
}

interface MusicSegment {
  track: MusicTrack;
  startSecs: number;
  endSecs: number;
  url: string;
}

interface SlotMediaState {
  entryIndex: number | null;
  clipId: string | null;
  url: string;
  fallbackUrl: string;
  usingProxy: boolean;
}

interface TimeInterval {
  start: number;
  end: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function dbToLinear(db: number): number {
  if (!Number.isFinite(db)) {
    return 1;
  }
  return Math.pow(10, db / 20);
}

function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError';
}

function formatError(err: unknown): string {
  if (err instanceof Error && err.message.trim().length > 0) {
    return err.message.trim();
  }
  if (typeof err === 'string' && err.trim().length > 0) {
    return err.trim();
  }
  return 'Unbekannter Wiedergabefehler';
}

/**
 * Converts a `RationalTime` value into seconds.
 */
export function rationalToSecs(rt: RationalTime): number {
  return rt.den > 0 ? rt.num / rt.den : 0;
}

function computePlanDurationSecs(cutPlan: CutPlan): number {
  let maxEnd = Math.max(0, rationalToSecs(cutPlan.totalDuration));
  for (const entry of cutPlan.entries) {
    const end = rationalToSecs(entry.timelineOffset) + rationalToSecs(entry.duration);
    if (end > maxEnd) {
      maxEnd = end;
    }
  }
  return maxEnd;
}

function collectSpeechIntervals(cutPlan: CutPlan, clipsById: Record<string, Clip>): TimeInterval[] {
  const intervals: TimeInterval[] = [];

  for (const entry of cutPlan.entries) {
    const entryStart = rationalToSecs(entry.timelineOffset);
    const entryDur = rationalToSecs(entry.duration);
    const entryIn = rationalToSecs(entry.inPoint);
    const entryOut = entryIn + entryDur;
    if (entryDur <= 0) {
      continue;
    }

    const clip = clipsById[entry.clipId];
    const windows = clip?.analysis?.windows;
    if (windows && windows.length > 0) {
      for (const win of windows) {
        if (!win.speechActivity) {
          continue;
        }
        const overlapStart = Math.max(win.startSecs, entryIn);
        const overlapEnd = Math.min(win.endSecs, entryOut);
        if (overlapEnd > overlapStart) {
          intervals.push({
            start: entryStart + (overlapStart - entryIn),
            end: entryStart + (overlapEnd - entryIn),
          });
        }
      }
    } else if (entry.speechProtected) {
      intervals.push({
        start: entryStart,
        end: entryStart + entryDur,
      });
    }
  }

  return intervals;
}

function mergeDuckIntervals(
  rawIntervals: TimeInterval[],
  leadInSecs: number,
  holdOutSecs: number,
  gapBridgeSecs: number,
  totalDurationSecs: number,
): TimeInterval[] {
  if (rawIntervals.length === 0) {
    return [];
  }

  const normalized = rawIntervals
    .map((interval) => ({
      start: clamp(interval.start, 0, totalDurationSecs),
      end: clamp(interval.end, 0, totalDurationSecs),
    }))
    .filter((interval) => interval.end > interval.start)
    .sort((a, b) => a.start - b.start);

  const firstRaw = normalized[0];
  if (!firstRaw) {
    return [];
  }

  // First bridge short gaps between speech intervals so music does not pump.
  const bridged: TimeInterval[] = [{ start: firstRaw.start, end: firstRaw.end }];
  for (let i = 1; i < normalized.length; i += 1) {
    const next = normalized[i];
    const prev = bridged[bridged.length - 1];
    if (!next || !prev) {
      continue;
    }
    if (next.start <= prev.end + gapBridgeSecs) {
      prev.end = Math.max(prev.end, next.end);
    } else {
      bridged.push({ start: next.start, end: next.end });
    }
  }

  // Expand each bridged interval by lead-in and hold-out, then merge overlaps.
  const expanded = bridged
    .map((interval) => ({
      start: clamp(interval.start - leadInSecs, 0, totalDurationSecs),
      end: clamp(interval.end + holdOutSecs, 0, totalDurationSecs),
    }))
    .filter((interval) => interval.end > interval.start);

  const firstExpanded = expanded[0];
  if (!firstExpanded) {
    return [];
  }

  const merged: TimeInterval[] = [{ start: firstExpanded.start, end: firstExpanded.end }];
  for (let i = 1; i < expanded.length; i += 1) {
    const next = expanded[i];
    const prev = merged[merged.length - 1];
    if (!next || !prev) {
      continue;
    }
    if (next.start <= prev.end) {
      prev.end = Math.max(prev.end, next.end);
    } else {
      merged.push({ start: next.start, end: next.end });
    }
  }

  return merged;
}

function evaluateDuckGainAt(
  timeSecs: number,
  intervals: TimeInterval[],
  duckGain: number,
  rampSecs: number,
  totalDurationSecs: number,
): number {
  let gain = 1;
  for (const interval of intervals) {
    const rampDownStart = Math.max(0, interval.start - rampSecs);
    const rampUpEnd = Math.min(totalDurationSecs, interval.end + rampSecs);

    let localGain = 1;
    if (timeSecs >= interval.start && timeSecs <= interval.end) {
      localGain = duckGain;
    } else if (timeSecs > rampDownStart && timeSecs < interval.start) {
      const span = interval.start - rampDownStart;
      const ratio = span > 0 ? (timeSecs - rampDownStart) / span : 1;
      localGain = 1 + (duckGain - 1) * ratio;
    } else if (timeSecs > interval.end && timeSecs < rampUpEnd) {
      const span = rampUpEnd - interval.end;
      const ratio = span > 0 ? (timeSecs - interval.end) / span : 1;
      localGain = duckGain + (1 - duckGain) * ratio;
    }

    if (localGain < gain) {
      gain = localGain;
    }
  }
  return clamp(gain, 0, 1);
}

function evaluateFadeGainAt(
  timeSecs: number,
  fadeInSecs: number,
  fadeOutSecs: number,
  totalDurationSecs: number,
): number {
  const inGain = fadeInSecs > 0 ? clamp(timeSecs / fadeInSecs, 0, 1) : 1;
  const outGain = fadeOutSecs > 0 ? clamp((totalDurationSecs - timeSecs) / fadeOutSecs, 0, 1) : 1;
  return clamp(inGain * outGain, 0, 1);
}

/**
 * Pure function deriving smooth music ducking & fade gain keypoints from speech
 * windows in `cutPlan` and `MusicRules`. Shared between Web Audio playback and
 * `TimelineCanvas.vue`.
 */
export function computeDuckingCurve(
  cutPlan: CutPlan | null,
  clipsById: Record<string, Clip>,
  musicRules: MusicRules | undefined,
): DuckingPoint[] {
  if (!cutPlan) {
    return [];
  }

  const totalDurationSecs = computePlanDurationSecs(cutPlan);
  if (totalDurationSecs <= 0) {
    return [];
  }

  if (!musicRules || !musicRules.enabled) {
    return [
      { timeSecs: 0, gainLinear: 1 },
      { timeSecs: totalDurationSecs, gainLinear: 1 },
    ];
  }

  const fadeInSecs = clamp(musicRules.fadeInSecs, 0, totalDurationSecs);
  const fadeOutSecs = clamp(musicRules.fadeOutSecs, 0, totalDurationSecs);
  const duckGain = clamp(dbToLinear(musicRules.duckDb), 0, 1);
  const rampSecs = Math.max(0.01, musicRules.duckRampSecs);

  const duckIntervals = musicRules.duckingEnabled
    ? mergeDuckIntervals(
        collectSpeechIntervals(cutPlan, clipsById),
        Math.max(0, musicRules.duckLeadInSecs),
        Math.max(0, musicRules.duckHoldOutSecs),
        Math.max(0, musicRules.gapBridgeSecs),
        totalDurationSecs,
      )
    : [];

  const rawTimes: number[] = [0, totalDurationSecs];
  if (fadeInSecs > 0 && fadeInSecs < totalDurationSecs) {
    rawTimes.push(fadeInSecs);
  }
  const fadeOutStart = totalDurationSecs - fadeOutSecs;
  if (fadeOutSecs > 0 && fadeOutStart > 0 && fadeOutStart < totalDurationSecs) {
    rawTimes.push(fadeOutStart);
  }

  for (const interval of duckIntervals) {
    rawTimes.push(Math.max(0, interval.start - rampSecs));
    rawTimes.push(interval.start);
    rawTimes.push(interval.end);
    rawTimes.push(Math.min(totalDurationSecs, interval.end + rampSecs));
  }

  rawTimes.sort((a, b) => a - b);

  const uniqueTimes: number[] = [];
  for (const t of rawTimes) {
    const clampedT = clamp(t, 0, totalDurationSecs);
    const last = uniqueTimes[uniqueTimes.length - 1];
    if (last === undefined || Math.abs(clampedT - last) > CURVE_EPSILON) {
      uniqueTimes.push(clampedT);
    }
  }

  const points: DuckingPoint[] = uniqueTimes.map((timeSecs) => {
    const fadeGain = evaluateFadeGainAt(timeSecs, fadeInSecs, fadeOutSecs, totalDurationSecs);
    const duckEnv = evaluateDuckGainAt(
      timeSecs,
      duckIntervals,
      duckGain,
      rampSecs,
      totalDurationSecs,
    );
    return {
      timeSecs,
      gainLinear: clamp(fadeGain * duckEnv, 0, 1),
    };
  });

  if (points.length <= 2) {
    return points;
  }

  const simplified: DuckingPoint[] = [];
  for (let i = 0; i < points.length; i += 1) {
    const curr = points[i];
    if (!curr) {
      continue;
    }
    const prev = simplified[simplified.length - 1];
    const next = points[i + 1];
    if (
      prev &&
      next &&
      Math.abs(curr.gainLinear - prev.gainLinear) <= CURVE_EPSILON &&
      Math.abs(next.gainLinear - curr.gainLinear) <= CURVE_EPSILON
    ) {
      continue;
    }
    simplified.push(curr);
  }

  return simplified;
}

function sampleCurveAt(curve: DuckingPoint[], timeSecs: number): number {
  if (curve.length === 0) {
    return 1;
  }
  const first = curve[0];
  if (!first || timeSecs <= first.timeSecs) {
    return first ? first.gainLinear : 1;
  }
  const last = curve[curve.length - 1];
  if (!last || timeSecs >= last.timeSecs) {
    return last ? last.gainLinear : 1;
  }

  for (let i = 0; i < curve.length - 1; i += 1) {
    const a = curve[i];
    const b = curve[i + 1];
    if (!a || !b) {
      continue;
    }
    if (timeSecs >= a.timeSecs && timeSecs <= b.timeSecs) {
      const span = b.timeSecs - a.timeSecs;
      if (span <= CURVE_EPSILON) {
        return b.gainLinear;
      }
      const ratio = (timeSecs - a.timeSecs) / span;
      return clamp(a.gainLinear + (b.gainLinear - a.gainLinear) * ratio, 0, 1);
    }
  }

  return last.gainLinear;
}

function createEmptySlotState(): SlotMediaState {
  return {
    entryIndex: null,
    clipId: null,
    url: '',
    fallbackUrl: '',
    usingProxy: false,
  };
}

/**
 * Dual-`<video>` ping-pong & Web Audio timeline playback engine.
 */
export class PlaybackEngine {
  private readonly onStateChange: (state: PlaybackState) => void;
  private readonly onError?: (message: string) => void;

  private entries: ResolvedCutEntry[] = [];
  private musicSegments: MusicSegment[] = [];
  private musicRules: MusicRules | undefined = undefined;
  private duckingCurve: DuckingPoint[] = [];
  private getProxyPath: (clipId: string) => string | null = () => null;
  private failedProxyClipIds = new Set<string>();

  private videoSlots: [HTMLVideoElement | null, HTMLVideoElement | null] = [null, null];
  private slotErrorHandlers: [(() => void) | null, (() => void) | null] = [null, null];
  private slotStates: [SlotMediaState, SlotMediaState] = [
    createEmptySlotState(),
    createEmptySlotState(),
  ];

  private musicAudio: HTMLAudioElement | null = null;
  private musicAudioUrl = '';
  private musicErrorHandler: (() => void) | null = null;
  private lastScheduledMusicSegmentIndex = -1;
  private lastScheduledMusicUntilSecs = -1;

  private audioCtx: AudioContext | null = null;
  private sourceNodeCache = new WeakMap<HTMLMediaElement, MediaElementAudioSourceNode>();
  private connectedMediaElements = new WeakSet<HTMLMediaElement>();
  private slotGainNodes: [GainNode | null, GainNode | null] = [null, null];
  private clipMasterGain: GainNode | null = null;
  private musicGainNode: GainNode | null = null;

  private isPlaying = false;
  private currentTimeSecs = 0;
  private durationSecs = 0;
  private playbackRate = 1;
  private activeVideoSlot: 0 | 1 = 0;
  private activeEntryIndex: number | null = null;
  private clipAudioMuted = false;
  private musicMuted = false;
  private usingProxy = false;

  private rafId: number | null = null;
  private lastFrameMs = 0;
  private lastReverseSeekMs = 0;
  private disposed = false;

  constructor(callbacks: PlaybackEngineCallbacks) {
    this.onStateChange = callbacks.onStateChange;
    this.onError = callbacks.onError;
  }

  public attachVideoElements(videoA: HTMLVideoElement, videoB: HTMLVideoElement): void {
    this.detachVideoElements();
    this.videoSlots = [videoA, videoB];

    const slots: Array<0 | 1> = [0, 1];
    for (const slot of slots) {
      const video = this.videoSlots[slot];
      if (!video) {
        continue;
      }
      video.playsInline = true;
      video.preload = 'auto';
      video.crossOrigin = 'anonymous';
      const errorHandler = () => {
        this.handleVideoSlotError(slot);
      };
      this.slotErrorHandlers[slot] = errorHandler;
      video.addEventListener('error', errorHandler);
    }

    if (this.audioCtx) {
      this.connectVideoElementsToAudioGraph();
    }

    this.syncActiveVideoToTime(this.currentTimeSecs, this.isPlaying);
    this.emitState();
  }

  public detachVideoElements(): void {
    const slots: Array<0 | 1> = [0, 1];
    for (const slot of slots) {
      const video = this.videoSlots[slot];
      const handler = this.slotErrorHandlers[slot];
      if (video) {
        video.pause();
        if (handler) {
          video.removeEventListener('error', handler);
        }
      }
      this.slotErrorHandlers[slot] = null;
      this.slotStates[slot] = createEmptySlotState();
    }
    this.videoSlots = [null, null];
  }

  public setTimelineData(
    plan: CutPlan | null,
    clipsById: Record<string, Clip>,
    musicTracks: MusicTrack[],
    musicRules: MusicRules | undefined,
    getProxyPath: (clipId: string) => string | null,
  ): void {
    this.getProxyPath = getProxyPath;
    this.musicRules = musicRules;

    if (!plan) {
      this.entries = [];
      this.durationSecs = 0;
      this.duckingCurve = [];
      this.musicSegments = [];
      this.currentTimeSecs = 0;
      this.activeEntryIndex = null;
      this.usingProxy = false;
      this.pause();
      this.emitState();
      return;
    }

    const fps = plan.timeline.fpsDen > 0 ? plan.timeline.fpsNum / plan.timeline.fpsDen : 25;
    this.entries = plan.entries.map((entry, index) => {
      const timelineStartSecs = rationalToSecs(entry.timelineOffset);
      const durationSecs = rationalToSecs(entry.duration);
      const inPointSecs = rationalToSecs(entry.inPoint);
      const clip = clipsById[entry.clipId];
      const hasSpeech =
        entry.speechProtected || Boolean(clip?.analysis?.windows.some((win) => win.speechActivity));

      return {
        index,
        entry,
        timelineStartSecs,
        timelineEndSecs: timelineStartSecs + durationSecs,
        inPointSecs,
        durationSecs,
        fadeInSecs: Math.max(0, entry.audioFadeInFrames / fps),
        fadeOutSecs: Math.max(0, entry.audioFadeOutFrames / fps),
        jCutSecs: (entry.jCutFrames ?? 0) / fps,
        lCutSecs: (entry.lCutFrames ?? 0) / fps,
        hasSpeech,
      };
    });

    this.durationSecs = computePlanDurationSecs(plan);
    this.duckingCurve = computeDuckingCurve(plan, clipsById, musicRules);

    const segments: MusicSegment[] = [];
    if (musicRules?.enabled) {
      const requestedCrossfade = Math.max(0, musicRules.crossfadeSecs);
      let musicCursor = 0;
      for (const track of musicTracks) {
        if (track.durationSecs <= 0 || musicCursor >= this.durationSecs) {
          continue;
        }
        const prevSegment = segments[segments.length - 1];
        let startSecs = musicCursor;
        if (prevSegment && requestedCrossfade > 0) {
          const prevDur = prevSegment.endSecs - prevSegment.startSecs;
          const overlapSecs = clamp(
            requestedCrossfade,
            0,
            Math.min(prevDur, track.durationSecs) * 0.45,
          );
          startSecs = Math.max(prevSegment.startSecs, musicCursor - overlapSecs);
        }
        const endSecs = Math.min(this.durationSecs, startSecs + track.durationSecs);
        if (endSecs <= startSecs) {
          continue;
        }
        segments.push({
          track,
          startSecs,
          endSecs,
          url: toMediaUrl(track.sourcePath),
        });
        musicCursor = endSecs;
      }
    }
    this.musicSegments = segments;
    this.resetMusicScheduleWindow();

    // Reset slot states so updated proxy paths / entries are reloaded cleanly.
    this.slotStates = [createEmptySlotState(), createEmptySlotState()];
    this.currentTimeSecs = clamp(this.currentTimeSecs, 0, this.durationSecs);
    this.syncActiveVideoToTime(this.currentTimeSecs, this.isPlaying);
    this.syncMusicToTime(this.currentTimeSecs, this.isPlaying);
    this.emitState();
  }

  public play(): void {
    if (this.disposed || this.durationSecs <= 0) {
      return;
    }

    if (this.playbackRate > 0 && this.currentTimeSecs >= this.durationSecs - 0.01) {
      this.currentTimeSecs = 0;
    } else if (this.playbackRate < 0 && this.currentTimeSecs <= 0.01) {
      this.currentTimeSecs = this.durationSecs;
    }

    this.ensureAudioContext();
    this.isPlaying = true;
    this.lastFrameMs = performance.now();
    this.lastReverseSeekMs = 0;
    this.resetMusicScheduleWindow();

    this.syncActiveVideoToTime(this.currentTimeSecs, true);
    this.syncMusicToTime(this.currentTimeSecs, true);
    this.startLoop();
    this.emitState();
  }

  public pause(): void {
    if (!this.isPlaying && this.rafId === null) {
      this.pauseMediaElements();
      return;
    }

    this.isPlaying = false;
    this.stopLoop();
    this.pauseMediaElements();
    this.resetMusicScheduleWindow();
    this.emitState();
  }

  public togglePlay(): void {
    if (this.isPlaying) {
      this.pause();
    } else {
      if (this.playbackRate < 0) {
        this.playbackRate = 1;
      }
      this.play();
    }
  }

  public seek(timeSecs: number): void {
    const clamped = clamp(timeSecs, 0, this.durationSecs);
    this.currentTimeSecs = clamped;
    this.resetMusicScheduleWindow();
    this.syncActiveVideoToTime(clamped, this.isPlaying);
    this.syncMusicToTime(clamped, this.isPlaying);
    this.emitState();
  }

  public stepToPrevCut(): void {
    const threshold = this.currentTimeSecs - CUT_STEP_EPSILON_SECS;
    let target = 0;
    for (const item of this.entries) {
      if (item.timelineStartSecs < threshold && item.timelineStartSecs > target) {
        target = item.timelineStartSecs;
      }
    }
    this.seek(target);
  }

  public stepToNextCut(): void {
    const threshold = this.currentTimeSecs + CUT_STEP_EPSILON_SECS;
    for (const item of this.entries) {
      if (item.timelineStartSecs > threshold) {
        this.seek(item.timelineStartSecs);
        return;
      }
    }
    this.seek(this.durationSecs);
  }

  public shuttle(direction: 'j' | 'k' | 'l'): void {
    if (direction === 'k') {
      this.playbackRate = 1;
      this.pause();
      return;
    }

    if (direction === 'l') {
      if (!this.isPlaying || this.playbackRate < 0) {
        this.playbackRate = 1;
      } else if (this.playbackRate < 2) {
        this.playbackRate = 2;
      }
      this.play();
      return;
    }

    // Reverse shuttle ('j')
    if (!this.isPlaying || this.playbackRate > 0) {
      this.playbackRate = -1;
    } else if (this.playbackRate > -2) {
      this.playbackRate = -2;
    }
    this.play();
  }

  public setClipAudioMuted(muted: boolean): void {
    this.clipAudioMuted = muted;
    this.applyClipAudioGains();
    this.emitState();
  }

  public setMusicMuted(muted: boolean): void {
    this.musicMuted = muted;
    this.resetMusicScheduleWindow();
    this.syncMusicToTime(this.currentTimeSecs, this.isPlaying);
    this.emitState();
  }

  public getState(): PlaybackState {
    return {
      isPlaying: this.isPlaying,
      currentTimeSecs: this.currentTimeSecs,
      durationSecs: this.durationSecs,
      playbackRate: this.playbackRate,
      activeVideoSlot: this.activeVideoSlot,
      activeEntryIndex: this.activeEntryIndex,
      clipAudioMuted: this.clipAudioMuted,
      musicMuted: this.musicMuted,
      usingProxy: this.usingProxy,
    };
  }

  public dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.isPlaying = false;
    this.stopLoop();
    this.detachVideoElements();

    if (this.musicAudio) {
      this.musicAudio.pause();
      if (this.musicErrorHandler) {
        this.musicAudio.removeEventListener('error', this.musicErrorHandler);
      }
      this.musicErrorHandler = null;
      this.musicAudio.src = '';
      this.musicAudio = null;
      this.musicAudioUrl = '';
    }

    if (this.audioCtx) {
      const ctx = this.audioCtx;
      this.audioCtx = null;
      this.slotGainNodes = [null, null];
      this.clipMasterGain = null;
      this.musicGainNode = null;
      ctx.close().catch((err: unknown) => {
        this.reportError(`AudioContext konnte nicht geschlossen werden: ${formatError(err)}`);
      });
    }
  }

  private reportError(message: string): void {
    console.warn('[PlaybackEngine]', message);
    this.onError?.(message);
  }

  private emitState(): void {
    this.onStateChange(this.getState());
  }

  private startLoop(): void {
    if (this.rafId !== null) {
      return;
    }
    this.lastFrameMs = performance.now();
    this.rafId = requestAnimationFrame(this.handleAnimationFrame);
  }

  private stopLoop(): void {
    if (this.rafId !== null) {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
  }

  private readonly handleAnimationFrame = (nowMs: number): void => {
    if (!this.isPlaying || this.disposed) {
      this.rafId = null;
      return;
    }

    const dt = clamp((nowMs - this.lastFrameMs) / 1000, 0, MAX_FRAME_DELTA_SECS);
    this.lastFrameMs = nowMs;

    this.currentTimeSecs += dt * this.playbackRate;

    if (this.playbackRate > 0 && this.currentTimeSecs >= this.durationSecs) {
      this.currentTimeSecs = this.durationSecs;
      this.syncActiveVideoToTime(this.currentTimeSecs, false);
      this.pause();
      return;
    }

    if (this.playbackRate < 0 && this.currentTimeSecs <= 0) {
      this.currentTimeSecs = 0;
      this.syncActiveVideoToTime(0, false);
      this.pause();
      return;
    }

    if (this.playbackRate > 0) {
      this.updateForwardPlayback();
    } else {
      this.updateReversePlayback(nowMs);
    }

    this.syncMusicToTime(this.currentTimeSecs, true);
    this.applyClipAudioGains();
    this.emitState();

    this.rafId = requestAnimationFrame(this.handleAnimationFrame);
  };

  private findEntryAt(timeSecs: number): ResolvedCutEntry | null {
    if (this.entries.length === 0) {
      return null;
    }
    for (const item of this.entries) {
      if (timeSecs >= item.timelineStartSecs && timeSecs < item.timelineEndSecs) {
        return item;
      }
    }
    const last = this.entries[this.entries.length - 1];
    if (last && timeSecs >= last.timelineEndSecs - 0.01) {
      return last;
    }
    return null;
  }

  private resolveEntryUrls(item: ResolvedCutEntry): {
    primaryUrl: string;
    fallbackUrl: string;
    usingProxy: boolean;
  } {
    const fallbackUrl = toMediaUrl(item.entry.sourcePath);
    if (!this.failedProxyClipIds.has(item.entry.clipId)) {
      const proxyPath = this.getProxyPath(item.entry.clipId);
      if (proxyPath && proxyPath.trim().length > 0) {
        const proxyUrl = toMediaUrl(proxyPath);
        if (proxyUrl.length > 0) {
          return {
            primaryUrl: proxyUrl,
            fallbackUrl,
            usingProxy: true,
          };
        }
      }
    }
    return {
      primaryUrl: fallbackUrl,
      fallbackUrl,
      usingProxy: false,
    };
  }

  private loadEntryIntoSlot(slot: 0 | 1, item: ResolvedCutEntry, sourceTimeSecs: number): void {
    const video = this.videoSlots[slot];
    if (!video) {
      return;
    }

    const state = this.slotStates[slot];
    const { primaryUrl, fallbackUrl, usingProxy } = this.resolveEntryUrls(item);

    const needsReload = state.url !== primaryUrl || state.entryIndex !== item.index;
    if (needsReload) {
      state.entryIndex = item.index;
      state.clipId = item.entry.clipId;
      state.url = primaryUrl;
      state.fallbackUrl = fallbackUrl;
      state.usingProxy = usingProxy;

      if (primaryUrl.length > 0 && video.src !== primaryUrl) {
        video.preload = 'auto';
        video.src = primaryUrl;
        video.load();
      }
    }

    this.safeSetMediaTime(video, sourceTimeSecs);
  }

  private safeSetMediaTime(media: HTMLMediaElement, targetSecs: number): void {
    const clampedTarget = Math.max(0, targetSecs);
    try {
      if (Number.isFinite(media.duration) && media.duration > 0) {
        media.currentTime = Math.min(clampedTarget, Math.max(0, media.duration - 0.01));
      } else {
        media.currentTime = clampedTarget;
      }
    } catch (err) {
      this.reportError(`Seek auf ${clampedTarget.toFixed(2)}s fehlgeschlagen: ${formatError(err)}`);
    }
  }

  private syncActiveVideoToTime(timeSecs: number, shouldPlay: boolean): void {
    const item = this.findEntryAt(timeSecs);
    if (!item) {
      this.activeEntryIndex = null;
      this.usingProxy = false;
      this.pauseVideoSlots();
      return;
    }

    const sourceTime =
      item.inPointSecs + clamp(timeSecs - item.timelineStartSecs, 0, item.durationSecs);
    const standbySlot: 0 | 1 = this.activeVideoSlot === 0 ? 1 : 0;
    const standbyState = this.slotStates[standbySlot];

    // Ping-pong swap if standby already preloaded this entry.
    if (standbyState.entryIndex === item.index && this.videoSlots[standbySlot]) {
      const oldActive = this.videoSlots[this.activeVideoSlot];
      if (oldActive) {
        oldActive.pause();
      }
      this.activeVideoSlot = standbySlot;
    }

    const activeVideo = this.videoSlots[this.activeVideoSlot];
    const activeState = this.slotStates[this.activeVideoSlot];

    if (activeState.entryIndex !== item.index || activeState.url.length === 0) {
      this.loadEntryIntoSlot(this.activeVideoSlot, item, sourceTime);
    } else if (activeVideo && Math.abs(activeVideo.currentTime - sourceTime) > 0.08) {
      this.safeSetMediaTime(activeVideo, sourceTime);
    }

    this.activeEntryIndex = item.index;
    this.usingProxy = this.slotStates[this.activeVideoSlot].usingProxy;

    const otherSlot: 0 | 1 = this.activeVideoSlot === 0 ? 1 : 0;
    const otherVideo = this.videoSlots[otherSlot];
    if (otherVideo && !otherVideo.paused) {
      otherVideo.pause();
    }

    if (activeVideo) {
      if (shouldPlay && this.playbackRate > 0) {
        activeVideo.playbackRate = this.playbackRate;
        this.playMediaElement(activeVideo, 'Video');
      } else {
        activeVideo.pause();
      }
    }

    this.maybePreloadNextEntry(item, timeSecs);
    this.applyClipAudioGains();
  }

  private updateForwardPlayback(): void {
    const item = this.findEntryAt(this.currentTimeSecs);
    if (!item) {
      this.activeEntryIndex = null;
      this.usingProxy = false;
      this.pauseVideoSlots();
      return;
    }

    if (this.activeEntryIndex !== item.index) {
      this.syncActiveVideoToTime(this.currentTimeSecs, true);
      return;
    }

    const activeVideo = this.videoSlots[this.activeVideoSlot];
    if (activeVideo) {
      const expectedSrc =
        item.inPointSecs +
        clamp(this.currentTimeSecs - item.timelineStartSecs, 0, item.durationSecs);

      if (activeVideo.playbackRate !== this.playbackRate) {
        activeVideo.playbackRate = this.playbackRate;
      }

      if (activeVideo.paused && activeVideo.readyState >= 2) {
        this.playMediaElement(activeVideo, 'Video');
      }

      if (
        activeVideo.readyState >= 2 &&
        Math.abs(activeVideo.currentTime - expectedSrc) > VIDEO_DRIFT_RESYNC_SECS
      ) {
        this.safeSetMediaTime(activeVideo, expectedSrc);
      }
    }

    this.maybePreloadNextEntry(item, this.currentTimeSecs);
  }

  private updateReversePlayback(nowMs: number): void {
    const item = this.findEntryAt(this.currentTimeSecs);
    if (!item) {
      this.activeEntryIndex = null;
      this.usingProxy = false;
      this.pauseVideoSlots();
      return;
    }

    if (this.activeEntryIndex !== item.index) {
      this.syncActiveVideoToTime(this.currentTimeSecs, false);
      this.lastReverseSeekMs = nowMs;
      return;
    }

    if (nowMs - this.lastReverseSeekMs < REVERSE_SEEK_INTERVAL_MS) {
      return;
    }
    this.lastReverseSeekMs = nowMs;

    const activeVideo = this.videoSlots[this.activeVideoSlot];
    if (activeVideo) {
      if (!activeVideo.paused) {
        activeVideo.pause();
      }
      const targetSrc =
        item.inPointSecs +
        clamp(this.currentTimeSecs - item.timelineStartSecs, 0, item.durationSecs);
      if (Math.abs(activeVideo.currentTime - targetSrc) > 0.04) {
        this.safeSetMediaTime(activeVideo, targetSrc);
      }
    }
  }

  private maybePreloadNextEntry(currentItem: ResolvedCutEntry, timeSecs: number): void {
    if (this.playbackRate <= 0) {
      return;
    }
    const nextItem = this.entries[currentItem.index + 1];
    if (!nextItem) {
      return;
    }

    const remainingSecs = currentItem.timelineEndSecs - timeSecs;
    if (remainingSecs > PRELOAD_LEAD_SECS) {
      return;
    }

    const standbySlot: 0 | 1 = this.activeVideoSlot === 0 ? 1 : 0;
    const standbyState = this.slotStates[standbySlot];
    if (standbyState.entryIndex === nextItem.index) {
      return;
    }

    this.loadEntryIntoSlot(standbySlot, nextItem, nextItem.inPointSecs);
    const standbyVideo = this.videoSlots[standbySlot];
    if (standbyVideo && !standbyVideo.paused) {
      standbyVideo.pause();
    }
  }

  private handleVideoSlotError(slot: 0 | 1): void {
    const state = this.slotStates[slot];
    const video = this.videoSlots[slot];
    if (!video || state.entryIndex === null) {
      return;
    }

    if (
      state.usingProxy &&
      state.clipId &&
      state.fallbackUrl.length > 0 &&
      state.url !== state.fallbackUrl
    ) {
      this.failedProxyClipIds.add(state.clipId);
      state.url = state.fallbackUrl;
      state.usingProxy = false;
      if (slot === this.activeVideoSlot) {
        this.usingProxy = false;
      }

      const item = this.entries[state.entryIndex];
      const targetSrc = item
        ? item.inPointSecs +
          clamp(this.currentTimeSecs - item.timelineStartSecs, 0, item.durationSecs)
        : 0;

      video.src = state.fallbackUrl;
      video.load();
      this.safeSetMediaTime(video, targetSrc);
      if (slot === this.activeVideoSlot && this.isPlaying && this.playbackRate > 0) {
        video.playbackRate = this.playbackRate;
        this.playMediaElement(video, 'Video (Original-Fallback)');
      }
      this.emitState();
      return;
    }

    const mediaErrCode = video.error?.code ?? 0;
    this.reportError(
      `Video konnte nicht geladen werden (Slot ${slot}, Fehlercode ${mediaErrCode}).`,
    );
  }

  private playMediaElement(media: HTMLMediaElement, label: string): void {
    const playPromise = media.play();
    if (playPromise && typeof playPromise.catch === 'function') {
      playPromise.catch((err: unknown) => {
        if (!isAbortError(err)) {
          this.reportError(`${label}-Wiedergabe fehlgeschlagen: ${formatError(err)}`);
        }
      });
    }
  }

  private pauseVideoSlots(): void {
    for (const video of this.videoSlots) {
      if (video && !video.paused) {
        video.pause();
      }
    }
  }

  private pauseMediaElements(): void {
    this.pauseVideoSlots();
    if (this.musicAudio && !this.musicAudio.paused) {
      this.musicAudio.pause();
    }
    this.applyClipAudioGains();
    this.setMusicGainImmediate(0);
  }

  private ensureAudioContext(): void {
    if (typeof window === 'undefined') {
      return;
    }
    if (!this.audioCtx) {
      const AudioContextCtor = window.AudioContext;
      if (!AudioContextCtor) {
        return;
      }
      try {
        const ctx = new AudioContextCtor();
        this.audioCtx = ctx;

        const clipMaster = ctx.createGain();
        clipMaster.gain.value = this.clipAudioMuted ? 0 : 1;
        clipMaster.connect(ctx.destination);
        this.clipMasterGain = clipMaster;

        const gainA = ctx.createGain();
        gainA.gain.value = 1;
        gainA.connect(clipMaster);

        const gainB = ctx.createGain();
        gainB.gain.value = 0;
        gainB.connect(clipMaster);

        this.slotGainNodes = [gainA, gainB];

        const musicGain = ctx.createGain();
        musicGain.gain.value = 0;
        musicGain.connect(ctx.destination);
        this.musicGainNode = musicGain;

        this.connectVideoElementsToAudioGraph();
        this.connectMusicElementToAudioGraph();
      } catch (err) {
        this.reportError(`Web Audio Initialisierung fehlgeschlagen: ${formatError(err)}`);
      }
    }

    if (this.audioCtx && this.audioCtx.state === 'suspended') {
      this.audioCtx.resume().catch((err: unknown) => {
        this.reportError(`AudioContext konnte nicht fortgesetzt werden: ${formatError(err)}`);
      });
    }
  }

  private getOrCreateMediaSource(media: HTMLMediaElement): MediaElementAudioSourceNode | null {
    if (!this.audioCtx) {
      return null;
    }
    const existing = this.sourceNodeCache.get(media);
    if (existing) {
      return existing;
    }
    try {
      const node = this.audioCtx.createMediaElementSource(media);
      this.sourceNodeCache.set(media, node);
      return node;
    } catch (err) {
      this.reportError(`MediaElementAudioSourceNode Fehler: ${formatError(err)}`);
      return null;
    }
  }

  private connectVideoElementsToAudioGraph(): void {
    if (!this.audioCtx) {
      return;
    }
    const slots: Array<0 | 1> = [0, 1];
    for (const slot of slots) {
      const video = this.videoSlots[slot];
      const slotGain = this.slotGainNodes[slot];
      if (!video || !slotGain || this.connectedMediaElements.has(video)) {
        continue;
      }
      const source = this.getOrCreateMediaSource(video);
      if (source) {
        source.connect(slotGain);
        this.connectedMediaElements.add(video);
      }
    }
  }

  private ensureMusicAudioElement(): HTMLAudioElement | null {
    if (this.musicAudio) {
      return this.musicAudio;
    }
    if (typeof Audio === 'undefined') {
      return null;
    }
    const audio = new Audio();
    audio.preload = 'auto';
    audio.crossOrigin = 'anonymous';
    const errorHandler = () => {
      const code = audio.error?.code ?? 0;
      this.reportError(`Musikspur konnte nicht geladen werden (Fehlercode ${code}).`);
    };
    this.musicErrorHandler = errorHandler;
    audio.addEventListener('error', errorHandler);
    this.musicAudio = audio;
    this.connectMusicElementToAudioGraph();
    return audio;
  }

  private connectMusicElementToAudioGraph(): void {
    if (!this.audioCtx || !this.musicAudio || !this.musicGainNode) {
      return;
    }
    if (this.connectedMediaElements.has(this.musicAudio)) {
      return;
    }
    const source = this.getOrCreateMediaSource(this.musicAudio);
    if (source) {
      source.connect(this.musicGainNode);
      this.connectedMediaElements.add(this.musicAudio);
    }
  }

  private computeEntryClipGain(item: ResolvedCutEntry, timeSecs: number): number {
    let baseGain = 1;
    if (item.entry.gainDb !== null) {
      baseGain = dbToLinear(item.entry.gainDb);
    } else if (!item.hasSpeech && this.musicRules?.enabled) {
      baseGain = dbToLinear(this.musicRules.nonSpeechClipGainDb);
    }

    const offsetInEntry = clamp(timeSecs - item.timelineStartSecs, 0, item.durationSecs);
    const remainingInEntry = Math.max(0, item.durationSecs - offsetInEntry);

    const effectiveFadeIn = Math.max(
      ANTI_CLICK_RAMP_SECS,
      item.fadeInSecs + (item.jCutSecs > 0 ? Math.min(item.jCutSecs, 0.25) : 0),
    );
    const effectiveFadeOut = Math.max(
      ANTI_CLICK_RAMP_SECS,
      item.fadeOutSecs + (item.lCutSecs > 0 ? Math.min(item.lCutSecs, 0.25) : 0),
    );

    const fadeInFactor = effectiveFadeIn > 0 ? clamp(offsetInEntry / effectiveFadeIn, 0, 1) : 1;
    const fadeOutFactor =
      effectiveFadeOut > 0 ? clamp(remainingInEntry / effectiveFadeOut, 0, 1) : 1;

    return clamp(baseGain * fadeInFactor * fadeOutFactor, 0, 4);
  }

  private applyClipAudioGains(): void {
    const muteClips = this.clipAudioMuted || this.playbackRate < 0;

    if (!this.audioCtx || !this.clipMasterGain) {
      // Fallback when AudioContext is not yet created: use element muted flags.
      const slots: Array<0 | 1> = [0, 1];
      for (const slot of slots) {
        const video = this.videoSlots[slot];
        if (video) {
          video.muted = muteClips || slot !== this.activeVideoSlot;
        }
      }
      return;
    }

    const now = this.audioCtx.currentTime;
    this.clipMasterGain.gain.setTargetAtTime(muteClips ? 0 : 1, now, ANTI_CLICK_RAMP_SECS);

    const activeItem =
      this.activeEntryIndex !== null ? (this.entries[this.activeEntryIndex] ?? null) : null;
    const activeTargetGain =
      activeItem && this.isPlaying && this.playbackRate > 0
        ? this.computeEntryClipGain(activeItem, this.currentTimeSecs)
        : 0;

    const slots: Array<0 | 1> = [0, 1];
    for (const slot of slots) {
      const video = this.videoSlots[slot];
      if (video) {
        video.muted = false;
      }
      const gainNode = this.slotGainNodes[slot];
      if (!gainNode) {
        continue;
      }
      const target = slot === this.activeVideoSlot ? activeTargetGain : 0;
      gainNode.gain.setTargetAtTime(target, now, ANTI_CLICK_RAMP_SECS);
    }
  }

  private findMusicSegmentIndexAt(timeSecs: number): number {
    for (let i = 0; i < this.musicSegments.length; i += 1) {
      const seg = this.musicSegments[i];
      if (seg && timeSecs >= seg.startSecs && timeSecs < seg.endSecs) {
        return i;
      }
    }
    return -1;
  }

  private resetMusicScheduleWindow(): void {
    this.lastScheduledMusicSegmentIndex = -1;
    this.lastScheduledMusicUntilSecs = -1;
  }

  private setMusicGainImmediate(value: number): void {
    if (!this.audioCtx || !this.musicGainNode) {
      return;
    }
    const now = this.audioCtx.currentTime;
    this.musicGainNode.gain.cancelScheduledValues(now);
    this.musicGainNode.gain.setTargetAtTime(value, now, ANTI_CLICK_RAMP_SECS);
  }

  private syncMusicToTime(timeSecs: number, shouldPlay: boolean): void {
    const musicEnabled = this.musicRules?.enabled ?? false;
    const segmentIndex = this.findMusicSegmentIndexAt(timeSecs);
    const segment = segmentIndex >= 0 ? (this.musicSegments[segmentIndex] ?? null) : null;

    if (
      !shouldPlay ||
      this.playbackRate <= 0 ||
      this.musicMuted ||
      !musicEnabled ||
      !segment ||
      segment.url.length === 0
    ) {
      if (this.musicAudio && !this.musicAudio.paused) {
        this.musicAudio.pause();
      }
      this.setMusicGainImmediate(0);
      this.resetMusicScheduleWindow();
      return;
    }

    const audio = this.ensureMusicAudioElement();
    if (!audio) {
      return;
    }

    if (this.musicAudioUrl !== segment.url) {
      this.musicAudioUrl = segment.url;
      audio.src = segment.url;
      audio.load();
      this.resetMusicScheduleWindow();
    }

    const targetMusicTime = Math.max(0, timeSecs - segment.startSecs);
    if (Math.abs(audio.currentTime - targetMusicTime) > MUSIC_DRIFT_RESYNC_SECS) {
      this.safeSetMediaTime(audio, targetMusicTime);
      this.resetMusicScheduleWindow();
    }

    if (audio.playbackRate !== this.playbackRate) {
      audio.playbackRate = this.playbackRate;
      this.resetMusicScheduleWindow();
    }

    if (audio.paused) {
      this.playMediaElement(audio, 'Musik');
    }

    this.scheduleMusicGainEnvelope(segmentIndex, segment, timeSecs);
  }

  private scheduleMusicGainEnvelope(
    segmentIndex: number,
    segment: MusicSegment,
    currentTimelineSecs: number,
  ): void {
    if (!this.audioCtx || !this.musicGainNode) {
      return;
    }

    // Re-schedule when entering a new segment or approaching end of previous horizon.
    const needsReschedule =
      this.lastScheduledMusicSegmentIndex !== segmentIndex ||
      currentTimelineSecs + 1.0 >= this.lastScheduledMusicUntilSecs;

    if (!needsReschedule) {
      return;
    }

    const ctxNow = this.audioCtx.currentTime;
    const rate = Math.max(0.25, this.playbackRate);
    const trackGainLinear = dbToLinear(segment.track.gainDb);
    const horizonEndSecs = Math.min(
      segment.endSecs,
      currentTimelineSecs + MUSIC_SCHEDULE_HORIZON_SECS,
    );

    const param = this.musicGainNode.gain;
    param.cancelScheduledValues(ctxNow);

    const currentGain = clamp(
      sampleCurveAt(this.duckingCurve, currentTimelineSecs) * trackGainLinear,
      0,
      2,
    );
    param.setValueAtTime(currentGain, ctxNow);

    for (const point of this.duckingCurve) {
      if (point.timeSecs <= currentTimelineSecs || point.timeSecs > horizonEndSecs) {
        continue;
      }
      const dtCtx = (point.timeSecs - currentTimelineSecs) / rate;
      const targetGain = clamp(point.gainLinear * trackGainLinear, 0, 2);
      param.linearRampToValueAtTime(targetGain, ctxNow + dtCtx);
    }

    const endDtCtx = (horizonEndSecs - currentTimelineSecs) / rate;
    if (endDtCtx > 0) {
      const endGain = clamp(
        sampleCurveAt(this.duckingCurve, horizonEndSecs) * trackGainLinear,
        0,
        2,
      );
      param.linearRampToValueAtTime(endGain, ctxNow + endDtCtx);
    }

    this.lastScheduledMusicSegmentIndex = segmentIndex;
    this.lastScheduledMusicUntilSecs = horizonEndSecs;
  }
}
