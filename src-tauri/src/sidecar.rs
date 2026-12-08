//! Sidecar binary resolution (`ffmpeg` / `ffprobe`) and LGPL license notice.

use std::env;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

/// User-facing German LGPL notice for the bundled or system FFmpeg binaries.
pub const FFMPEG_LGPL_NOTICE: &str = "\
Reise-Schnitt-Tool verwendet FFmpeg und FFprobe (https://ffmpeg.org), lizenziert unter der \
GNU Lesser General Public License (LGPL) Version 2.1 oder neuer (ohne GPL-Komponenten). \
FFmpeg und FFprobe werden als eigenständige externe Programme aufgerufen und nicht statisch \
mit der Anwendung verknüpft. Der zugehörige FFmpeg-Quellcode sowie Lizenzinformationen \
sind unter https://ffmpeg.org/download.html verfügbar.";

/// Returns the platform-specific executable filename for a binary base name.
fn executable_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

/// Checks whether a candidate path exists and points to a regular file.
fn existing_file(path: PathBuf) -> Option<PathBuf> {
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}

/// Searches the system `PATH` environment variable for `binary_name`.
fn find_in_system_path(binary_name: &str) -> Option<PathBuf> {
    let exe_name = executable_name(binary_name);
    let path_var = env::var_os("PATH")?;

    for dir in env::split_paths(&path_var) {
        if let Some(found) = existing_file(dir.join(&exe_name)) {
            return Some(found);
        }
    }

    None
}

/// Checks bundled Tauri sidecar locations first (executable directory and resource directory).
fn find_bundled_sidecar(app: &AppHandle, binary_name: &str) -> Option<PathBuf> {
    let exe_name = executable_name(binary_name);

    // 1. Tauri places bundled externalBin executables next to the main executable.
    if let Ok(current_exe) = env::current_exe() {
        if let Some(exe_dir) = current_exe.parent() {
            if let Some(found) = existing_file(exe_dir.join(&exe_name)) {
                return Some(found);
            }
            if let Some(found) = find_prefixed_in_dir(&exe_dir.join("binaries"), binary_name) {
                return Some(found);
            }
        }
    }

    // 2. Check Tauri resource directory (packaged installers / dev layouts).
    if let Ok(resource_dir) = app.path().resource_dir() {
        if let Some(found) = existing_file(resource_dir.join(&exe_name)) {
            return Some(found);
        }
        if let Some(found) = existing_file(resource_dir.join("binaries").join(&exe_name)) {
            return Some(found);
        }
        if let Some(found) = find_prefixed_in_dir(&resource_dir.join("binaries"), binary_name) {
            return Some(found);
        }
    }

    None
}

/// Looks for a target-triple-suffixed binary (e.g. `ffmpeg-x86_64-pc-windows-msvc.exe`) in `dir`.
fn find_prefixed_in_dir(dir: &Path, binary_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let prefix = format!("{binary_name}-");

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let matches_ext = if cfg!(target_os = "windows") {
            file_name.ends_with(".exe")
        } else {
            true
        };
        if file_name.starts_with(&prefix) && matches_ext {
            return Some(path);
        }
    }

    None
}

/// Resolves a binary by checking bundled sidecars first, then falling back to system `PATH`.
pub fn resolve_binary(app: &AppHandle, binary_name: &str) -> Option<PathBuf> {
    find_bundled_sidecar(app, binary_name).or_else(|| find_in_system_path(binary_name))
}

/// Resolves the `ffmpeg` executable (bundled sidecar first, system `PATH` fallback).
pub fn resolve_ffmpeg(app: &AppHandle) -> Option<PathBuf> {
    resolve_binary(app, "ffmpeg")
}

/// Resolves the `ffprobe` executable (bundled sidecar first, system `PATH` fallback).
pub fn resolve_ffprobe(app: &AppHandle) -> Option<PathBuf> {
    resolve_binary(app, "ffprobe")
}

/// Resolves both `ffmpeg` and `ffprobe` executables (bundled sidecar first, system `PATH` fallback).
/// Returns `(ffmpeg_path, ffprobe_path)` or a clear German error message if either binary is missing.
pub fn resolve_ffmpeg_binaries(app: &AppHandle) -> Result<(PathBuf, PathBuf), String> {
    let ffmpeg = resolve_ffmpeg(app);
    let ffprobe = resolve_ffprobe(app);

    match (ffmpeg, ffprobe) {
        (Some(ffmpeg_path), Some(ffprobe_path)) => Ok((ffmpeg_path, ffprobe_path)),
        (None, None) => Err(
            "FFmpeg und FFprobe wurden nicht gefunden. Bitte stellen Sie sicher, dass beide Programme im Sidecar-Ordner oder im System-PATH installiert sind."
                .to_string(),
        ),
        (None, Some(_)) => Err(
            "FFmpeg wurde nicht gefunden. Bitte stellen Sie sicher, dass FFmpeg im Sidecar-Ordner oder im System-PATH installiert ist."
                .to_string(),
        ),
        (Some(_), None) => Err(
            "FFprobe wurde nicht gefunden. Bitte stellen Sie sicher, dass FFprobe im Sidecar-Ordner oder im System-PATH installiert ist."
                .to_string(),
        ),
    }
}

/// Returns `true` when both `ffmpeg` and `ffprobe` are available (bundled or on `PATH`).
pub fn check_sidecars_available(app: &AppHandle) -> bool {
    resolve_ffmpeg(app).is_some() && resolve_ffprobe(app).is_some()
}
