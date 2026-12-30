<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref } from "vue";
import type { TaskRecord } from "../../../../shared/task-types";

const records = ref<TaskRecord[]>([]);
const error = ref(""), message = ref(""), filter = ref("all"), pending = ref("");
const page = ref(1);
const states: Record<string, string> = {
  queued: "等待处理",
  running: "正在处理",
  pausing: "等待安全暂停",
  paused: "已暂停",
  completed: "已完成",
  failed: "处理失败",
  cancelled: "已取消",
  interrupted: "上次运行中断",
  cancelling: "正在取消",
};
const activeStates = new Set(["queued", "running", "pausing", "paused", "cancelling"]);
const activeCount = computed(() => records.value.filter((r) => activeStates.has(r.state)).length);
const retryCount = computed(() => records.value.filter((r) => r.can_retry).length);
const completedCount = computed(() => records.value.filter((r) => r.state === "completed").length);
const filterTabs = computed(() => [
  { value: "all", label: "全部", count: records.value.length },
  { value: "active", label: "进行中", count: activeCount.value },
  { value: "retry", label: "可续做", count: retryCount.value },
  { value: "completed", label: "已完成", count: completedCount.value },
]);
const filtered = computed(() =>
  records.value.filter(
    (r) =>
      filter.value === "all" ||
      (filter.value === "active"
        ? activeStates.has(r.state)
        : filter.value === "retry"
          ? r.can_retry
          : r.state === "completed"),
  ),
);
const totalPages = computed(() => Math.max(1, Math.ceil(filtered.value.length / 30)));
const visible = computed(() =>
  filtered.value.slice(
    (Math.min(page.value, totalPages.value) - 1) * 30,
    Math.min(page.value, totalPages.value) * 30,
  ),
);
let revision = 0, disposed = false, visiblePanel = true;
let refreshTimer: ReturnType<typeof setTimeout> | undefined;
let unsubscribe: (() => void) | undefined;

function selectFilter(value: string) {
  filter.value = value;
  page.value = 1;
}

async function refresh() {
  const current = ++revision;
  if (!window.engine?.tasks) {
    error.value = "任务引擎尚未连接";
    return;
  }
  try {
    const result = await window.engine.tasks.list();
    if (disposed || current !== revision) return;
    records.value = result.tasks;
    error.value = result.storage_error || "";
    page.value = Math.min(page.value, totalPages.value);
  } catch (caught) {
    if (!disposed && current === revision) error.value = String(caught);
  }
}

function schedule() {
  if (!visiblePanel || refreshTimer) return;
  refreshTimer = setTimeout(() => {
    refreshTimer = undefined;
    void refresh();
  }, 350);
}

function title(record: TaskRecord) {
  if (record.method === "scan_split.probe_page") return "单页测试";
  if (record.method === "scan_split.scan_only") {
    const full = record.scan_kind ? record.scan_kind === "review" : record.task_id.startsWith("scan_review_");
    return full ? "全量扫描并复核" : "快速扫描";
  }
  if (record.method?.startsWith("scan_split")) return "扫描拆分";
  if (record.method?.startsWith("pdf_split")) return "普通拆分";
  return "PDF 工作台";
}

function phaseLabel(record: TaskRecord) {
  const result = record.scan_summary;
  if (result && record.state === "completed") {
    if ("page_number" in result) return "第 " + result.page_number + " 页，" + (result.marked ? "命中标记" : "未命中标记");
    const pages = result.marker_pages.map((p) => p + 1).join("、");
    const more = result.marker_count > result.marker_pages.length ? "…" : "";
    return "扫描 " + result.total_pages + " 页，命中 " + result.marker_count + " 页" + (pages ? "（第 " + pages + more + " 页）" : "");
  }
  if (record.phase === "done" && record.state === "completed") {
    return record.method === "scan_split.probe_page" || record.method === "scan_split.scan_only" ? "识别结束" : "处理结束";
  }
  if (record.phase === "scanning") return "扫描页数";
  if (record.phase === "start") return "准备处理";
  return states[record.phase] || record.phase || "等待任务进度";
}

function progressPercent(record: TaskRecord) {
  if (!record.total || record.total <= 0) return 0;
  return Math.max(0, Math.min(100, Math.round((Math.min(record.current, record.total) / record.total) * 100)));
}

function timestamp(value: string | number) {
  const date = new Date(typeof value === "number" ? (value < 1e12 ? value * 1000 : value) : value);
  return Number.isNaN(date.valueOf()) ? "" : date.toLocaleString("zh-CN", { hour12: false });
}

async function act(action: "pause" | "resume" | "retry" | "cancel", record: TaskRecord) {
  if (pending.value) return;
  if (action === "retry" && !record.can_retry) return;
  pending.value = record.task_id;
  error.value = "";
  message.value = "";
  try {
    const engine = window.engine;
    if (!engine) throw new Error("任务引擎尚未连接");
    const id = record.task_id;
    if (action === "retry") {
      await engine.tasks.retry(id);
      message.value = ["scan_split.probe_page", "scan_split.scan_only"].includes(record.method)
        ? "已重新提交识别任务，可在任务列表查看结果。"
        : "已提交续做任务，已验证的完整输出会保留。";
    } else if (action === "pause") {
      message.value = (await engine.tasks.pause(id)).paused
        ? "当前处理步骤结束后将暂停。"
        : "暂停未生效，请查看最新任务状态。";
    } else if (action === "resume") {
      message.value = (await engine.tasks.resume(id)).resumed
        ? "已继续任务。"
        : "继续请求未生效，请查看最新任务状态。";
    } else {
      message.value = (await engine.cancelTask(id)).cancelled
        ? "已提交取消请求。"
        : "取消未生效，请查看最新任务状态。";
    }
    void refresh();
  } catch (caught) {
    error.value = String(caught);
  } finally {
    pending.value = "";
  }
}

async function reveal(id: string) {
  try {
    await window.engine?.tasks.reveal(id);
  } catch (caught) {
    error.value = String(caught);
  }
}

onMounted(() => {
  void refresh();
  unsubscribe = window.engine?.onNotification(({ method }) => {
    if (method.startsWith("task.") || method === "engine.status") schedule();
  });
});
onActivated(() => {
  if (!visiblePanel) {
    visiblePanel = true;
    void refresh();
  }
});
onDeactivated(() => {
  visiblePanel = false;
  if (refreshTimer) clearTimeout(refreshTimer);
  refreshTimer = undefined;
});
onBeforeUnmount(() => {
  disposed = true;
  revision++;
  unsubscribe?.();
  if (refreshTimer) clearTimeout(refreshTimer);
});
</script>

<template>
  <section class="task-center">
    <header class="task-heading">
      <div class="heading-left">
        <h1>任务中心</h1>
        <span class="heading-note">中断后需手动续做。暂停或取消时，请等待当前处理步骤完成。</span>
      </div>
      <button class="btn btn-sm" @click="refresh">刷新列表</button>
    </header>

    <div class="task-toolbar">
      <div class="filter-tabs" role="tablist" aria-label="任务筛选">
        <button
          v-for="tab in filterTabs"
          :key="tab.value"
          type="button"
          class="filter-chip"
          :class="{ active: filter === tab.value }"
          role="tab"
          :aria-selected="filter === tab.value"
          @click="selectFilter(tab.value)"
        >
          <span>{{ tab.label }}</span>
          <span class="filter-count">{{ tab.count }}</span>
        </button>
      </div>
    </div>

    <p v-if="error" class="task-error" role="alert">{{ error }}</p>
    <p v-if="message" class="task-message" role="status">{{ message }}</p>

    <div class="task-list">
      <div v-if="!visible.length && !error" class="task-empty">
        <template v-if="records.length">
          <h2>当前筛选下没有任务</h2>
          <button class="btn btn-sm" @click="selectFilter('all')">显示全部任务</button>
        </template>
        <template v-else>
          <h2>暂无处理任务</h2>
          <p>在 PDF 工作台、普通拆分或扫描拆分中开始任务后，进度和输出文件会集中显示在这里。</p>
        </template>
      </div>

      <article v-for="record in visible" :key="record.task_id" class="task-card" :data-state="record.state">
        <div class="task-card-top">
          <div class="task-title-row">
            <h2>{{ title(record) }}</h2>
            <time>{{ timestamp(record.created_at) }}</time>
          </div>
          <span class="state-badge">{{ states[record.state] || record.state }}</span>
        </div>

        <p class="task-phase">
          <span>{{ phaseLabel(record) }}</span>
          <span v-if="record.total > 0 && !record.scan_summary" class="task-progress-num">
            {{ record.current }} / {{ record.total }}
          </span>
        </p>

        <div v-if="activeStates.has(record.state) && record.total > 0" class="progress" aria-label="当前阶段进度">
          <div class="progress-bar" :style="{ width: `${progressPercent(record)}%` }" />
        </div>

        <p v-if="record.file" class="task-file" :title="record.file">{{ record.file }}</p>
        <p v-if="record.error" class="task-detail-error">{{ record.error }}</p>

        <div class="task-actions">
          <span v-if="['scan_split.probe_page', 'scan_split.scan_only'].includes(record.method)">仅识别，未导出文件</span>
          <span v-else>{{ record.output_count ?? record.output_files?.length ?? 0 }} 个已完成文件</span>
          <button v-if="record.output_files?.length" class="btn btn-sm" @click="reveal(record.task_id)">定位结果</button>
          <button v-if="['running', 'queued'].includes(record.state)" class="btn btn-sm" :disabled="!!pending" @click="act('pause', record)">暂停</button>
          <button v-if="['paused', 'pausing'].includes(record.state)" class="btn btn-primary btn-sm" :disabled="!!pending" @click="act('resume', record)">继续</button>
          <button v-if="activeStates.has(record.state)" class="btn btn-sm" :disabled="!!pending || record.state === 'cancelling'" @click="act('cancel', record)">取消</button>
          <button v-if="record.can_retry" class="btn btn-primary btn-sm" :disabled="!!pending" @click="act('retry', record)">重试 / 续做</button>
        </div>
      </article>
    </div>

    <footer class="task-pagination">
      <span>保留最近 {{ records.length }} 项记录</span>
      <button class="btn btn-sm" :disabled="page <= 1" @click="page--">上一页</button>
      <span class="page-num">{{ Math.min(page, totalPages) }} / {{ totalPages }}</span>
      <button class="btn btn-sm" :disabled="page >= totalPages" @click="page++">下一页</button>
    </footer>
  </section>
</template>

<style scoped>
.task-center {
  height: 100%;
  display: flex;
  flex-direction: column;
  min-height: 0;
  padding: 12px 16px 14px;
  gap: 10px;
}
.task-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  min-height: 46px;
  padding: 6px 14px;
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  box-shadow: var(--surface-top-rim), var(--glass-shadow-soft);
  flex-shrink: 0;
}
.heading-left {
  display: flex;
  align-items: baseline;
  gap: 12px;
  flex-wrap: wrap;
  min-width: 0;
}
h1 {
  font-size: 16px;
  font-weight: 650;
  color: var(--color-gray-900);
  margin: 0;
}
.heading-note {
  font-size: 12px;
  color: var(--color-text-secondary);
}
.task-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  flex-shrink: 0;
}
.filter-tabs {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 3px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface-2);
}
.filter-chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-height: 30px;
  padding: 0 10px;
  border: 1px solid transparent;
  border-radius: calc(var(--radius) - 2px);
  font-size: 12px;
  font-weight: 500;
  color: var(--color-text-secondary);
  transition: background-color var(--transition-fast), border-color var(--transition-fast), color var(--transition-fast);
}
.filter-chip:hover {
  color: var(--color-gray-900);
}
.filter-chip.active {
  background: var(--color-surface);
  border-color: var(--color-border);
  color: var(--color-gray-900);
  font-weight: 600;
  box-shadow: var(--shadow-sm);
}
.filter-count {
  font-size: 11px;
  padding: 0 5px;
  border-radius: 999px;
  background: var(--color-surface-2);
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}
.filter-chip.active .filter-count {
  background: var(--color-primary-bg);
  color: var(--color-primary-dark);
}
.task-list {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding-right: 2px;
}
.task-card {
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  padding: 13px 16px;
  margin-bottom: 8px;
  box-shadow: var(--surface-top-rim), var(--glass-shadow-soft);
}
.task-card-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
}
.task-title-row {
  display: flex;
  align-items: baseline;
  gap: 10px;
  flex-wrap: wrap;
  min-width: 0;
}
.task-card h2 {
  font-size: 14px;
  font-weight: 600;
  color: var(--color-gray-900);
  margin: 0;
}
time {
  font-size: 11px;
  color: var(--color-text-tertiary);
  font-variant-numeric: tabular-nums;
}
.state-badge {
  font-size: 11px;
  font-weight: 500;
  padding: 3px 8px;
  border-radius: 999px;
  background: var(--color-info-surface);
  color: var(--color-info-text);
  border: 1px solid var(--color-info-border);
  flex-shrink: 0;
}
[data-state="completed"] .state-badge {
  background: var(--color-success-surface);
  color: var(--color-success-text);
  border-color: var(--color-success-border);
}
[data-state="failed"] .state-badge,
[data-state="interrupted"] .state-badge {
  background: var(--color-warning-surface);
  color: var(--color-warning-text);
  border-color: var(--color-warning-border);
}
[data-state="cancelled"] .state-badge {
  background: var(--color-surface-2);
  color: var(--color-text-secondary);
  border-color: var(--color-border);
}
.task-phase {
  display: flex;
  justify-content: space-between;
  gap: 16px;
  font-size: 12px;
  color: var(--color-gray-700);
  margin: 9px 0 6px;
}
.task-progress-num {
  color: var(--color-text-secondary);
  font-variant-numeric: tabular-nums;
}
.task-file {
  font-size: 11px;
  color: var(--color-text-secondary);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  margin-top: 7px;
}
.task-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  align-items: center;
  margin-top: 10px;
  padding-top: 9px;
  border-top: 1px solid var(--color-border);
}
.task-actions > span {
  margin-right: auto;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.task-error,
.task-detail-error {
  color: var(--color-danger-text);
  font-size: 12px;
  overflow-wrap: anywhere;
}
.task-error {
  padding: 9px 12px;
  background: var(--color-danger-surface);
  border: 1px solid var(--color-danger-border);
  border-radius: var(--radius);
}
.task-detail-error {
  margin-top: 6px;
}
.task-message {
  padding: 8px 12px;
  font-size: 12px;
  color: var(--color-info-text);
  background: var(--color-info-surface);
  border: 1px solid var(--color-info-border);
  border-radius: var(--radius);
}
.task-empty {
  padding: 52px 24px;
  text-align: center;
  color: var(--color-text-secondary);
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
}
.task-empty h2 {
  font-size: 15px;
  color: var(--color-gray-800);
  margin: 0 0 8px;
}
.task-empty p {
  font-size: 12px;
  margin: 0;
}
.task-pagination {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 12px;
  color: var(--color-text-secondary);
  flex-shrink: 0;
}
.task-pagination > span:first-child {
  margin-right: auto;
}
.page-num {
  font-variant-numeric: tabular-nums;
}
</style>
