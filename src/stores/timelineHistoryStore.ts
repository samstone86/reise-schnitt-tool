import { computed, ref } from 'vue';
import { defineStore } from 'pinia';
import {
  framesToRational,
  rationalToFrames,
  recomputeCutPlanOffsets,
  secondsToFrames,
} from '@/services/snapping';
import { useProjectStore } from '@/stores/projectStore';
import type { Clip, CutEntry, CutPlan, TimelineSettings } from '@/types/project';

const MAX_HISTORY_DEPTH = 100;
const FALLBACK_INSERT_DURATION_SECS = 3.0;

export interface TimelineCommand {
  label: string;
  execute(plan: CutPlan): CutPlan;
  undo(plan: CutPlan): CutPlan;
}

function clampInt(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

function cloneCutEntry(entry: CutEntry): CutEntry {
  return {
    ...entry,
    inPoint: { num: entry.inPoint.num, den: entry.inPoint.den },
    duration: { num: entry.duration.num, den: entry.duration.den },
    timelineOffset: { num: entry.timelineOffset.num, den: entry.timelineOffset.den },
  };
}

function cloneCutPlan(plan: CutPlan): CutPlan {
  return {
    createdAt: plan.createdAt,
    seed: plan.seed,
    timeline: { ...plan.timeline },
    totalDuration: { num: plan.totalDuration.num, den: plan.totalDuration.den },
    entries: plan.entries.map(cloneCutEntry),
    excludedClipIds: [...plan.excludedClipIds],
  };
}

function resolveClipSourceRange(clip: Clip): { startSecs: number; durationSecs: number } {
  if (clip.sourceBounds) {
    const startSecs = Math.max(0, clip.sourceBounds.startSecs);
    const durationSecs = Math.max(0, clip.sourceBounds.endSecs - startSecs);
    return { startSecs, durationSecs };
  }
  const durationSecs = Math.max(0, clip.metadata?.durationSecs ?? 0);
  return { startSecs: 0, durationSecs };
}

function clipHasSpeech(clip: Clip): boolean {
  return Boolean(clip.analysis?.windows.some((win) => win.speechActivity));
}

function createSnapshottedCommand(
  label: string,
  apply: (clonedPlan: CutPlan) => CutPlan,
): TimelineCommand {
  let previousPlan: CutPlan | null = null;
  return {
    label,
    execute(plan: CutPlan): CutPlan {
      previousPlan = cloneCutPlan(plan);
      return apply(cloneCutPlan(plan));
    },
    undo(plan: CutPlan): CutPlan {
      return previousPlan ? cloneCutPlan(previousPlan) : cloneCutPlan(plan);
    },
  };
}

/**
 * Trims an entry's in/out source frames within `[minBoundFrames, maxBoundFrames]`
 * and recomputes downstream offsets and total duration.
 */
export function createTrimEntryCommand(
  entryIndex: number,
  newInFrames: number,
  newOutFrames: number,
  minBoundFrames: number,
  maxBoundFrames: number,
  fpsNum: number,
  fpsDen: number,
): TimelineCommand {
  return createSnapshottedCommand('Clip trimmen', (plan) => {
    const entry = plan.entries[entryIndex];
    if (!entry) {
      return plan;
    }

    const safeMin = Math.max(0, Math.round(minBoundFrames));
    const safeMax = Math.max(safeMin + 1, Math.round(maxBoundFrames));
    const clampedIn = clampInt(Math.round(newInFrames), safeMin, safeMax - 1);
    const clampedOut = clampInt(Math.round(newOutFrames), clampedIn + 1, safeMax);
    const durationFrames = Math.max(1, clampedOut - clampedIn);

    entry.inPoint = framesToRational(clampedIn, fpsNum, fpsDen);
    entry.duration = framesToRational(durationFrames, fpsNum, fpsDen);

    const recomputed = recomputeCutPlanOffsets(plan.entries, fpsNum, fpsDen);
    plan.entries = recomputed.entries;
    plan.totalDuration = recomputed.totalDuration;
    return plan;
  });
}

/**
 * Slips an entry's source window by `deltaFrames` while keeping timeline duration fixed,
 * clamped to `[minBoundFrames, maxBoundFrames]`.
 */
export function createSlipEntryCommand(
  entryIndex: number,
  deltaFrames: number,
  minBoundFrames: number,
  maxBoundFrames: number,
  fpsNum: number,
  fpsDen: number,
): TimelineCommand {
  return createSnapshottedCommand('Clip verschieben (Slip)', (plan) => {
    const entry = plan.entries[entryIndex];
    if (!entry) {
      return plan;
    }

    const currentInFrames = rationalToFrames(entry.inPoint, fpsNum, fpsDen);
    const durationFrames = Math.max(1, rationalToFrames(entry.duration, fpsNum, fpsDen));
    const safeMin = Math.max(0, Math.round(minBoundFrames));
    const maxStart = Math.max(safeMin, Math.round(maxBoundFrames) - durationFrames);
    const nextInFrames = clampInt(currentInFrames + Math.round(deltaFrames), safeMin, maxStart);

    entry.inPoint = framesToRational(nextInFrames, fpsNum, fpsDen);
    return plan;
  });
}

/**
 * Moves an entry from `fromIndex` to `toIndex` and recomputes all timeline offsets.
 */
export function createReorderEntryCommand(
  fromIndex: number,
  toIndex: number,
  fpsNum: number,
  fpsDen: number,
): TimelineCommand {
  return createSnapshottedCommand('Clip-Reihenfolge ändern', (plan) => {
    if (fromIndex < 0 || fromIndex >= plan.entries.length) {
      return plan;
    }
    const clampedTo = clampInt(Math.round(toIndex), 0, plan.entries.length - 1);
    if (fromIndex === clampedTo) {
      return plan;
    }

    const [moved] = plan.entries.splice(fromIndex, 1);
    if (!moved) {
      return plan;
    }
    plan.entries.splice(clampedTo, 0, moved);

    const recomputed = recomputeCutPlanOffsets(plan.entries, fpsNum, fpsDen);
    plan.entries = recomputed.entries;
    plan.totalDuration = recomputed.totalDuration;
    return plan;
  });
}

/**
 * Removes an entry at `entryIndex`, records its `clipId` in `excludedClipIds` if no
 * remaining entry references it, and recomputes timeline offsets.
 */
export function createRemoveEntryCommand(
  entryIndex: number,
  fpsNum: number,
  fpsDen: number,
): TimelineCommand {
  return createSnapshottedCommand('Clip entfernen', (plan) => {
    if (entryIndex < 0 || entryIndex >= plan.entries.length) {
      return plan;
    }

    const [removed] = plan.entries.splice(entryIndex, 1);
    if (
      removed &&
      !plan.entries.some((item) => item.clipId === removed.clipId) &&
      !plan.excludedClipIds.includes(removed.clipId)
    ) {
      plan.excludedClipIds.push(removed.clipId);
    }

    const recomputed = recomputeCutPlanOffsets(plan.entries, fpsNum, fpsDen);
    plan.entries = recomputed.entries;
    plan.totalDuration = recomputed.totalDuration;
    return plan;
  });
}

/**
 * Inserts a new `CutEntry` for `clip` at `insertIndex` and recomputes timeline offsets.
 */
export function createInsertClipCommand(
  clip: Clip,
  insertIndex: number,
  timeline: TimelineSettings,
  defaultDurationSecs?: number,
): TimelineCommand {
  return createSnapshottedCommand('Clip einfügen', (plan) => {
    const fpsNum = timeline.fpsNum > 0 ? timeline.fpsNum : 25;
    const fpsDen = timeline.fpsDen > 0 ? timeline.fpsDen : 1;
    const { startSecs, durationSecs: availableDurationSecs } = resolveClipSourceRange(clip);

    let chosenDurationSecs: number;
    if (defaultDurationSecs !== undefined && defaultDurationSecs > 0) {
      chosenDurationSecs =
        availableDurationSecs > 0
          ? Math.min(defaultDurationSecs, availableDurationSecs)
          : defaultDurationSecs;
    } else {
      chosenDurationSecs =
        availableDurationSecs > 0 ? availableDurationSecs : FALLBACK_INSERT_DURATION_SECS;
    }

    const inFrames = Math.max(0, secondsToFrames(startSecs, fpsNum, fpsDen));
    const durationFrames = Math.max(1, secondsToFrames(chosenDurationSecs, fpsNum, fpsDen));

    const newEntry: CutEntry = {
      clipId: clip.id,
      sourcePath: clip.sourcePath,
      inPoint: framesToRational(inFrames, fpsNum, fpsDen),
      duration: framesToRational(durationFrames, fpsNum, fpsDen),
      timelineOffset: framesToRational(0, fpsNum, fpsDen),
      gainDb: null,
      speechProtected: clipHasSpeech(clip),
      endClickTrimmed: false,
      locked: false,
      jCutFrames: null,
      lCutFrames: null,
      audioFadeInFrames: 0,
      audioFadeOutFrames: 0,
      skipOrMoveReason: null,
    };

    const clampedIndex = clampInt(Math.round(insertIndex), 0, plan.entries.length);
    plan.entries.splice(clampedIndex, 0, newEntry);
    plan.excludedClipIds = plan.excludedClipIds.filter((id) => id !== clip.id);

    const recomputed = recomputeCutPlanOffsets(plan.entries, fpsNum, fpsDen);
    plan.entries = recomputed.entries;
    plan.totalDuration = recomputed.totalDuration;
    return plan;
  });
}

/**
 * Replaces the entry at `entryIndex` with `replacementClip`, preserving duration
 * up to the replacement clip's available source length, and recomputes timeline offsets.
 */
export function createReplaceClipCommand(
  entryIndex: number,
  replacementClip: Clip,
  timeline: TimelineSettings,
): TimelineCommand {
  return createSnapshottedCommand('Clip ersetzen', (plan) => {
    const existing = plan.entries[entryIndex];
    if (!existing) {
      return plan;
    }

    const fpsNum = timeline.fpsNum > 0 ? timeline.fpsNum : 25;
    const fpsDen = timeline.fpsDen > 0 ? timeline.fpsDen : 1;
    const existingDurationFrames = Math.max(1, rationalToFrames(existing.duration, fpsNum, fpsDen));
    const { startSecs, durationSecs: availableDurationSecs } =
      resolveClipSourceRange(replacementClip);

    const inFrames = Math.max(0, secondsToFrames(startSecs, fpsNum, fpsDen));
    const availableFrames =
      availableDurationSecs > 0
        ? Math.max(1, secondsToFrames(availableDurationSecs, fpsNum, fpsDen))
        : existingDurationFrames;
    const nextDurationFrames = Math.min(existingDurationFrames, availableFrames);
    const previousClipId = existing.clipId;

    plan.entries[entryIndex] = {
      ...existing,
      clipId: replacementClip.id,
      sourcePath: replacementClip.sourcePath,
      inPoint: framesToRational(inFrames, fpsNum, fpsDen),
      duration: framesToRational(nextDurationFrames, fpsNum, fpsDen),
      gainDb: null,
      speechProtected: clipHasSpeech(replacementClip),
      endClickTrimmed: false,
      skipOrMoveReason: null,
    };

    plan.excludedClipIds = plan.excludedClipIds.filter((id) => id !== replacementClip.id);
    if (
      previousClipId !== replacementClip.id &&
      !plan.entries.some((item) => item.clipId === previousClipId) &&
      !plan.excludedClipIds.includes(previousClipId)
    ) {
      plan.excludedClipIds.push(previousClipId);
    }

    const recomputed = recomputeCutPlanOffsets(plan.entries, fpsNum, fpsDen);
    plan.entries = recomputed.entries;
    plan.totalDuration = recomputed.totalDuration;
    return plan;
  });
}

/**
 * Toggles the `locked` flag on the entry at `entryIndex`.
 */
export function createToggleLockCommand(entryIndex: number): TimelineCommand {
  return createSnapshottedCommand('Clip-Sperre umschalten', (plan) => {
    const entry = plan.entries[entryIndex];
    if (!entry) {
      return plan;
    }
    entry.locked = !entry.locked;
    return plan;
  });
}

/**
 * Adjusts J-cut and L-cut audio overhang frames on the entry at `entryIndex`.
 */
export function createAdjustJlCutCommand(
  entryIndex: number,
  jCutFrames: number,
  lCutFrames: number,
): TimelineCommand {
  return createSnapshottedCommand('J/L-Cut anpassen', (plan) => {
    const entry = plan.entries[entryIndex];
    if (!entry) {
      return plan;
    }
    const safeJ = Number.isFinite(jCutFrames) ? Math.max(0, Math.round(jCutFrames)) : 0;
    const safeL = Number.isFinite(lCutFrames) ? Math.max(0, Math.round(lCutFrames)) : 0;
    entry.jCutFrames = safeJ > 0 ? safeJ : null;
    entry.lCutFrames = safeL > 0 ? safeL : null;
    return plan;
  });
}

export const useTimelineHistoryStore = defineStore('timelineHistory', () => {
  const undoStack = ref<TimelineCommand[]>([]);
  const redoStack = ref<TimelineCommand[]>([]);
  let planPersister: ((plan: CutPlan) => void) | null = null;

  const canUndo = computed(() => undoStack.value.length > 0);
  const canRedo = computed(() => redoStack.value.length > 0);
  const lastUndoLabel = computed(() => undoStack.value[undoStack.value.length - 1]?.label ?? null);
  const lastRedoLabel = computed(() => redoStack.value[redoStack.value.length - 1]?.label ?? null);

  function registerPlanPersister(fn: ((plan: CutPlan) => void) | null): void {
    planPersister = fn;
  }

  function commitPlan(nextPlan: CutPlan): void {
    const projectStore = useProjectStore();
    if (!projectStore.project) {
      return;
    }
    const cloned = cloneCutPlan(nextPlan);
    projectStore.project.lastCutPlan = cloned;
    if (planPersister) {
      planPersister(cloneCutPlan(cloned));
    }
  }

  function execute(cmd: TimelineCommand): void {
    const projectStore = useProjectStore();
    const currentPlan = projectStore.project?.lastCutPlan;
    if (!currentPlan) {
      return;
    }

    const nextPlan = cmd.execute(cloneCutPlan(currentPlan));
    undoStack.value.push(cmd);
    if (undoStack.value.length > MAX_HISTORY_DEPTH) {
      undoStack.value.shift();
    }
    redoStack.value = [];
    commitPlan(nextPlan);
  }

  function undo(): void {
    const projectStore = useProjectStore();
    const currentPlan = projectStore.project?.lastCutPlan;
    if (!currentPlan) {
      return;
    }

    const cmd = undoStack.value.pop();
    if (!cmd) {
      return;
    }

    const previousPlan = cmd.undo(cloneCutPlan(currentPlan));
    redoStack.value.push(cmd);
    commitPlan(previousPlan);
  }

  function redo(): void {
    const projectStore = useProjectStore();
    const currentPlan = projectStore.project?.lastCutPlan;
    if (!currentPlan) {
      return;
    }

    const cmd = redoStack.value.pop();
    if (!cmd) {
      return;
    }

    const nextPlan = cmd.execute(cloneCutPlan(currentPlan));
    undoStack.value.push(cmd);
    if (undoStack.value.length > MAX_HISTORY_DEPTH) {
      undoStack.value.shift();
    }
    commitPlan(nextPlan);
  }

  function clear(): void {
    undoStack.value = [];
    redoStack.value = [];
  }

  return {
    undoStack,
    redoStack,
    canUndo,
    canRedo,
    lastUndoLabel,
    lastRedoLabel,
    registerPlanPersister,
    execute,
    undo,
    redo,
    clear,
  };
});
