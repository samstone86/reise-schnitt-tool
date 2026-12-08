//! Pure Rust domain core for Reise-Schnitt-Tool.
//!
//! This crate has zero Tauri or UI dependencies so its models, persistence,
//! analysis, trimming, and FCPXML engines can be tested and reused independently.

pub mod error;
pub mod fcpxml;
pub mod models;
pub mod project_store;
pub mod time;
pub mod url_codec;

pub use error::{CutError, Result};
pub use models::{
    AnalysisCacheKey, AudioNormalizationRules, AudioTrimRules, Clip, ClipAnalysis, ClipDecision,
    CutEntry, CutPlan, CutRules, GpsCoords, ImportSource, MediaMetadata, Orientation, ProjectFile,
    RationalTime, RejectionReason, SortOrder, TimeRange, TimeWindowMetrics, TimelineSettings,
    TrimMode, CURRENT_SCHEMA_VERSION,
};
