//! Pure Rust domain core for Leonardo PreCut.
//!
//! This crate has zero Tauri or UI dependencies so its models, persistence,
//! analysis, trimming, and FCPXML engines can be tested and reused independently.

pub mod analysis;
pub mod camera_sync;
pub mod error;
pub mod fcpxml;
pub mod import;
pub mod models;
pub mod peaks;
pub mod pipeline;
pub mod planner;
pub mod probe;
pub mod project_store;
pub mod proxies;
pub mod thumbnails;
pub mod time;
pub mod url_codec;

pub use camera_sync::CameraGroupSummary;
pub use error::{CutError, Result};
pub use fcpxml::{export_fcpxml_v2, export_fcpxml_v2_to_file};
pub use models::{
    AnalysisCacheKey, AudioNormalizationRules, AudioTrimRules, CameraOffset, Clip, ClipAnalysis,
    ClipDecision, CutEntry, CutPlan, CutRules, GpsCoords, ImportSource, MediaMetadata, Orientation,
    ProjectFile, RationalTime, RejectionReason, SortOrder, TimeRange, TimeWindowMetrics,
    TimelineSettings, TrimMode, VisualSignature, CURRENT_SCHEMA_VERSION,
};
pub use peaks::AudioPeaks;
pub use pipeline::{AnalysisProgress, ProbeProgress};
pub use planner::{
    apply_jl_cuts_and_fades, compute_audio_mix_plan, plan_music_sequence, AudioMixPlan, DuckMarker,
    MusicDuckSegment, MusicPlacement, VolumeKeyframe,
};
pub use proxies::{ProxyEntry, ProxyFailure, ProxyGenerationResult, ProxyProgress};
