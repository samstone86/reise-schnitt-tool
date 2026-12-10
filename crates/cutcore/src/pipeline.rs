//! Parallel media probing, thumbnail generation, and clip analysis pipelines
//! with cooperative cancellation.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::analysis::{self, scoring, similarity};
use crate::error::CutError;
use crate::models::{Clip, CutRules};
use crate::probe;
use crate::project_store;
use crate::thumbnails::{self, DEFAULT_THUMBNAIL_COUNT};

/// Progress update emitted during parallel clip probing, thumbnail generation,
/// and quality analysis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeProgress {
    /// Number of clips processed so far.
    pub done: u64,
    /// Total number of clips queued for processing.
    pub total: u64,
    /// Basename of the clip most recently processed, if any.
    pub current_file: Option<String>,
    /// Whether the batch was cancelled.
    pub cancelled: bool,
}

/// Progress update emitted during parallel clip quality analysis.
pub type AnalysisProgress = ProbeProgress;

/// Probes metadata and generates hover thumbnails in parallel for all clips
/// that are missing metadata or valid thumbnail files.
///
/// - Uses `rayon` parallel iteration across clips needing work.
/// - Checks `.cutcache/probe/` first and reuses existing thumbnails in `.cutcache/thumbnails/`
///   when valid.
/// - Individual clip errors are recorded in [`Clip::probe_error`] without aborting the batch.
/// - Stops cooperatively when `cancel` is set and returns `true` if cancelled.
pub fn probe_and_thumbnail_clips<F>(
    project_dir: &Path,
    clips: &mut [Clip],
    ffprobe_bin: &Path,
    ffmpeg_bin: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> bool
where
    F: Fn(ProbeProgress) + Send + Sync,
{
    let work_indices: Vec<usize> = clips
        .iter()
        .enumerate()
        .filter_map(|(idx, clip)| {
            let needs_probe = clip.metadata.is_none();
            let needs_thumbs =
                !thumbnails::are_thumbnails_valid(&clip.thumbnails, DEFAULT_THUMBNAIL_COUNT);
            if needs_probe || needs_thumbs {
                Some(idx)
            } else {
                None
            }
        })
        .collect();

    let total = work_indices.len() as u64;
    if total == 0 {
        return cancel.load(Ordering::SeqCst);
    }

    let done_counter = AtomicU64::new(0);

    // Collect mutable references only for clips that need work so rayon can iterate in parallel.
    let mut work_clips: Vec<&mut Clip> = clips
        .iter_mut()
        .enumerate()
        .filter(|(idx, _)| work_indices.binary_search(idx).is_ok())
        .map(|(_, clip)| clip)
        .collect();

    work_clips.par_iter_mut().for_each(|clip| {
        if cancel.load(Ordering::SeqCst) {
            return;
        }

        let file_label = clip
            .source_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToString::to_string);

        let cache_key = clip.cache_key();

        // 1. Probe metadata (checking cache first).
        if clip.metadata.is_none() {
            let cached_meta =
                match project_store::load_cached_probe(project_dir, &clip.id, &cache_key) {
                    Ok(meta) => meta,
                    Err(err) => {
                        tracing::warn!(
                            clip_id = %clip.id,
                            error = %err,
                            "Failed to read probe cache; falling back to ffprobe"
                        );
                        None
                    }
                };

            if let Some(meta) = cached_meta {
                clip.metadata = Some(meta);
                clip.probe_error = None;
            } else {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                match probe::probe_media(ffprobe_bin, &clip.source_path) {
                    Ok(meta) => {
                        if let Err(err) = project_store::save_cached_probe(
                            project_dir,
                            &clip.id,
                            &cache_key,
                            &meta,
                        ) {
                            tracing::warn!(
                                clip_id = %clip.id,
                                error = %err,
                                "Failed to write probe cache"
                            );
                        }
                        clip.metadata = Some(meta);
                        clip.probe_error = None;
                    }
                    Err(err) => {
                        tracing::warn!(
                            clip_id = %clip.id,
                            path = %clip.source_path.display(),
                            error = %err,
                            "Clip probe failed"
                        );
                        clip.probe_error = Some(err.to_string());
                        let done = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
                        on_progress(ProbeProgress {
                            done,
                            total,
                            current_file: file_label,
                            cancelled: cancel.load(Ordering::SeqCst),
                        });
                        return;
                    }
                }
            }
        }

        if cancel.load(Ordering::SeqCst) {
            return;
        }

        // 2. Generate or reuse thumbnails.
        if let Some(meta) = clip.metadata.as_ref() {
            if !thumbnails::are_thumbnails_valid(&clip.thumbnails, DEFAULT_THUMBNAIL_COUNT) {
                let thumb_dir = project_store::clip_thumbnails_dir(project_dir, &clip.id);
                match thumbnails::generate_thumbnails(
                    ffmpeg_bin,
                    &clip.source_path,
                    meta.duration_secs,
                    &thumb_dir,
                    DEFAULT_THUMBNAIL_COUNT,
                    cancel,
                ) {
                    Ok(paths) => {
                        clip.thumbnails = paths;
                    }
                    Err(CutError::Cancelled) => {
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(
                            clip_id = %clip.id,
                            path = %clip.source_path.display(),
                            error = %err,
                            "Thumbnail generation failed"
                        );
                        clip.probe_error = Some(err.to_string());
                    }
                }
            }
        }

        let done = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
        on_progress(ProbeProgress {
            done,
            total,
            current_file: file_label,
            cancelled: cancel.load(Ordering::SeqCst),
        });
    });

    let was_cancelled = cancel.load(Ordering::SeqCst);
    if was_cancelled {
        on_progress(ProbeProgress {
            done: done_counter.load(Ordering::SeqCst),
            total,
            current_file: None,
            cancelled: true,
        });
    }

    was_cancelled
}

/// Refreshes stale legacy `MediaMetadata` (where `probe_version < CURRENT_PROBE_VERSION`)
/// in parallel using `ffprobe`, updating both each clip and the on-disk probe cache.
///
/// Returns the number of clips whose metadata was successfully refreshed.
pub fn refresh_stale_probes(project_dir: &Path, clips: &mut [Clip], ffprobe_bin: &Path) -> usize {
    let refreshed_count = AtomicUsize::new(0);

    clips.par_iter_mut().for_each(|clip| {
        let is_stale = clip
            .metadata
            .as_ref()
            .is_some_and(|m| m.probe_version < crate::models::CURRENT_PROBE_VERSION);
        if !is_stale {
            return;
        }

        let cache_key = clip.cache_key();
        match probe::probe_media(ffprobe_bin, &clip.source_path) {
            Ok(meta) => {
                if let Err(err) =
                    project_store::save_cached_probe(project_dir, &clip.id, &cache_key, &meta)
                {
                    tracing::warn!(
                        clip_id = %clip.id,
                        error = %err,
                        "Failed to save refreshed probe cache"
                    );
                }
                clip.metadata = Some(meta);
                refreshed_count.fetch_add(1, Ordering::SeqCst);
            }
            Err(err) => {
                tracing::warn!(
                    clip_id = %clip.id,
                    path = %clip.source_path.display(),
                    error = %err,
                    "Failed to refresh stale clip metadata"
                );
            }
        }
    });

    refreshed_count.load(Ordering::SeqCst)
}

/// Runs parallel visual and audio quality analysis and evaluates [`CutRules`]
/// across `clips`.
///
/// - Uses `rayon` parallel iteration across clips with probed metadata.
/// - Reuses in-memory `clip.analysis` when its [`crate::models::AnalysisCacheKey`] still
///   matches `clip.cache_key()`, re-evaluating `rules` without re-decoding.
/// - Checks `.cutcache/analysis/` before invoking `ffmpeg` via
///   [`analysis::analyze_single_clip`], and persists fresh results atomically.
/// - Clips missing metadata still have [`scoring::evaluate_clip_decision`]
///   applied (respecting `user_overridden`).
/// - Isolates per-clip errors via `tracing::warn!` without aborting the batch,
///   emits [`AnalysisProgress`], and returns `true` if cancelled.
pub fn analyze_clips<F>(
    project_dir: &Path,
    clips: &mut [Clip],
    rules: &CutRules,
    ffmpeg_bin: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> bool
where
    F: Fn(AnalysisProgress) + Send + Sync,
{
    let mut probed_clips: Vec<&mut Clip> = Vec::new();
    let mut unprobed_clips: Vec<&mut Clip> = Vec::new();

    for clip in clips.iter_mut() {
        if clip.metadata.is_some() {
            probed_clips.push(clip);
        } else {
            unprobed_clips.push(clip);
        }
    }

    if !cancel.load(Ordering::SeqCst) {
        for clip in unprobed_clips {
            scoring::evaluate_clip_decision(clip, rules);
        }
    }

    let total = probed_clips.len() as u64;
    if total == 0 {
        return cancel.load(Ordering::SeqCst);
    }

    let done_counter = AtomicU64::new(0);

    probed_clips.par_iter_mut().for_each(|clip| {
        if cancel.load(Ordering::SeqCst) {
            return;
        }

        let file_label = clip
            .source_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(ToString::to_string);

        let cache_key = clip.cache_key();
        let in_memory_valid = clip
            .analysis
            .as_ref()
            .is_some_and(|existing| existing.cache_key == cache_key);

        if in_memory_valid {
            populate_visual_signature_if_missing(project_dir, clip);
            scoring::evaluate_clip_decision(clip, rules);
        } else {
            let cached_analysis =
                match project_store::load_cached_analysis(project_dir, &clip.id, &cache_key) {
                    Ok(cached) => cached,
                    Err(err) => {
                        tracing::warn!(
                            clip_id = %clip.id,
                            error = %err,
                            "Failed to read analysis cache; falling back to ffmpeg analysis"
                        );
                        None
                    }
                };

            if let Some(cached) = cached_analysis {
                clip.analysis = Some(cached);
                populate_visual_signature_if_missing(project_dir, clip);
                scoring::evaluate_clip_decision(clip, rules);
            } else {
                if cancel.load(Ordering::SeqCst) {
                    return;
                }
                clip.analysis = None;
                match analysis::analyze_single_clip(ffmpeg_bin, clip, cancel) {
                    Ok(mut result) => {
                        if result.visual_signature.is_none() && !clip.thumbnails.is_empty() {
                            result.visual_signature =
                                similarity::compute_clip_visual_signature(&clip.thumbnails);
                        }
                        if let Err(err) =
                            project_store::save_cached_analysis(project_dir, &clip.id, &result)
                        {
                            tracing::warn!(
                                clip_id = %clip.id,
                                error = %err,
                                "Failed to write analysis cache"
                            );
                        }
                        clip.analysis = Some(result);
                        scoring::evaluate_clip_decision(clip, rules);
                    }
                    Err(CutError::Cancelled) => {
                        return;
                    }
                    Err(err) => {
                        tracing::warn!(
                            clip_id = %clip.id,
                            path = %clip.source_path.display(),
                            error = %err,
                            "Clip analysis failed"
                        );
                        scoring::evaluate_clip_decision(clip, rules);
                    }
                }
            }
        }

        let done = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
        on_progress(AnalysisProgress {
            done,
            total,
            current_file: file_label,
            cancelled: cancel.load(Ordering::SeqCst),
        });
    });

    let was_cancelled = cancel.load(Ordering::SeqCst);
    if was_cancelled {
        on_progress(AnalysisProgress {
            done: done_counter.load(Ordering::SeqCst),
            total,
            current_file: None,
            cancelled: true,
        });
    }

    was_cancelled
}

/// Computes and caches [`crate::models::VisualSignature`] in parallel for all clips
/// that already have an analysis without a visual signature and at least one existing
/// thumbnail file.
///
/// Returns the number of clips whose visual signature was newly populated.
pub fn ensure_visual_signatures(project_dir: &Path, clips: &mut [Clip]) -> usize {
    let populated = AtomicUsize::new(0);

    clips.par_iter_mut().for_each(|clip| {
        if populate_visual_signature_if_missing(project_dir, clip) {
            populated.fetch_add(1, Ordering::SeqCst);
        }
    });

    populated.load(Ordering::SeqCst)
}

fn populate_visual_signature_if_missing(project_dir: &Path, clip: &mut Clip) -> bool {
    let needs_sig = clip
        .analysis
        .as_ref()
        .is_some_and(|a| a.visual_signature.is_none());
    if !needs_sig || clip.thumbnails.is_empty() {
        return false;
    }

    let Some(sig) = similarity::compute_clip_visual_signature(&clip.thumbnails) else {
        return false;
    };

    if let Some(analysis) = clip.analysis.as_mut() {
        analysis.visual_signature = Some(sig);
        if let Err(err) = project_store::save_cached_analysis(project_dir, &clip.id, analysis) {
            tracing::warn!(
                clip_id = %clip.id,
                error = %err,
                "Failed to save analysis cache after computing visual signature"
            );
        }
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        AnalysisCacheKey, ClipAnalysis, ClipDecision, CutRules, MediaMetadata, Orientation,
        RejectionReason, TimeWindowMetrics,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;

    static TEST_PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEST_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "cutcore_pipe_{label}_{}_{}",
                std::process::id(),
                seq
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self { path: dir }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn make_unprobed_clip(id: &str, source_path: PathBuf) -> Clip {
        Clip {
            id: id.to_string(),
            source_path,
            file_size: 4096,
            modified_unix_secs: 1_720_000_000,
            metadata: None,
            thumbnails: Vec::new(),
            analysis: None,
            decision: ClipDecision::Keep,
            user_overridden: false,
            rejection_reasons: Vec::new(),
            timeline_index: None,
            source_bounds: None,
            probe_error: None,
        }
    }

    fn sample_meta() -> MediaMetadata {
        MediaMetadata {
            duration_secs: 10.0,
            fps_num: 25,
            fps_den: 1,
            width: 3840,
            height: 2160,
            rotation: 0,
            orientation: Orientation::Landscape,
            codec: "hevc".to_string(),
            bit_depth: Some(10),
            is_hdr: false,
            has_audio: true,
            audio_sample_rate: Some(48_000),
            audio_channels: Some(2),
            creation_time: None,
            camera_model: None,
            gps: None,
            timecode: None,
            timecode_fps_num: None,
            timecode_fps_den: None,
            probe_version: 0,
        }
    }

    #[test]
    fn pipeline_uses_cache_and_isolates_errors_without_aborting_batch() {
        let tmp = TempDirGuard::new("cache_and_errors");
        let _ = project_store::create_project("Pipeline Test", tmp.path()).expect("create project");

        let cached_clip = make_unprobed_clip("clip-cached", PathBuf::from("/clips/cached.mp4"));
        let failing_clip = make_unprobed_clip("clip-broken", PathBuf::from("/clips/broken.mp4"));

        // Pre-populate probe cache and thumbnails for clip-cached.
        project_store::save_cached_probe(
            tmp.path(),
            &cached_clip.id,
            &cached_clip.cache_key(),
            &sample_meta(),
        )
        .expect("save cached probe");

        let thumb_dir = project_store::clip_thumbnails_dir(tmp.path(), &cached_clip.id);
        fs::create_dir_all(&thumb_dir).expect("create thumb dir");
        for i in 0..DEFAULT_THUMBNAIL_COUNT {
            fs::write(thumb_dir.join(format!("thumb_{i}.jpg")), b"jpeg").expect("write thumb");
        }

        let mut clips = vec![cached_clip, failing_clip];
        let cancel = AtomicBool::new(false);
        let events = Mutex::new(Vec::<ProbeProgress>::new());

        let was_cancelled = probe_and_thumbnail_clips(
            tmp.path(),
            &mut clips,
            Path::new("nonexistent-ffprobe-binary"),
            Path::new("nonexistent-ffmpeg-binary"),
            &cancel,
            |progress| {
                events.lock().expect("lock events").push(progress);
            },
        );

        assert!(!was_cancelled);
        assert!(clips[0].metadata.is_some());
        assert_eq!(clips[0].thumbnails.len(), DEFAULT_THUMBNAIL_COUNT);
        assert!(clips[0].probe_error.is_none());

        assert!(clips[1].metadata.is_none());
        assert!(clips[1].probe_error.is_some());

        let recorded = events.lock().expect("lock events");
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().all(|e| e.total == 2 && !e.cancelled));
    }

    #[test]
    fn pipeline_stops_cleanly_when_cancelled() {
        let tmp = TempDirGuard::new("cancel");
        let _ = project_store::create_project("Cancel Test", tmp.path()).expect("create project");

        let mut clips = vec![make_unprobed_clip("clip-1", PathBuf::from("/clips/c1.mp4"))];
        let cancel = AtomicBool::new(true);

        let was_cancelled = probe_and_thumbnail_clips(
            tmp.path(),
            &mut clips,
            Path::new("nonexistent-ffprobe"),
            Path::new("nonexistent-ffmpeg"),
            &cancel,
            |_| {},
        );

        assert!(was_cancelled);
        assert!(clips[0].metadata.is_none());
        assert!(clips[0].probe_error.is_none());
    }

    fn sample_good_analysis(key: AnalysisCacheKey, overall_score: f32) -> ClipAnalysis {
        ClipAnalysis {
            cache_key: key,
            window_secs: 0.5,
            windows: vec![TimeWindowMetrics {
                start_secs: 0.0,
                end_secs: 0.5,
                sharpness: 0.85,
                mean_luma: 0.50,
                clipped_black_ratio: 0.01,
                clipped_white_ratio: 0.01,
                shake_score: 0.10,
                motion_amount: 0.20,
                is_black: false,
                is_freeze: false,
                scene_change: false,
                audio_rms_db: Some(-18.0),
                speech_activity: false,
                end_click_detected: false,
                quality_score: overall_score,
            }],
            overall_score,
            mean_audio_rms_db: Some(-18.0),
            visual_signature: None,
        }
    }

    #[test]
    fn analyze_clips_reuses_disk_and_memory_cache_and_reevaluates_rules() {
        let tmp = TempDirGuard::new("analyze_cache_reuse");
        let _ = project_store::create_project("Analyze Cache", tmp.path()).expect("create project");

        // Clip 0: cached on disk, no in-memory analysis yet.
        let mut disk_cached = make_unprobed_clip("clip-disk", PathBuf::from("/clips/disk.mp4"));
        disk_cached.metadata = Some(sample_meta());
        let disk_analysis = sample_good_analysis(disk_cached.cache_key(), 0.70);
        project_store::save_cached_analysis(tmp.path(), &disk_cached.id, &disk_analysis)
            .expect("save cached analysis");

        // Clip 1: already has valid in-memory analysis, should re-evaluate rules without ffmpeg.
        let mut mem_cached = make_unprobed_clip("clip-mem", PathBuf::from("/clips/mem.mp4"));
        mem_cached.metadata = Some(sample_meta());
        mem_cached.analysis = Some(sample_good_analysis(mem_cached.cache_key(), 0.40));

        // Clip 2: unprobed clip should receive ProbeFailed rejection.
        let unprobed = make_unprobed_clip("clip-unprobed", PathBuf::from("/clips/unprobed.mp4"));

        let mut clips = vec![disk_cached, mem_cached, unprobed];
        let rules = CutRules {
            min_quality_score: 0.50,
            ..Default::default()
        };

        let cancel = AtomicBool::new(false);
        let events = Mutex::new(Vec::<AnalysisProgress>::new());

        let was_cancelled = analyze_clips(
            tmp.path(),
            &mut clips,
            &rules,
            Path::new("nonexistent-ffmpeg-binary"),
            &cancel,
            |progress| {
                events.lock().expect("lock events").push(progress);
            },
        );

        assert!(!was_cancelled);
        assert_eq!(clips[0].analysis, Some(disk_analysis));
        assert_eq!(clips[0].decision, ClipDecision::Keep);
        assert!(clips[0].rejection_reasons.is_empty());

        // Clip 1 had score 0.40 < 0.50 -> rejected on rule re-evaluation without re-decoding.
        assert_eq!(clips[1].decision, ClipDecision::Rejected);
        assert_eq!(
            clips[1].rejection_reasons,
            vec![RejectionReason::LowOverallQuality]
        );

        // Clip 2 had no metadata -> ProbeFailed.
        assert_eq!(clips[2].decision, ClipDecision::Rejected);
        assert_eq!(
            clips[2].rejection_reasons,
            vec![RejectionReason::ProbeFailed]
        );

        let recorded = events.lock().expect("lock events");
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().all(|e| e.total == 2 && !e.cancelled));
    }

    #[test]
    fn analyze_clips_invalidates_stale_cache_and_isolates_ffmpeg_errors() {
        let tmp = TempDirGuard::new("analyze_cache_invalidation");
        let _ = project_store::create_project("Invalidation", tmp.path()).expect("create project");

        let mut clip = make_unprobed_clip("clip-stale", PathBuf::from("/clips/stale.mp4"));
        clip.metadata = Some(sample_meta());

        // Save analysis with an older file size so cache key mismatches.
        let mut old_key = clip.cache_key();
        old_key.file_size -= 100;
        let stale_analysis = sample_good_analysis(old_key, 0.90);
        project_store::save_cached_analysis(tmp.path(), &clip.id, &stale_analysis)
            .expect("save stale cache");
        clip.analysis = Some(stale_analysis);

        let mut clips = vec![clip];
        let rules = CutRules::default();
        let cancel = AtomicBool::new(false);

        let was_cancelled = analyze_clips(
            tmp.path(),
            &mut clips,
            &rules,
            Path::new("nonexistent-ffmpeg-binary"),
            &cancel,
            |_| {},
        );

        assert!(!was_cancelled);
        // Stale analysis was cleared and missing ffmpeg failed gracefully without panicking.
        assert!(clips[0].analysis.is_none());
    }

    #[test]
    fn analyze_clips_stops_cleanly_when_cancelled() {
        let tmp = TempDirGuard::new("analyze_cancel");
        let _ =
            project_store::create_project("Analyze Cancel", tmp.path()).expect("create project");

        let mut clip = make_unprobed_clip("clip-c1", PathBuf::from("/clips/c1.mp4"));
        clip.metadata = Some(sample_meta());
        let mut clips = vec![clip];

        let rules = CutRules::default();
        let cancel = AtomicBool::new(true);
        let events = Mutex::new(Vec::<AnalysisProgress>::new());

        let was_cancelled = analyze_clips(
            tmp.path(),
            &mut clips,
            &rules,
            Path::new("nonexistent-ffmpeg-binary"),
            &cancel,
            |progress| {
                events.lock().expect("lock events").push(progress);
            },
        );

        assert!(was_cancelled);
        assert!(clips[0].analysis.is_none());
        let recorded = events.lock().expect("lock events");
        assert!(recorded.iter().any(|e| e.cancelled));
    }

    #[test]
    fn analyze_clips_preserves_user_overridden_decisions() {
        let tmp = TempDirGuard::new("analyze_override");
        let _ =
            project_store::create_project("Analyze Override", tmp.path()).expect("create project");

        // Overridden Favorite clip with low score must stay Favorite.
        let mut fav_clip = make_unprobed_clip("clip-fav", PathBuf::from("/clips/fav.mp4"));
        fav_clip.metadata = Some(sample_meta());
        fav_clip.analysis = Some(sample_good_analysis(fav_clip.cache_key(), 0.10));
        fav_clip.decision = ClipDecision::Favorite;
        fav_clip.user_overridden = true;

        // Overridden Keep unprobed clip must stay Keep.
        let mut unprobed_keep =
            make_unprobed_clip("clip-unprobed-keep", PathBuf::from("/clips/u.mp4"));
        unprobed_keep.decision = ClipDecision::Keep;
        unprobed_keep.user_overridden = true;

        let mut clips = vec![fav_clip, unprobed_keep];
        let rules = CutRules::default();
        let cancel = AtomicBool::new(false);

        let was_cancelled = analyze_clips(
            tmp.path(),
            &mut clips,
            &rules,
            Path::new("nonexistent-ffmpeg-binary"),
            &cancel,
            |_| {},
        );

        assert!(!was_cancelled);
        assert_eq!(clips[0].decision, ClipDecision::Favorite);
        assert_eq!(
            clips[0].rejection_reasons,
            vec![RejectionReason::LowOverallQuality]
        );
        assert_eq!(clips[1].decision, ClipDecision::Keep);
        assert_eq!(
            clips[1].rejection_reasons,
            vec![RejectionReason::ProbeFailed]
        );
    }

    #[test]
    fn ensure_visual_signatures_populates_and_caches_missing_signatures() {
        let tmp = TempDirGuard::new("visual_signatures");
        let _ = project_store::create_project("Visual Sig", tmp.path()).expect("create project");

        let mut clip_with_thumb = make_unprobed_clip("clip-sig", PathBuf::from("/clips/sig.mp4"));
        clip_with_thumb.metadata = Some(sample_meta());
        clip_with_thumb.analysis = Some(sample_good_analysis(clip_with_thumb.cache_key(), 0.80));

        let thumb_dir = project_store::clip_thumbnails_dir(tmp.path(), &clip_with_thumb.id);
        fs::create_dir_all(&thumb_dir).expect("create thumb dir");
        let thumb_path = thumb_dir.join("thumb_0.jpg");

        let img = image::RgbImage::from_fn(32, 24, |x, y| {
            image::Rgb([(x * 8) as u8, (y * 10) as u8, 128])
        });
        let mut jpeg_buf = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg_buf, 90);
        encoder.encode_image(&img).expect("encode jpeg");
        fs::write(&thumb_path, &jpeg_buf).expect("write thumb jpeg");
        clip_with_thumb.thumbnails = vec![thumb_path];

        let mut clip_no_thumb =
            make_unprobed_clip("clip-no-thumb", PathBuf::from("/clips/nothumb.mp4"));
        clip_no_thumb.metadata = Some(sample_meta());
        clip_no_thumb.analysis = Some(sample_good_analysis(clip_no_thumb.cache_key(), 0.80));

        let mut clips = [clip_with_thumb, clip_no_thumb];

        let populated = ensure_visual_signatures(tmp.path(), &mut clips);
        assert_eq!(populated, 1);

        let sig = clips[0]
            .analysis
            .as_ref()
            .and_then(|a| a.visual_signature.as_ref());
        assert!(sig.is_some());

        let sig_missing = clips[1]
            .analysis
            .as_ref()
            .and_then(|a| a.visual_signature.as_ref());
        assert!(sig_missing.is_none());

        let key = clips[0].cache_key();
        let cached_res = project_store::load_cached_analysis(tmp.path(), &clips[0].id, &key);
        let cached = cached_res.expect("load cache").expect("cached analysis");
        assert!(cached.visual_signature.is_some());

        let second_pass = ensure_visual_signatures(tmp.path(), &mut clips);
        assert_eq!(second_pass, 0);
    }
}
