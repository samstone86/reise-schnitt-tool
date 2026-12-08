//! Thin Tauri 2 backend shell for Reise-Schnitt-Tool.
//!
//! All domain logic and persistence live in the `cutcore` crate. This crate
//! manages desktop lifecycle, structured file logging, sidecar resolution,
//! cancellation state, progress events, and IPC commands.

pub mod sidecar;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cutcore::models::{CutRules, ProjectFile, TimelineSettings};
use cutcore::project_store;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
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
        .unwrap_or_else(|_| EnvFilter::new("info,reise_schnitt_tool_lib=debug,cutcore=debug"));

    let stderr_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(true);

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
    project_store::save_project(project).map_err(|err| {
        error!(error = %err, "Failed to save updated timeline settings");
        format!("Timeline-Einstellungen konnten nicht gespeichert werden: {err}")
    })?;

    info!(name = %project.name, "Updated timeline settings");
    Ok(project.clone())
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
                "Reise-Schnitt-Tool backend initialized"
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
            cancel_current_job,
            get_app_info,
        ])
        .run(tauri::generate_context!());

    if let Err(err) = result {
        eprintln!("Error while running Reise-Schnitt-Tool: {err}");
    }
}
