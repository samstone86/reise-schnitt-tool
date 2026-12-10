//! Atomic JSON persistence for project files and `.cutcache/` analysis data.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::{CutError, Result};
use crate::models::{
    AnalysisCacheKey, ClipAnalysis, MediaMetadata, ProjectFile, CURRENT_SCHEMA_VERSION,
};

/// Legacy filename of the project document inside a project directory.
pub const PROJECT_FILE_NAME: &str = "project.json";

/// Returns the sanitized project filename `project-<Projektname>.json` for a project name.
///
/// Whitespace and non-alphanumeric characters (except `-` and `_`) are collapsed into `-`.
/// Falls back to `project.json` if the sanitized slug is empty.
pub fn project_file_name_for_project(project_name: &str) -> String {
    let mut slug = String::new();
    let mut prev_sep = false;

    for ch in project_name.trim().chars() {
        if ch.is_alphanumeric() {
            slug.push(ch);
            prev_sep = false;
        } else if !slug.is_empty() && !prev_sep {
            slug.push('-');
            prev_sep = true;
        }
    }

    let cleaned = slug.trim_matches(|c| c == '-' || c == '_');
    if cleaned.is_empty() {
        PROJECT_FILE_NAME.to_string()
    } else {
        format!("project-{cleaned}.json")
    }
}

/// Returns `<project_dir>/project-<Projektname>.json`.
pub fn project_file_path_for_name(project_dir: &Path, project_name: &str) -> PathBuf {
    project_dir.join(project_file_name_for_project(project_name))
}

/// Hidden cache directory inside a project directory.
pub const CACHE_DIR_NAME: &str = ".cutcache";

/// Subdirectory inside `.cutcache/` storing generated hover thumbnails.
pub const THUMBNAILS_DIR_NAME: &str = "thumbnails";

/// Subdirectory inside `.cutcache/` storing per-clip analysis JSON files.
pub const ANALYSIS_DIR_NAME: &str = "analysis";

/// Subdirectory inside `.cutcache/` storing per-clip `ffprobe` metadata cache files.
pub const PROBE_DIR_NAME: &str = "probe";

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Returns `<project_dir>/project.json`.
pub fn project_file_path(project_dir: &Path) -> PathBuf {
    project_dir.join(PROJECT_FILE_NAME)
}

/// Returns `<project_dir>/.cutcache`.
pub fn cache_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(CACHE_DIR_NAME)
}

/// Returns `<project_dir>/.cutcache/thumbnails`.
pub fn thumbnails_dir(project_dir: &Path) -> PathBuf {
    cache_dir(project_dir).join(THUMBNAILS_DIR_NAME)
}

/// Returns `<project_dir>/.cutcache/thumbnails/<sanitized_clip_id>`.
pub fn clip_thumbnails_dir(project_dir: &Path, clip_id: &str) -> PathBuf {
    thumbnails_dir(project_dir).join(sanitize_cache_id(clip_id))
}

/// Returns `<project_dir>/.cutcache/analysis`.
pub fn analysis_dir(project_dir: &Path) -> PathBuf {
    cache_dir(project_dir).join(ANALYSIS_DIR_NAME)
}

/// Returns `<project_dir>/.cutcache/analysis/<sanitized_clip_id>.json`.
pub fn analysis_cache_path(project_dir: &Path, clip_id: &str) -> PathBuf {
    let safe_id = sanitize_cache_id(clip_id);
    analysis_dir(project_dir).join(format!("{safe_id}.json"))
}

/// Returns `<project_dir>/.cutcache/probe`.
pub fn probe_cache_dir(project_dir: &Path) -> PathBuf {
    cache_dir(project_dir).join(PROBE_DIR_NAME)
}

/// Returns `<project_dir>/.cutcache/probe/<sanitized_clip_id>.json`.
pub fn probe_cache_path(project_dir: &Path, clip_id: &str) -> PathBuf {
    let safe_id = sanitize_cache_id(clip_id);
    probe_cache_dir(project_dir).join(format!("{safe_id}.json"))
}

/// Creates a new project directory layout (`project.json` + `.cutcache/`).
///
/// Fails with [`CutError::InvalidProjectName`] if `name` is blank, or
/// [`CutError::ProjectAlreadyExists`] if `project.json` already exists in `project_dir`.
pub fn create_project(
    name: impl Into<String>,
    project_dir: impl AsRef<Path>,
) -> Result<ProjectFile> {
    let raw_name = name.into();
    let trimmed_name = raw_name.trim();
    if trimmed_name.is_empty() {
        return Err(CutError::InvalidProjectName(
            "Project name must not be empty".to_string(),
        ));
    }

    let dir = project_dir.as_ref();
    let file_name = project_file_name_for_project(trimmed_name);
    let project_path = dir.join(&file_name);
    if project_path.exists() {
        return Err(CutError::ProjectAlreadyExists(project_path));
    }

    ensure_project_directories(dir)?;

    let mut project = ProjectFile::new(trimmed_name.to_string(), dir.to_path_buf());
    project.project_file_name = Some(file_name);
    save_project(&project)?;

    tracing::info!(
        project_name = %project.name,
        project_dir = %dir.display(),
        project_file = %project_path.display(),
        "Created new project"
    );

    Ok(project)
}

/// Resolves a project file path from either a direct `.json` file path or a project directory.
///
/// When given a directory, searches for `project-*.json` files and falls back to legacy
/// `project.json`. If multiple `project-*.json` files exist in the same directory, returns
/// an error asking the caller to select the specific project file directly.
fn resolve_project_file_path(path_or_dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let looks_like_json = path_or_dir
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"));

    if path_or_dir.is_file() || looks_like_json {
        let dir = path_or_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return Ok((dir, path_or_dir.to_path_buf()));
    }

    let dir = path_or_dir.to_path_buf();
    let mut named_files: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("project-") && name.ends_with(".json") {
                    named_files.push(path);
                }
            }
        }
    }
    named_files.sort();

    if named_files.len() == 1 {
        return Ok((dir, named_files.remove(0)));
    }

    let legacy_path = project_file_path(&dir);
    if named_files.is_empty() {
        return Ok((dir, legacy_path));
    }

    Err(CutError::InvalidProjectName(format!(
        "Im Ordner '{}' befinden sich mehrere Projektdateien ({}). Bitte wählen Sie die gewünschte project-*.json-Datei direkt aus.",
        dir.display(),
        named_files.len()
    )))
}

/// Migrates a raw JSON project document from schema V1 to V2, or deserializes V2 directly.
///
/// - `schemaVersion == 1`: upgrades `schemaVersion` to `2` and populates all V2 fields with
///   their defaults while preserving all V1 clips, analysis, decisions, timecodes, and cut plan.
/// - `schemaVersion == 2`: deserializes directly into [`ProjectFile`].
/// - Any other numeric `schemaVersion`: returns [`CutError::UnsupportedSchemaVersion`].
pub fn migrate_project_v1_to_v2(mut raw: serde_json::Value) -> Result<ProjectFile> {
    let version = raw.get("schemaVersion").and_then(serde_json::Value::as_u64);

    match version {
        Some(1) => {
            if let Some(obj) = raw.as_object_mut() {
                obj.insert(
                    "schemaVersion".to_string(),
                    serde_json::Value::from(CURRENT_SCHEMA_VERSION),
                );
            }
            let project: ProjectFile = serde_json::from_value(raw)
                .map_err(|err| CutError::serialization("migrating project v1 to v2", err))?;
            tracing::info!(
                project_name = %project.name,
                clip_count = project.clips.len(),
                "Migrated project schema from v1 to v2"
            );
            Ok(project)
        }
        Some(v) if v == u64::from(CURRENT_SCHEMA_VERSION) => serde_json::from_value(raw)
            .map_err(|err| CutError::serialization("deserializing project v2", err)),
        Some(other) => Err(CutError::UnsupportedSchemaVersion {
            found: u32::try_from(other).unwrap_or(u32::MAX),
            supported: CURRENT_SCHEMA_VERSION,
        }),
        None => serde_json::from_value(raw)
            .map_err(|err| CutError::serialization("reading project schemaVersion", err)),
    }
}

/// Loads and validates a project JSON file from either a direct `.json` path or a `project_dir`.
///
/// Transparently migrates V1 (`schemaVersion: 1`) project files to V2 in memory and updates
/// [`ProjectFile::project_dir`] and [`ProjectFile::project_file_name`] to match the opened
/// location so moved or legacy `project.json` files save cleanly back in place.
pub fn load_project(path_or_dir: impl AsRef<Path>) -> Result<ProjectFile> {
    let (dir, project_path) = resolve_project_file_path(path_or_dir.as_ref())?;

    let bytes = match fs::read(&project_path) {
        Ok(data) => data,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(CutError::ProjectNotFound(project_path));
        }
        Err(err) => return Err(CutError::io(&project_path, err)),
    };

    let raw: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| {
        CutError::serialization(format!("reading {}", project_path.display()), err)
    })?;

    let mut project = migrate_project_v1_to_v2(raw)?;

    project.project_dir = dir.clone();
    project.project_file_name = project_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned);
    ensure_project_directories(&dir)?;

    tracing::info!(
        project_name = %project.name,
        project_dir = %dir.display(),
        project_file = %project_path.display(),
        clip_count = project.clips.len(),
        "Loaded project"
    );

    Ok(project)
}

/// Atomically persists `project` to `<project.project_dir>/<project_file_name>`.
pub fn save_project(project: &ProjectFile) -> Result<()> {
    let file_name = project
        .project_file_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| project_file_name_for_project(&project.name));
    let project_path = project.project_dir.join(file_name);
    let bytes = serde_json::to_vec_pretty(project)
        .map_err(|err| CutError::serialization("serializing ProjectFile", err))?;

    atomic_write(&project_path, &bytes)?;

    tracing::debug!(
        project_name = %project.name,
        path = %project_path.display(),
        bytes = bytes.len(),
        "Saved project atomically"
    );

    Ok(())
}

/// Loads a cached [`ClipAnalysis`] if present and matching `expected_key`.
///
/// Returns `Ok(None)` when the cache file is missing, unreadable JSON (corrupt
/// cache), or invalidated by a changed [`AnalysisCacheKey`].
pub fn load_cached_analysis(
    project_dir: &Path,
    clip_id: &str,
    expected_key: &AnalysisCacheKey,
) -> Result<Option<ClipAnalysis>> {
    let path = analysis_cache_path(project_dir, clip_id);
    let bytes = match fs::read(&path) {
        Ok(data) => data,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CutError::io(&path, err)),
    };

    let analysis: ClipAnalysis = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(err) => {
            tracing::warn!(
                clip_id = %clip_id,
                path = %path.display(),
                error = %err,
                "Ignoring corrupt analysis cache file"
            );
            return Ok(None);
        }
    };

    if analysis.cache_key != *expected_key {
        tracing::debug!(
            clip_id = %clip_id,
            path = %path.display(),
            "Analysis cache invalidated due to changed file metadata"
        );
        return Ok(None);
    }

    Ok(Some(analysis))
}

/// Atomically writes a [`ClipAnalysis`] to `.cutcache/analysis/<clip_id>.json`.
pub fn save_cached_analysis(
    project_dir: &Path,
    clip_id: &str,
    analysis: &ClipAnalysis,
) -> Result<()> {
    let path = analysis_cache_path(project_dir, clip_id);
    let bytes = serde_json::to_vec_pretty(analysis).map_err(|err| {
        CutError::serialization(format!("serializing analysis for {clip_id}"), err)
    })?;

    atomic_write(&path, &bytes)?;
    Ok(())
}

/// Current probe cache schema version; increment whenever `MediaMetadata` gains new probed fields.
const CURRENT_PROBE_CACHE_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedProbe {
    #[serde(default)]
    probe_version: u32,
    cache_key: AnalysisCacheKey,
    metadata: MediaMetadata,
}

/// Loads cached [`MediaMetadata`] if present and matching `expected_key`.
///
/// Returns `Ok(None)` when the cache file is missing, contains corrupt JSON,
/// or is invalidated by a changed [`AnalysisCacheKey`].
pub fn load_cached_probe(
    project_dir: &Path,
    clip_id: &str,
    expected_key: &AnalysisCacheKey,
) -> Result<Option<MediaMetadata>> {
    let path = probe_cache_path(project_dir, clip_id);
    let bytes = match fs::read(&path) {
        Ok(data) => data,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CutError::io(&path, err)),
    };

    let cached: CachedProbe = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(err) => {
            tracing::warn!(
                clip_id = %clip_id,
                path = %path.display(),
                error = %err,
                "Ignoring corrupt probe cache file"
            );
            return Ok(None);
        }
    };

    if cached.probe_version != CURRENT_PROBE_CACHE_VERSION || cached.cache_key != *expected_key {
        tracing::debug!(
            clip_id = %clip_id,
            path = %path.display(),
            "Probe cache invalidated due to version or changed file metadata"
        );
        return Ok(None);
    }

    Ok(Some(cached.metadata))
}

/// Atomically writes [`MediaMetadata`] keyed by `cache_key` to `.cutcache/probe/<clip_id>.json`.
pub fn save_cached_probe(
    project_dir: &Path,
    clip_id: &str,
    cache_key: &AnalysisCacheKey,
    metadata: &MediaMetadata,
) -> Result<()> {
    let path = probe_cache_path(project_dir, clip_id);
    let payload = CachedProbe {
        probe_version: CURRENT_PROBE_CACHE_VERSION,
        cache_key: cache_key.clone(),
        metadata: metadata.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&payload)
        .map_err(|err| CutError::serialization(format!("serializing probe for {clip_id}"), err))?;

    atomic_write(&path, &bytes)?;
    Ok(())
}

fn ensure_project_directories(project_dir: &Path) -> Result<()> {
    for dir in [
        project_dir.to_path_buf(),
        cache_dir(project_dir),
        thumbnails_dir(project_dir),
        analysis_dir(project_dir),
        probe_cache_dir(project_dir),
    ] {
        fs::create_dir_all(&dir).map_err(|err| CutError::io(&dir, err))?;
    }
    Ok(())
}

fn sanitize_cache_id(clip_id: &str) -> String {
    let sanitized: String = clip_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();

    if sanitized.is_empty() {
        "clip".to_string()
    } else {
        sanitized
    }
}

/// Writes `bytes` to a unique temporary file in the target's parent directory,
/// flushes to disk with `sync_all`, and atomically renames over `target`.
pub(crate) fn atomic_write(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().ok_or_else(|| {
        CutError::InvalidInput(format!(
            "Target path '{}' has no parent directory",
            target.display()
        ))
    })?;

    fs::create_dir_all(parent).map_err(|err| CutError::io(parent, err))?;

    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let pid = std::process::id();
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".{file_name}.{pid}.{seq}.tmp"));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(CutError::io(&temp_path, err));
    }

    if let Err(err) = fs::rename(&temp_path, target) {
        let _ = fs::remove_file(&temp_path);
        return Err(CutError::io(target, err));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        CameraOffset, Clip, ClipDecision, CutEntry, CutPlan, CutRules, DuckingFallbackMode,
        ExportOptions, GpsCoords, ImportSource, JlCutRules, MediaMetadata, MusicRules, MusicTrack,
        Orientation, RationalTime, RejectionReason, SortOrder, TimeRange, TimeWindowMetrics,
        TimelineSettings, TrimMode, VarietyPreset, VarietyRules,
    };
    use chrono::Utc;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "cutcore_test_{label}_{}_{}",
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

    fn sample_analysis(key: AnalysisCacheKey) -> ClipAnalysis {
        ClipAnalysis {
            cache_key: key,
            window_secs: 0.5,
            windows: vec![TimeWindowMetrics {
                start_secs: 0.0,
                end_secs: 0.5,
                sharpness: 0.82,
                mean_luma: 0.51,
                clipped_black_ratio: 0.01,
                clipped_white_ratio: 0.02,
                shake_score: 0.12,
                motion_amount: 0.34,
                is_black: false,
                is_freeze: false,
                scene_change: false,
                audio_rms_db: Some(-20.5),
                speech_activity: true,
                end_click_detected: false,
                quality_score: 0.85,
            }],
            overall_score: 0.85,
            mean_audio_rms_db: Some(-20.5),
            visual_signature: None,
        }
    }

    #[test]
    fn default_rules_and_timeline_match_v1_spec() {
        let rules = CutRules::default();
        assert_eq!(rules.trim_mode, TrimMode::CleanEdges);
        assert!((rules.min_clip_duration_secs - 2.0).abs() < f64::EPSILON);
        assert_eq!(rules.max_clip_duration_secs, Some(15.0));
        assert!((rules.min_quality_score - 0.35).abs() < f32::EPSILON);
        assert_eq!(rules.sort_order, SortOrder::Chronological);
        assert!(rules.audio_trim.enabled);
        assert!((rules.audio_trim.speech_pre_roll_secs - 1.0).abs() < f64::EPSILON);
        assert!((rules.audio_trim.speech_search_window_secs - 6.0).abs() < f64::EPSILON);
        assert!(rules.audio_trim.remove_end_clicks);
        assert!(rules.audio_trim.protect_speech);
        assert!(rules.audio_normalization.enabled);
        assert!((rules.audio_normalization.target_rms_db - (-18.0)).abs() < f32::EPSILON);
        assert!((rules.audio_normalization.max_gain_db - 15.0).abs() < f32::EPSILON);
        assert_eq!(rules.seed, 42);

        let timeline = TimelineSettings::default();
        assert_eq!(timeline.fps_num, 25);
        assert_eq!(timeline.fps_den, 1);
        assert_eq!(timeline.width, 3840);
        assert_eq!(timeline.height, 2160);
        assert_eq!(timeline.fcpxml_version, "1.9");
    }

    #[test]
    fn project_file_json_round_trip_uses_camel_case() {
        let now = Utc::now();
        let cache_key = AnalysisCacheKey {
            source_path: PathBuf::from("/footage/clip01.mp4"),
            file_size: 12_345_678,
            modified_unix_secs: 1_700_000_000,
        };

        let mut project = ProjectFile::new("Island 2026", PathBuf::from("/projects/island"));
        project.import_sources = vec![
            ImportSource::Folder {
                path: PathBuf::from("/footage"),
            },
            ImportSource::Fcpxml {
                path: PathBuf::from("/resolve/rough.fcpxml"),
            },
        ];
        project.clips = vec![Clip {
            id: "clip-001".to_string(),
            source_path: cache_key.source_path.clone(),
            file_size: cache_key.file_size,
            modified_unix_secs: cache_key.modified_unix_secs,
            metadata: Some(MediaMetadata {
                duration_secs: 12.5,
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
                creation_time: Some(now),
                camera_model: Some("Sony A7 IV".to_string()),
                gps: Some(GpsCoords {
                    latitude: 64.1466,
                    longitude: -21.9426,
                    altitude: Some(14.0),
                }),
                timecode: Some("11:42:07:00".to_string()),
                timecode_fps_num: None,
                timecode_fps_den: None,
                probe_version: crate::models::CURRENT_PROBE_VERSION,
            }),
            thumbnails: vec![PathBuf::from(".cutcache/thumbnails/clip-001_0.jpg")],
            analysis: Some(sample_analysis(cache_key)),
            decision: ClipDecision::Favorite,
            user_overridden: true,
            rejection_reasons: vec![RejectionReason::TooShaky],
            timeline_index: Some(0),
            source_bounds: Some(TimeRange {
                start_secs: 1.0,
                end_secs: 11.0,
            }),
            probe_error: None,
        }];
        project.camera_offsets = vec![CameraOffset {
            camera_key: "Sony A7 IV".to_string(),
            offset_secs: 3600,
        }];
        project.music_tracks = vec![MusicTrack {
            id: "music-001".to_string(),
            source_path: PathBuf::from("/music/theme.wav"),
            duration_secs: 120.5,
            gain_db: -6.0,
            beats_secs: vec![0.5, 1.0, 1.5],
        }];
        project.export_options = ExportOptions {
            include_jl_cuts: true,
            include_music: true,
            include_ducking: true,
            ducking_fallback_mode: DuckingFallbackMode::Segmented,
        };
        project.last_cut_plan = Some(CutPlan {
            created_at: now,
            seed: 42,
            timeline: TimelineSettings::default(),
            total_duration: RationalTime::new(250, 25).expect("valid total duration"),
            entries: vec![CutEntry {
                clip_id: "clip-001".to_string(),
                source_path: PathBuf::from("/footage/clip01.mp4"),
                in_point: RationalTime::new(25, 25).expect("valid in_point"),
                duration: RationalTime::new(250, 25).expect("valid duration"),
                timeline_offset: RationalTime::zero(),
                gain_db: Some(2.5),
                speech_protected: true,
                end_click_trimmed: true,
                locked: true,
                j_cut_frames: Some(-10),
                l_cut_frames: Some(8),
                audio_fade_in_frames: 3,
                audio_fade_out_frames: 3,
                skip_or_move_reason: Some("Variety spacing".to_string()),
            }],
            excluded_clip_ids: vec!["clip-002".to_string()],
            skipped_clip_reasons: std::collections::BTreeMap::new(),
        });

        let json = serde_json::to_string_pretty(&project).expect("serialize project");
        assert!(json.contains("\"schemaVersion\""));
        assert!(json.contains("\"projectDir\""));
        assert!(json.contains("\"importSources\""));
        assert!(json.contains("\"type\": \"folder\""));
        assert!(json.contains("\"type\": \"fcpxml\""));
        assert!(json.contains("\"minClipDurationSecs\""));
        assert!(json.contains("\"speechPreRollSecs\""));
        assert!(json.contains("\"targetRmsDb\""));
        assert!(json.contains("\"fcpxmlVersion\""));
        assert!(json.contains("\"lastCutPlan\""));
        assert!(json.contains("\"cameraOffsets\""));
        assert!(json.contains("\"musicTracks\""));
        assert!(json.contains("\"exportOptions\""));
        assert!(json.contains("\"duckingFallbackMode\": \"segmented\""));
        assert!(json.contains("\"jCutFrames\": -10"));
        assert!(json.contains("\"lCutFrames\": 8"));
        assert!(json.contains("\"skipOrMoveReason\""));

        let decoded: ProjectFile = serde_json::from_str(&json).expect("deserialize project");
        assert_eq!(decoded, project);
    }

    #[test]
    fn migrates_v1_project_file_to_v2_preserving_all_data() {
        let tmp = TempDirGuard::new("v1_migration");
        let project_file = tmp.path().join("project-Island-V1.json");
        let v1_json = serde_json::json!({
            "schemaVersion": 1,
            "name": "Island V1",
            "projectDir": "/legacy/projects/island",
            "projectFileName": "project-Island-V1.json",
            "importSources": [
                { "type": "folder", "path": "/footage/island" }
            ],
            "clips": [
                {
                    "id": "clip-v1-001",
                    "sourcePath": "/footage/island/C0001.MP4",
                    "fileSize": 98765432,
                    "modifiedUnixSecs": 1700000123,
                    "metadata": {
                        "durationSecs": 14.5,
                        "fpsNum": 25,
                        "fpsDen": 1,
                        "width": 3840,
                        "height": 2160,
                        "rotation": 0,
                        "orientation": "landscape",
                        "codec": "hevc",
                        "bitDepth": 10,
                        "isHdr": false,
                        "hasAudio": true,
                        "audioSampleRate": 48000,
                        "audioChannels": 2,
                        "creationTime": "2025-07-12T10:15:30Z",
                        "cameraModel": "Sony A7 IV",
                        "gps": {
                            "latitude": 64.1466,
                            "longitude": -21.9426,
                            "altitude": 14.0
                        },
                        "timecode": "10:15:30:00",
                        "timecodeFpsNum": 25,
                        "timecodeFpsDen": 1,
                        "probeVersion": 3
                    },
                    "thumbnails": [".cutcache/thumbnails/clip-v1-001/0.jpg"],
                    "analysis": {
                        "cacheKey": {
                            "sourcePath": "/footage/island/C0001.MP4",
                            "fileSize": 98765432,
                            "modifiedUnixSecs": 1700000123
                        },
                        "windowSecs": 0.5,
                        "windows": [
                            {
                                "startSecs": 0.0,
                                "endSecs": 0.5,
                                "sharpness": 0.88,
                                "meanLuma": 0.52,
                                "clippedBlackRatio": 0.01,
                                "clippedWhiteRatio": 0.02,
                                "shakeScore": 0.11,
                                "motionAmount": 0.27,
                                "isBlack": false,
                                "isFreeze": false,
                                "sceneChange": false,
                                "audioRmsDb": -21.0,
                                "speechActivity": true,
                                "endClickDetected": false,
                                "qualityScore": 0.86
                            }
                        ],
                        "overallScore": 0.86,
                        "meanAudioRmsDb": -21.0
                    },
                    "decision": "favorite",
                    "userOverridden": true,
                    "rejectionReasons": [],
                    "timelineIndex": 0,
                    "sourceBounds": {
                        "startSecs": 1.0,
                        "endSecs": 12.0
                    },
                    "probeError": null
                }
            ],
            "rules": {
                "trimMode": "bestWindow",
                "minClipDurationSecs": 2.5,
                "maxClipDurationSecs": 12.0,
                "minQualityScore": 0.4,
                "sortOrder": "chronological",
                "audioTrim": {
                    "enabled": true,
                    "speechPreRollSecs": 1.2,
                    "speechSearchWindowSecs": 5.5,
                    "removeEndClicks": true,
                    "protectSpeech": true
                },
                "audioNormalization": {
                    "enabled": true,
                    "targetRmsDb": -16.0,
                    "maxGainDb": 12.0
                },
                "seed": 99
            },
            "timeline": {
                "fpsNum": 25,
                "fpsDen": 1,
                "width": 3840,
                "height": 2160,
                "fcpxmlVersion": "1.9"
            },
            "lastCutPlan": {
                "createdAt": "2025-07-12T12:00:00Z",
                "seed": 99,
                "timeline": {
                    "fpsNum": 25,
                    "fpsDen": 1,
                    "width": 3840,
                    "height": 2160,
                    "fcpxmlVersion": "1.9"
                },
                "totalDuration": { "num": 200, "den": 25 },
                "entries": [
                    {
                        "clipId": "clip-v1-001",
                        "sourcePath": "/footage/island/C0001.MP4",
                        "inPoint": { "num": 25, "den": 25 },
                        "duration": { "num": 200, "den": 25 },
                        "timelineOffset": { "num": 0, "den": 1 },
                        "gainDb": 3.0,
                        "speechProtected": true,
                        "endClickTrimmed": false
                    }
                ],
                "excludedClipIds": ["clip-v1-002"]
            }
        });

        let bytes = serde_json::to_vec_pretty(&v1_json).expect("serialize v1 fixture");
        atomic_write(&project_file, &bytes).expect("write v1 fixture");

        let migrated = load_project(&project_file).expect("load and migrate v1 project");
        assert_eq!(migrated.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(migrated.schema_version, 2);
        assert_eq!(migrated.name, "Island V1");
        assert_eq!(
            migrated.project_file_name.as_deref(),
            Some("project-Island-V1.json")
        );
        assert_eq!(migrated.import_sources.len(), 1);
        assert_eq!(migrated.clips.len(), 1);

        let clip = &migrated.clips[0];
        assert_eq!(clip.id, "clip-v1-001");
        assert_eq!(clip.decision, ClipDecision::Favorite);
        assert!(clip.user_overridden);
        let meta = clip.metadata.as_ref().expect("metadata preserved");
        assert_eq!(meta.timecode.as_deref(), Some("10:15:30:00"));
        assert_eq!(meta.camera_model.as_deref(), Some("Sony A7 IV"));
        let analysis = clip.analysis.as_ref().expect("analysis preserved");
        assert!((analysis.overall_score - 0.86).abs() < f32::EPSILON);
        assert_eq!(analysis.windows.len(), 1);
        assert!(analysis.windows[0].speech_activity);

        // V1 rules preserved, V2 rule sub-structs populated with defaults.
        assert_eq!(migrated.rules.trim_mode, TrimMode::BestWindow);
        assert!((migrated.rules.min_clip_duration_secs - 2.5).abs() < f64::EPSILON);
        assert_eq!(migrated.rules.seed, 99);
        assert_eq!(migrated.rules.variety, VarietyRules::default());
        assert_eq!(migrated.rules.variety.preset, VarietyPreset::Balanced);
        assert_eq!(migrated.rules.jl_cuts, JlCutRules::default());
        assert_eq!(migrated.rules.music, MusicRules::default());

        // V2 project-level defaults populated.
        assert!(migrated.camera_offsets.is_empty());
        assert!(migrated.music_tracks.is_empty());
        assert_eq!(migrated.export_options, ExportOptions::default());

        // V1 lastCutPlan preserved, V2 CutEntry fields populated with defaults.
        let plan = migrated.last_cut_plan.as_ref().expect("plan preserved");
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.excluded_clip_ids, vec!["clip-v1-002".to_string()]);
        let entry = &plan.entries[0];
        assert_eq!(entry.clip_id, "clip-v1-001");
        assert_eq!(entry.gain_db, Some(3.0));
        assert!(entry.speech_protected);
        assert!(!entry.locked);
        assert_eq!(entry.j_cut_frames, None);
        assert_eq!(entry.l_cut_frames, None);
        assert_eq!(entry.audio_fade_in_frames, 0);
        assert_eq!(entry.audio_fade_out_frames, 0);
        assert_eq!(entry.skip_or_move_reason, None);
    }

    #[test]
    fn create_load_and_atomic_save_project() {
        let tmp = TempDirGuard::new("atomic_save");

        let mut created = create_project("Alpen Tour", tmp.path()).expect("create project");
        assert_eq!(created.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(created.name, "Alpen Tour");
        assert_eq!(
            created.project_file_name.as_deref(),
            Some("project-Alpen-Tour.json")
        );
        assert!(project_file_path_for_name(tmp.path(), "Alpen Tour").is_file());
        assert!(cache_dir(tmp.path()).is_dir());
        assert!(thumbnails_dir(tmp.path()).is_dir());
        assert!(analysis_dir(tmp.path()).is_dir());

        // Creating again with the same name in the same directory must fail.
        let dup = create_project("Alpen Tour", tmp.path());
        assert!(matches!(dup, Err(CutError::ProjectAlreadyExists(_))));

        // Modify and save atomically.
        created.rules.min_quality_score = 0.5;
        created.timeline.fps_num = 50;
        save_project(&created).expect("save updated project");

        // Ensure no leftover .tmp files exist.
        let leftover_tmps: Vec<_> = fs::read_dir(tmp.path())
            .expect("read project dir")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .map(|name| name.ends_with(".tmp"))
                    .unwrap_or(false)
            })
            .collect();
        assert!(leftover_tmps.is_empty());

        // Load by directory (finds the single project-*.json) AND by direct file path.
        let loaded_by_dir = load_project(tmp.path()).expect("load project by dir");
        assert_eq!(loaded_by_dir, created);

        let direct_file = project_file_path_for_name(tmp.path(), "Alpen Tour");
        let loaded_by_file = load_project(&direct_file).expect("load project by file");
        assert_eq!(loaded_by_file, created);
    }

    #[test]
    fn named_project_filename_sanitization_and_legacy_fallback() {
        assert_eq!(
            project_file_name_for_project("Elsas 2024"),
            "project-Elsas-2024.json"
        );
        assert_eq!(
            project_file_name_for_project("  Norwegen / Reise: 2026! "),
            "project-Norwegen-Reise-2026.json"
        );
        assert_eq!(project_file_name_for_project("///"), "project.json");

        // Legacy project.json remains loadable and saves back to project.json.
        let tmp = TempDirGuard::new("legacy_project_json");
        let legacy = ProjectFile::new("Altprojekt", tmp.path().to_path_buf());
        let legacy_path = project_file_path(tmp.path());
        let bytes = serde_json::to_vec_pretty(&legacy).expect("serialize legacy");
        atomic_write(&legacy_path, &bytes).expect("write legacy");

        let loaded = load_project(tmp.path()).expect("load legacy");
        assert_eq!(loaded.name, "Altprojekt");
        assert_eq!(loaded.project_file_name.as_deref(), Some("project.json"));
    }

    #[test]
    fn create_project_rejects_blank_name_and_load_rejects_bad_schema() {
        let tmp = TempDirGuard::new("validation");

        let err = create_project("   ", tmp.path());
        assert!(matches!(err, Err(CutError::InvalidProjectName(_))));

        let missing = load_project(tmp.path());
        assert!(matches!(missing, Err(CutError::ProjectNotFound(_))));

        let mut bad_project = ProjectFile::new("Future", tmp.path().to_path_buf());
        bad_project.schema_version = CURRENT_SCHEMA_VERSION + 99;
        save_project(&bad_project).expect("write future schema");

        let unsupported = load_project(tmp.path());
        assert!(matches!(
            unsupported,
            Err(CutError::UnsupportedSchemaVersion { found, supported })
                if found == CURRENT_SCHEMA_VERSION + 99 && supported == CURRENT_SCHEMA_VERSION
        ));
    }

    #[test]
    fn analysis_cache_validates_key_and_handles_corrupt_files() {
        let tmp = TempDirGuard::new("analysis_cache");
        let _ = create_project("Cache Test", tmp.path()).expect("create project");

        let key = AnalysisCacheKey {
            source_path: PathBuf::from("/clips/c001.mov"),
            file_size: 500_000,
            modified_unix_secs: 1_710_000_000,
        };
        let analysis = sample_analysis(key.clone());

        save_cached_analysis(tmp.path(), "clip/001", &analysis).expect("save cache");

        // Sanitized path stays inside .cutcache/analysis/.
        let cache_path = analysis_cache_path(tmp.path(), "clip/001");
        assert_eq!(
            cache_path.parent(),
            Some(analysis_dir(tmp.path()).as_path())
        );

        // Exact key hit.
        let hit = load_cached_analysis(tmp.path(), "clip/001", &key).expect("load hit");
        assert_eq!(hit, Some(analysis));

        // Changed file size -> cache miss.
        let mut changed_size = key.clone();
        changed_size.file_size += 1;
        assert_eq!(
            load_cached_analysis(tmp.path(), "clip/001", &changed_size).expect("size miss"),
            None
        );

        // Changed mtime -> cache miss.
        let mut changed_mtime = key.clone();
        changed_mtime.modified_unix_secs += 10;
        assert_eq!(
            load_cached_analysis(tmp.path(), "clip/001", &changed_mtime).expect("mtime miss"),
            None
        );

        // Changed source path -> cache miss.
        let mut changed_path = key.clone();
        changed_path.source_path = PathBuf::from("/clips/other.mov");
        assert_eq!(
            load_cached_analysis(tmp.path(), "clip/001", &changed_path).expect("path miss"),
            None
        );

        // Corrupt JSON -> graceful cache miss (Ok(None)).
        fs::write(&cache_path, b"{ not valid json").expect("corrupt cache");
        assert_eq!(
            load_cached_analysis(tmp.path(), "clip/001", &key).expect("corrupt miss"),
            None
        );
    }

    #[test]
    fn probe_cache_round_trip_invalidation_and_corrupt_handling() {
        let tmp = TempDirGuard::new("probe_cache");
        let _ = create_project("Probe Cache Test", tmp.path()).expect("create project");
        assert!(probe_cache_dir(tmp.path()).is_dir());

        let key = AnalysisCacheKey {
            source_path: PathBuf::from("/clips/iphone_hdr.mov"),
            file_size: 42_000_000,
            modified_unix_secs: 1_720_000_000,
        };
        let meta = MediaMetadata {
            duration_secs: 15.25,
            fps_num: 30000,
            fps_den: 1001,
            width: 3840,
            height: 2160,
            rotation: -90,
            orientation: Orientation::Portrait,
            codec: "hevc".to_string(),
            bit_depth: Some(10),
            is_hdr: true,
            has_audio: true,
            audio_sample_rate: Some(48_000),
            audio_channels: Some(2),
            creation_time: Some(Utc::now()),
            camera_model: Some("Apple iPhone 15 Pro".to_string()),
            gps: Some(GpsCoords {
                latitude: 47.3769,
                longitude: 8.5417,
                altitude: Some(408.0),
            }),
            timecode: None,
            timecode_fps_num: None,
            timecode_fps_den: None,
            probe_version: crate::models::CURRENT_PROBE_VERSION,
        };

        // Missing file -> Ok(None).
        assert_eq!(
            load_cached_probe(tmp.path(), "clip:001", &key).expect("initial miss"),
            None
        );

        save_cached_probe(tmp.path(), "clip:001", &key, &meta).expect("save probe cache");

        let cache_path = probe_cache_path(tmp.path(), "clip:001");
        assert_eq!(
            cache_path.parent(),
            Some(probe_cache_dir(tmp.path()).as_path())
        );

        // Exact key hit.
        let hit = load_cached_probe(tmp.path(), "clip:001", &key).expect("load hit");
        assert_eq!(hit, Some(meta));

        // Changed file size -> cache miss.
        let mut changed_size = key.clone();
        changed_size.file_size += 128;
        assert_eq!(
            load_cached_probe(tmp.path(), "clip:001", &changed_size).expect("size miss"),
            None
        );

        // Changed mtime -> cache miss.
        let mut changed_mtime = key.clone();
        changed_mtime.modified_unix_secs += 60;
        assert_eq!(
            load_cached_probe(tmp.path(), "clip:001", &changed_mtime).expect("mtime miss"),
            None
        );

        // Changed path -> cache miss.
        let mut changed_path = key.clone();
        changed_path.source_path = PathBuf::from("/clips/renamed.mov");
        assert_eq!(
            load_cached_probe(tmp.path(), "clip:001", &changed_path).expect("path miss"),
            None
        );

        // Corrupt JSON -> graceful cache miss (Ok(None)).
        fs::write(&cache_path, b"not valid json").expect("corrupt probe cache");
        assert_eq!(
            load_cached_probe(tmp.path(), "clip:001", &key).expect("corrupt miss"),
            None
        );
    }

    #[test]
    fn orientation_and_rational_time_helpers() {
        assert_eq!(
            Orientation::from_dimensions(3840, 2160, 0),
            Orientation::Landscape
        );
        assert_eq!(
            Orientation::from_dimensions(3840, 2160, 90),
            Orientation::Portrait
        );
        assert_eq!(
            Orientation::from_dimensions(3840, 2160, -90),
            Orientation::Portrait
        );
        assert_eq!(
            Orientation::from_dimensions(1080, 1920, 180),
            Orientation::Portrait
        );
        assert_eq!(
            Orientation::from_dimensions(1080, 1080, 90),
            Orientation::Square
        );

        assert_eq!(RationalTime::zero().to_fcpxml_string(), "0s");
        assert_eq!(
            RationalTime::new(100, 25)
                .expect("valid")
                .to_fcpxml_string(),
            "4/1s"
        );
        assert_eq!(
            RationalTime::new(100, 25).expect("valid").to_secs(),
            Some(4.0)
        );
        assert!(RationalTime::new(10, 0).is_err());
    }
}
