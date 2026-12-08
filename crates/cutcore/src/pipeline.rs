//! Parallel media probing and thumbnail generation pipeline with cooperative cancellation.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::CutError;
use crate::models::Clip;
use crate::probe;
use crate::project_store;
use crate::thumbnails::{self, DEFAULT_THUMBNAIL_COUNT};

/// Progress update emitted during parallel clip probing and thumbnail generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeProgress {
    /// Number of clips processed so far.
    pub done: u64,
    /// Total number of clips queued for probing or thumbnail generation.
    pub total: u64,
    /// Basename of the clip most recently processed, if any.
    pub current_file: Option<String>,
    /// Whether the batch was cancelled.
    pub cancelled: bool,
}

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
            match project_store::load_cached_probe(project_dir, &clip.id, &cache_key) {
                Ok(Some(cached_meta)) => {
                    clip.metadata = Some(cached_meta);
                    clip.probe_error = None;
                }
                Ok(None) => {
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
                Err(err) => {
                    tracing::warn!(
                        clip_id = %clip.id,
                        error = %err,
                        "Failed to read probe cache; falling back to ffprobe"
                    );
                    if cancel.load(Ordering::SeqCst) {
                        return;
                    }
                    match probe::probe_media(ffprobe_bin, &clip.source_path) {
                        Ok(meta) => {
                            let _ = project_store::save_cached_probe(
                                project_dir,
                                &clip.id,
                                &cache_key,
                                &meta,
                            );
                            clip.metadata = Some(meta);
                            clip.probe_error = None;
                        }
                        Err(probe_err) => {
                            clip.probe_error = Some(probe_err.to_string());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ClipDecision, MediaMetadata, Orientation};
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
}
