//! Thin Tauri 2 backend shell for Leonardo PreCut.
//!
//! All domain logic and persistence live in the `cutcore` crate. This crate
//! manages desktop lifecycle, structured file logging, sidecar resolution,
//! cancellation state, progress events, and IPC commands.

pub mod sidecar;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use cutcore::analysis::evaluate_clip_decision;
use cutcore::camera_sync::{normalize_camera_key, summarize_cameras, CameraGroupSummary};
use cutcore::fcpxml::{export_fcpxml_v2_to_file, import_fcpxml_file, ImportedClipRef};
use cutcore::import::{detect_dominant_timeline_settings, scan_folders_recursive};
use cutcore::models::{
    AnalysisCacheKey, CameraOffset, Clip, ClipDecision, CutPlan, CutRules, ExportOptions,
    ImportSource, MusicTrack, ProjectFile, SortOrder, TimelineSettings,
};
use cutcore::peaks::{get_or_compute_audio_peaks, AudioPeaks};
use cutcore::pipeline::{
    analyze_clips as run_analyze_clips, probe_and_thumbnail_clips, AnalysisProgress, ProbeProgress,
};
use cutcore::planner::{generate_cut_plan as build_cut_plan, recalculate_preserving_locked};
use cutcore::probe::probe_audio_duration;
use cutcore::project_store;
use cutcore::proxies::{generate_proxies_for_cut_plan, ProxyGenerationResult, ProxyProgress};
use cutcore::thumbnails::{are_thumbnails_valid, DEFAULT_THUMBNAIL_COUNT};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::Mutex;
use tracing::{error, info, warn};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

/// Event name emitted to the frontend for long-running background jobs.
pub const JOB_PROGRESS_EVENT: &str = "job-progress";

/// Holds the non-blocking file logger guard for the lifetime of the application.
struct LogGuard(#[allow(dead_code)] Option<WorkerGuard>);

/// Shared application state managed by Tauri.
pub struct AppState {
    /// Currently active project, if any.
    pub project: Mutex<Option<ProjectFile>>,
    /// Cooperative cancellation flag checked by long-running jobs.
    pub cancel_flag: Arc<AtomicBool>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            project: Mutex::new(None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl AppState {
    /// Marks the active background job as cancelled.
    pub fn request_cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    /// Resets the cancellation flag before starting a new background job.
    pub fn reset_cancel(&self) {
        self.cancel_flag.store(false, Ordering::SeqCst);
    }

    /// Returns whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }
}

/// Progress payload emitted on the `"job-progress"` Tauri event channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgressEvent {
    pub job_type: String,
    pub done: u64,
    pub total: u64,
    pub current_file: Option<String>,
    pub cancelled: bool,
}

/// Application metadata returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub ffmpeg_license_notice: String,
    pub sidecar_available: bool,
}

/// Emits a [`JobProgressEvent`] to all frontend listeners without panicking.
pub fn emit_job_progress(app: &AppHandle, event: &JobProgressEvent) {
    if let Err(err) = app.emit(JOB_PROGRESS_EVENT, event) {
        warn!(error = %err, "Failed to emit job-progress event");
    }
}

/// Initializes structured `tracing` logging to `<app_data_dir>/logs/app.log` (daily rotation)
/// and `stderr`. Returns the non-blocking writer guard when file logging is active.
fn init_logging(app: &AppHandle) -> Option<WorkerGuard> {
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,leonardo_precut_lib=debug,cutcore=debug"));

    let stderr_layer = fmt::layer().with_writer(std::io::stderr).with_target(true);

    let file_setup = app.path().app_data_dir().ok().and_then(|data_dir| {
        let log_dir = data_dir.join("logs");
        if let Err(err) = std::fs::create_dir_all(&log_dir) {
            eprintln!(
                "Warning: could not create log directory {}: {err}",
                log_dir.display()
            );
            return None;
        }
        let file_appender = tracing_appender::rolling::daily(&log_dir, "app.log");
        let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
        Some((non_blocking, guard))
    });

    match file_setup {
        Some((non_blocking, guard)) => {
            let file_layer = fmt::layer()
                .with_ansi(false)
                .with_target(true)
                .with_writer(non_blocking);

            let _ = tracing_subscriber::registry()
                .with(env_filter)
                .with(stderr_layer)
                .with(file_layer)
                .try_init();

            Some(guard)
        }
        None => {
            let _ = tracing_subscriber::registry()
                .with(env_filter)
                .with(stderr_layer)
                .try_init();

            None
        }
    }
}

/// Creates a new project in `project_dir`, stores it in application state, and returns it.
#[tauri::command]
async fn create_project(
    name: String,
    project_dir: String,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let trimmed_name = name.trim();
    if trimmed_name.is_empty() {
        return Err("Bitte geben Sie einen Projektnamen ein.".to_string());
    }

    let trimmed_dir = project_dir.trim();
    if trimmed_dir.is_empty() {
        return Err("Bitte wählen Sie einen Projektordner aus.".to_string());
    }

    let dir_path = PathBuf::from(trimmed_dir);
    let project = project_store::create_project(trimmed_name, &dir_path).map_err(|err| {
        error!(error = %err, dir = %dir_path.display(), "Failed to create project");
        format!("Projekt konnte nicht erstellt werden: {err}")
    })?;

    info!(name = %project.name, dir = %project.project_dir.display(), "Created project");

    let mut guard = state.project.lock().await;
    *guard = Some(project.clone());
    Ok(project)
}

/// Opens an existing project from `project_dir`, stores it in application state, and returns it.
#[tauri::command]
async fn open_project(
    project_dir: String,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let trimmed_dir = project_dir.trim();
    if trimmed_dir.is_empty() {
        return Err("Bitte wählen Sie einen Projektordner aus.".to_string());
    }

    let dir_path = PathBuf::from(trimmed_dir);
    let project = project_store::load_project(&dir_path).map_err(|err| {
        error!(error = %err, dir = %dir_path.display(), "Failed to open project");
        format!("Projekt konnte nicht geöffnet werden: {err}")
    })?;

    info!(name = %project.name, dir = %project.project_dir.display(), "Opened project");

    let mut guard = state.project.lock().await;
    *guard = Some(project.clone());
    Ok(project)
}

/// Persists the currently loaded project to disk.
#[tauri::command]
async fn save_project(state: State<'_, AppState>) -> Result<(), String> {
    let guard = state.project.lock().await;
    let Some(project) = guard.as_ref() else {
        return Err("Es ist derzeit kein Projekt geöffnet.".to_string());
    };

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project");
        format!("Projekt konnte nicht gespeichert werden: {err}")
    })?;

    info!(name = %project.name, "Saved project");
    Ok(())
}

/// Returns the currently loaded project, or `None` if no project is open.
#[tauri::command]
async fn get_project_state(state: State<'_, AppState>) -> Result<Option<ProjectFile>, String> {
    let guard = state.project.lock().await;
    Ok(guard.clone())
}

/// Updates the active project's cut rules, persists the project, and returns the updated state.
#[tauri::command]
async fn update_cut_rules(
    rules: CutRules,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err("Es ist derzeit kein Projekt geöffnet.".to_string());
    };

    project.rules = rules;
    for clip in &mut project.clips {
        if clip.analysis.is_some() {
            evaluate_clip_decision(clip, &project.rules);
        }
    }
    project.last_cut_plan = None;
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, "Failed to save updated cut rules");
        format!("Schnittregeln konnten nicht gespeichert werden: {err}")
    })?;

    info!(name = %project.name, "Updated cut rules");
    Ok(project.clone())
}

/// Updates the active project's timeline settings, persists the project, and returns the updated state.
#[tauri::command]
async fn update_timeline_settings(
    timeline: TimelineSettings,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err("Es ist derzeit kein Projekt geöffnet.".to_string());
    };

    project.timeline = timeline;
    project.last_cut_plan = None;
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, "Failed to save updated timeline settings");
        format!("Timeline-Einstellungen konnten nicht gespeichert werden: {err}")
    })?;

    info!(name = %project.name, "Updated timeline settings");
    Ok(project.clone())
}

/// Updates the active project's export options, persists the project on a blocking worker,
/// and returns the saved [`ExportOptions`] (avoiding a full multi-megabyte project IPC roundtrip).
#[tauri::command]
async fn update_export_options(
    export_options: ExportOptions,
    state: State<'_, AppState>,
) -> Result<ExportOptions, String> {
    let (snapshot, saved_options, project_name) = {
        let mut guard = state.project.lock().await;
        let Some(project) = guard.as_mut() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };

        project.export_options = export_options.clone();
        (project.clone(), export_options, project.name.clone())
    };

    tokio::task::spawn_blocking(move || project_store::save_project(&snapshot))
        .await
        .map_err(|err| {
            error!(error = %err, "Background save for export options failed");
            format!("Export-Optionen konnten nicht gespeichert werden: {err}")
        })?
        .map_err(|err| {
            error!(error = %err, "Failed to save updated export options");
            format!("Export-Optionen konnten nicht gespeichert werden: {err}")
        })?;

    info!(name = %project_name, "Updated export options");
    Ok(saved_options)
}

/// Returns per-camera summary statistics and full-hour timezone offset suggestions
/// for the currently loaded project.
#[tauri::command]
async fn get_camera_summaries(
    state: State<'_, AppState>,
) -> Result<Vec<CameraGroupSummary>, String> {
    let guard = state.project.lock().await;
    let Some(project) = guard.as_ref() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    Ok(summarize_cameras(&project.clips, &project.camera_offsets))
}

/// Updates per-camera clock offsets for the active project, clears any stale cut plan,
/// persists the project, and returns the updated state.
#[tauri::command]
async fn update_camera_offsets(
    offsets: Vec<CameraOffset>,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let mut normalized_map: BTreeMap<String, i64> = BTreeMap::new();
    for offset in offsets {
        let key = normalize_camera_key(Some(offset.camera_key.as_str()));
        if offset.offset_secs == 0 {
            normalized_map.remove(&key);
        } else {
            normalized_map.insert(key, offset.offset_secs);
        }
    }

    project.camera_offsets = normalized_map
        .into_iter()
        .map(|(camera_key, offset_secs)| CameraOffset {
            camera_key,
            offset_secs,
        })
        .collect();
    project.last_cut_plan = None;

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, "Failed to save updated camera offsets");
        format!("Kamera-Zeitversatz konnte nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        offsets = project.camera_offsets.len(),
        "Updated camera offsets"
    );
    Ok(project.clone())
}

/// German error message returned when a command requires an active project.
const NO_PROJECT_ERROR: &str =
    "Kein Projekt geöffnet. Bitte legen Sie zuerst ein Projekt an oder öffnen Sie ein bestehendes.";

/// Reads filesystem size and modification timestamp for a media file path.
fn read_file_stat(path: &Path) -> (u64, i64, Option<String>) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
                .map(|dur| dur.as_secs() as i64)
                .unwrap_or(0);
            (meta.len(), modified, None)
        }
        Err(_) => (0, 0, Some("Datei nicht gefunden".to_string())),
    }
}

/// Generates the next unused clip identifier (`clip-0001`, `clip-0002`, ...).
fn allocate_clip_id(used_ids: &mut HashSet<String>, next_counter: &mut usize) -> String {
    loop {
        let candidate = format!("clip-{:04}", *next_counter);
        *next_counter += 1;
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    }
}

/// Generates the next unused music track identifier (`music-0001`, `music-0002`, ...).
fn allocate_music_id(used_ids: &mut HashSet<String>, next_counter: &mut usize) -> String {
    loop {
        let candidate = format!("music-{:04}", *next_counter);
        *next_counter += 1;
        if used_ids.insert(candidate.clone()) {
            return candidate;
        }
    }
}

/// Converts a [`ProbeProgress`] update into a [`JobProgressEvent`] and emits it to the frontend.
fn emit_probing_progress(app: &AppHandle, progress: ProbeProgress) {
    emit_job_progress(
        app,
        &JobProgressEvent {
            job_type: "probing".to_string(),
            done: progress.done,
            total: progress.total,
            current_file: progress.current_file,
            cancelled: progress.cancelled,
        },
    );
}

/// Converts an [`AnalysisProgress`] update into a [`JobProgressEvent`] and emits it to the frontend.
fn emit_analysis_progress(app: &AppHandle, progress: AnalysisProgress) {
    emit_job_progress(
        app,
        &JobProgressEvent {
            job_type: "analysis".to_string(),
            done: progress.done,
            total: progress.total,
            current_file: progress.current_file,
            cancelled: progress.cancelled,
        },
    );
}

/// Converts a [`ProxyProgress`] update into a [`JobProgressEvent`] and emits it to the frontend.
fn emit_proxy_progress(app: &AppHandle, progress: ProxyProgress) {
    emit_job_progress(
        app,
        &JobProgressEvent {
            job_type: "proxies".to_string(),
            done: progress.done,
            total: progress.total,
            current_file: progress.current_file,
            cancelled: progress.cancelled,
        },
    );
}

/// Converts an [`ImportedClipRef`] from an FCPXML timeline into a project [`Clip`].
fn clip_from_imported_ref(clip_ref: ImportedClipRef, idx: usize) -> Clip {
    let (file_size, modified_unix_secs, probe_error) = read_file_stat(&clip_ref.source_path);

    Clip {
        id: format!("clip-{:04}", idx + 1),
        source_path: clip_ref.source_path,
        file_size,
        modified_unix_secs,
        metadata: None,
        thumbnails: Vec::new(),
        analysis: None,
        decision: ClipDecision::Keep,
        user_overridden: false,
        rejection_reasons: Vec::new(),
        timeline_index: Some(clip_ref.timeline_index),
        source_bounds: clip_ref.source_bounds,
        probe_error,
    }
}

/// Recursively imports media files from one or more folders, probes metadata and
/// generates hover thumbnails in parallel, and persists the updated project.
#[tauri::command]
async fn import_folders(
    folder_paths: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let folders: Vec<PathBuf> = folder_paths
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect();

    if folders.is_empty() {
        return Err("Bitte wählen Sie mindestens einen Ordner zum Importieren aus.".to_string());
    }

    let (ffmpeg_bin, ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    let (project_dir, existing_paths, mut used_ids, had_zero_clips) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };
        let paths: HashSet<PathBuf> = project
            .clips
            .iter()
            .map(|c| c.source_path.clone())
            .collect();
        let ids: HashSet<String> = project.clips.iter().map(|c| c.id.clone()).collect();
        (
            project.project_dir.clone(),
            paths,
            ids,
            project.clips.is_empty(),
        )
    };

    state.reset_cancel();
    let cancel_flag = Arc::clone(&state.cancel_flag);
    let folders_for_scan = folders.clone();
    let app_handle = app.clone();

    let (new_clips, cancelled) = tokio::task::spawn_blocking(move || {
        let (scanned_paths, warnings) = scan_folders_recursive(&folders_for_scan);
        for warning in warnings {
            warn!(warning = %warning, "Folder scan warning");
        }

        let mut next_counter = used_ids.len() + 1;
        let mut clips: Vec<Clip> = scanned_paths
            .into_iter()
            .filter(|path| !existing_paths.contains(path))
            .map(|source_path| {
                let (file_size, modified_unix_secs, probe_error) = read_file_stat(&source_path);
                let id = allocate_clip_id(&mut used_ids, &mut next_counter);
                Clip {
                    id,
                    source_path,
                    file_size,
                    modified_unix_secs,
                    metadata: None,
                    thumbnails: Vec::new(),
                    analysis: None,
                    decision: ClipDecision::Keep,
                    user_overridden: false,
                    rejection_reasons: Vec::new(),
                    timeline_index: None,
                    source_bounds: None,
                    probe_error,
                }
            })
            .collect();

        let cancelled = if clips.is_empty() {
            false
        } else {
            probe_and_thumbnail_clips(
                &project_dir,
                &mut clips,
                &ffprobe_bin,
                &ffmpeg_bin,
                &cancel_flag,
                |progress| emit_probing_progress(&app_handle, progress),
            )
        };

        (clips, cancelled)
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background folder import task failed");
        format!("Ordnerimport wurde unerwartet unterbrochen: {err}")
    })?;

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    for folder in folders {
        let source = ImportSource::Folder { path: folder };
        if !project.import_sources.contains(&source) {
            project.import_sources.push(source);
        }
    }

    let current_paths: HashSet<PathBuf> = project
        .clips
        .iter()
        .map(|c| c.source_path.clone())
        .collect();
    let mut added_count = 0usize;
    for clip in new_clips {
        if !current_paths.contains(&clip.source_path) {
            project.clips.push(clip);
            added_count += 1;
        }
    }

    if had_zero_clips && !project.clips.is_empty() {
        project.timeline = detect_dominant_timeline_settings(&project.clips);
    }

    if added_count > 0 {
        project.last_cut_plan = None;
    }

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after folder import");
        format!("Projekt konnte nach dem Ordnerimport nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        added_clips = added_count,
        total_clips = project.clips.len(),
        cancelled,
        "Completed folder import"
    );

    Ok(project.clone())
}

/// Probes metadata and generates thumbnails for any clips in the open project
/// that are missing `metadata` or `thumbnails`.
#[tauri::command]
async fn probe_missing_clips(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let (ffmpeg_bin, ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    let (project_dir, mut clips_to_probe) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };

        let missing: Vec<Clip> = project
            .clips
            .iter()
            .filter(|c| {
                c.metadata
                    .as_ref()
                    .is_none_or(|m| m.probe_version < cutcore::models::CURRENT_PROBE_VERSION)
                    || !are_thumbnails_valid(&c.thumbnails, DEFAULT_THUMBNAIL_COUNT)
            })
            .cloned()
            .collect();

        if missing.is_empty() {
            return Ok(project.clone());
        }

        (project.project_dir.clone(), missing)
    };

    state.reset_cancel();
    let cancel_flag = Arc::clone(&state.cancel_flag);
    let app_handle = app.clone();

    let (probed_clips, cancelled) = tokio::task::spawn_blocking(move || {
        for clip in &mut clips_to_probe {
            let (file_size, modified_unix_secs, stat_err) = read_file_stat(&clip.source_path);
            if stat_err.is_none() {
                clip.file_size = file_size;
                clip.modified_unix_secs = modified_unix_secs;
                clip.probe_error = None;
            }
        }

        let cancelled = probe_and_thumbnail_clips(
            &project_dir,
            &mut clips_to_probe,
            &ffprobe_bin,
            &ffmpeg_bin,
            &cancel_flag,
            |progress| emit_probing_progress(&app_handle, progress),
        );

        (clips_to_probe, cancelled)
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background probe_missing_clips task failed");
        format!("Analyse der fehlenden Clips wurde unerwartet unterbrochen: {err}")
    })?;

    let probed_by_id: HashMap<String, Clip> = probed_clips
        .into_iter()
        .map(|clip| (clip.id.clone(), clip))
        .collect();

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    for clip in &mut project.clips {
        if let Some(updated) = probed_by_id.get(&clip.id) {
            clip.file_size = updated.file_size;
            clip.modified_unix_secs = updated.modified_unix_secs;
            clip.metadata = updated.metadata.clone();
            clip.thumbnails = updated.thumbnails.clone();
            clip.probe_error = updated.probe_error.clone();
        }
    }

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after probing missing clips");
        format!("Projekt konnte nach dem Laden der Metadaten nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        probed_count = probed_by_id.len(),
        cancelled,
        "Completed probing missing clips"
    );

    Ok(project.clone())
}

/// Runs video and audio quality analysis on all clips in the currently open project,
/// updates clip decisions according to the project's cut rules, persists the project,
/// and returns the updated project state.
#[tauri::command]
async fn analyze_clips(app: AppHandle, state: State<'_, AppState>) -> Result<ProjectFile, String> {
    let (ffmpeg_bin, _ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    let (project_dir, mut clips, rules) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };

        if project.clips.is_empty() {
            return Ok(project.clone());
        }

        (
            project.project_dir.clone(),
            project.clips.clone(),
            project.rules.clone(),
        )
    };

    state.reset_cancel();
    let cancel_flag = Arc::clone(&state.cancel_flag);
    let app_handle = app.clone();

    let (analyzed_clips, cancelled) = tokio::task::spawn_blocking(move || {
        let cancelled = run_analyze_clips(
            &project_dir,
            &mut clips,
            &rules,
            &ffmpeg_bin,
            &cancel_flag,
            move |progress| emit_analysis_progress(&app_handle, progress),
        );
        (clips, cancelled)
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background analyze_clips task failed");
        format!("Bild- und Tonanalyse wurde unerwartet unterbrochen: {err}")
    })?;

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let analyzed_count = analyzed_clips
        .iter()
        .filter(|clip| clip.analysis.is_some())
        .count();
    project.clips = analyzed_clips;

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after clip analysis");
        format!("Projekt konnte nach der Bild- und Tonanalyse nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        analyzed_count,
        total_clips = project.clips.len(),
        cancelled,
        "Completed clip analysis"
    );

    Ok(project.clone())
}

/// Generates or reuses strictly-LGPL preview proxies for all unique clips in the active cut plan.
#[tauri::command]
async fn generate_proxies(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ProxyGenerationResult, String> {
    let (project_name, project_dir, clips, cut_plan) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };
        let Some(cut_plan) = project.last_cut_plan.clone() else {
            return Err(
                "Bitte erstellen Sie zuerst einen Schnittplan, bevor Proxies erzeugt werden."
                    .to_string(),
            );
        };
        (
            project.name.clone(),
            project.project_dir.clone(),
            project.clips.clone(),
            cut_plan,
        )
    };

    let (ffmpeg_bin, _ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    state.reset_cancel();
    let cancel_flag = Arc::clone(&state.cancel_flag);
    let app_handle = app.clone();

    let result = tokio::task::spawn_blocking(move || {
        generate_proxies_for_cut_plan(
            &project_dir,
            &clips,
            &cut_plan,
            &ffmpeg_bin,
            &cancel_flag,
            move |progress| emit_proxy_progress(&app_handle, progress),
        )
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background generate_proxies task failed");
        format!("Proxy-Erstellung wurde unerwartet unterbrochen: {err}")
    })?;

    info!(
        name = %project_name,
        generated = result.generated,
        reused = result.reused,
        failed = result.failed.len(),
        cancelled = result.cancelled,
        "Completed proxy generation"
    );

    Ok(result)
}

/// Loads cached waveform peaks for a clip or music track, or computes and caches them via `ffmpeg`.
#[tauri::command]
async fn get_clip_peaks(
    target_id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AudioPeaks, String> {
    let trimmed_id = target_id.trim().to_string();
    if trimmed_id.is_empty() {
        return Err("Es wurde keine gültige Clip- oder Musik-ID angegeben.".to_string());
    }

    let (project_dir, source_path, preset_cache_key) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };

        if let Some(clip) = project.clips.iter().find(|c| c.id == trimmed_id) {
            (
                project.project_dir.clone(),
                clip.source_path.clone(),
                Some(clip.cache_key()),
            )
        } else if let Some(track) = project.music_tracks.iter().find(|t| t.id == trimmed_id) {
            (project.project_dir.clone(), track.source_path.clone(), None)
        } else {
            return Err(format!(
                "Element mit der ID '{trimmed_id}' wurde im aktuellen Projekt nicht gefunden."
            ));
        }
    };

    let (ffmpeg_bin, _ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    tokio::task::spawn_blocking(move || -> Result<AudioPeaks, String> {
        let cache_key = match preset_cache_key {
            Some(key) => key,
            None => {
                let meta = std::fs::metadata(&source_path).map_err(|err| {
                    format!(
                        "Audiodatei '{}' konnte nicht gelesen werden: {err}",
                        source_path.display()
                    )
                })?;
                let modified_unix_secs = meta
                    .modified()
                    .ok()
                    .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
                    .map(|dur| dur.as_secs() as i64)
                    .unwrap_or(0);
                AnalysisCacheKey {
                    source_path: source_path.clone(),
                    file_size: meta.len(),
                    modified_unix_secs,
                }
            }
        };

        let cancel = AtomicBool::new(false);
        get_or_compute_audio_peaks(
            &project_dir,
            &trimmed_id,
            &source_path,
            &cache_key,
            &ffmpeg_bin,
            &cancel,
        )
        .map_err(|err| {
            error!(
                error = %err,
                target_id = %trimmed_id,
                path = %source_path.display(),
                "Failed to compute audio peaks"
            );
            format!("Wellenform für '{trimmed_id}' konnte nicht berechnet werden: {err}")
        })
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background get_clip_peaks task failed");
        format!("Wellenform-Berechnung wurde unerwartet unterbrochen: {err}")
    })?
}

/// Imports one or more music audio files into the active project, probing their duration
/// and precomputing cached waveform peaks.
#[tauri::command]
async fn import_music_files(
    paths: Vec<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let cleaned_paths: Vec<PathBuf> = paths
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect();

    let (project_dir, mut seen_paths, mut used_ids) = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };
        if cleaned_paths.is_empty() {
            return Ok(project.clone());
        }
        let existing_paths: HashSet<PathBuf> = project
            .music_tracks
            .iter()
            .map(|t| t.source_path.clone())
            .collect();
        let ids: HashSet<String> = project.music_tracks.iter().map(|t| t.id.clone()).collect();
        (project.project_dir.clone(), existing_paths, ids)
    };

    let (ffmpeg_bin, ffprobe_bin) = sidecar::resolve_ffmpeg_binaries(&app)?;

    let new_tracks = tokio::task::spawn_blocking(move || -> Result<Vec<MusicTrack>, String> {
        let mut next_counter = used_ids.len() + 1;
        let cancel = AtomicBool::new(false);
        let mut tracks: Vec<MusicTrack> = Vec::new();

        for source_path in cleaned_paths {
            if !seen_paths.insert(source_path.clone()) {
                continue;
            }

            let meta = std::fs::metadata(&source_path).map_err(|err| {
                error!(
                    error = %err,
                    path = %source_path.display(),
                    "Failed to stat music file"
                );
                format!(
                    "Musikdatei '{}' wurde nicht gefunden oder konnte nicht gelesen werden: {err}",
                    source_path.display()
                )
            })?;

            if !meta.is_file() {
                return Err(format!(
                    "Musikpfad '{}' ist keine reguläre Datei.",
                    source_path.display()
                ));
            }

            let modified_unix_secs = meta
                .modified()
                .ok()
                .and_then(|ts| ts.duration_since(UNIX_EPOCH).ok())
                .map(|dur| dur.as_secs() as i64)
                .unwrap_or(0);

            let duration_secs =
                probe_audio_duration(&ffprobe_bin, &source_path).map_err(|err| {
                    error!(
                        error = %err,
                        path = %source_path.display(),
                        "Failed to probe music duration"
                    );
                    format!(
                        "Dauer der Musikdatei '{}' konnte nicht ermittelt werden: {err}",
                        source_path.display()
                    )
                })?;

            let id = allocate_music_id(&mut used_ids, &mut next_counter);
            let cache_key = AnalysisCacheKey {
                source_path: source_path.clone(),
                file_size: meta.len(),
                modified_unix_secs,
            };

            get_or_compute_audio_peaks(
                &project_dir,
                &id,
                &source_path,
                &cache_key,
                &ffmpeg_bin,
                &cancel,
            )
            .map_err(|err| {
                error!(
                    error = %err,
                    track_id = %id,
                    path = %source_path.display(),
                    "Failed to compute audio peaks for imported music"
                );
                format!(
                    "Wellenform für Musikdatei '{}' konnte nicht berechnet werden: {err}",
                    source_path.display()
                )
            })?;

            tracks.push(MusicTrack {
                id,
                source_path,
                duration_secs,
                gain_db: 0.0,
                beats_secs: Vec::new(),
            });
        }

        Ok(tracks)
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background import_music_files task failed");
        format!("Musikimport wurde unerwartet unterbrochen: {err}")
    })??;

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let current_paths: HashSet<PathBuf> = project
        .music_tracks
        .iter()
        .map(|t| t.source_path.clone())
        .collect();
    let mut added_count = 0usize;
    for track in new_tracks {
        if !current_paths.contains(&track.source_path) {
            project.music_tracks.push(track);
            added_count += 1;
        }
    }

    if added_count > 0 {
        project.rules.music.enabled = true;
        project_store::save_project(project).map_err(|err| {
            error!(
                error = %err,
                dir = %project.project_dir.display(),
                "Failed to save project after music import"
            );
            format!("Projekt konnte nach dem Musikimport nicht gespeichert werden: {err}")
        })?;
    }

    info!(
        name = %project.name,
        added_tracks = added_count,
        total_tracks = project.music_tracks.len(),
        "Completed music import"
    );

    Ok(project.clone())
}

/// Replaces the active project's music track list (e.g. after reordering, volume adjustment,
/// or removal), persists the project, and returns the updated state.
#[tauri::command]
async fn update_music_tracks(
    mut music_tracks: Vec<MusicTrack>,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    for track in &mut music_tracks {
        let track_id = track.id.trim();
        if track_id.is_empty() {
            return Err("Jeder Musik-Track benötigt eine gültige ID.".to_string());
        }
        if !track.duration_secs.is_finite() || track.duration_secs < 0.0 {
            return Err(format!("Ungültige Dauer für Musik-Track '{track_id}'."));
        }
        if !track.gain_db.is_finite() {
            return Err(format!(
                "Ungültige Lautstärke für Musik-Track '{track_id}'."
            ));
        }
        track.gain_db = track.gain_db.clamp(-60.0, 12.0);
    }

    project.music_tracks = music_tracks;
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, "Failed to save updated music tracks");
        format!("Musik-Tracks konnten nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        total_tracks = project.music_tracks.len(),
        "Updated music tracks"
    );

    Ok(project.clone())
}

/// Updates a clip's review decision, marks it as user-overridden, persists the project,
/// and returns the updated project state.
#[tauri::command]
async fn set_clip_decision(
    clip_id: String,
    decision: ClipDecision,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let trimmed_id = clip_id.trim();
    if trimmed_id.is_empty() {
        return Err("Es wurde keine gültige Clip-ID angegeben.".to_string());
    }

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let Some(clip) = project.clips.iter_mut().find(|c| c.id == trimmed_id) else {
        return Err(format!(
            "Clip mit der ID '{trimmed_id}' wurde im aktuellen Projekt nicht gefunden."
        ));
    };

    clip.decision = decision;
    clip.user_overridden = true;
    project.last_cut_plan = None;

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, clip_id = %trimmed_id, "Failed to save clip decision");
        format!("Clip-Entscheidung konnte nicht gespeichert werden: {err}")
    })?;

    info!(name = %project.name, clip_id = %trimmed_id, ?decision, "Updated clip decision");
    Ok(project.clone())
}

/// Imports a DaVinci Resolve FCPXML timeline into the currently open project.
#[tauri::command]
async fn import_fcpxml(
    fcpxml_path: String,
    state: State<'_, AppState>,
) -> Result<ProjectFile, String> {
    let trimmed_path = fcpxml_path.trim();
    if trimmed_path.is_empty() {
        return Err("Bitte wählen Sie eine FCPXML-Datei aus.".to_string());
    }

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let path = PathBuf::from(trimmed_path);
    let imported = import_fcpxml_file(&path).map_err(|err| {
        error!(error = %err, path = %path.display(), "Failed to import FCPXML");
        format!("FCPXML-Datei konnte nicht importiert werden: {err}")
    })?;

    for warning in &imported.warnings {
        warn!(path = %path.display(), warning = %warning, "FCPXML import warning");
    }

    let source = ImportSource::Fcpxml { path: path.clone() };
    if !project.import_sources.contains(&source) {
        project.import_sources.push(source);
    }

    project.timeline = imported.timeline_settings;
    project.rules.sort_order = SortOrder::TimelineOrder;
    project.clips = imported
        .clips
        .into_iter()
        .enumerate()
        .map(|(idx, clip_ref)| clip_from_imported_ref(clip_ref, idx))
        .collect();
    project.last_cut_plan = None;

    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after FCPXML import");
        format!("Projekt konnte nach dem FCPXML-Import nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        path = %path.display(),
        clips = project.clips.len(),
        fcpxml_version = %imported.fcpxml_version,
        "Imported FCPXML timeline"
    );

    Ok(project.clone())
}

/// Populates missing [`cutcore::models::VisualSignature`] entries from cached JPEG thumbnails
/// on a background thread so migrated V1 projects benefit from variety planning without
/// re-analyzing video streams.
async fn ensure_project_visual_signatures(state: &State<'_, AppState>) -> Result<(), String> {
    let pending: Option<(PathBuf, Vec<Clip>)> = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };
        let needs_signatures = project.clips.iter().any(|clip| {
            clip.analysis
                .as_ref()
                .is_some_and(|a| a.visual_signature.is_none())
                && !clip.thumbnails.is_empty()
        });
        if needs_signatures {
            Some((project.project_dir.clone(), project.clips.clone()))
        } else {
            None
        }
    };

    let Some((project_dir, mut clips_copy)) = pending else {
        return Ok(());
    };

    let (updated_clips, populated_count) = tokio::task::spawn_blocking(move || {
        let count = cutcore::pipeline::ensure_visual_signatures(&project_dir, &mut clips_copy);
        (clips_copy, count)
    })
    .await
    .map_err(|err| {
        error!(error = %err, "Background visual signature computation failed");
        format!("Visuelle Signaturen konnten nicht berechnet werden: {err}")
    })?;

    if populated_count > 0 {
        let sig_map: HashMap<String, cutcore::models::VisualSignature> = updated_clips
            .into_iter()
            .filter_map(|clip| {
                clip.analysis
                    .and_then(|a| a.visual_signature)
                    .map(|sig| (clip.id, sig))
            })
            .collect();

        let mut guard = state.project.lock().await;
        if let Some(project) = guard.as_mut() {
            for clip in &mut project.clips {
                if let Some(sig) = sig_map.get(&clip.id) {
                    if let Some(analysis) = clip.analysis.as_mut() {
                        analysis.visual_signature = Some(sig.clone());
                    }
                }
            }
        }

        info!(
            populated_count,
            "Populated missing visual signatures from cached thumbnails"
        );
    }

    Ok(())
}

/// Generates a deterministic cut plan for the active project, stores it on the project,
/// persists the project, and returns the updated project state.
#[tauri::command]
async fn generate_cut_plan(state: State<'_, AppState>) -> Result<ProjectFile, String> {
    ensure_project_visual_signatures(&state).await?;

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let plan = build_cut_plan(project).map_err(|err| {
        error!(error = %err, name = %project.name, "Failed to generate cut plan");
        format!("Schnittplan konnte nicht erstellt werden: {err}")
    })?;

    let entries = plan.entries.len();
    let excluded = plan.excluded_clip_ids.len();
    let total_duration = plan.total_duration;

    project.last_cut_plan = Some(plan);
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after cut plan generation");
        format!("Projekt konnte nach der Schnittplanung nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        entries,
        excluded,
        ?total_duration,
        "Generated cut plan"
    );

    Ok(project.clone())
}

/// Persists an updated [`CutPlan`] (e.g. after manual reordering, trimming, or locking)
/// on the active project without returning the full multi-megabyte project over IPC.
#[tauri::command]
async fn save_cut_plan(cut_plan: CutPlan, state: State<'_, AppState>) -> Result<(), String> {
    let entries = cut_plan.entries.len();
    let locked = cut_plan.entries.iter().filter(|e| e.locked).count();

    let (snapshot, project_name, project_dir) = {
        let mut guard = state.project.lock().await;
        let Some(project) = guard.as_mut() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };

        project.last_cut_plan = Some(cut_plan);
        (
            project.clone(),
            project.name.clone(),
            project.project_dir.clone(),
        )
    };

    tokio::task::spawn_blocking(move || project_store::save_project(&snapshot))
        .await
        .map_err(|err| {
            error!(error = %err, "Background save for cut plan failed");
            format!("Schnittplan konnte nicht gespeichert werden: {err}")
        })?
        .map_err(|err| {
            error!(
                error = %err,
                dir = %project_dir.display(),
                "Failed to save project after updating cut plan"
            );
            format!("Schnittplan konnte nicht gespeichert werden: {err}")
        })?;

    info!(name = %project_name, entries, locked, "Saved cut plan");
    Ok(())
}

/// Recalculates the active project's cut plan while preserving any locked entries,
/// persists the project, and returns the updated project state.
#[tauri::command]
async fn recalculate_cut_plan(state: State<'_, AppState>) -> Result<ProjectFile, String> {
    ensure_project_visual_signatures(&state).await?;

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let existing_with_locks = project
        .last_cut_plan
        .as_ref()
        .filter(|plan| plan.entries.iter().any(|entry| entry.locked));

    let plan_result = if let Some(existing) = existing_with_locks {
        recalculate_preserving_locked(
            &project.clips,
            existing,
            &project.rules,
            &project.timeline,
            &project.camera_offsets,
        )
    } else {
        build_cut_plan(project)
    };

    let plan = plan_result.map_err(|err| {
        error!(error = %err, name = %project.name, "Failed to recalculate cut plan");
        format!("Schnittplan konnte nicht neu berechnet werden: {err}")
    })?;

    let entries = plan.entries.len();
    let locked = plan.entries.iter().filter(|e| e.locked).count();
    let excluded = plan.excluded_clip_ids.len();
    let total_duration = plan.total_duration;

    project.last_cut_plan = Some(plan);
    project_store::save_project(project).map_err(|err| {
        error!(
            error = %err,
            dir = %project.project_dir.display(),
            "Failed to save project after cut plan recalculation"
        );
        format!("Projekt konnte nach der Neuberechnung nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        entries,
        locked,
        excluded,
        ?total_duration,
        "Recalculated cut plan"
    );

    Ok(project.clone())
}

/// Exports the active project's cut plan (generating one if none exists yet) as FCPXML to `output_path`.
#[tauri::command]
async fn export_fcpxml(
    output_path: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let trimmed_output = output_path.trim();
    if trimmed_output.is_empty() {
        return Err("Bitte wählen Sie einen Speicherort für die FCPXML-Datei aus.".to_string());
    }

    // Refresh stale legacy probe metadata (e.g. missing embedded SMPTE timecodes)
    // before exporting so existing projects work seamlessly without manual re-import.
    let stale_project_clips: Option<(PathBuf, Vec<Clip>)> = {
        let guard = state.project.lock().await;
        let Some(project) = guard.as_ref() else {
            return Err(NO_PROJECT_ERROR.to_string());
        };
        let has_stale = project.clips.iter().any(|c| {
            c.metadata
                .as_ref()
                .is_some_and(|m| m.probe_version < cutcore::models::CURRENT_PROBE_VERSION)
        });
        if has_stale {
            Some((project.project_dir.clone(), project.clips.clone()))
        } else {
            None
        }
    };

    if let Some((project_dir, mut clips_copy)) = stale_project_clips {
        if let Some(ffprobe_bin) = sidecar::resolve_ffprobe(&app) {
            info!(
                "Refreshing legacy clip metadata (including embedded timecodes) before FCPXML export"
            );
            let (updated_clips, refreshed_count) = tokio::task::spawn_blocking(move || {
                let count = cutcore::pipeline::refresh_stale_probes(
                    &project_dir,
                    &mut clips_copy,
                    &ffprobe_bin,
                );
                (clips_copy, count)
            })
            .await
            .map_err(|err| {
                error!(error = %err, "Background metadata refresh before export failed");
                format!("Metadaten-Aktualisierung vor dem Export fehlgeschlagen: {err}")
            })?;

            if refreshed_count > 0 {
                let refreshed_map: HashMap<String, Option<cutcore::models::MediaMetadata>> =
                    updated_clips
                        .into_iter()
                        .map(|c| (c.id, c.metadata))
                        .collect();
                let mut guard = state.project.lock().await;
                if let Some(project) = guard.as_mut() {
                    for clip in &mut project.clips {
                        if let Some(meta) = refreshed_map.get(&clip.id) {
                            clip.metadata = meta.clone();
                        }
                    }
                    project.last_cut_plan = None;
                }
            }
        }
    }

    let mut guard = state.project.lock().await;
    let Some(project) = guard.as_mut() else {
        return Err(NO_PROJECT_ERROR.to_string());
    };

    let plan = match project.last_cut_plan.clone() {
        Some(existing) => existing,
        None => build_cut_plan(project).map_err(|err| {
            error!(error = %err, name = %project.name, "Failed to generate cut plan for export");
            format!("Schnittplan konnte nicht erstellt werden: {err}")
        })?,
    };

    if plan.entries.is_empty() {
        return Err(
            "Der Schnittplan enthält keine Clips zum Exportieren. Bitte importieren Sie zuerst Medien oder aktivieren Sie mindestens einen Clip."
                .to_string(),
        );
    }

    let out_path = PathBuf::from(trimmed_output);
    export_fcpxml_v2_to_file(
        &out_path,
        &project.name,
        &project.timeline,
        &plan,
        &project.clips,
        &project.music_tracks,
        &project.rules.music,
        &project.export_options,
    )
    .map_err(|err| {
        error!(error = %err, path = %out_path.display(), "Failed to export FCPXML");
        format!("FCPXML-Datei konnte nicht exportiert werden: {err}")
    })?;

    project.last_cut_plan = Some(plan);
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, dir = %project.project_dir.display(), "Failed to save project after FCPXML export");
        format!("Projekt konnte nach dem FCPXML-Export nicht gespeichert werden: {err}")
    })?;

    info!(
        name = %project.name,
        path = %out_path.display(),
        "Exported FCPXML timeline"
    );

    Ok(trimmed_output.to_string())
}

/// Reveals a file or folder in the operating system's file manager.
#[tauri::command]
async fn reveal_in_folder(path: String, app: AppHandle) -> Result<(), String> {
    let trimmed_path = path.trim();
    if trimmed_path.is_empty() {
        return Err("Es wurde kein gültiger Dateipfad angegeben.".to_string());
    }

    app.opener()
        .reveal_item_in_dir(Path::new(trimmed_path))
        .map_err(|err| {
            error!(error = %err, path = %trimmed_path, "Failed to reveal item in folder");
            format!("Datei konnte nicht im Ordner angezeigt werden: {err}")
        })?;

    Ok(())
}

/// Signals cancellation to any currently running background job.
#[tauri::command]
async fn cancel_current_job(state: State<'_, AppState>) -> Result<(), String> {
    state.request_cancel();
    info!("Cancellation requested for current job");
    Ok(())
}

/// Returns application version, FFmpeg LGPL notice, and sidecar availability.
#[tauri::command]
async fn get_app_info(app: AppHandle) -> Result<AppInfo, String> {
    let version = app.package_info().version.to_string();
    let sidecar_available = sidecar::check_sidecars_available(&app);

    Ok(AppInfo {
        version,
        ffmpeg_license_notice: sidecar::FFMPEG_LGPL_NOTICE.to_string(),
        sidecar_available,
    })
}

/// Configures and runs the Tauri desktop application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .setup(|app| {
            let guard = init_logging(app.handle());
            app.manage(LogGuard(guard));
            info!(
                version = %app.package_info().version,
                sidecar_available = sidecar::check_sidecars_available(app.handle()),
                "Leonardo PreCut backend initialized"
            );
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            create_project,
            open_project,
            save_project,
            get_project_state,
            update_cut_rules,
            update_timeline_settings,
            update_export_options,
            get_camera_summaries,
            update_camera_offsets,
            import_folders,
            probe_missing_clips,
            analyze_clips,
            generate_proxies,
            get_clip_peaks,
            import_music_files,
            update_music_tracks,
            set_clip_decision,
            generate_cut_plan,
            save_cut_plan,
            recalculate_cut_plan,
            import_fcpxml,
            export_fcpxml,
            reveal_in_folder,
            cancel_current_job,
            get_app_info,
        ])
        .run(tauri::generate_context!());

    if let Err(err) = result {
        eprintln!("Error while running Leonardo PreCut: {err}");
    }
}
