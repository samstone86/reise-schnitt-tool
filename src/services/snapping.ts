import { rationalToSecs } from '@/services/playbackEngine';
import type { Clip, CutEntry, CutPlan, RationalTime } from '@/types/project';

const SPEECH_MERGE_EPSILON_SECS = 1e-6;

export interface SnapContext {
  cutPlan: CutPlan;
  clipsById: Record<string, Clip>;
  playheadSecs: number;
  excludeEntryIndex?: number;
}

export interface SnapSource {
  id: string;
  label?: string;
  getSnapPoints(context: SnapContext): number[];
}

export interface SnapResult {
  snappedTimeSecs: number;
  snapped: boolean;
  sourceId: string | null;
  snapPointSecs: number | null;
}

export interface SnapOptions {
  thresholdSecs: number;
  disabled?: boolean;
  sources?: SnapSource[];
}

interface SpeechInterval {
  startSecs: number;
  endSecs: number;
}

function normalizeZero(value: number): number {
  return value === 0 ? 0 : value;
}

/**
 * Converts a duration or timestamp in seconds to the nearest integer frame count
 * at the given rational frame rate (`fpsNum / fpsDen`).
 */
export function secondsToFrames(secs: number, fpsNum: number, fpsDen: number): number {
  if (!Number.isFinite(secs) || fpsNum <= 0 || fpsDen <= 0) {
    return 0;
  }
  return normalizeZero(Math.round((secs * fpsNum) / fpsDen));
}

/**
 * Converts an integer frame count to an exact `RationalTime` at `fpsNum / fpsDen`.
 */
export function framesToRational(frames: number, fpsNum: number, fpsDen: number): RationalTime {
  const safeFpsNum = fpsNum > 0 ? Math.round(fpsNum) : 25;
  const safeFpsDen = fpsDen > 0 ? Math.round(fpsDen) : 1;
  const safeFrames = Number.isFinite(frames) ? Math.round(frames) : 0;
  return {
    num: normalizeZero(safeFrames * safeFpsDen),
    den: safeFpsNum,
  };
}

/**
 * Converts a `RationalTime` value to the nearest integer frame count
 * at the given rational frame rate (`fpsNum / fpsDen`).
 */
export function rationalToFrames(rt: RationalTime, fpsNum: number, fpsDen: number): number {
  if (
    !Number.isFinite(rt.num) ||
    !Number.isFinite(rt.den) ||
    rt.den <= 0 ||
    fpsNum <= 0 ||
    fpsDen <= 0
  ) {
    return 0;
  }
  return normalizeZero(Math.round((rt.num * fpsNum) / (rt.den * fpsDen)));
}

/**
 * Recomputes `timelineOffset` for every entry and the overall `totalDuration`
 * using exact integer frame accumulation (zero floating-point drift).
 */
export function recomputeCutPlanOffsets(
  entries: CutEntry[],
  fpsNum: number,
  fpsDen: number,
): { entries: CutEntry[]; totalDuration: RationalTime } {
  let cursorFrames = 0;

  const updatedEntries: CutEntry[] = entries.map((entry) => {
    const durationFrames = Math.max(0, rationalToFrames(entry.duration, fpsNum, fpsDen));
    const timelineOffset = framesToRational(cursorFrames, fpsNum, fpsDen);
    cursorFrames += durationFrames;
    return {
      ...entry,
      inPoint: { ...entry.inPoint },
      duration: { ...entry.duration },
      timelineOffset,
    };
  });

  return {
    entries: updatedEntries,
    totalDuration: framesToRational(cursorFrames, fpsNum, fpsDen),
  };
}

function mergeSpeechWindows(clip: Clip | undefined): SpeechInterval[] {
  const windows = clip?.analysis?.windows;
  if (!windows || windows.length === 0) {
    return [];
  }

  const speechWindows = windows
    .filter((win) => win.speechActivity && win.endSecs > win.startSecs)
    .map((win) => ({ startSecs: win.startSecs, endSecs: win.endSecs }))
    .sort((a, b) => a.startSecs - b.startSecs);

  if (speechWindows.length === 0) {
    return [];
  }

  const first = speechWindows[0];
  if (!first) {
    return [];
  }

  const merged: SpeechInterval[] = [{ startSecs: first.startSecs, endSecs: first.endSecs }];
  for (let i = 1; i < speechWindows.length; i += 1) {
    const next = speechWindows[i];
    const prev = merged[merged.length - 1];
    if (!next || !prev) {
      continue;
    }
    if (next.startSecs <= prev.endSecs + SPEECH_MERGE_EPSILON_SECS) {
      prev.endSecs = Math.max(prev.endSecs, next.endSecs);
    } else {
      merged.push({ startSecs: next.startSecs, endSecs: next.endSecs });
    }
  }

  return merged;
}

/**
 * Snap source emitting the timeline start and end of every entry in the cut plan,
 * skipping `context.excludeEntryIndex` when provided.
 */
export const cutEdgeSnapSource: SnapSource = {
  id: 'cut-edge',
  label: 'Schnittkanten',
  getSnapPoints(context: SnapContext): number[] {
    const points: number[] = [];
    const { entries } = context.cutPlan;
    for (let i = 0; i < entries.length; i += 1) {
      if (context.excludeEntryIndex !== undefined && i === context.excludeEntryIndex) {
        continue;
      }
      const entry = entries[i];
      if (!entry) {
        continue;
      }
      const startSecs = rationalToSecs(entry.timelineOffset);
      const durationSecs = rationalToSecs(entry.duration);
      points.push(startSecs);
      if (durationSecs > 0) {
        points.push(startSecs + durationSecs);
      }
    }
    return points;
  },
};

/**
 * Snap source emitting the current playhead timestamp.
 */
export const playheadSnapSource: SnapSource = {
  id: 'playhead',
  label: 'Playhead',
  getSnapPoints(context: SnapContext): number[] {
    return Number.isFinite(context.playheadSecs) ? [context.playheadSecs] : [];
  },
};

/**
 * Snap source emitting timeline-mapped speech segment start/end boundaries
 * derived from `clip.analysis.windows` (`speechActivity`), clamped to each entry's visible range.
 */
export const speechPauseSnapSource: SnapSource = {
  id: 'speech-pause',
  label: 'Sprachpausen',
  getSnapPoints(context: SnapContext): number[] {
    const points: number[] = [];
    for (const entry of context.cutPlan.entries) {
      const entryStartSecs = rationalToSecs(entry.timelineOffset);
      const entryDurationSecs = rationalToSecs(entry.duration);
      if (entryDurationSecs <= 0) {
        continue;
      }
      const entryInSecs = rationalToSecs(entry.inPoint);
      const entryOutSecs = entryInSecs + entryDurationSecs;
      const speechSegments = mergeSpeechWindows(context.clipsById[entry.clipId]);

      for (const segment of speechSegments) {
        const clampedStart = Math.max(segment.startSecs, entryInSecs);
        const clampedEnd = Math.min(segment.endSecs, entryOutSecs);
        if (clampedEnd > clampedStart) {
          points.push(entryStartSecs + (clampedStart - entryInSecs));
          points.push(entryStartSecs + (clampedEnd - entryInSecs));
        }
      }
    }
    return points;
  },
};

export const DEFAULT_SNAP_SOURCES: SnapSource[] = [
  cutEdgeSnapSource,
  playheadSnapSource,
  speechPauseSnapSource,
];

/**
 * Snaps `targetTimeSecs` to the nearest point emitted by the configured `SnapSource`s
 * within `options.thresholdSecs`. Returns unsnapped immediately when `options.disabled` is true.
 */
export function snapTime(
  targetTimeSecs: number,
  context: SnapContext,
  options: SnapOptions,
): SnapResult {
  if (
    options.disabled ||
    !Number.isFinite(targetTimeSecs) ||
    !Number.isFinite(options.thresholdSecs) ||
    options.thresholdSecs <= 0
  ) {
    return {
      snappedTimeSecs: targetTimeSecs,
      snapped: false,
      sourceId: null,
      snapPointSecs: null,
    };
  }

  const sources = options.sources ?? DEFAULT_SNAP_SOURCES;
  let bestDistance = Number.POSITIVE_INFINITY;
  let bestPoint: number | null = null;
  let bestSourceId: string | null = null;

  for (const source of sources) {
    const points = source.getSnapPoints(context);
    for (const point of points) {
      if (!Number.isFinite(point)) {
        continue;
      }
      const distance = Math.abs(point - targetTimeSecs);
      if (distance <= options.thresholdSecs && distance < bestDistance) {
        bestDistance = distance;
        bestPoint = point;
        bestSourceId = source.id;
      }
    }
  }

  if (bestPoint !== null) {
    return {
      snappedTimeSecs: bestPoint,
      snapped: true,
      sourceId: bestSourceId,
      snapPointSecs: bestPoint,
    };
  }

  return {
    snappedTimeSecs: targetTimeSecs,
    snapped: false,
    sourceId: null,
    snapPointSecs: null,
  };
}
