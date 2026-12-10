import { describe, expect, it } from 'vitest';
import {
  cutEdgeSnapSource,
  DEFAULT_SNAP_SOURCES,
  framesToRational,
  playheadSnapSource,
  rationalToFrames,
  recomputeCutPlanOffsets,
  secondsToFrames,
  snapTime,
  speechPauseSnapSource,
  type SnapContext,
  type SnapSource,
} from '@/services/snapping';
import type { Clip, CutEntry, CutPlan, TimeWindowMetrics } from '@/types/project';

function makeWindow(
  startSecs: number,
  endSecs: number,
  speechActivity: boolean,
): TimeWindowMetrics {
  return {
    startSecs,
    endSecs,
    sharpness: 0.8,
    meanLuma: 0.5,
    clippedBlackRatio: 0,
    clippedWhiteRatio: 0,
    shakeScore: 0.1,
    motionAmount: 0.3,
    isBlack: false,
    isFreeze: false,
    sceneChange: false,
    audioRmsDb: -18,
    speechActivity,
    endClickDetected: false,
    qualityScore: 0.85,
  };
}

function makeClip(id: string, windows: TimeWindowMetrics[] = []): Clip {
  return {
    id,
    sourcePath: `/media/${id}.mp4`,
    fileSize: 1024,
    modifiedUnixSecs: 1700000000,
    metadata: {
      durationSecs: 20,
      fpsNum: 25,
      fpsDen: 1,
      width: 1920,
      height: 1080,
      rotation: 0,
      orientation: 'landscape',
      codec: 'h264',
      bitDepth: 8,
      isHdr: false,
      hasAudio: true,
      audioSampleRate: 48000,
      audioChannels: 2,
      creationTime: null,
      cameraModel: null,
      gps: null,
    },
    thumbnails: [],
    analysis:
      windows.length > 0
        ? {
            cacheKey: {
              sourcePath: `/media/${id}.mp4`,
              fileSize: 1024,
              modifiedUnixSecs: 1700000000,
            },
            windowSecs: 0.5,
            windows,
            overallScore: 0.85,
            meanAudioRmsDb: -18,
          }
        : null,
    decision: 'keep',
    userOverridden: false,
    rejectionReasons: [],
    timelineIndex: null,
    sourceBounds: null,
    probeError: null,
  };
}

function makeEntry(
  clipId: string,
  inFrames: number,
  durationFrames: number,
  offsetFrames: number,
  fpsNum = 25,
  fpsDen = 1,
): CutEntry {
  return {
    clipId,
    sourcePath: `/media/${clipId}.mp4`,
    inPoint: framesToRational(inFrames, fpsNum, fpsDen),
    duration: framesToRational(durationFrames, fpsNum, fpsDen),
    timelineOffset: framesToRational(offsetFrames, fpsNum, fpsDen),
    gainDb: null,
    speechProtected: false,
    endClickTrimmed: false,
    locked: false,
    jCutFrames: null,
    lCutFrames: null,
    audioFadeInFrames: 0,
    audioFadeOutFrames: 0,
    skipOrMoveReason: null,
  };
}

function makePlan(entries: CutEntry[], fpsNum = 25, fpsDen = 1): CutPlan {
  const recomputed = recomputeCutPlanOffsets(entries, fpsNum, fpsDen);
  return {
    createdAt: '2026-01-01T00:00:00Z',
    seed: 42,
    timeline: {
      fpsNum,
      fpsDen,
      width: 1920,
      height: 1080,
      fcpxmlVersion: '1.9',
    },
    totalDuration: recomputed.totalDuration,
    entries: recomputed.entries,
    excludedClipIds: [],
  };
}

describe('snapping service', () => {
  it('snaps to cut edges and respects excludeEntryIndex', () => {
    const plan = makePlan([
      makeEntry('clip-a', 0, 100, 0), // 0..4s
      makeEntry('clip-b', 0, 150, 100), // 4..10s
      makeEntry('clip-c', 0, 50, 250), // 10..12s
    ]);

    const context: SnapContext = {
      cutPlan: plan,
      clipsById: {},
      playheadSecs: 99,
    };

    const hit = snapTime(3.92, context, {
      thresholdSecs: 0.15,
      sources: [cutEdgeSnapSource],
    });
    expect(hit).toEqual({
      snappedTimeSecs: 4,
      snapped: true,
      sourceId: 'cut-edge',
      snapPointSecs: 4,
    });

    const excludedHit = snapTime(
      11.95,
      { ...context, excludeEntryIndex: 2 },
      {
        thresholdSecs: 0.15,
        sources: [cutEdgeSnapSource],
      },
    );
    expect(excludedHit.snapped).toBe(false);
    expect(excludedHit.snappedTimeSecs).toBe(11.95);
  });

  it('snaps to the playhead', () => {
    const plan = makePlan([makeEntry('clip-a', 0, 250, 0)]);
    const context: SnapContext = {
      cutPlan: plan,
      clipsById: {},
      playheadSecs: 6.5,
    };

    const result = snapTime(6.42, context, {
      thresholdSecs: 0.1,
      sources: [playheadSnapSource],
    });
    expect(result).toEqual({
      snappedTimeSecs: 6.5,
      snapped: true,
      sourceId: 'playhead',
      snapPointSecs: 6.5,
    });
  });

  it('snaps to speech segment start/end mapped to timeline and clamped to visible range', () => {
    // Entry 0: 0..4s (source in=0..4s), Entry 1: 4..8s (source in=2..6s)
    const clipB = makeClip('clip-b', [
      // Speech starts before entry inPoint (1..3s) -> clamped to 2..3s -> timeline 4..5s
      makeWindow(1.0, 2.0, true),
      makeWindow(2.0, 3.0, true),
      // Non-speech gap 3..4.5s
      makeWindow(3.0, 4.5, false),
      // Contiguous speech 4.5..5.5s -> timeline 6.5..7.5s
      makeWindow(4.5, 5.0, true),
      makeWindow(5.0, 5.5, true),
      // Speech outside visible range (7..9s) -> ignored
      makeWindow(7.0, 9.0, true),
    ]);

    const plan = makePlan([
      makeEntry('clip-a', 0, 100, 0),
      makeEntry('clip-b', 50, 100, 100), // in=2s, dur=4s, offset=4s
    ]);

    const context: SnapContext = {
      cutPlan: plan,
      clipsById: { 'clip-b': clipB },
      playheadSecs: 0,
    };

    const speechPoints = speechPauseSnapSource.getSnapPoints(context);
    expect(speechPoints).toEqual([4, 5, 6.5, 7.5]);

    const hit = snapTime(6.55, context, {
      thresholdSecs: 0.1,
      sources: DEFAULT_SNAP_SOURCES,
    });
    expect(hit).toEqual({
      snappedTimeSecs: 6.5,
      snapped: true,
      sourceId: 'speech-pause',
      snapPointSecs: 6.5,
    });
  });

  it('bypasses snapping when disabled (e.g. Alt/Option held)', () => {
    const plan = makePlan([makeEntry('clip-a', 0, 100, 0)]);
    const context: SnapContext = {
      cutPlan: plan,
      clipsById: {},
      playheadSecs: 2.0,
    };

    const result = snapTime(2.01, context, {
      thresholdSecs: 0.2,
      disabled: true,
    });
    expect(result).toEqual({
      snappedTimeSecs: 2.01,
      snapped: false,
      sourceId: null,
      snapPointSecs: null,
    });
  });

  it('supports custom extensible SnapSource implementations (e.g. BeatSnapSource)', () => {
    const beatSnapSource: SnapSource = {
      id: 'music-beat',
      label: 'Musik-Beats',
      getSnapPoints: () => [0.5, 1.0, 1.5, 2.0, 2.5],
    };

    const plan = makePlan([makeEntry('clip-a', 0, 100, 0)]);
    const context: SnapContext = {
      cutPlan: plan,
      clipsById: {},
      playheadSecs: 0,
    };

    const result = snapTime(1.48, context, {
      thresholdSecs: 0.05,
      sources: [...DEFAULT_SNAP_SOURCES, beatSnapSource],
    });
    expect(result).toEqual({
      snappedTimeSecs: 1.5,
      snapped: true,
      sourceId: 'music-beat',
      snapPointSecs: 1.5,
    });
  });

  it('recomputes cut plan offsets with exact integer frame math and zero drift at 29.97fps', () => {
    const fpsNum = 30000;
    const fpsDen = 1001;

    expect(secondsToFrames(1001 / 30000, fpsNum, fpsDen)).toBe(1);
    expect(framesToRational(30, fpsNum, fpsDen)).toEqual({ num: 30030, den: 30000 });
    expect(rationalToFrames({ num: 30030, den: 30000 }, fpsNum, fpsDen)).toBe(30);

    // 200 entries of 37 frames each -> 7400 total frames, zero floating-point drift.
    const entries: CutEntry[] = Array.from({ length: 200 }, (_, index) =>
      makeEntry(`clip-${index}`, 0, 37, 0, fpsNum, fpsDen),
    );

    const recomputed = recomputeCutPlanOffsets(entries, fpsNum, fpsDen);
    expect(recomputed.entries).toHaveLength(200);
    expect(recomputed.entries[0]?.timelineOffset).toEqual({ num: 0, den: 30000 });
    expect(recomputed.entries[1]?.timelineOffset).toEqual({ num: 37 * 1001, den: 30000 });
    expect(recomputed.entries[199]?.timelineOffset).toEqual({
      num: 199 * 37 * 1001,
      den: 30000,
    });
    expect(recomputed.totalDuration).toEqual({
      num: 200 * 37 * 1001,
      den: 30000,
    });
  });
});
