/**
 * Domain model TypeScript types matching `crates/cutcore` camelCase JSON schema
 * and `src-tauri` IPC event/info payloads.
 */

export const CURRENT_SCHEMA_VERSION = 2;

export type AppTab = 'import' | 'review' | 'rules' | 'timeline' | 'export';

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

export interface VisualSignature {
  rgbHistogram: number[];
  dhash: number;
}

export interface ClipAnalysis {
  cacheKey: AnalysisCacheKey;
  windowSecs: number;
  windows: TimeWindowMetrics[];
  overallScore: number;
  meanAudioRmsDb: number | null;
  visualSignature?: VisualSignature | null;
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

export interface CameraOffset {
  cameraKey: string;
  offsetSecs: number;
}

export interface CameraGroupSummary {
  cameraKey: string;
  clipCount: number;
  earliestUtc: string | null;
  latestUtc: string | null;
  currentOffsetSecs: number;
  suggestedOffsetSecs: number | null;
}

export type VarietyPreset = 'calm' | 'balanced' | 'dynamic';

export interface VarietyRules {
  preset: VarietyPreset;
  similarityWeight: number;
  motionAlternationWeight: number;
  maxConsecutiveSameCameraLocation: number;
  preferWideOnLocationChange: boolean;
  burstWindowSecs: number;
}

export const VARIETY_PRESET_DEFAULTS: Record<VarietyPreset, VarietyRules> = {
  calm: {
    preset: 'calm',
    similarityWeight: 0.25,
    motionAlternationWeight: 0.2,
    maxConsecutiveSameCameraLocation: 4,
    preferWideOnLocationChange: true,
    burstWindowSecs: 6.0,
  },
  balanced: {
    preset: 'balanced',
    similarityWeight: 0.5,
    motionAlternationWeight: 0.4,
    maxConsecutiveSameCameraLocation: 2,
    preferWideOnLocationChange: true,
    burstWindowSecs: 10.0,
  },
  dynamic: {
    preset: 'dynamic',
    similarityWeight: 0.85,
    motionAlternationWeight: 0.75,
    maxConsecutiveSameCameraLocation: 1,
    preferWideOnLocationChange: true,
    burstWindowSecs: 15.0,
  },
};

export interface JlCutRules {
  enabled: boolean;
  defaultJFrames: number;
  defaultLFrames: number;
  fadeFrames: number;
}

export interface MusicTrack {
  id: string;
  sourcePath: string;
  durationSecs: number;
  gainDb: number;
  beatsSecs?: number[];
}

export interface MusicRules {
  enabled: boolean;
  fadeInSecs: number;
  fadeOutSecs: number;
  crossfadeSecs: number;
  duckingEnabled: boolean;
  duckDb: number;
  duckLeadInSecs: number;
  duckHoldOutSecs: number;
  duckRampSecs: number;
  gapBridgeSecs: number;
  nonSpeechClipGainDb: number;
}

export type DuckingFallbackMode = 'keyframes' | 'segmented' | 'markersOnly';

export interface ExportOptions {
  includeJlCuts: boolean;
  includeMusic: boolean;
  includeDucking: boolean;
  duckingFallbackMode: DuckingFallbackMode;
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
  variety?: VarietyRules;
  jlCuts?: JlCutRules;
  music?: MusicRules;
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
  locked: boolean;
  jCutFrames: number | null;
  lCutFrames: number | null;
  audioFadeInFrames: number;
  audioFadeOutFrames: number;
  skipOrMoveReason: string | null;
}

export interface CutPlan {
  createdAt: string;
  seed: number;
  timeline: TimelineSettings;
  totalDuration: RationalTime;
  entries: CutEntry[];
  excludedClipIds: string[];
  skippedClipReasons?: Record<string, string>;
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
  cameraOffsets: CameraOffset[];
  musicTracks: MusicTrack[];
  exportOptions: ExportOptions;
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

export interface AudioPeaks {
  sampleRateHz: number;
  peaksPerSec: number;
  durationSecs: number;
  values: number[];
}

export interface ProxyEntry {
  clipId: string;
  proxyPath: string;
  encoderUsed: string;
  cached: boolean;
}

export interface ProxyFailure {
  clipId: string;
  reason: string;
}

export interface ProxyGenerationResult {
  entries: ProxyEntry[];
  generated: number;
  reused: number;
  failed: ProxyFailure[];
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
    variety: { ...VARIETY_PRESET_DEFAULTS.balanced },
    jlCuts: {
      enabled: false,
      defaultJFrames: 10,
      defaultLFrames: 10,
      fadeFrames: 3,
    },
    music: {
      enabled: false,
      fadeInSecs: 1.5,
      fadeOutSecs: 2.0,
      crossfadeSecs: 2.0,
      duckingEnabled: true,
      duckDb: -18.0,
      duckLeadInSecs: 0.3,
      duckHoldOutSecs: 0.5,
      duckRampSecs: 0.3,
      gapBridgeSecs: 1.5,
      nonSpeechClipGainDb: -6.0,
    },
  };
}

export function createDefaultExportOptions(): ExportOptions {
  return {
    includeJlCuts: true,
    includeMusic: true,
    includeDucking: true,
    duckingFallbackMode: 'keyframes',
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
