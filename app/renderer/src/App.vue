<script setup lang="ts">
import { ref, computed, onMounted, onBeforeUnmount, watch, type Component } from "vue";
import SideNav from "./components/SideNav.vue";
import StatusBar from "./components/StatusBar.vue";
import RenamePanel from "./components/panels/RenamePanel.vue";
import PdfSplitPanel from "./components/panels/PdfSplitPanel.vue";
import PdfWorkbenchPanel from "./components/panels/PdfWorkbenchPanel.vue";
import TaskCenterPanel from "./components/panels/TaskCenterPanel.vue";
import { flushWorkspaces } from "./composables/useWorkspacePersistence";
import { useTheme } from "./composables/useTheme";
import { useTaskSummary } from "./composables/useTaskSummary";
import { provideUpdates } from "./composables/useUpdates";
import ScanSplitPanel from "./components/panels/ScanSplitPanel.vue";
import AboutPanel from "./components/panels/AboutPanel.vue";
import AppDialogHost from "./components/common/AppDialogHost.vue";
import ToastHost from "./components/common/ToastHost.vue";
import AppIcon from "./components/common/AppIcon.vue";
import { panelInfo, panelOrder, type PanelKey } from "./platform/navigation";

const panelMap: Record<PanelKey, Component> = {
  tasks: TaskCenterPanel,
  pdf_workbench: PdfWorkbenchPanel,
  rename: RenamePanel,
  pdf_split: PdfSplitPanel,
  scan_split: ScanSplitPanel,
  about: AboutPanel,
};

const activePanel = ref<PanelKey>(panelOrder[0]);
const currentPanel = computed(() => panelInfo(activePanel.value));
const panelOffset = ref("6px");
const engineStatus = ref<"connecting" | "ready" | "error">("connecting");
const PANEL_STORAGE_KEY = "file-toolbox.active-panel";
const APP_STORAGE_PREFIX = "file-toolbox.";
const UI_STORAGE_PREFIX = "file-toolbox.ui.";
const NAV_STORAGE_KEY = "file-toolbox.ui.nav-collapsed";
const navCollapsed = ref(readNavigationPreference());
const fileDragActive = ref(false);
let retryingEngine = false;
let disposed = false;

const { themeMode, themeLabel, cycleTheme } = useTheme();
const taskSummary = useTaskSummary();
const { noticeVersion, openUpdates } = provideUpdates();

function readNavigationPreference() {
  try {
    return localStorage.getItem(NAV_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}
watch(navCollapsed, (value) => {
  try {
    localStorage.setItem(NAV_STORAGE_KEY, value ? "1" : "0");
  } catch {}
});

const panelComponent = computed(() => panelMap[activePanel.value]);
const canAcceptFileDrop = computed(() => currentPanel.value.acceptsFiles);

let unsubReady: (() => void) | null = null;
let unsubFlush: (() => void) | undefined;
let unsubNativeDragState: (() => void) | undefined;

async function retryEngine() {
  if (retryingEngine) return;
  retryingEngine = true;
  engineStatus.value = "connecting";
  try {
    try {
      await window.desktopAPI?.restartEngine();
    } catch {
      // ignore restart errors; probeEngine will surface the real status
    }
    await new Promise<void>((resolve) => setTimeout(resolve, 1500));
    if (!disposed) await probeEngine();
  } finally {
    retryingEngine = false;
  }
}

async function probeEngine() {
  if (!window.engine) {
    engineStatus.value = "error";
    return;
  }
  try {
    const status = await window.engine.status();
    if (disposed) return;
    if (status.status === "starting") {
      engineStatus.value = "connecting";
      return;
    }
    if (status.status === "error") {
      engineStatus.value = "error";
      return;
    }
    await window.engine.ping();
    if (disposed) return;
    engineStatus.value = "ready";
    void taskSummary.refresh();
  } catch {
    if (!disposed) engineStatus.value = "error";
  }
}

function clearStorageByPrefix(storage: Storage) {
  try {
    const keys: string[] = [];
    for (let i = 0; i < storage.length; i += 1) {
      const key = storage.key(i);
      if (key?.startsWith(APP_STORAGE_PREFIX) && !key.startsWith(UI_STORAGE_PREFIX)) keys.push(key);
    }
    for (const key of keys) storage.removeItem(key);
  } catch {}
}

function clearAppStateStorage() {
  clearStorageByPrefix(localStorage);
  clearStorageByPrefix(sessionStorage);
}

onMounted(() => {
  unsubFlush = window.desktopAPI?.workspace?.onFlushRequested(async (token) => {
    try {
      await flushWorkspaces();
      window.desktopAPI!.workspace.flushed(token);
    } catch (error) {
      window.desktopAPI!.workspace.flushed(token, String(error));
    }
  });
  unsubNativeDragState = window.desktopAPI?.onFileDragState?.((dragging) => {
    fileDragActive.value = dragging && canAcceptFileDrop.value;
  });
  clearStorageByPrefix(localStorage);
  try {
    activePanel.value = panelInfo(sessionStorage.getItem(PANEL_STORAGE_KEY)).key;
  } catch { /* Storage can be disabled by WebView2 policy. */ }
  taskSummary.start();
  probeEngine();
  unsubReady =
    window.engine?.onNotification(({ method, params }) => {
      if (method === "engine.status") {
        engineStatus.value =
          params?.status === "ready" ? "ready" : params?.status === "error" ? "error" : "connecting";
        if (engineStatus.value === "ready") void taskSummary.refresh();
      }
    }) ?? null;
  window.addEventListener?.("pagehide", clearAppStateStorage);
  window.addEventListener?.("beforeunload", clearAppStateStorage);
});

watch(activePanel, (panel) => {
  try { sessionStorage.setItem(PANEL_STORAGE_KEY, panel); } catch {}
  fileDragActive.value = false;
});

onBeforeUnmount(() => {
  disposed = true;
  taskSummary.stop();
  unsubFlush?.();
  unsubReady?.();
  unsubNativeDragState?.();
  window.removeEventListener?.("pagehide", clearAppStateStorage);
  window.removeEventListener?.("beforeunload", clearAppStateStorage);
});

function onNavigate(key: PanelKey) {
  if (key === "about" && noticeVersion.value) openUpdates.value = true;
  panelOffset.value = panelOrder.indexOf(key) >= panelOrder.indexOf(activePanel.value) ? "6px" : "-6px";
  activePanel.value = key;
}
</script>

<template>
  <div
    class="app-shell"
    :class="{ 'nav-collapsed': navCollapsed }"
  >
    <SideNav
      :active="activePanel"
      v-model:collapsed="navCollapsed"
      :active-task-count="taskSummary.activeCount.value"
      :retry-task-count="taskSummary.retryCount.value"
      :update-version="noticeVersion"
      :theme-mode="themeMode"
      :theme-label="themeLabel"
      @navigate="onNavigate"
      @cycle-theme="cycleTheme"
    />
    <main class="app-main" :style="{ '--panel-offset': panelOffset }">
      <Transition name="panel">
        <KeepAlive>
          <component :is="panelComponent" :key="activePanel" />
        </KeepAlive>
      </Transition>
      <Transition name="overlay-fade">
        <div v-if="fileDragActive && canAcceptFileDrop" class="shell-drop-hint" aria-hidden="true">
          <div class="shell-drop-pill">
            <AppIcon name="upload" :size="16" />
            <span>松开鼠标导入到「{{ currentPanel.label }}」</span>
          </div>
        </div>
      </Transition>
    </main>
    <StatusBar
      :engine-status="engineStatus"
      :active-task-count="taskSummary.activeCount.value"
      :retry-task-count="taskSummary.retryCount.value"
      :primary-task="taskSummary.primaryTask.value"
      @retry="retryEngine"
      @open-tasks="onNavigate('tasks')"
    />
    <AppDialogHost />
    <ToastHost />
  </div>
</template>

<style scoped>
.app-shell {
  display: grid;
  grid-template-columns: 84px minmax(0, 1fr);
  transition: grid-template-columns var(--motion-settle) var(--motion-out);
  grid-template-rows: 1fr 28px;
  grid-template-areas:
    "side main"
    "status status";
  height: 100vh;
  overflow: hidden;
}
.app-shell.nav-collapsed {
  grid-template-columns: 56px minmax(0, 1fr);
}
.app-main {
  grid-area: main;
  position: relative;
  overflow: hidden;
  background: transparent;
  min-width: 0;
}
.shell-drop-hint {
  position: absolute;
  inset: 12px;
  z-index: 40;
  display: flex;
  align-items: flex-start;
  justify-content: center;
  padding-top: 24px;
  border: 2px dashed var(--color-primary);
  border-radius: var(--radius-xl);
  background: color-mix(in srgb, var(--color-primary-bg) 52%, transparent);
  pointer-events: none;
}
.shell-drop-pill {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  padding: 9px 16px;
  border-radius: 999px;
  border: 1px solid var(--glass-float-border);
  background: var(--glass-float-bg);
  backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  -webkit-backdrop-filter: blur(var(--glass-blur)) var(--glass-saturate);
  box-shadow: var(--glass-float-shadow);
  color: var(--color-primary-dark);
  font-size: var(--font-md);
  font-weight: 600;
}
</style>
