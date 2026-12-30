import { computed, inject, onBeforeUnmount, onMounted, provide, ref, type InjectionKey } from "vue";
import type { AppUpdateStatus } from "../env";
import { useToast } from "./useToast";

const preferenceKey = "file-toolbox.ui.check-updates-on-start";
const startupDelay = 5000;
const updatesKey: InjectionKey<ReturnType<typeof createUpdates>> = Symbol("updates");

function readPreference() {
  try {
    return localStorage.getItem(preferenceKey) !== "0";
  } catch {
    // With storage blocked, don't make background requests on every fresh launch.
    return false;
  }
}

function createUpdates(startup: boolean) {
  const toast = useToast();
  const autoCheck = ref(readPreference());
  const updateStatus = ref<AppUpdateStatus>({
    state: "idle", supported: false, packageType: "development", portable: false, current: "",
  });
  const updateActionPending = ref(false);
  const updateBusy = computed(() => updateActionPending.value ||
    ["checking", "downloading", "installing"].includes(updateStatus.value.state));
  const noticeVersion = ref("");
  const openUpdates = ref(false);
  const viewingUpdates = ref(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let unsubscribe: (() => void) | undefined;
  let initialized = false;
  let checked = false;
  let disposed = false;
  let requestId = 0;
  let eventId = 0;

  function cancelTimer() {
    clearTimeout(timer);
    timer = undefined;
  }

  async function readUpdateStatus(request: () => Promise<AppUpdateStatus>, fallback: string) {
    const id = ++requestId;
    const event = eventId;
    const current = () => !disposed && id === requestId && event === eventId;
    try {
      const result = await request();
      if (current()) updateStatus.value = result;
    } catch (error) {
      if (!current()) return;
      const message = error && typeof error === "object" && "message" in error ? error.message : error;
      updateStatus.value = {
        ...updateStatus.value, state: "error", error: typeof message === "string" && message || fallback,
      };
    }
  }

  async function checkForUpdates(automatic = false) {
    const api = window.desktopAPI?.update;
    if (!api || disposed || updateBusy.value || updateStatus.value.state === "downloaded") return;
    cancelTimer();
    checked = true;
    noticeVersion.value = "";
    updateActionPending.value = true;
    try {
      await readUpdateStatus(() => api.check(), "检查更新失败");
      const { state, latest } = updateStatus.value;
      if (automatic && !disposed && autoCheck.value && !viewingUpdates.value && state === "available" && latest) {
        noticeVersion.value = latest;
        toast.info("发现 FileKit v" + latest + "，点击「设置」查看更新");
      }
    } finally {
      updateActionPending.value = false;
    }
  }

  function schedule() {
    cancelTimer();
    if (!startup || !initialized || checked || disposed || !autoCheck.value ||
        updateStatus.value.packageType === "development") return;
    timer = setTimeout(() => {
      if (autoCheck.value && ["idle", "unsupported"].includes(updateStatus.value.state)) {
        void checkForUpdates(true);
      }
    }, startupDelay);
  }

  function setAutoCheck(value: boolean) {
    autoCheck.value = value;
    try {
      localStorage.setItem(preferenceKey, value ? "1" : "0");
    } catch {
      toast.error("无法保存更新偏好，本次设置仅在当前窗口生效。");
    }
    schedule();
  }

  onMounted(async () => {
    const api = window.desktopAPI?.update;
    if (!api) return;
    unsubscribe = api.onStatus((status) => {
      if (disposed) return;
      eventId++;
      updateStatus.value = status;
    });
    await readUpdateStatus(() => api.getStatus(), "无法读取更新状态");
    initialized = true;
    schedule();
  });

  onBeforeUnmount(() => {
    disposed = true;
    cancelTimer();
    unsubscribe?.();
  });

  return { updateStatus, updateBusy, updateActionPending, readUpdateStatus, checkForUpdates,
    autoCheck, setAutoCheck, noticeVersion, openUpdates, viewingUpdates };
}

// The shell owns the one subscription and launch timer, including while settings is cached.
export function provideUpdates() {
  const updates = createUpdates(true);
  provide(updatesKey, updates);
  return updates;
}

export function useUpdates() {
  return inject(updatesKey, null) ?? createUpdates(false);
}
