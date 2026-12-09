//! Recursive media folder scanning and timeline format detection.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::models::{Clip, Orientation, TimelineSettings};

/// Supported video container extensions (lowercase, without leading dot).
pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &["mp4", "mov", "mts", "m4v", "mkv"];

/// Returns `true` if `path` has a supported video extension (case-insensitive)
/// and is not a macOS AppleDouble (`._*`) sidecar file.
pub fn is_supported_video_path(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };

    if file_name.starts_with("._") {
        return false;
    }

    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };

    SUPPORTED_VIDEO_EXTENSIONS
        .iter()
        .any(|supported| ext.eq_ignore_ascii_case(supported))
}

/// Recursively scans `folders` for supported video files.
///
/// - Skips hidden subdirectories (e.g. `.cutcache`, `.git`) and macOS AppleDouble files (`._*`).
/// - Matches [`SUPPORTED_VIDEO_EXTENSIONS`] case-insensitively.
/// - Deduplicates and sorts discovered paths deterministically.
/// - Collects warnings for unreadable directories instead of aborting the scan.
pub fn scan_folders_recursive(folders: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let mut found = BTreeSet::new();
    let mut warnings = Vec::new();
    let mut stack: Vec<PathBuf> = folders.iter().rev().cloned().collect();

    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(iter) => iter,
            Err(err) => {
                warnings.push(format!(
                    "Could not read directory '{}': {err}",
                    dir.display()
                ));
                continue;
            }
        };

        let mut child_dirs = Vec::new();

        for entry_res in entries {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    warnings.push(format!(
                        "Could not read entry in '{}': {err}",
                        dir.display()
                    ));
                    continue;
                }
            };

            let path = entry.path();
            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy();

            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(err) => {
                    warnings.push(format!("Could not inspect '{}': {err}", path.display()));
                    continue;
                }
            };

            if file_type.is_dir() {
                if name_str.starts_with('.') {
                    continue;
                }
                child_dirs.push(path);
            } else if file_type.is_file() {
                if name_str.starts_with("._") {
                    continue;
                }
                if is_supported_video_path(&path) {
                    found.insert(path);
                }
            }
        }

        // Push in reverse sorted order for deterministic traversal.
        child_dirs.sort();
        for child in child_dirs.into_iter().rev() {
            stack.push(child);
        }
    }

    (found.into_iter().collect(), warnings)
}

/// Detects the dominant timeline resolution and frame rate from imported clips.
///
/// Prefers the most frequent `(width, height, fps_num, fps_den)` among valid
/// [`Orientation::Landscape`] clips, falling back to all valid clips, and
/// finally to [`TimelineSettings::default`] (3840x2160 @ 25 fps).
pub fn detect_dominant_timeline_settings(clips: &[Clip]) -> TimelineSettings {
    let default_settings = TimelineSettings::default();

    let landscape_candidates = clips.iter().filter_map(|clip| {
        let meta = clip.metadata.as_ref()?;
        if meta.orientation != Orientation::Landscape {
            return None;
        }
        valid_display_format(
            meta.width,
            meta.height,
            meta.rotation,
            meta.fps_num,
            meta.fps_den,
        )
    });

    if let Some((width, height, fps_num, fps_den)) = pick_dominant_format(landscape_candidates) {
        return TimelineSettings {
            fps_num,
            fps_den,
            width,
            height,
            fcpxml_version: default_settings.fcpxml_version,
        };
    }

    let all_candidates = clips.iter().filter_map(|clip| {
        let meta = clip.metadata.as_ref()?;
        valid_display_format(
            meta.width,
            meta.height,
            meta.rotation,
            meta.fps_num,
            meta.fps_den,
        )
    });

    if let Some((width, height, fps_num, fps_den)) = pick_dominant_format(all_candidates) {
        return TimelineSettings {
            fps_num,
            fps_den,
            width,
            height,
            fcpxml_version: default_settings.fcpxml_version,
        };
    }

    default_settings
}

fn valid_display_format(
    width: u32,
    height: u32,
    rotation: i32,
    fps_num: u32,
    fps_den: u32,
) -> Option<(u32, u32, u32, u32)> {
    if width == 0 || height == 0 || fps_num == 0 || fps_den == 0 {
        return None;
    }

    let normalized_rot = rotation.rem_euclid(360);
    let (display_w, display_h) = if normalized_rot == 90 || normalized_rot == 270 {
        (height, width)
    } else {
        (width, height)
    };

    Some((display_w, display_h, fps_num, fps_den))
}

fn pick_dominant_format<I>(candidates: I) -> Option<(u32, u32, u32, u32)>
where
    I: Iterator<Item = (u32, u32, u32, u32)>,
{
    let mut counts: HashMap<(u32, u32, u32, u32), usize> = HashMap::new();
    for fmt in candidates {
        *counts.entry(fmt).or_insert(0) += 1;
    }

    counts
        .into_iter()
        .max_by(|(fmt_a, count_a), (fmt_b, count_b)| {
            count_a
                .cmp(count_b)
                .then_with(|| {
                    let area_a = u64::from(fmt_a.0) * u64::from(fmt_a.1);
                    let area_b = u64::from(fmt_b.0) * u64::from(fmt_b.1);
                    area_a.cmp(&area_b)
                })
                .then_with(|| {
                    // Compare fps_num / fps_den via cross-multiplication to avoid float NaN.
                    let lhs = u64::from(fmt_a.2) * u64::from(fmt_b.3);
                    let rhs = u64::from(fmt_b.2) * u64::from(fmt_a.3);
                    lhs.cmp(&rhs)
                })
                .then_with(|| fmt_a.cmp(fmt_b))
        })
        .map(|(fmt, _)| fmt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ClipDecision, MediaMetadata};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "cutcore_import_{label}_{}_{}",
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

    fn make_clip(
        id: &str,
        width: u32,
        height: u32,
        rotation: i32,
        fps_num: u32,
        fps_den: u32,
    ) -> Clip {
        Clip {
            id: id.to_string(),
            source_path: PathBuf::from(format!("/footage/{id}.mp4")),
            file_size: 1000,
            modified_unix_secs: 1_700_000_000,
            metadata: Some(MediaMetadata {
                duration_secs: 10.0,
                fps_num,
                fps_den,
                width,
                height,
                rotation,
                orientation: Orientation::from_dimensions(width, height, rotation),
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
            }),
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

    #[test]
    fn scan_folders_recursive_filters_and_deduplicates() {
        let tmp = TempDirGuard::new("scan");
        let root = tmp.path();

        let sub = root.join("day1").join("drone");
        let hidden_cache = root.join(".cutcache");
        let hidden_git = root.join("day1").join(".git");

        fs::create_dir_all(&sub).expect("create sub");
        fs::create_dir_all(&hidden_cache).expect("create .cutcache");
        fs::create_dir_all(&hidden_git).expect("create .git");

        let valid_files = [
            root.join("A001.MP4"),
            root.join("day1").join("B002.mov"),
            sub.join("C003.MTS"),
            sub.join("D004.m4v"),
            sub.join("E005.MKV"),
        ];
        for file in &valid_files {
            fs::write(file, b"video").expect("write valid file");
        }

        // Files that must be ignored.
        fs::write(root.join("._A001.MP4"), b"appledouble").expect("write appledouble");
        fs::write(root.join("notes.txt"), b"text").expect("write txt");
        fs::write(root.join("photo.JPG"), b"jpg").expect("write jpg");
        fs::write(hidden_cache.join("cached.mp4"), b"hidden").expect("write hidden cache");
        fs::write(hidden_git.join("object.mov"), b"hidden").expect("write hidden git");

        let missing_dir = root.join("does_not_exist");

        // Pass root twice + sub + missing dir to verify deduplication & warning collection.
        let (found, warnings) =
            scan_folders_recursive(&[root.to_path_buf(), sub.clone(), missing_dir]);

        let mut expected: Vec<PathBuf> = valid_files.to_vec();
        expected.sort();

        assert_eq!(found, expected);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("does_not_exist"));
    }

    #[test]
    fn detect_dominant_timeline_settings_prefers_landscape_then_falls_back() {
        // Empty -> default 4K 25fps.
        let default = detect_dominant_timeline_settings(&[]);
        assert_eq!(default, TimelineSettings::default());

        // Mix of 3 portrait clips (4K 30fps) and 2 landscape clips (4K 50fps) + 1 landscape (1080p 25fps).
        // Landscape clips must take precedence over portrait clips.
        let clips = vec![
            make_clip("p1", 3840, 2160, -90, 30000, 1001),
            make_clip("p2", 3840, 2160, -90, 30000, 1001),
            make_clip("p3", 3840, 2160, -90, 30000, 1001),
            make_clip("l1", 3840, 2160, 0, 50, 1),
            make_clip("l2", 3840, 2160, 0, 50, 1),
            make_clip("l3", 1920, 1080, 0, 25, 1),
        ];

        let detected = detect_dominant_timeline_settings(&clips);
        assert_eq!(detected.width, 3840);
        assert_eq!(detected.height, 2160);
        assert_eq!(detected.fps_num, 50);
        assert_eq!(detected.fps_den, 1);
        assert_eq!(detected.fcpxml_version, "1.9");

        // Only portrait clips -> falls back to dominant portrait display format.
        let portrait_only = vec![
            make_clip("p1", 3840, 2160, -90, 30000, 1001),
            make_clip("p2", 3840, 2160, -90, 30000, 1001),
            make_clip("p3", 1920, 1080, 90, 25, 1),
        ];
        let portrait_detected = detect_dominant_timeline_settings(&portrait_only);
        assert_eq!(portrait_detected.width, 2160);
        assert_eq!(portrait_detected.height, 3840);
        assert_eq!(portrait_detected.fps_num, 30000);
        assert_eq!(portrait_detected.fps_den, 1001);
    }
}
