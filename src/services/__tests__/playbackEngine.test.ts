import { describe, expect, it } from 'vitest';
import { computeDuckingCurve, type DuckingPoint } from '@/services/playbackEngine';
import type { Clip, CutPlan, MusicRules, TimeWindowMetrics } from '@/types/project';

function createWindow(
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
    motionAmount: 0.2,
    isBlack: false,
    isFreeze: false,
    sceneChange: false,
    audioRmsDb: speechActivity ? -16 : -40,
    speechActivity,
    endClickDetected: false,
    qualityScore: 0.8,
  };
}

function createClip(id: string, windows: TimeWindowMetrics[]): Clip {
  return {
    id,
    sourcePath: `/clips/${id}.mp4`,
    fileSize: 1024,
    modifiedUnixSecs: 1_700_000_000,
    metadata: null,
    thumbnails: [],
    analysis: {
      cacheKey: {
        sourcePath: `/clips/${id}.mp4`,
        fileSize: 1024,
        modifiedUnixSecs: 1_700_000_000,
      },
      windowSecs: 1,
      windows,
      overallScore: 0.8,
      meanAudioRmsDb: -20,
    },
    decision: 'keep',
    userOverridden: false,
    rejectionReasons: [],
    timelineIndex: 0,
    sourceBounds: null,
    probeError: null,
  };
}

function createCutPlan(durationSecs: number, clipId = 'clip-1'): CutPlan {
  const fps = 25;
  const frames = Math.round(durationSecs * fps);
  return {
    createdAt: '2026-01-01T00:00:00Z',
    seed: 42,
    timeline: {
      fpsNum: fps,
      fpsDen: 1,
      width: 1920,
      height: 1080,
      fcpxmlVersion: '1.9',
    },
    totalDuration: { num: frames, den: fps },
    entries:
      durationSecs > 0
        ? [
            {
              clipId,
              sourcePath: `/clips/${clipId}.mp4`,
              inPoint: { num: 0, den: fps },
              duration: { num: frames, den: fps },
              timelineOffset: { num: 0, den: fps },
              gainDb: null,
              speechProtected: false,
              endClickTrimmed: false,
              locked: false,
              jCutFrames: null,
              lCutFrames: null,
              audioFadeInFrames: 3,
              audioFadeOutFrames: 3,
              skipOrMoveReason: null,
            },
          ]
        : [],
    excludedClipIds: [],
  };
}

function createMusicRules(overrides: Partial<MusicRules> = {}): MusicRules {
  return {
    enabled: true,
    fadeInSecs: 0,
    fadeOutSecs: 0,
    crossfadeSecs: 2,
    duckingEnabled: true,
    duckDb: -18,
    duckLeadInSecs: 0.3,
    duckHoldOutSecs: 0.5,
    duckRampSecs: 0.3,
    gapBridgeSecs: 1.5,
    nonSpeechClipGainDb: -6,
    ...overrides,
  };
}

function sampleGainAt(curve: DuckingPoint[], timeSecs: number): number {
  const first = curve[0];
  const last = curve[curve.length - 1];
  if (!first || !last) {
    return 1;
  }
  if (timeSecs <= first.timeSecs) {
    return first.gainLinear;
  }
  if (timeSecs >= last.timeSecs) {
    return last.gainLinear;
  }
  for (let i = 0; i < curve.length - 1; i += 1) {
    const a = curve[i];
    const b = curve[i + 1];
    if (a && b && timeSecs >= a.timeSecs && timeSecs <= b.timeSecs) {
      const span = b.timeSecs - a.timeSecs;
      if (span <= 1e-6) {
        return b.gainLinear;
      }
      const ratio = (timeSecs - a.timeSecs) / span;
      return a.gainLinear + (b.gainLinear - a.gainLinear) * ratio;
    }
  }
  return last.gainLinear;
}

describe('computeDuckingCurve', () => {
  it('returns an empty array for null or zero-duration cut plans', () => {
    const rules = createMusicRules();
    expect(computeDuckingCurve(null, {}, rules)).toEqual([]);
    expect(computeDuckingCurve(createCutPlan(0), {}, rules)).toEqual([]);
  });

  it('returns flat unity gain when music is disabled', () => {
    const plan = createCutPlan(12);
    const clip = createClip('clip-1', [createWindow(4, 7, true)]);
    const rules = createMusicRules({
      enabled: false,
      fadeInSecs: 2,
      fadeOutSecs: 2,
      duckingEnabled: true,
    });

    const curve = computeDuckingCurve(plan, { 'clip-1': clip }, rules);
    expect(curve).toEqual([
      { timeSecs: 0, gainLinear: 1 },
      { timeSecs: 12, gainLinear: 1 },
    ]);
  });

  it('produces fade-in and fade-out keypoints only when ducking is disabled', () => {
    const plan = createCutPlan(10);
    const clip = createClip('clip-1', [createWindow(4, 6, true)]);
    const rules = createMusicRules({
      enabled: true,
      duckingEnabled: false,
      fadeInSecs: 1.5,
      fadeOutSecs: 2.0,
    });

    const curve = computeDuckingCurve(plan, { 'clip-1': clip }, rules);
    expect(curve).toEqual([
      { timeSecs: 0, gainLinear: 0 },
      { timeSecs: 1.5, gainLinear: 1 },
      { timeSecs: 8, gainLinear: 1 },
      { timeSecs: 10, gainLinear: 0 },
    ]);
  });

  it('produces lead-in, ramp-down to duckDb, hold-out, and ramp-up around a speech interval', () => {
    const plan = createCutPlan(12);
    const clip = createClip('clip-1', [createWindow(4, 6, true)]);
    const rules = createMusicRules({
      duckDb: -18,
      duckLeadInSecs: 0.3,
      duckHoldOutSecs: 0.5,
      duckRampSecs: 0.3,
      gapBridgeSecs: 1.5,
    });
    const expectedDuckLinear = Math.pow(10, -18 / 20);

    const curve = computeDuckingCurve(plan, { 'clip-1': clip }, rules);

    // Speech [4.0, 6.0] -> lead-in 3.7, hold-out 6.5 -> ramps at 3.4..3.7 and 6.5..6.8
    expect(sampleGainAt(curve, 0)).toBeCloseTo(1, 4);
    expect(sampleGainAt(curve, 3.4)).toBeCloseTo(1, 4);
    expect(sampleGainAt(curve, 3.55)).toBeCloseTo((1 + expectedDuckLinear) / 2, 3);
    expect(sampleGainAt(curve, 3.7)).toBeCloseTo(expectedDuckLinear, 4);
    expect(sampleGainAt(curve, 5.0)).toBeCloseTo(expectedDuckLinear, 4);
    expect(sampleGainAt(curve, 6.5)).toBeCloseTo(expectedDuckLinear, 4);
    expect(sampleGainAt(curve, 6.65)).toBeCloseTo((1 + expectedDuckLinear) / 2, 3);
    expect(sampleGainAt(curve, 6.8)).toBeCloseTo(1, 4);
    expect(sampleGainAt(curve, 12)).toBeCloseTo(1, 4);
  });

  it('bridges short gaps (< gapBridgeSecs) between speech intervals without pumping', () => {
    const plan = createCutPlan(15);
    // Two speech intervals [3, 5] and [6.2, 8] -> 1.2s gap < 1.5s gapBridgeSecs
    const clip = createClip('clip-1', [createWindow(3, 5, true), createWindow(6.2, 8, true)]);
    const rules = createMusicRules({
      duckDb: -18,
      duckLeadInSecs: 0.3,
      duckHoldOutSecs: 0.5,
      duckRampSecs: 0.3,
      gapBridgeSecs: 1.5,
    });
    const expectedDuckLinear = Math.pow(10, -18 / 20);

    const curve = computeDuckingCurve(plan, { 'clip-1': clip }, rules);

    // Stays continuously ducked across the short gap at 5.6s
    expect(sampleGainAt(curve, 3.0)).toBeCloseTo(expectedDuckLinear, 4);
    expect(sampleGainAt(curve, 5.6)).toBeCloseTo(expectedDuckLinear, 4);
    expect(sampleGainAt(curve, 8.0)).toBeCloseTo(expectedDuckLinear, 4);
    // Returns to full volume after hold-out + ramp (8.0 + 0.5 + 0.3 = 8.8)
    expect(sampleGainAt(curve, 9.0)).toBeCloseTo(1, 4);
  });

  it('returns to full volume between speech intervals separated by a long gap (> gapBridgeSecs)', () => {
    const plan = createCutPlan(16);
    // Two speech intervals [2, 4] and [7.5, 9.5] -> 3.5s gap > 1.5s gapBridgeSecs
    const clip = createClip('clip-1', [createWindow(2, 4, true), createWindow(7.5, 9.5, true)]);
    const rules = createMusicRules({
      duckDb: -18,
      duckLeadInSecs: 0.3,
      duckHoldOutSecs: 0.5,
      duckRampSecs: 0.3,
      gapBridgeSecs: 1.5,
    });
    const expectedDuckLinear = Math.pow(10, -18 / 20);

    const curve = computeDuckingCurve(plan, { 'clip-1': clip }, rules);

    // First interval ducked
    expect(sampleGainAt(curve, 3.0)).toBeCloseTo(expectedDuckLinear, 4);
    // Full volume in the long gap between (4 + 0.5 + 0.3 = 4.8) and (7.5 - 0.3 - 0.3 = 6.9)
    expect(sampleGainAt(curve, 5.8)).toBeCloseTo(1, 4);
    // Second interval ducked
    expect(sampleGainAt(curve, 8.5)).toBeCloseTo(expectedDuckLinear, 4);
    // Full volume again at end
    expect(sampleGainAt(curve, 12.0)).toBeCloseTo(1, 4);
  });
});
