//! Video, audio, and quality-scoring analysis engines.
//!
//! Combines grayscale frame analysis ([`video`]), mono PCM audio analysis
//! ([`audio`]), and quality scoring / automatic rejection rules ([`scoring`]).

pub mod audio;
pub mod scoring;
pub mod similarity;
pub mod video;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{CutError, Result};
use crate::models::{Clip, ClipAnalysis};

pub use audio::{
    analyze_audio_file, analyze_pcm_samples, AudioWindowMetrics, ANALYSIS_SAMPLE_RATE,
};
pub use scoring::{compute_window_quality_score, evaluate_clip_decision, merge_and_score_analysis};
pub use similarity::{
    compute_clip_visual_signature, compute_signature_from_jpeg_bytes,
    compute_signature_from_jpeg_path, compute_signature_from_rgb, dhash_hamming_distance,
    histogram_cosine_similarity, visual_similarity,
};
pub use video::{
    analyze_grayscale_frames, analyze_video_file, VideoWindowMetrics, ANALYSIS_FPS,
    DEFAULT_WINDOW_SECS,
};

/// Runs full visual and (when present) audio analysis for a single probed clip.
///
/// Streams decoded grayscale frames and mono PCM audio through `ffmpeg` using
/// [`DEFAULT_WINDOW_SECS`] windows, merges the metrics, and computes window and
/// clip-level quality scores.
pub fn analyze_single_clip(
    ffmpeg_bin: &Path,
    clip: &Clip,
    cancel: &AtomicBool,
) -> Result<ClipAnalysis> {
    if cancel.load(Ordering::SeqCst) {
        return Err(CutError::Cancelled);
    }

    let metadata = clip.metadata.as_ref().ok_or_else(|| {
        CutError::InvalidInput(format!(
            "Cannot analyze clip '{}' before media metadata has been probed",
            clip.id
        ))
    })?;

    let video_windows = video::analyze_video_file(
        ffmpeg_bin,
        &clip.source_path,
        metadata,
        video::DEFAULT_WINDOW_SECS,
        cancel,
    )?;

    if cancel.load(Ordering::SeqCst) {
        return Err(CutError::Cancelled);
    }

    let audio_windows = if metadata.has_audio {
        match audio::analyze_audio_file(
            ffmpeg_bin,
            &clip.source_path,
            metadata.duration_secs,
            video::DEFAULT_WINDOW_SECS,
            cancel,
        ) {
            Ok(windows) => Some(windows),
            Err(CutError::Cancelled) => return Err(CutError::Cancelled),
            Err(err) => {
                tracing::warn!(
                    clip_id = %clip.id,
                    path = %clip.source_path.display(),
                    error = %err,
                    "Audio analysis failed; continuing with video metrics only"
                );
                None
            }
        }
    } else {
        None
    };

    Ok(scoring::merge_and_score_analysis(
        clip.cache_key(),
        video::DEFAULT_WINDOW_SECS,
        &video_windows,
        audio_windows.as_deref(),
    ))
}
