import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createPinia, setActivePinia } from 'pinia';
import { framesToRational, recomputeCutPlanOffsets } from '@/services/snapping';
import { useProjectStore } from '@/stores/projectStore';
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
import {
  CURRENT_SCHEMA_VERSION,
  createDefaultCutRules,
  createDefaultExportOptions,
  createDefaultTimelineSettings,
  type Clip,
  type CutEntry,
  type CutPlan,
  type ProjectFile,
} from '@/types/project';

function makeClip(id: string, durationSecs = 10, startBound?: number, endBound?: number): Clip {
  return {
    id,
    sourcePath: `/media/${id}.mp4`,
    fileSize: 2048,
    modifiedUnixSecs: 1700000000,
    metadata: {
      durationSecs,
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
    analysis: null,
    decision: 'keep',
    userOverridden: false,
    rejectionReasons: [],
    timelineIndex: null,
    sourceBounds:
      startBound !== undefined && endBound !== undefined
        ? { startSecs: startBound, endSecs: endBound }
        : null,
    probeError: null,
  };
}

function makeEntry(clipId: string, inFrames: number, durationFrames: number): CutEntry {
  return {
    clipId,
    sourcePath: `/media/${clipId}.mp4`,
    inPoint: framesToRational(inFrames, 25, 1),
    duration: framesToRational(durationFrames, 25, 1),
    timelineOffset: framesToRational(0, 25, 1),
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

function makeInitialPlan(): CutPlan {
  const timeline = createDefaultTimelineSettings();
  const entries = [
    makeEntry('clip-1', 25, 100), // in=1s, dur=4s
    makeEntry('clip-2', 50, 75), // in=2s, dur=3s
    makeEntry('clip-3', 0, 50), // in=0s, dur=2s
  ];
  const recomputed = recomputeCutPlanOffsets(entries, timeline.fpsNum, timeline.fpsDen);
  return {
    createdAt: '2026-01-01T00:00:00Z',
    seed: 42,
    timeline,
    totalDuration: recomputed.totalDuration,
    entries: recomputed.entries,
    excludedClipIds: ['clip-4'],
  };
}

function makeProject(plan: CutPlan): ProjectFile {
  return {
    schemaVersion: CURRENT_SCHEMA_VERSION,
    name: 'Test Project',
    projectDir: '/tmp/test-project',
    importSources: [],
    clips: [
      makeClip('clip-1', 12),
      makeClip('clip-2', 10),
      makeClip('clip-3', 8),
      makeClip('clip-4', 6),
    ],
    rules: createDefaultCutRules(),
    timeline: createDefaultTimelineSettings(),
    lastCutPlan: plan,
    cameraOffsets: [],
    musicTracks: [],
    exportOptions: createDefaultExportOptions(),
  };
}

describe('timelineHistoryStore', () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    const projectStore = useProjectStore();
    projectStore.project = makeProject(makeInitialPlan());
  });

  it('executes, undoes, and redoes TrimEntryCommand with exact offset restoration', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();
    const initialSnapshot = JSON.stringify(projectStore.project?.lastCutPlan);

    history.execute(createTrimEntryCommand(0, 50, 100, 0, 300, 25, 1));

    const trimmedPlan = projectStore.project?.lastCutPlan;
    expect(trimmedPlan?.entries[0]?.inPoint).toEqual({ num: 50, den: 25 });
    expect(trimmedPlan?.entries[0]?.duration).toEqual({ num: 50, den: 25 });
    expect(trimmedPlan?.entries[1]?.timelineOffset).toEqual({ num: 50, den: 25 });
    expect(trimmedPlan?.totalDuration).toEqual({ num: 175, den: 25 });
    expect(history.canUndo).toBe(true);
    expect(history.canRedo).toBe(false);
    expect(history.lastUndoLabel).toBe('Clip trimmen');

    history.undo();
    expect(JSON.stringify(projectStore.project?.lastCutPlan)).toBe(initialSnapshot);
    expect(history.canUndo).toBe(false);
    expect(history.canRedo).toBe(true);
    expect(history.lastRedoLabel).toBe('Clip trimmen');

    history.redo();
    expect(projectStore.project?.lastCutPlan?.totalDuration).toEqual({ num: 175, den: 25 });
    expect(history.canUndo).toBe(true);
    expect(history.canRedo).toBe(false);
  });

  it('executes and undoes SlipEntryCommand clamped to source bounds', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();

    // Entry 1: in=50, dur=75, maxBound=150 -> max start is 75, delta +50 clamps to 75
    history.execute(createSlipEntryCommand(1, 50, 0, 150, 25, 1));
    expect(projectStore.project?.lastCutPlan?.entries[1]?.inPoint).toEqual({ num: 75, den: 25 });
    expect(projectStore.project?.lastCutPlan?.entries[1]?.duration).toEqual({ num: 75, den: 25 });

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries[1]?.inPoint).toEqual({ num: 50, den: 25 });
  });

  it('executes and undoes ReorderEntryCommand with recomputed offsets', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();

    history.execute(createReorderEntryCommand(0, 2, 25, 1));
    const plan = projectStore.project?.lastCutPlan;
    expect(plan?.entries.map((e) => e.clipId)).toEqual(['clip-2', 'clip-3', 'clip-1']);
    expect(plan?.entries[0]?.timelineOffset).toEqual({ num: 0, den: 25 });
    expect(plan?.entries[1]?.timelineOffset).toEqual({ num: 75, den: 25 });
    expect(plan?.entries[2]?.timelineOffset).toEqual({ num: 125, den: 25 });
    expect(plan?.totalDuration).toEqual({ num: 225, den: 25 });

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries.map((e) => e.clipId)).toEqual([
      'clip-1',
      'clip-2',
      'clip-3',
    ]);
  });

  it('executes and undoes RemoveEntryCommand', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();

    history.execute(createRemoveEntryCommand(1, 25, 1));
    const plan = projectStore.project?.lastCutPlan;
    expect(plan?.entries.map((e) => e.clipId)).toEqual(['clip-1', 'clip-3']);
    expect(plan?.entries[1]?.timelineOffset).toEqual({ num: 100, den: 25 });
    expect(plan?.totalDuration).toEqual({ num: 150, den: 25 });
    expect(plan?.excludedClipIds).toContain('clip-2');

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries.map((e) => e.clipId)).toEqual([
      'clip-1',
      'clip-2',
      'clip-3',
    ]);
    expect(projectStore.project?.lastCutPlan?.excludedClipIds).not.toContain('clip-2');
  });

  it('executes and undoes InsertClipCommand', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();
    const timeline = createDefaultTimelineSettings();
    const clip4 = makeClip('clip-4', 6, 1, 5); // 4s available, starting at 1s

    history.execute(createInsertClipCommand(clip4, 1, timeline, 2.0));
    const plan = projectStore.project?.lastCutPlan;
    expect(plan?.entries.map((e) => e.clipId)).toEqual(['clip-1', 'clip-4', 'clip-2', 'clip-3']);
    expect(plan?.entries[1]?.inPoint).toEqual({ num: 25, den: 25 });
    expect(plan?.entries[1]?.duration).toEqual({ num: 50, den: 25 });
    expect(plan?.entries[2]?.timelineOffset).toEqual({ num: 150, den: 25 });
    expect(plan?.totalDuration).toEqual({ num: 275, den: 25 });
    expect(plan?.excludedClipIds).not.toContain('clip-4');

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries.map((e) => e.clipId)).toEqual([
      'clip-1',
      'clip-2',
      'clip-3',
    ]);
    expect(projectStore.project?.lastCutPlan?.excludedClipIds).toContain('clip-4');
  });

  it('executes and undoes ReplaceClipCommand', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();
    const timeline = createDefaultTimelineSettings();
    const replacement = makeClip('clip-4', 2); // shorter than clip-1 (4s) -> clamped to 2s (50 frames)

    history.execute(createReplaceClipCommand(0, replacement, timeline));
    const plan = projectStore.project?.lastCutPlan;
    expect(plan?.entries[0]?.clipId).toBe('clip-4');
    expect(plan?.entries[0]?.duration).toEqual({ num: 50, den: 25 });
    expect(plan?.entries[1]?.timelineOffset).toEqual({ num: 50, den: 25 });
    expect(plan?.totalDuration).toEqual({ num: 175, den: 25 });
    expect(plan?.excludedClipIds).toContain('clip-1');
    expect(plan?.excludedClipIds).not.toContain('clip-4');

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries[0]?.clipId).toBe('clip-1');
    expect(projectStore.project?.lastCutPlan?.totalDuration).toEqual({ num: 225, den: 25 });
  });

  it('executes and undoes ToggleLockCommand and AdjustJlCutCommand', () => {
    const projectStore = useProjectStore();
    const history = useTimelineHistoryStore();

    history.execute(createToggleLockCommand(0));
    expect(projectStore.project?.lastCutPlan?.entries[0]?.locked).toBe(true);

    history.execute(createAdjustJlCutCommand(0, 12, 8));
    expect(projectStore.project?.lastCutPlan?.entries[0]?.jCutFrames).toBe(12);
    expect(projectStore.project?.lastCutPlan?.entries[0]?.lCutFrames).toBe(8);

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries[0]?.jCutFrames).toBeNull();
    expect(projectStore.project?.lastCutPlan?.entries[0]?.lCutFrames).toBeNull();

    history.undo();
    expect(projectStore.project?.lastCutPlan?.entries[0]?.locked).toBe(false);
  });

  it('clears redo stack on new execute, clears stacks on clear(), and invokes persister', () => {
    const history = useTimelineHistoryStore();
    const persister = vi.fn();
    history.registerPlanPersister(persister);

    history.execute(createToggleLockCommand(0));
    history.execute(createAdjustJlCutCommand(1, 5, 10));
    expect(persister).toHaveBeenCalledTimes(2);

    history.undo();
    expect(history.canRedo).toBe(true);
    expect(persister).toHaveBeenCalledTimes(3);

    // Executing a new command clears redo stack.
    history.execute(createToggleLockCommand(2));
    expect(history.canRedo).toBe(false);
    expect(history.lastRedoLabel).toBeNull();
    expect(persister).toHaveBeenCalledTimes(4);

    history.clear();
    expect(history.canUndo).toBe(false);
    expect(history.canRedo).toBe(false);
    expect(history.lastUndoLabel).toBeNull();

    history.registerPlanPersister(null);
  });

  it('enforces max undo stack depth of 100', () => {
    const history = useTimelineHistoryStore();

    for (let i = 0; i < 110; i += 1) {
      history.execute(createToggleLockCommand(0));
    }

    expect(history.undoStack).toHaveLength(100);
  });
});
