import { ref, computed } from 'vue';
import { defineStore } from 'pinia';
import type {
  AppInfo,
  AppTab,
  AudioPeaks,
  CameraGroupSummary,
  CameraOffset,
  Clip,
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
import {
  analyzeClipsIpc,
  cancelCurrentJobIpc,
  createProjectIpc,
  exportFcpxmlIpc,
  FALLBACK_FFMPEG_LGPL_NOTICE,
  formatIpcError,
  generateCutPlanIpc,
  generateProxiesIpc,
  getAppInfoIpc,
  getCameraSummariesIpc,
  getClipPeaksIpc,
  getProjectStateIpc,
  importFcpxmlIpc,
  importFoldersIpc,
  importMusicFilesIpc,
  isTauriRuntime,
  listenJobProgress,
  openProjectIpc,
  probeMissingClipsIpc,
  recalculateCutPlanIpc,
  revealInFolderIpc,
  saveCutPlanIpc,
  saveProjectIpc,
  setClipDecisionIpc,
  updateCameraOffsetsIpc,
  updateCutRulesIpc,
  updateExportOptionsIpc,
  updateMusicTracks as updateMusicTracksIpc,
  updateTimelineSettingsIpc,
} from '@/services/tauri';

const UNKNOWN_CAMERA_KEY = 'Unbekannte Kamera';

export function normalizeCameraKey(cameraModel: string | null | undefined): string {
  const trimmed = cameraModel?.trim() ?? '';
  return trimmed.length > 0 ? trimmed : UNKNOWN_CAMERA_KEY;
}

export function formatOffsetSecs(offsetSecs: number): string {
  const rounded = Math.round(offsetSecs);
  const sign = rounded < 0 ? '-' : '+';
  const abs = Math.abs(rounded);
  const hours = Math.floor(abs / 3600);
  const minutes = Math.floor((abs % 3600) / 60);
  const seconds = abs % 60;
  const hh = String(hours).padStart(2, '0');
  const mm = String(minutes).padStart(2, '0');
  const ss = String(seconds).padStart(2, '0');
  return `${sign}${hh}:${mm}:${ss}`;
}

export const useProjectStore = defineStore('project', () => {
  const project = ref<ProjectFile | null>(null);
  const activeTab = ref<AppTab>('import');
  const progress = ref<JobProgressEvent | null>(null);
  const appInfo = ref<AppInfo>({
    version: '0.1.0',
    ffmpegLicenseNotice: FALLBACK_FFMPEG_LGPL_NOTICE,
    sidecarAvailable: false,
  });
  const errorMessage = ref<string | null>(null);
  const statusMessage = ref<string | null>(null);
  const lastExportPath = ref<string | null>(null);
  const isBusy = ref<boolean>(false);
  const busyLabel = ref<string | null>(null);
  const isCancelling = ref<boolean>(false);
  const appInfoLoaded = ref<boolean>(false);
  const isTauri = ref<boolean>(isTauriRuntime());
  const cameraSummaries = ref<CameraGroupSummary[]>([]);
  const proxyPathsByClipId = ref<Record<string, string>>({});
  const lastProxyResult = ref<ProxyGenerationResult | null>(null);
  const audioPeaksById = ref<Record<string, AudioPeaks>>({});

  let unlistenProgress: (() => void) | null = null;

  const hasProject = computed(() => project.value !== null);
  const totalClipCount = computed(() => project.value?.clips.length ?? 0);
  const activeClipCount = computed(
    () => project.value?.clips.filter((clip) => clip.decision !== 'rejected').length ?? 0,
  );
  const hasCutPlan = computed(
    () => project.value?.lastCutPlan !== null && project.value?.lastCutPlan !== undefined,
  );
  const probedClipCount = computed(
    () => project.value?.clips.filter((clip) => clip.metadata !== null).length ?? 0,
  );
  const analyzedClipCount = computed(
    () => project.value?.clips.filter((clip) => clip.analysis !== null).length ?? 0,
  );
  const pendingAnalysisCount = computed(
    () =>
      project.value?.clips.filter((clip) => clip.metadata !== null && clip.analysis === null)
        .length ?? 0,
  );
  const unprobedClipCount = computed(
    () =>
      project.value?.clips.filter(
        (clip) =>
          clip.probeError === null && (clip.metadata === null || clip.thumbnails.length === 0),
      ).length ?? 0,
  );
  const probeErrorClips = computed(
    () =>
      project.value?.clips.filter(
        (clip) => clip.probeError !== null && clip.probeError.trim().length > 0,
      ) ?? [],
  );

  function clearError(): void {
    errorMessage.value = null;
  }

  function clearStatus(): void {
    statusMessage.value = null;
  }

  function setError(message: string): void {
    errorMessage.value = message;
  }

  function setStatus(message: string): void {
    statusMessage.value = message;
  }

  function setActiveTab(tab: AppTab): void {
    activeTab.value = tab;
  }

  function resetProjectCaches(): void {
    proxyPathsByClipId.value = {};
    lastProxyResult.value = null;
    audioPeaksById.value = {};
  }

  async function init(): Promise<void> {
    isTauri.value = isTauriRuntime();
    try {
      const [info, existingProject] = await Promise.all([getAppInfoIpc(), getProjectStateIpc()]);
      appInfo.value = info;
      appInfoLoaded.value = true;
      if (existingProject) {
        project.value = existingProject;
        await refreshCameraSummaries();
      } else {
        cameraSummaries.value = [];
        resetProjectCaches();
      }
      if (!unlistenProgress) {
        unlistenProgress = await listenJobProgress((event) => {
          if (event.cancelled) {
            statusMessage.value = 'Vorgang wurde abgebrochen.';
            progress.value = null;
            busyLabel.value = null;
            isBusy.value = false;
            isCancelling.value = false;
          } else if (event.total > 0 && event.done >= event.total) {
            progress.value = null;
            busyLabel.value = null;
            isBusy.value = false;
            isCancelling.value = false;
          } else {
            progress.value = event;
            isBusy.value = true;
          }
        });
      }
    } catch (err) {
      errorMessage.value = formatIpcError(err);
    }
  }

  function dispose(): void {
    if (unlistenProgress) {
      unlistenProgress();
      unlistenProgress = null;
    }
  }

  async function createProject(name: string, projectDir: string): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Projekt wird erstellt…';
    try {
      const created = await createProjectIpc(name, projectDir);
      project.value = created;
      cameraSummaries.value = [];
      resetProjectCaches();
      lastExportPath.value = null;
      statusMessage.value = `Projekt „${created.name}“ wurde erstellt.`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function openProject(projectDir: string): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Projekt wird geöffnet…';
    try {
      const opened = await openProjectIpc(projectDir);
      project.value = opened;
      resetProjectCaches();
      lastExportPath.value = null;
      await refreshCameraSummaries();
      statusMessage.value = `Projekt „${opened.name}“ wurde geöffnet.`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function saveProject(): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Projekt wird gespeichert…';
    try {
      await saveProjectIpc();
      statusMessage.value = 'Projekt wurde gespeichert.';
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function updateRules(rules: CutRules): Promise<boolean> {
    clearError();
    isBusy.value = true;
    busyLabel.value = 'Schnittregeln werden gespeichert…';
    try {
      project.value = await updateCutRulesIpc(rules);
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function updateTimeline(timeline: TimelineSettings): Promise<boolean> {
    clearError();
    isBusy.value = true;
    busyLabel.value = 'Timeline-Einstellungen werden gespeichert…';
    try {
      project.value = await updateTimelineSettingsIpc(timeline);
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  let exportOptionsSavePromise: Promise<boolean> | null = null;
  let pendingExportOptions: ExportOptions | null = null;

  async function updateExportOptions(exportOptions: ExportOptions): Promise<boolean> {
    clearError();
    const nextOptions: ExportOptions = { ...exportOptions };
    if (project.value) {
      project.value.exportOptions = nextOptions;
    }
    if (!isTauri.value) {
      return true;
    }

    pendingExportOptions = nextOptions;
    if (exportOptionsSavePromise) {
      return exportOptionsSavePromise;
    }

    exportOptionsSavePromise = (async () => {
      let ok = true;
      try {
        while (pendingExportOptions !== null) {
          const toSave = pendingExportOptions;
          pendingExportOptions = null;
          const saved = await updateExportOptionsIpc(toSave);
          if (project.value && pendingExportOptions === null) {
            project.value.exportOptions = saved;
          }
        }
      } catch (err) {
        errorMessage.value = formatIpcError(err);
        ok = false;
      } finally {
        exportOptionsSavePromise = null;
      }
      return ok;
    })();

    return exportOptionsSavePromise;
  }

  async function refreshCameraSummaries(): Promise<void> {
    if (!isTauri.value || !project.value) {
      cameraSummaries.value = [];
      return;
    }
    try {
      cameraSummaries.value = await getCameraSummariesIpc();
    } catch (err) {
      errorMessage.value = formatIpcError(err);
    }
  }

  async function updateCameraOffsets(offsets: CameraOffset[]): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Kamera-Zeitversatz wird gespeichert…';
    try {
      project.value = await updateCameraOffsetsIpc(offsets);
      await refreshCameraSummaries();
      statusMessage.value = 'Kamera-Zeitversatz gespeichert.';
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  function getCameraOffsetSecs(cameraModel: string | null | undefined): number {
    const offsets = project.value?.cameraOffsets ?? [];
    if (offsets.length === 0) {
      return 0;
    }
    const targetKey = normalizeCameraKey(cameraModel);
    const match = offsets.find((entry) => normalizeCameraKey(entry.cameraKey) === targetKey);
    return match ? match.offsetSecs : 0;
  }

  function getEffectiveClipTimestampMs(clip: Clip): number | null {
    const rawTime = clip.metadata?.creationTime;
    if (!rawTime) {
      return null;
    }
    const parsedMs = Date.parse(rawTime);
    if (!Number.isFinite(parsedMs)) {
      return null;
    }
    const offsetSecs = getCameraOffsetSecs(clip.metadata?.cameraModel);
    return parsedMs + offsetSecs * 1000;
  }

  async function importFcpxml(fcpxmlPath: string): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'FCPXML wird importiert…';
    try {
      const updated = await importFcpxmlIpc(fcpxmlPath);
      project.value = updated;
      resetProjectCaches();
      await refreshCameraSummaries();
      statusMessage.value = `FCPXML importiert: ${updated.clips.length} Clips im Projekt.`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function importFolders(folderPaths: string[]): Promise<boolean> {
    if (folderPaths.length === 0) {
      return false;
    }
    clearError();
    clearStatus();
    progress.value = null;
    isCancelling.value = false;
    isBusy.value = true;
    busyLabel.value = 'Ordner werden importiert…';
    try {
      const updated = await importFoldersIpc(folderPaths);
      project.value = updated;
      await refreshCameraSummaries();
      statusMessage.value = `Ordner importiert: ${updated.clips.length} Clips im Projekt.`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      progress.value = null;
      busyLabel.value = null;
      isCancelling.value = false;
      isBusy.value = false;
    }
  }

  async function probeMissingClips(): Promise<boolean> {
    clearError();
    clearStatus();
    progress.value = null;
    isCancelling.value = false;
    isBusy.value = true;
    busyLabel.value = 'Metadaten & Vorschaubilder werden geladen…';
    try {
      const updated = await probeMissingClipsIpc();
      project.value = updated;
      await refreshCameraSummaries();
      statusMessage.value = `Metadaten & Vorschaubilder aktualisiert (${updated.clips.length} Clips im Projekt).`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      progress.value = null;
      busyLabel.value = null;
      isCancelling.value = false;
      isBusy.value = false;
    }
  }

  async function analyzeClips(): Promise<boolean> {
    clearError();
    clearStatus();
    progress.value = null;
    isCancelling.value = false;
    isBusy.value = true;
    busyLabel.value = 'Bild- & Tonanalyse läuft…';
    try {
      const updated = await analyzeClipsIpc();
      project.value = updated;
      const analyzed = updated.clips.filter((clip) => clip.analysis !== null).length;
      const probed = updated.clips.filter((clip) => clip.metadata !== null).length;
      statusMessage.value = `Bild- & Tonanalyse abgeschlossen (${analyzed} / ${probed} Clips analysiert).`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      progress.value = null;
      busyLabel.value = null;
      isCancelling.value = false;
      isBusy.value = false;
    }
  }

  async function generateProxies(): Promise<ProxyGenerationResult | null> {
    clearError();
    clearStatus();
    progress.value = null;
    isCancelling.value = false;
    isBusy.value = true;
    busyLabel.value = 'Vorschau-Proxys werden erstellt…';
    try {
      const result = await generateProxiesIpc();
      const nextMap: Record<string, string> = { ...proxyPathsByClipId.value };
      for (const entry of result.entries) {
        nextMap[entry.clipId] = entry.proxyPath;
      }
      proxyPathsByClipId.value = nextMap;
      lastProxyResult.value = result;
      if (result.cancelled) {
        statusMessage.value = `Proxy-Erstellung abgebrochen (${result.generated} erstellt, ${result.reused} wiederverwendet).`;
      } else {
        const failedPart =
          result.failed.length > 0 ? `, ${result.failed.length} fehlgeschlagen` : '';
        statusMessage.value = `Vorschau-Proxys bereit: ${result.generated} erstellt, ${result.reused} wiederverwendet${failedPart}.`;
      }
      return result;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return null;
    } finally {
      progress.value = null;
      busyLabel.value = null;
      isCancelling.value = false;
      isBusy.value = false;
    }
  }

  async function loadAudioPeaks(targetId: string): Promise<AudioPeaks | null> {
    const cached = audioPeaksById.value[targetId];
    if (cached) {
      return cached;
    }
    clearError();
    try {
      const peaks = await getClipPeaksIpc(targetId);
      audioPeaksById.value = {
        ...audioPeaksById.value,
        [targetId]: peaks,
      };
      return peaks;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return null;
    }
  }

  async function importMusicFiles(paths: string[]): Promise<ProjectFile | null> {
    if (paths.length === 0) {
      return project.value;
    }
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Musikdateien werden importiert…';
    try {
      const updated = await importMusicFilesIpc(paths);
      project.value = updated;
      statusMessage.value = `Musik importiert: ${updated.musicTracks.length} Titel im Projekt.`;
      return updated;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return null;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function updateMusicTracks(musicTracks: MusicTrack[]): Promise<void> {
    clearError();
    isBusy.value = true;
    busyLabel.value = 'Musik-Tracks werden gespeichert…';
    try {
      const updated = await updateMusicTracksIpc(musicTracks);
      project.value = updated;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  function getProxyPathForClip(clipId: string): string | null {
    return proxyPathsByClipId.value[clipId] ?? null;
  }

  async function setClipDecision(clipId: string, decision: ClipDecision): Promise<boolean> {
    clearError();
    try {
      project.value = await setClipDecisionIpc(clipId, decision);
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    }
  }

  async function generateCutPlan(): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'Schnittplan wird berechnet…';
    try {
      const updated = await generateCutPlanIpc();
      project.value = updated;
      const entries = updated.lastCutPlan?.entries.length ?? 0;
      const excluded = updated.lastCutPlan?.excludedClipIds.length ?? 0;
      statusMessage.value = `Schnittplan erstellt: ${entries} Clips übernommen, ${excluded} ausgeschlossen.`;
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function saveCutPlan(cutPlan: CutPlan): Promise<void> {
    if (project.value) {
      project.value.lastCutPlan = cutPlan;
    }
    if (!isTauri.value) {
      return;
    }
    try {
      await saveCutPlanIpc(cutPlan);
    } catch (err) {
      setError(formatIpcError(err));
    }
  }

  async function recalculateCutPlan(): Promise<void> {
    clearError();
    clearStatus();
    if (!isTauri.value) {
      setStatus('Neuberechnung benötigt die Desktop-App (Tauri).');
      return;
    }
    isBusy.value = true;
    busyLabel.value = 'Schnittplan wird neu berechnet…';
    try {
      const updated = await recalculateCutPlanIpc();
      project.value = updated;
      setStatus('Schnittplan neu berechnet (gesperrte Clips beibehalten).');
    } catch (err) {
      setError(formatIpcError(err));
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function exportFcpxml(outputPath: string): Promise<string | null> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'FCPXML wird exportiert…';
    try {
      const hadCutPlan = project.value?.lastCutPlan !== null;
      const exportedPath = await exportFcpxmlIpc(outputPath);
      if (!hadCutPlan) {
        const refreshed = await getProjectStateIpc();
        if (refreshed !== null) {
          project.value = refreshed;
        }
      }
      lastExportPath.value = exportedPath;
      return exportedPath;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return null;
    } finally {
      busyLabel.value = null;
      isBusy.value = false;
    }
  }

  async function revealInFolder(path: string): Promise<boolean> {
    clearError();
    try {
      await revealInFolderIpc(path);
      return true;
    } catch (err) {
      errorMessage.value = formatIpcError(err);
      return false;
    }
  }

  async function cancelJob(): Promise<void> {
    clearError();
    isCancelling.value = true;
    try {
      await cancelCurrentJobIpc();
    } catch (err) {
      isCancelling.value = false;
      errorMessage.value = formatIpcError(err);
    }
  }

  return {
    project,
    activeTab,
    progress,
    appInfo,
    errorMessage,
    statusMessage,
    lastExportPath,
    isBusy,
    busyLabel,
    isCancelling,
    appInfoLoaded,
    isTauri,
    cameraSummaries,
    proxyPathsByClipId,
    lastProxyResult,
    audioPeaksById,
    hasProject,
    totalClipCount,
    activeClipCount,
    hasCutPlan,
    probedClipCount,
    analyzedClipCount,
    pendingAnalysisCount,
    unprobedClipCount,
    probeErrorClips,
    init,
    dispose,
    clearError,
    clearStatus,
    setError,
    setStatus,
    setActiveTab,
    createProject,
    openProject,
    saveProject,
    updateRules,
    updateTimeline,
    updateExportOptions,
    refreshCameraSummaries,
    updateCameraOffsets,
    getCameraOffsetSecs,
    getEffectiveClipTimestampMs,
    importFcpxml,
    importFolders,
    probeMissingClips,
    analyzeClips,
    generateProxies,
    loadAudioPeaks,
    importMusicFiles,
    updateMusicTracks,
    getProxyPathForClip,
    setClipDecision,
    generateCutPlan,
    saveCutPlan,
    recalculateCutPlan,
    exportFcpxml,
    revealInFolder,
    cancelJob,
  };
});
