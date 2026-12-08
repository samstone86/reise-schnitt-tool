import { ref, computed } from 'vue';
import { defineStore } from 'pinia';
import type {
  AppInfo,
  AppTab,
  ClipDecision,
  CutRules,
  JobProgressEvent,
  ProjectFile,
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
  getAppInfoIpc,
  getProjectStateIpc,
  importFcpxmlIpc,
  importFoldersIpc,
  isTauriRuntime,
  listenJobProgress,
  openProjectIpc,
  probeMissingClipsIpc,
  revealInFolderIpc,
  saveProjectIpc,
  setClipDecisionIpc,
  updateCutRulesIpc,
  updateTimelineSettingsIpc,
} from '@/services/tauri';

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

  async function init(): Promise<void> {
    isTauri.value = isTauriRuntime();
    try {
      const [info, existingProject] = await Promise.all([getAppInfoIpc(), getProjectStateIpc()]);
      appInfo.value = info;
      appInfoLoaded.value = true;
      if (existingProject) {
        project.value = existingProject;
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
      lastExportPath.value = null;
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

  async function importFcpxml(fcpxmlPath: string): Promise<boolean> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'FCPXML wird importiert…';
    try {
      const updated = await importFcpxmlIpc(fcpxmlPath);
      project.value = updated;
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

  async function exportFcpxml(outputPath: string): Promise<string | null> {
    clearError();
    clearStatus();
    isBusy.value = true;
    busyLabel.value = 'FCPXML wird exportiert…';
    try {
      const exportedPath = await exportFcpxmlIpc(outputPath);
      const refreshed = await getProjectStateIpc();
      if (refreshed !== null) {
        project.value = refreshed;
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
    importFcpxml,
    importFolders,
    probeMissingClips,
    analyzeClips,
    setClipDecision,
    generateCutPlan,
    exportFcpxml,
    revealInFolder,
    cancelJob,
  };
});
