<script setup lang="ts">
import { computed } from "vue";
import type { TaskRecord } from "../../../shared/task-types";

const props = withDefaults(
  defineProps<{
    engineStatus: "connecting" | "ready" | "error";
    activeTaskCount?: number;
    retryTaskCount?: number;
    primaryTask?: TaskRecord | null;
  }>(),
  {
    activeTaskCount: 0,
    retryTaskCount: 0,
    primaryTask: null,
  },
);
const emit = defineEmits<{ retry: []; "open-tasks": [] }>();

const statusText: Record<string, string> = {
  connecting: "引擎连接中…",
  ready: "本地引擎已就绪",
  error: "本地引擎未连接",
};

const taskChipText = computed(() => {
  if (props.activeTaskCount > 0) {
    const task = props.primaryTask;
    if (task && task.total > 0) {
      return `任务处理中 · ${Math.min(task.current, task.total)}/${task.total}${props.activeTaskCount > 1 ? `（共 ${props.activeTaskCount} 项）` : ""}`;
    }
    return `${props.activeTaskCount} 项任务进行中`;
  }
  if (props.retryTaskCount > 0) {
    return `${props.retryTaskCount} 项任务可续做`;
  }
  return "";
});
</script>

<template>
  <footer class="status-bar" role="status" aria-live="polite" aria-atomic="true">
    <span class="status-dot" :class="engineStatus" aria-hidden="true" />
    <span class="status-text">{{ statusText[engineStatus] }}</span>
    <button
      v-if="engineStatus === 'error'"
      class="btn btn-ghost btn-sm status-retry"
      @click="emit('retry')"
    >
      重试
    </button>
    <span class="spacer" />
    <button
      v-if="taskChipText"
      type="button"
      class="status-task-chip"
      :class="{ running: activeTaskCount > 0, retry: activeTaskCount === 0 && retryTaskCount > 0 }"
      @click="emit('open-tasks')"
    >
      <span v-if="activeTaskCount > 0" class="chip-dot" aria-hidden="true" />
      <span>{{ taskChipText }}</span>
    </button>
  </footer>
</template>

<style scoped>
.status-bar {
  grid-area: status;
  display: flex;
  align-items: center;
  gap: var(--space-2);
  padding: 0 12px;
  height: 28px;
  background: var(--chrome-bg);
  border-top: 1px solid var(--chrome-border);
  font-size: var(--font-xs);
  z-index: 2;
}
.status-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
}
.status-dot.connecting {
  background: var(--color-warning);
  animation: pulse 1.5s ease-in-out infinite;
}
.status-dot.ready {
  background: var(--color-success);
}
.status-dot.error {
  background: var(--color-danger);
}
.status-text {
  color: var(--color-text-secondary);
}
.status-retry {
  padding: 1px 8px;
  font-size: var(--font-xs);
}
.spacer {
  flex: 1;
}
.status-task-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 20px;
  padding: 0 8px;
  border-radius: 999px;
  font-size: var(--font-xs);
  font-weight: 500;
  font-variant-numeric: tabular-nums;
  transition: background-color var(--transition-fast), color var(--transition-fast);
}
.status-task-chip.running {
  background: var(--color-info-surface);
  color: var(--color-info-text);
}
.status-task-chip.retry {
  background: var(--color-warning-surface);
  color: var(--color-warning-text);
}
.status-task-chip:hover {
  filter: brightness(0.96);
}
.chip-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--color-primary);
  animation: pulse 1.4s ease-in-out infinite;
}
@keyframes pulse {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.4; }
}
</style>
