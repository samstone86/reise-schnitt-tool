import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog';
import type {
  AppInfo,
  AudioPeaks,
  CameraGroupSummary,
  CameraOffset,
  ClipDecision,
  CutPlan,
  CutRules,
  ExportOptions,
  JobProgressEvent,
  MusicTrack,
  ProjectFile,
  ProxyGenerationResult,
  TimelineSettings,
} from '@/types/project';

export const JOB_PROGRESS_EVENT = 'job-progress';

export const FALLBACK_FFMPEG_LGPL_NOTICE =
  'Diese Anwendung nutzt FFmpeg und FFprobe (kompiliert unter der GNU Lesser General Public License v2.1 oder neuer, LGPL). ' +
  'FFmpeg ist eine Marke von Fabrice Bellard. Der vollständige Lizenztext sowie Hinweise zum Austausch der dynamisch/extern gebundenen Binaries sind im Projekt hinterlegt.';

const TAURI_REQUIRED_ERROR =
  'Diese Aktion benötigt die Desktop-App (Tauri). Im reinen Browser-Vorschaumodus steht das lokale Rust-Backend nicht zur Verfügung.';

/**
 * Returns true when running inside the Tauri desktop WebView.
 */
export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

function assertTauriRuntime(): void {
  if (!isTauriRuntime()) {
    throw new Error(TAURI_REQUIRED_ERROR);
  }
}

/**
 * Normalizes an unknown error thrown by Tauri IPC or JS into a readable German message.
 */
export function formatIpcError(err: unknown): string {
  if (typeof err === 'string' && err.trim().length > 0) {
    return err.trim();
  }
  if (err instanceof Error && err.message.trim().length > 0) {
    return err.message.trim();
  }
  if (typeof err === 'object' && err !== null && 'message' in err) {
    const maybeMessage = (err as { message: unknown }).message;
    if (typeof maybeMessage === 'string' && maybeMessage.trim().length > 0) {
      return maybeMessage.trim();
    }
  }
  return 'Ein unbekannter Fehler ist aufgetreten.';
}

/**
 * Converts a local thumbnail file path to a WebView-safe asset URL in Tauri runtime.
 * Returns an empty string in browser fallback mode or when the path is empty.
 */
export function toThumbnailUrl(filePath: string): string {
  if (!isTauriRuntime() || filePath.trim().length === 0) {
    return '';
  }
  return convertFileSrc(filePath);
}

/**
 * Converts a local video or audio file path to a WebView-safe asset URL in Tauri runtime.
 * Returns an empty string in browser fallback mode or when the path is empty.
 */
export function toMediaUrl(filePath: string): string {
  if (!isTauriRuntime() || filePath.trim().length === 0) {
    return '';
  }
  return convertFileSrc(filePath);
}

/**
 * Opens a native folder selection dialog via `@tauri-apps/plugin-dialog`.
 */
export async function pickFolder(title: string): Promise<string | null> {
  assertTauriRuntime();
  const selected = await openDialog({
    directory: true,
    multiple: false,
    title,
  });

  if (typeof selected === 'string') {
    return selected;
  }
  return null;
}

/**
 * Opens a native multi-folder selection dialog via `@tauri-apps/plugin-dialog`.
 */
export async function pickFolders(title: string): Promise<string[]> {
  assertTauriRuntime();
  const selected = await openDialog({
    directory: true,
    multiple: true,
    title,
  });

  if (Array.isArray(selected)) {
    return selected.filter(
      (path): path is string => typeof path === 'string' && path.trim().length > 0,
    );
  }
  if (typeof selected === 'string' && selected.trim().length > 0) {
    return [selected];
  }
  return [];
}

/**
 * Opens a native file selection dialog for Leonardo PreCut project JSON files.
 */
export async function pickProjectFile(): Promise<string | null> {
  assertTauriRuntime();
  const selected = await openDialog({
    directory: false,
    multiple: false,
    title: 'Projektdatei (project-*.json) auswählen',
    filters: [{ name: 'Leonardo PreCut Projekt', extensions: ['json'] }],
  });

  if (typeof selected === 'string') {
    return selected;
  }
  return null;
}

/**
 * Opens a native file selection dialog for DaVinci Resolve FCPXML files.
 */
export async function pickFcpxmlFile(): Promise<string | null> {
  assertTauriRuntime();
  const selected = await openDialog({
    directory: false,
    multiple: false,
    title: 'DaVinci Resolve FCPXML auswählen',
    filters: [{ name: 'FCPXML', extensions: ['fcpxml'] }],
  });

  if (typeof selected === 'string') {
    return selected;
  }
  return null;
}

/**
 * Opens a native multi-file selection dialog for background music tracks.
 */
export async function pickMusicFiles(): Promise<string[]> {
  assertTauriRuntime();
  const selected = await openDialog({
    directory: false,
    multiple: true,
    title: 'Musikdateien auswählen',
    filters: [{ name: 'Audiodateien', extensions: ['mp3', 'wav', 'flac', 'm4a', 'aac', 'ogg'] }],
  });

  if (Array.isArray(selected)) {
    return selected.filter((path) => path.trim().length > 0);
  }
  return [];
}

/**
 * Opens a native save dialog for exporting an FCPXML file.
 */
export async function pickFcpxmlSavePath(defaultName: string): Promise<string | null> {
  assertTauriRuntime();
  const selected = await saveDialog({
    title: 'FCPXML exportieren',
    defaultPath: defaultName,
    filters: [{ name: 'FCPXML', extensions: ['fcpxml'] }],
  });

  if (typeof selected === 'string' && selected.trim().length > 0) {
    return selected;
  }
  return null;
}

export async function importFcpxmlIpc(fcpxmlPath: string): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('import_fcpxml', { fcpxmlPath });
}

export async function importFoldersIpc(folderPaths: string[]): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('import_folders', { folderPaths });
}

export async function probeMissingClipsIpc(): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('probe_missing_clips');
}

export async function analyzeClipsIpc(): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('analyze_clips');
}

export async function generateProxiesIpc(): Promise<ProxyGenerationResult> {
  assertTauriRuntime();
  return invoke<ProxyGenerationResult>('generate_proxies');
}

export async function getClipPeaksIpc(targetId: string): Promise<AudioPeaks> {
  assertTauriRuntime();
  return invoke<AudioPeaks>('get_clip_peaks', { targetId });
}

export async function importMusicFilesIpc(paths: string[]): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('import_music_files', { paths });
}

export async function updateMusicTracks(musicTracks: MusicTrack[]): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('update_music_tracks', { musicTracks });
}

export async function setClipDecisionIpc(
  clipId: string,
  decision: ClipDecision,
): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('set_clip_decision', { clipId, decision });
}

export async function generateCutPlanIpc(): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('generate_cut_plan');
}

export async function saveCutPlanIpc(cutPlan: CutPlan): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('save_cut_plan', { cutPlan });
}

export async function recalculateCutPlanIpc(): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('recalculate_cut_plan');
}

export async function exportFcpxmlIpc(outputPath: string): Promise<string> {
  assertTauriRuntime();
  return invoke<string>('export_fcpxml', { outputPath });
}

export async function revealInFolderIpc(path: string): Promise<void> {
  assertTauriRuntime();
  await invoke<void>('reveal_in_folder', { path });
}

export async function createProjectIpc(name: string, projectDir: string): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('create_project', { name, projectDir });
}

export async function openProjectIpc(projectDir: string): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('open_project', { projectDir });
}

export async function saveProjectIpc(): Promise<void> {
  assertTauriRuntime();
  await invoke<void>('save_project');
}

export async function getProjectStateIpc(): Promise<ProjectFile | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<ProjectFile | null>('get_project_state');
}

export async function updateCutRulesIpc(rules: CutRules): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('update_cut_rules', { rules });
}

export async function updateTimelineSettingsIpc(timeline: TimelineSettings): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('update_timeline_settings', { timeline });
}

export async function updateExportOptionsIpc(exportOptions: ExportOptions): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('update_export_options', { exportOptions });
}

export async function getCameraSummariesIpc(): Promise<CameraGroupSummary[]> {
  if (!isTauriRuntime()) {
    return [];
  }
  return invoke<CameraGroupSummary[]>('get_camera_summaries');
}

export async function updateCameraOffsetsIpc(offsets: CameraOffset[]): Promise<ProjectFile> {
  assertTauriRuntime();
  return invoke<ProjectFile>('update_camera_offsets', { offsets });
}

export async function cancelCurrentJobIpc(): Promise<void> {
  assertTauriRuntime();
  await invoke<void>('cancel_current_job');
}

export async function getAppInfoIpc(): Promise<AppInfo> {
  if (!isTauriRuntime()) {
    return {
      version: '0.1.0 (Browser-Vorschau)',
      ffmpegLicenseNotice: FALLBACK_FFMPEG_LGPL_NOTICE,
      sidecarAvailable: false,
    };
  }
  return invoke<AppInfo>('get_app_info');
}

export async function listenJobProgress(
  handler: (event: JobProgressEvent) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<JobProgressEvent>(JOB_PROGRESS_EVENT, (event) => {
    handler(event.payload);
  });
}
