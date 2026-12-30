import { computed, ref } from "vue";
import type { TaskRecord } from "../../../shared/task-types";

const ACTIVE_STATES = new Set(["queued", "running", "pausing", "paused", "cancelling"]);

export function useTaskSummary() {
  const records = ref<TaskRecord[]>([]);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let unsubscribe: (() => void) | undefined;
  let revision = 0;
  let active = false;

  const activeTasks = computed(() => records.value.filter((record) => ACTIVE_STATES.has(record.state)));
  const activeCount = computed(() => activeTasks.value.length);
  const retryCount = computed(() => records.value.filter((record) => record.can_retry).length);
  const primaryTask = computed(() => activeTasks.value[0] || null);

  async function refresh() {
    const engine = typeof window !== "undefined" ? window.engine : undefined;
    if (!engine?.tasks?.list) return;
    const token = ++revision;
    try {
      const response = await engine.tasks.list();
      if (!active || token !== revision) return;
      records.value = Array.isArray(response?.tasks) ? response.tasks : [];
    } catch {
      // Keep last known summary quietly; TaskCenterPanel reports storage errors explicitly.
    }
  }

  function scheduleRefresh() {
    if (!active || timer) return;
    timer = setTimeout(() => {
      timer = undefined;
      void refresh();
    }, 350);
  }

  function start() {
    if (active) return;
    active = true;
    void refresh();
    const engine = typeof window !== "undefined" ? window.engine : undefined;
    unsubscribe = engine?.onNotification?.(({ method }) => {
      if (method.startsWith("task.") || method === "engine.status") {
        scheduleRefresh();
      }
    });
  }

  function stop() {
    active = false;
    revision += 1;
    if (timer) {
      clearTimeout(timer);
      timer = undefined;
    }
    unsubscribe?.();
    unsubscribe = undefined;
  }

  return {
    records,
    activeCount,
    retryCount,
    primaryTask,
    refresh,
    start,
    stop,
  };
}
