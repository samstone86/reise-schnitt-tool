/**
 * Domain model TypeScript types matching `crates/cutcore` camelCase JSON schema
 * and `src-tauri` IPC event/info payloads.
 */

export const CURRENT_SCHEMA_VERSION = 1;

export type AppTab = 'import' | 'review' | 'rules' | 'export';

export type ImportSource =
  | {
      type: 'folder';
      path: string;
    }
  | {
      type: 'fcpxml';
      path: string;
    };

export type ClipDecision = 'keep' | 'favorite' | 'rejected';

export type RejectionReason =
  | 'tooShort'
  | 'tooBlurry'
  | 'tooShaky'
  | 'underexposed'
  | 'overexposed'
  | 'mostlyBlack'
  | 'mostlyFrozen'
  | 'lowOverallQuality'
  | 'probeFailed';

export interface TimeRange {
  startSecs: number;
  endSecs: number;
}

export type Orientation = 'landscape' | 'portrait' | 'square';

export interface GpsCoords {
  latitude: number;
  longitude: number;
  altitude: number | null;
}

export interface MediaMetadata {
  durationSecs: number;
  fpsNum: number;
  fpsDen: number;
  width: number;
  height: number;
  rotation: number;
  orientation: Orientation;
  codec: string;
  bitDepth: number | null;
  isHdr: boolean;
  hasAudio: boolean;
  audioSampleRate: number | null;
  audioChannels: number | null;
  creationTime: string | null;
  cameraModel: string | null;
  gps: GpsCoords | null;
  timecode?: string | null;
  timecodeFpsNum?: number | null;
  timecodeFpsDen?: number | null;
  probeVersion?: number;
}

export interface AnalysisCacheKey {
  sourcePath: string;
  fileSize: number;
  modifiedUnixSecs: number;
}

export interface TimeWindowMetrics {
  startSecs: number;
  endSecs: number;
  sharpness: number;
  meanLuma: number;
  clippedBlackRatio: number;
  clippedWhiteRatio: number;
  shakeScore: number;
  motionAmount: number;
  isBlack: boolean;
  isFreeze: boolean;
  sceneChange: boolean;
  audioRmsDb: number | null;
  speechActivity: boolean;
  endClickDetected: boolean;
  qualityScore: number;
}

export interface ClipAnalysis {
  cacheKey: AnalysisCacheKey;
  windowSecs: number;
  windows: TimeWindowMetrics[];
  overallScore: number;
  meanAudioRmsDb: number | null;
}

export type TrimMode = 'cleanEdges' | 'bestWindow';

export type SortOrder = 'chronological' | 'timelineOrder' | 'score';

export interface AudioTrimRules {
  enabled: boolean;
  speechPreRollSecs: number;
  speechSearchWindowSecs: number;
  removeEndClicks: boolean;
  protectSpeech: boolean;
}

export interface AudioNormalizationRules {
  enabled: boolean;
  targetRmsDb: number;
  maxGainDb: number;
}

export interface CutRules {
  trimMode: TrimMode;
  minClipDurationSecs: number;
  maxClipDurationSecs: number | null;
  minQualityScore: number;
  sortOrder: SortOrder;
  audioTrim: AudioTrimRules;
  audioNormalization: AudioNormalizationRules;
  seed: number;
}

export interface TimelineSettings {
  fpsNum: number;
  fpsDen: number;
  width: number;
  height: number;
  fcpxmlVersion: string;
}

export interface RationalTime {
  num: number;
  den: number;
}

export interface CutEntry {
  clipId: string;
  sourcePath: string;
  inPoint: RationalTime;
  duration: RationalTime;
  timelineOffset: RationalTime;
  gainDb: number | null;
  speechProtected: boolean;
  endClickTrimmed: boolean;
}

export interface CutPlan {
  createdAt: string;
  seed: number;
  timeline: TimelineSettings;
  totalDuration: RationalTime;
  entries: CutEntry[];
  excludedClipIds: string[];
}

export interface Clip {
  id: string;
  sourcePath: string;
  fileSize: number;
  modifiedUnixSecs: number;
  metadata: MediaMetadata | null;
  thumbnails: string[];
  analysis: ClipAnalysis | null;
  decision: ClipDecision;
  userOverridden: boolean;
  rejectionReasons: RejectionReason[];
  timelineIndex: number | null;
  sourceBounds: TimeRange | null;
  probeError: string | null;
}

export interface ProjectFile {
  schemaVersion: number;
  name: string;
  projectDir: string;
  projectFileName?: string | null;
  importSources: ImportSource[];
  clips: Clip[];
  rules: CutRules;
  timeline: TimelineSettings;
  lastCutPlan: CutPlan | null;
}

export interface AppInfo {
  version: string;
  ffmpegLicenseNotice: string;
  sidecarAvailable: boolean;
}

export interface JobProgressEvent {
  jobType: string;
  done: number;
  total: number;
  currentFile: string | null;
  cancelled: boolean;
}

export function createDefaultCutRules(): CutRules {
  return {
    trimMode: 'cleanEdges',
    minClipDurationSecs: 2.0,
    maxClipDurationSecs: 15.0,
    minQualityScore: 0.35,
    sortOrder: 'chronological',
    audioTrim: {
      enabled: true,
      speechPreRollSecs: 1.0,
      speechSearchWindowSecs: 6.0,
      removeEndClicks: true,
      protectSpeech: true,
    },
    audioNormalization: {
      enabled: true,
      targetRmsDb: -18.0,
      maxGainDb: 15.0,
    },
    seed: 42,
  };
}

export function createDefaultTimelineSettings(): TimelineSettings {
  return {
    fpsNum: 25,
    fpsDen: 1,
    width: 3840,
    height: 2160,
    fcpxmlVersion: '1.9',
  };
}
