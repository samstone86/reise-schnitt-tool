//! Version 2 domain models for Leonardo PreCut.
//!
//! All public structs and enums serialize using `camelCase` JSON keys to match
//! the TypeScript frontend contract. V1 project files (`schemaVersion: 1`) are
//! migrated transparently to V2 via `project_store::migrate_project_v1_to_v2`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Current JSON schema version written to `project.json`.
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

/// Top-level persisted project document stored in `<project_dir>/project.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    /// Schema version for forward/backward compatibility checks.
    pub schema_version: u32,
    /// Human-readable project name.
    pub name: String,
    /// Root directory containing `project-<Name>.json` (or legacy `project.json`) and `.cutcache/`.
    pub project_dir: PathBuf,
    /// Actual filename of this project document inside `project_dir` (e.g. `project-Elsas-2024.json`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file_name: Option<String>,
    /// Folders or Resolve FCPXML timelines imported into this project.
    pub import_sources: Vec<ImportSource>,
    /// All discovered clips with metadata, analysis, and user decisions.
    pub clips: Vec<Clip>,
    /// Active cutting, audio-trimming, and normalization rules.
    pub rules: CutRules,
    /// Target timeline format settings for FCPXML export.
    pub timeline: TimelineSettings,
    /// Most recently generated deterministic cut plan, if any.
    pub last_cut_plan: Option<CutPlan>,
    /// Per-camera clock offsets in seconds for multi-camera chronological alignment (V2).
    #[serde(default)]
    pub camera_offsets: Vec<CameraOffset>,
    /// Background music tracks added to the project timeline (V2).
    #[serde(default)]
    pub music_tracks: Vec<MusicTrack>,
    /// FCPXML export options for V2 features and ducking fallbacks (V2).
    #[serde(default)]
    pub export_options: ExportOptions,
}

impl ProjectFile {
    /// Creates a new empty [`ProjectFile`] with V2 defaults.
    pub fn new(name: impl Into<String>, project_dir: impl Into<PathBuf>) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            name: name.into(),
            project_dir: project_dir.into(),
            project_file_name: None,
            import_sources: Vec::new(),
            clips: Vec::new(),
            rules: CutRules::default(),
            timeline: TimelineSettings::default(),
            last_cut_plan: None,
            camera_offsets: Vec::new(),
            music_tracks: Vec::new(),
            export_options: ExportOptions::default(),
        }
    }
}

/// Per-camera clock offset in seconds for multi-camera chronological alignment.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraOffset {
    /// Camera identifier (typically make/model or fallback key).
    pub camera_key: String,
    /// Signed offset in seconds added to this camera's timestamps.
    pub offset_secs: i64,
}

/// Preset controlling how aggressively the planner optimizes visual variety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VarietyPreset {
    /// Gentle reordering that stays close to the chronological sequence.
    Calm,
    /// Balanced variety between chronology, camera/location changes, and pacing.
    #[default]
    Balanced,
    /// Stronger alternation of perspectives, motion levels, and burst thinning.
    Dynamic,
}

/// Visual variety and pacing rules used by the V2 cut planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VarietyRules {
    /// High-level preset (`Calm`, `Balanced`, `Dynamic`).
    pub preset: VarietyPreset,
    /// Penalty weight for visually similar consecutive clips (`0.0..=1.0`).
    pub similarity_weight: f32,
    /// Reward weight for alternating calm and high-motion shots (`0.0..=1.0`).
    pub motion_alternation_weight: f32,
    /// Maximum consecutive clips allowed from the same camera/location cluster.
    pub max_consecutive_same_camera_location: u32,
    /// Prefer an establishing/wide shot when transitioning to a new location.
    pub prefer_wide_on_location_change: bool,
    /// Time window in seconds for thinning near-duplicate burst recordings.
    pub burst_window_secs: f64,
}

impl VarietyRules {
    /// Returns the deterministic [`VarietyRules`] preset for `preset`.
    pub fn from_preset(preset: VarietyPreset) -> Self {
        match preset {
            VarietyPreset::Calm => Self {
                preset,
                similarity_weight: 0.25,
                motion_alternation_weight: 0.2,
                max_consecutive_same_camera_location: 4,
                prefer_wide_on_location_change: true,
                burst_window_secs: 6.0,
            },
            VarietyPreset::Balanced => Self {
                preset,
                similarity_weight: 0.5,
                motion_alternation_weight: 0.4,
                max_consecutive_same_camera_location: 2,
                prefer_wide_on_location_change: true,
                burst_window_secs: 10.0,
            },
            VarietyPreset::Dynamic => Self {
                preset,
                similarity_weight: 0.85,
                motion_alternation_weight: 0.75,
                max_consecutive_same_camera_location: 1,
                prefer_wide_on_location_change: true,
                burst_window_secs: 15.0,
            },
        }
    }
}

impl Default for VarietyRules {
    fn default() -> Self {
        Self::from_preset(VarietyPreset::Balanced)
    }
}

/// Global J/L-cut and anti-click audio fade rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JlCutRules {
    /// Master toggle for automatic J/L-cuts.
    pub enabled: bool,
    /// Default J-cut audio pre-lap in frames.
    pub default_j_frames: u32,
    /// Default L-cut audio trail-out in frames.
    pub default_l_frames: u32,
    /// Anti-click fade-in/fade-out length in frames at clip audio boundaries.
    pub fade_frames: u32,
}

impl Default for JlCutRules {
    fn default() -> Self {
        Self {
            enabled: false,
            default_j_frames: 10,
            default_l_frames: 10,
            fade_frames: 3,
        }
    }
}

/// A background music audio track placed on the project's music lane.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTrack {
    /// Stable unique identifier within the project.
    pub id: String,
    /// Absolute path to the original music file.
    pub source_path: PathBuf,
    /// Total duration of the music track in seconds.
    pub duration_secs: f64,
    /// Base volume trim in dB for this music track.
    pub gain_db: f32,
    /// Optional detected beat timestamps in seconds (reserved for V3 beat sync).
    #[serde(default)]
    pub beats_secs: Vec<f64>,
}

/// Background music and automatic speech-aware ducking rules.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicRules {
    /// Master toggle for background music track playback and export.
    pub enabled: bool,
    /// Music fade-in duration at timeline start in seconds.
    pub fade_in_secs: f64,
    /// Music fade-out duration at timeline end in seconds.
    pub fade_out_secs: f64,
    /// Crossfade duration between consecutive music tracks in seconds.
    pub crossfade_secs: f64,
    /// Enable automatic ducking of music under detected speech.
    pub ducking_enabled: bool,
    /// Target music gain in dB while ducked under speech.
    pub duck_db: f32,
    /// Lead-in time in seconds to start ducking before speech begins.
    pub duck_lead_in_secs: f64,
    /// Hold-out time in seconds to stay ducked after speech ends.
    pub duck_hold_out_secs: f64,
    /// Ramp duration in seconds for ducking down and recovering back up.
    pub duck_ramp_secs: f64,
    /// Maximum pause between speech regions in seconds to bridge without pumping.
    pub gap_bridge_secs: f64,
    /// Optional O-Ton gain offset in dB for non-speech clips when music is active.
    pub non_speech_clip_gain_db: f32,
}

impl Default for MusicRules {
    fn default() -> Self {
        Self {
            enabled: false,
            fade_in_secs: 1.5,
            fade_out_secs: 2.0,
            crossfade_secs: 2.0,
            ducking_enabled: true,
            duck_db: -18.0,
            duck_lead_in_secs: 0.3,
            duck_hold_out_secs: 0.5,
            duck_ramp_secs: 0.3,
            gap_bridge_secs: 1.5,
            non_speech_clip_gain_db: -6.0,
        }
    }
}

/// Export strategy for music ducking in DaVinci Resolve FCPXML.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuckingFallbackMode {
    /// Export volume automation via FCPXML `<keyframeAnimation>`.
    #[default]
    Keyframes,
    /// Split music clips into ducked/unducked segments with static `<adjust-volume>`.
    Segmented,
    /// Export FCPXML `<marker>` annotations only (no automated music gain changes).
    MarkersOnly,
}

/// User-selectable V2 FCPXML export options and Resolve compatibility fallbacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    /// Include detached J/L-cut audio lanes and fades in exported FCPXML.
    pub include_jl_cuts: bool,
    /// Include the background music lane in exported FCPXML.
    pub include_music: bool,
    /// Include speech-aware music ducking in exported FCPXML.
    pub include_ducking: bool,
    /// Ducking representation used for Resolve compatibility.
    pub ducking_fallback_mode: DuckingFallbackMode,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_jl_cuts: true,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::Keyframes,
        }
    }
}

/// Source from which clips were imported into a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ImportSource {
    /// Recursive folder scan of raw camera footage.
    Folder {
        /// Root folder path scanned for media files.
        path: PathBuf,
    },
    /// Existing DaVinci Resolve FCPXML timeline imported for round-trip editing.
    Fcpxml {
        /// Path to the imported `.fcpxml` file.
        path: PathBuf,
    },
}

/// A single video clip tracked in the project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Clip {
    /// Stable unique identifier within the project.
    pub id: String,
    /// Absolute path to the original source media file (never modified).
    pub source_path: PathBuf,
    /// File size in bytes at the time of import/probing.
    pub file_size: u64,
    /// File modification timestamp in Unix seconds (UTC).
    pub modified_unix_secs: i64,
    /// Technical media metadata extracted via `ffprobe`.
    pub metadata: Option<MediaMetadata>,
    /// Cached hover thumbnail image paths under `.cutcache/thumbnails/`.
    pub thumbnails: Vec<PathBuf>,
    /// Cached image and audio analysis results.
    pub analysis: Option<ClipAnalysis>,
    /// Current inclusion decision for this clip.
    pub decision: ClipDecision,
    /// Whether the user manually overrode the automatic decision.
    pub user_overridden: bool,
    /// Automatic rejection reasons explaining why a clip was flagged.
    pub rejection_reasons: Vec<RejectionReason>,
    /// Optional 0-based order index preserved from an imported Resolve FCPXML timeline.
    pub timeline_index: Option<usize>,
    /// Optional existing In/Out bounds preserved from an imported Resolve FCPXML timeline.
    pub source_bounds: Option<TimeRange>,
    /// Error message recorded if `ffprobe` failed to inspect this file.
    pub probe_error: Option<String>,
}

impl Clip {
    /// Builds the [`AnalysisCacheKey`] corresponding to this clip's current file state.
    pub fn cache_key(&self) -> AnalysisCacheKey {
        AnalysisCacheKey {
            source_path: self.source_path.clone(),
            file_size: self.file_size,
            modified_unix_secs: self.modified_unix_secs,
        }
    }
}

/// Review decision for a clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClipDecision {
    /// Include the clip in the cut plan.
    #[default]
    Keep,
    /// Highlighted favorite clip (always included unless manually changed).
    Favorite,
    /// Excluded from the cut plan.
    Rejected,
}

/// Structured reasons why a clip was automatically rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RejectionReason {
    /// Usable duration is shorter than `min_clip_duration_secs`.
    TooShort,
    /// Average sharpness fell below acceptable threshold.
    TooBlurry,
    /// Excessive camera shake detected.
    TooShaky,
    /// Footage is severely underexposed.
    Underexposed,
    /// Footage is severely overexposed / blown out.
    Overexposed,
    /// Clip consists mostly of black frames.
    MostlyBlack,
    /// Clip consists mostly of frozen / static frames.
    MostlyFrozen,
    /// Combined quality score fell below `min_quality_score`.
    LowOverallQuality,
    /// Media probing failed (unreadable or corrupt file).
    ProbeFailed,
}

/// Half-open time interval in seconds (`start_secs <= end_secs`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    /// Interval start in seconds.
    pub start_secs: f64,
    /// Interval end in seconds.
    pub end_secs: f64,
}

impl TimeRange {
    /// Returns the non-negative duration of this range in seconds.
    pub fn duration_secs(&self) -> f64 {
        (self.end_secs - self.start_secs).max(0.0)
    }

    /// Returns `true` if both endpoints are finite and `end_secs >= start_secs`.
    pub fn is_valid(&self) -> bool {
        self.start_secs.is_finite()
            && self.end_secs.is_finite()
            && self.start_secs >= 0.0
            && self.end_secs >= self.start_secs
    }
}

/// Display orientation of a video clip after applying rotation metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Orientation {
    /// Wider than tall (e.g. 16:9).
    Landscape,
    /// Taller than wide (e.g. 9:16 phone footage).
    Portrait,
    /// Equal display width and height (1:1).
    Square,
}

impl Orientation {
    /// Computes display [`Orientation`] from coded dimensions and rotation in degrees.
    pub fn from_dimensions(width: u32, height: u32, rotation: i32) -> Self {
        let normalized = rotation.rem_euclid(360);
        let (display_w, display_h) = if normalized == 90 || normalized == 270 {
            (height, width)
        } else {
            (width, height)
        };

        if display_w > display_h {
            Self::Landscape
        } else if display_h > display_w {
            Self::Portrait
        } else {
            Self::Square
        }
    }
}

/// Geographic coordinates extracted from camera metadata.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpsCoords {
    /// Latitude in decimal degrees.
    pub latitude: f64,
    /// Longitude in decimal degrees.
    pub longitude: f64,
    /// Optional altitude in meters.
    pub altitude: Option<f64>,
}

/// Current schema version for `MediaMetadata` probing; bump when new probed fields are added.
pub const CURRENT_PROBE_VERSION: u32 = 3;

/// Technical metadata extracted from a media file via `ffprobe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    /// Total stream/container duration in seconds.
    pub duration_secs: f64,
    /// Frame rate numerator (e.g. `25`, `30000`).
    pub fps_num: u32,
    /// Frame rate denominator (e.g. `1`, `1001`).
    pub fps_den: u32,
    /// Coded video width in pixels.
    pub width: u32,
    /// Coded video height in pixels.
    pub height: u32,
    /// Rotation metadata in degrees (typically `0`, `90`, `-90`, `180`, `270`).
    pub rotation: i32,
    /// Effective display orientation after applying rotation.
    pub orientation: Orientation,
    /// Video codec name (e.g. `"h264"`, `"hevc"`, `"prores"`).
    pub codec: String,
    /// Optional pixel bit depth (e.g. `8`, `10`).
    pub bit_depth: Option<u8>,
    /// Whether the stream uses an HDR transfer function (PQ / HLG).
    pub is_hdr: bool,
    /// Whether the clip contains at least one audio stream.
    pub has_audio: bool,
    /// Audio sample rate in Hz (e.g. `48000`).
    pub audio_sample_rate: Option<u32>,
    /// Number of audio channels (e.g. `2` for stereo).
    pub audio_channels: Option<u8>,
    /// Camera recording timestamp in UTC, if present in container metadata.
    pub creation_time: Option<DateTime<Utc>>,
    /// Camera make/model string, if present.
    pub camera_model: Option<String>,
    /// GPS coordinates recorded by the camera, if present.
    pub gps: Option<GpsCoords>,
    /// Embedded SMPTE start timecode (e.g. `"11:42:07:00"` or `"11:42:07;00"`), if present.
    #[serde(default)]
    pub timecode: Option<String>,
    /// Optional numerator of the `tmcd` timecode stream frame rate (e.g. `30000` for 29.97fps `tmcd` in 59.94fps video).
    #[serde(default)]
    pub timecode_fps_num: Option<u32>,
    /// Optional denominator of the `tmcd` timecode stream frame rate (e.g. `1001`).
    #[serde(default)]
    pub timecode_fps_den: Option<u32>,
    /// Prober schema version used to populate this metadata (`0` for legacy cached projects).
    #[serde(default)]
    pub probe_version: u32,
}

impl MediaMetadata {
    /// Returns the floating-point frame rate, or `None` if `fps_den == 0`.
    pub fn fps(&self) -> Option<f64> {
        if self.fps_den == 0 {
            None
        } else {
            Some(f64::from(self.fps_num) / f64::from(self.fps_den))
        }
    }
}

/// Cache invalidation key based on file identity and filesystem metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisCacheKey {
    /// Original source media path.
    pub source_path: PathBuf,
    /// File size in bytes.
    pub file_size: u64,
    /// File modification timestamp in Unix seconds.
    pub modified_unix_secs: i64,
}

/// Visual and audio quality metrics for a single analysis time window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeWindowMetrics {
    /// Window start time in seconds relative to clip start.
    pub start_secs: f64,
    /// Window end time in seconds relative to clip start.
    pub end_secs: f64,
    /// Normalized sharpness metric (`0.0..=1.0`, higher is sharper).
    pub sharpness: f32,
    /// Mean luminance (`0.0..=1.0`).
    pub mean_luma: f32,
    /// Fraction of pixels clipped to black (`0.0..=1.0`).
    pub clipped_black_ratio: f32,
    /// Fraction of pixels clipped to white (`0.0..=1.0`).
    pub clipped_white_ratio: f32,
    /// Camera shake severity (`0.0..=1.0`, higher means shakier).
    pub shake_score: f32,
    /// Overall visual motion magnitude (`0.0..=1.0`, stored in V1 for V2 pacing).
    pub motion_amount: f32,
    /// Whether the window is predominantly black.
    pub is_black: bool,
    /// Whether the window is a frozen / static frame.
    pub is_freeze: bool,
    /// Whether a scene cut occurred within this window.
    pub scene_change: bool,
    /// Window audio RMS loudness in dBFS (used for V1 normalization & V2 ducking).
    pub audio_rms_db: Option<f32>,
    /// Whether speech activity was detected in 300–3400 Hz band (V1 pre-roll & V2 ducking).
    pub speech_activity: bool,
    /// Whether a sharp stop-button / handling click transient was detected near clip end.
    pub end_click_detected: bool,
    /// Combined quality score for this window (`0.0..=1.0`).
    pub quality_score: f32,
}

/// Compact visual fingerprint of a clip derived from its cached JPEG thumbnails.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualSignature {
    /// L2-normalized 3-channel x 8-bin RGB color histogram (`[R0..R7, G0..G7, B0..B7]`).
    pub rgb_histogram: [f32; 24],
    /// 64-bit 8x8 horizontal-gradient perceptual difference hash (dHash).
    pub dhash: u64,
}

/// Full analysis result for a single clip, persisted in `.cutcache/analysis/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipAnalysis {
    /// Cache key validating that this analysis still matches the source file on disk.
    pub cache_key: AnalysisCacheKey,
    /// Duration of each analysis window in seconds (typically `0.5` or `1.0`).
    pub window_secs: f64,
    /// Ordered per-window visual and audio metrics.
    pub windows: Vec<TimeWindowMetrics>,
    /// Aggregated overall quality score (`0.0..=1.0`).
    pub overall_score: f32,
    /// Mean audio RMS loudness across active windows in dBFS.
    pub mean_audio_rms_db: Option<f32>,
    /// Optional visual similarity signature derived from cached JPEG thumbnails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_signature: Option<VisualSignature>,
}

/// Strategy used to determine In/Out trim points for each clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrimMode {
    /// Keep the full clip while trimming unusable start/end edges (wobble, black, clicks).
    #[default]
    CleanEdges,
    /// Extract the highest-scoring contiguous window up to `max_clip_duration_secs`.
    BestWindow,
}

/// Ordering applied to included clips in the generated cut plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortOrder {
    /// Sort by camera `creation_time` (fallback: file modification timestamp).
    #[default]
    Chronological,
    /// Preserve order from an imported DaVinci Resolve FCPXML timeline.
    TimelineOrder,
    /// Sort descending by overall clip quality score.
    Score,
}

/// Audio-aware trimming rules (speech pre-roll, speech protection, end-click removal).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrimRules {
    /// Master toggle for audio-aware trimming.
    pub enabled: bool,
    /// Pre-roll buffer in seconds kept before detected speech near clip start.
    pub speech_pre_roll_secs: f64,
    /// Initial window in seconds searched for early spoken commentary.
    pub speech_search_window_secs: f64,
    /// Trim camera stop-button click transients at the end of a clip.
    pub remove_end_clicks: bool,
    /// Avoid trimming into active speech regions.
    pub protect_speech: bool,
}

impl Default for AudioTrimRules {
    fn default() -> Self {
        Self {
            enabled: true,
            speech_pre_roll_secs: 1.0,
            speech_search_window_secs: 6.0,
            remove_end_clicks: true,
            protect_speech: true,
        }
    }
}

/// Original audio (O-Ton) loudness normalization rules exported via FCPXML `<adjust-volume>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioNormalizationRules {
    /// Enable per-clip O-Ton volume normalization.
    pub enabled: bool,
    /// Target RMS loudness in dBFS.
    pub target_rms_db: f32,
    /// Maximum positive gain boost allowed in dB (prevents amplifying noise floor).
    pub max_gain_db: f32,
}

impl Default for AudioNormalizationRules {
    fn default() -> Self {
        Self {
            enabled: true,
            target_rms_db: -18.0,
            max_gain_db: 15.0,
        }
    }
}

/// User-configurable rules controlling clip selection, trimming, and ordering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutRules {
    /// Trimming strategy (`CleanEdges` vs `BestWindow`).
    pub trim_mode: TrimMode,
    /// Minimum usable clip duration in seconds.
    pub min_clip_duration_secs: f64,
    /// Optional maximum trimmed clip duration in seconds (`None` = unlimited).
    pub max_clip_duration_secs: Option<f64>,
    /// Minimum overall quality score (`0.0..=1.0`) required for automatic inclusion.
    pub min_quality_score: f32,
    /// Output clip ordering in the timeline.
    pub sort_order: SortOrder,
    /// Audio-aware trimming configuration.
    pub audio_trim: AudioTrimRules,
    /// O-Ton loudness normalization configuration.
    pub audio_normalization: AudioNormalizationRules,
    /// Deterministic RNG seed for reproducible tie-breaking.
    pub seed: u64,
    /// Visual variety and pacing rules (V2).
    #[serde(default)]
    pub variety: VarietyRules,
    /// Global J/L-cut and audio fade rules (V2).
    #[serde(default)]
    pub jl_cuts: JlCutRules,
    /// Background music and automatic ducking rules (V2).
    #[serde(default)]
    pub music: MusicRules,
}

impl Default for CutRules {
    fn default() -> Self {
        Self {
            trim_mode: TrimMode::CleanEdges,
            min_clip_duration_secs: 2.0,
            max_clip_duration_secs: Some(15.0),
            min_quality_score: 0.35,
            sort_order: SortOrder::Chronological,
            audio_trim: AudioTrimRules::default(),
            audio_normalization: AudioNormalizationRules::default(),
            seed: 42,
            variety: VarietyRules::default(),
            jl_cuts: JlCutRules::default(),
            music: MusicRules::default(),
        }
    }
}

/// Target timeline format settings for FCPXML export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineSettings {
    /// Timeline frame rate numerator (default `25`).
    pub fps_num: u32,
    /// Timeline frame rate denominator (default `1`).
    pub fps_den: u32,
    /// Timeline frame width in pixels (default `3840` for 4K UHD).
    pub width: u32,
    /// Timeline frame height in pixels (default `2160` for 4K UHD).
    pub height: u32,
    /// Target FCPXML specification version (default `"1.9"` for DaVinci Resolve 21).
    pub fcpxml_version: String,
}

impl Default for TimelineSettings {
    fn default() -> Self {
        Self {
            fps_num: 25,
            fps_den: 1,
            width: 3840,
            height: 2160,
            fcpxml_version: "1.9".to_string(),
        }
    }
}

/// Exact rational time (`num / den` seconds) for frame-accurate FCPXML timing.
///
/// Arithmetic, frame snapping, and FCPXML formatting/parsing methods are
/// implemented in [`crate::time`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RationalTime {
    /// Numerator in timebase ticks.
    pub num: i64,
    /// Denominator (timebase per second, must be positive for valid durations).
    pub den: i64,
}

/// A single trimmed clip placement inside a [`CutPlan`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutEntry {
    /// ID of the referenced [`Clip`].
    pub clip_id: String,
    /// Original source media path.
    pub source_path: PathBuf,
    /// Frame-accurate In point inside the source clip.
    pub in_point: RationalTime,
    /// Frame-accurate trimmed duration on the timeline.
    pub duration: RationalTime,
    /// Frame-accurate start offset on the output timeline.
    pub timeline_offset: RationalTime,
    /// Optional volume adjustment in dB for FCPXML `<adjust-volume>`.
    pub gain_db: Option<f32>,
    /// Whether trimming was adjusted to protect detected speech.
    pub speech_protected: bool,
    /// Whether a trailing stop-button click was trimmed off.
    pub end_click_trimmed: bool,
    /// Whether this entry is locked against planner recalculation (V2).
    #[serde(default)]
    pub locked: bool,
    /// Optional per-entry J-cut pre-lap magnitude in frames (positive = audio enters early) (V2).
    #[serde(default)]
    pub j_cut_frames: Option<i32>,
    /// Optional per-entry L-cut offset in frames (positive = audio trails past cut) (V2).
    #[serde(default)]
    pub l_cut_frames: Option<i32>,
    /// Audio fade-in duration in frames (V2).
    #[serde(default)]
    pub audio_fade_in_frames: u32,
    /// Audio fade-out duration in frames (V2).
    #[serde(default)]
    pub audio_fade_out_frames: u32,
    /// Optional explanation when the planner skipped, moved, or adjusted this entry (V2).
    #[serde(default)]
    pub skip_or_move_reason: Option<String>,
}

/// Deterministic output of the cut planner, ready for preview and FCPXML export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutPlan {
    /// Timestamp when this cut plan was generated.
    pub created_at: DateTime<Utc>,
    /// Seed used when generating this plan.
    pub seed: u64,
    /// Timeline settings snapshot used for frame snapping.
    pub timeline: TimelineSettings,
    /// Total duration of all entries on the timeline.
    pub total_duration: RationalTime,
    /// Ordered timeline entries.
    pub entries: Vec<CutEntry>,
    /// Clip IDs excluded from the plan (rejected or below minimum duration).
    pub excluded_clip_ids: Vec<String>,
    /// Short German explanations for clips excluded or skipped by the planner (e.g. burst-thinned).
    #[serde(default)]
    pub skipped_clip_reasons: BTreeMap<String, String>,
}
