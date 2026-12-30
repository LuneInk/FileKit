<script setup lang="ts">
import { ref, nextTick, onMounted, onBeforeUnmount, onActivated, onDeactivated, computed, watch } from "vue";
import { useUpdates } from "../../composables/useUpdates";
import { performanceLabel } from "./scan/scan-options";
import { scanPerformance } from "./scan/scan-feedback";
import AppIcon from "../common/AppIcon.vue";
import AppSelect from "../common/AppSelect.vue";
import AppTabs from "../common/AppTabs.vue";
import { useAppDialog } from "../../composables/useAppDialog";
import { useToast } from "../../composables/useToast";
import { marked } from "marked";

const dialog = useAppDialog();
const toast = useToast();

type SettingsTab = "logs" | "updates" | "about";
type LogLevelFilter = "all" | "error" | "warning" | "success" | "info" | "debug";
type LogSourceFilter = "all" | "rename" | "pdf_split" | "scan_split" | "pdf_tools" | "system";
type UnknownRecord = Record<string, unknown>;
type LogRecord = UnknownRecord;

function asRecord(value: unknown): UnknownRecord {
  return value && typeof value === "object" && !Array.isArray(value) ? value as UnknownRecord : {};
}

function errorMessage(error: unknown, fallback = "未知错误"): string {
  if (error instanceof Error && error.message) return error.message;
  if (error && typeof error === "object" && "message" in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === "string" && message) return message;
  }
  return fallback;
}

const settingsTabs: { key: SettingsTab; label: string }[] = [
  { key: "logs", label: "日志" },
  { key: "updates", label: "更新" },
  { key: "about", label: "关于" },
];

const aboutFeatures = [
  {
    icon: "pdf" as const,
    label: "PDF 工作台",
    description: "缩略图排页、合并、旋转、空白页复核、压缩、图片导出与中英文离线 OCR。",
  },
  {
    icon: "scan" as const,
    label: "扫描拆分",
    description: "识别印章、二维码或固定版式特征，支持 ROI 框选、单页测试与分段复核。",
  },
  {
    icon: "pdf" as const,
    label: "普通拆分",
    description: "按页数、大小、页码范围或书签批量拆分多个 PDF，执行前预览输出计划。",
  },
  {
    icon: "rename" as const,
    label: "批量重命名",
    description: "组合插入、替换、删除、智能识别与编号规则，实时差异预览并支持撤销。",
  },
];

const aboutArchitecture = [
  "Tauri 2 负责窗口管理、路径授权、工作区保存及更新检查。",
  "Vue 3 负责交互界面、实时预览、任务进度和结果展示。",
  "Rust 负责批量重命名、PDF 拆分与合并、扫描识别和任务续做。预览单独运行，文件在本机处理。",
  "PDFium 渲染页面，ONNX Runtime 和 PP-OCRv4 提供离线中英文识别。",
];

const { updateStatus, updateBusy, updateActionPending, readUpdateStatus, checkForUpdates,
  autoCheck, setAutoCheck, noticeVersion, openUpdates, viewingUpdates } = useUpdates();

const ALLOWED_RELEASE_TAGS = new Set([
  "a", "p", "br", "strong", "em", "b", "i", "u", "s", "code", "pre", "blockquote",
  "ul", "ol", "li", "h1", "h2", "h3", "h4", "h5", "h6", "hr", "table", "thead", "tbody", "tr", "th", "td", "img",
]);
const ALLOWED_RELEASE_ATTRS = new Set(["href", "src", "alt", "title", "colspan", "rowspan"]);

function isSafeReleaseUrl(value: string, options: { allowRelative?: boolean; allowMailto?: boolean } = {}) {
  const trimmed = value.trim();
  if (!trimmed) return false;
  if (trimmed.startsWith("#")) return true;
  if (options.allowMailto && /^mailto:/i.test(trimmed)) return true;
  if (!options.allowRelative && !/^[a-z][a-z0-9+.-]*:/i.test(trimmed)) return false;
  try {
    const url = new URL(trimmed, window.location.origin);
    return ["http:", "https:"].includes(url.protocol);
  } catch {
    return false;
  }
}

const releaseBodyHtmlCache = new Map<string, string>();

// TODO: 后续可换 DOMPurify 降低维护成本（当前白名单清洗逻辑安全，但维护成本较高）
const releaseBodyHtml = computed(() => {
  const release = updateStatus.value;
  const body = release?.body;
  if (!body) return "";
  // 按 release 标识+body 缓存，避免重复 marked 解析与 DOM 清洗
  const cacheKey = body;
  const cached = releaseBodyHtmlCache.get(cacheKey);
  if (cached !== undefined) return cached;
  const html = marked.parse(body, { async: false }) as string;
  const template = document.createElement("template");
  template.innerHTML = html;
  template.content.querySelectorAll("script, style, iframe, object, embed, form, input, button, textarea, select, link, meta, svg, math").forEach((node) => node.remove());
  template.content.querySelectorAll("*").forEach((node) => {
    const tagName = node.tagName.toLowerCase();
    if (!ALLOWED_RELEASE_TAGS.has(tagName)) {
      node.replaceWith(...Array.from(node.childNodes));
      return;
    }
    for (const attr of Array.from(node.attributes)) {
      const name = attr.name.toLowerCase();
      const value = attr.value.trim();
      if (name.startsWith("on") || !ALLOWED_RELEASE_ATTRS.has(name)) {
        node.removeAttribute(attr.name);
        continue;
      }
      if (name === "href" && !isSafeReleaseUrl(value, { allowRelative: true, allowMailto: true })) node.removeAttribute(attr.name);
      if (name === "src" && !isSafeReleaseUrl(value, { allowRelative: false })) node.removeAttribute(attr.name);
    }
    if (tagName === "a") {
      node.setAttribute("target", "_blank");
      node.setAttribute("rel", "noopener noreferrer");
    }
  });
  const result = template.innerHTML;
  if (releaseBodyHtmlCache.size >= 16) {
    const oldestKey = releaseBodyHtmlCache.keys().next().value;
    if (oldestKey !== undefined) releaseBodyHtmlCache.delete(oldestKey);
  }
  releaseBodyHtmlCache.set(cacheKey, result);
  return result;
});
const updateHasRelease = computed(() => Boolean(updateStatus.value.latest) && ["available", "downloading", "downloaded", "installing"].includes(updateStatus.value.state));
const updatePercent = computed(() => Math.max(0, Math.min(100, Math.round(Number(updateStatus.value.percent) || 0))));
const updatePackageLabel = computed(() => ({
  installer: "安装版",
  portable: "便携单文件版",
  archive: "压缩包版",
  development: "开发版",
}[updateStatus.value.packageType]));
const updateCheckButtonLabel = computed(() => {
  if (updateStatus.value.state === "unsupported") return "检查更新";
  switch (updateStatus.value.state) {
    case "checking": return "检查中…";
    case "downloading": return "下载中…";
    case "downloaded": return "已准备安装";
    case "installing": return "正在安装…";
    case "idle": return "检查更新";
    case "available": return "再次检查";
    default: return "重新检查";
  }
});
const updateStatusTone = computed(() => {
  if (["checking", "downloading", "installing"].includes(updateStatus.value.state)) return "loading";
  if (updateStatus.value.state === "error") return "error";
  if (["downloaded", "up-to-date"].includes(updateStatus.value.state)) return "ok";
  return "info";
});
const updateMessage = computed(() => {
  const status = updateStatus.value;
  switch (status.state) {
    case "checking": return "正在连接更新服务检查新版本…";
    case "available": return `发现新版本 ${status.latest || ""}（当前 ${status.current}）`;
    case "downloading": return `正在下载 FileKit ${status.latest || "更新"}…`;
    case "downloaded": return "更新已下载并完成校验，可以重启安装。";
    case "installing": return "正在退出应用并启动安装程序…";
    case "up-to-date": return `当前已是最新版本 ${status.current}`;
    case "unsupported": return "当前版本不支持软件内更新。";
    case "error": return status.error || "更新失败，请重试。";
    default: return "";
  }
});
const dataDirMsg = ref("");
const activeSettingsTab = ref<SettingsTab>("logs");

watch(openUpdates, (requested) => {
  if (!requested) return;
  activeSettingsTab.value = "updates";
  openUpdates.value = false;
}, { immediate: true });

function syncUpdateView() {
  viewingUpdates.value = activeSettingsTab.value === "updates";
  if (viewingUpdates.value) noticeVersion.value = "";
}

async function showSettingsTab(tab: SettingsTab) {
  activeSettingsTab.value = tab;
  await nextTick();
  document.getElementById(`settings-${tab}-tab`)?.focus();
}


const logRaw = ref<LogRecord[]>([]);
const logLoading = ref(false);
const logClearing = ref(false);
const logExporting = ref(false);
const logError = ref("");
const logLevelFilter = ref<LogLevelFilter>("all");
const logSourceFilter = ref<LogSourceFilter>("all");
const logSearch = ref("");
let logAutoRefreshTimer: number | null = null;
let logRefreshPromise: Promise<void> | null = null;
let logRefreshGeneration = 0;
const LOG_PAGE_SIZE = 50;
const logVisibleCount = ref(LOG_PAGE_SIZE);
const logViewerRef = ref<HTMLElement | null>(null);
let logIo: IntersectionObserver | null = null;

const logLevelOptions: { label: string; value: LogLevelFilter; tone?: Exclude<LogLevelFilter, "all"> }[] = [
  { label: "级别：全部", value: "all" },
  { label: "错误", value: "error", tone: "error" },
  { label: "警告", value: "warning", tone: "warning" },
  { label: "成功", value: "success", tone: "success" },
  { label: "信息", value: "info", tone: "info" },
  { label: "调试", value: "debug", tone: "debug" },
];
const logSourceOptions: { label: string; value: LogSourceFilter; icon: "scan" | "pdf" | "rename" | "settings" | "package" }[] = [
  { label: "来源：全部", value: "all", icon: "package" },
  { label: "重命名", value: "rename", icon: "rename" },
  { label: "PDF拆分", value: "pdf_split", icon: "pdf" },
  { label: "PDF工作台", value: "pdf_tools", icon: "pdf" },
  { label: "扫描拆分", value: "scan_split", icon: "scan" },
  { label: "系统", value: "system", icon: "settings" },
];

function formatLogRecord(rawRecord: unknown) {
  const record = asRecord(rawRecord);
  const _msg = record?.message || record?.description || "日志记录";
  const _src = normalizeLogSource(String(record?.source || record?.operation_type || ""));
  const details = asRecord(record?.details);
  const _status = details.cancelled ? "已取消" : record?.success === true ? "成功" : record?.success === false ? "失败" : "未知";
  const detailLogs = Array.isArray(details.log_tail) ? details.log_tail.map((line: unknown) => String(line)).filter(Boolean) : [];
  const scanOptionsText = _src === 'scan_split' ? formatScanOptions(details.options) : '';
  const perfText = formatPerformanceStats(details.performance_stats);
  const detailTruncatedText = details.log_tail_truncated
    ? `\n    （详细日志已截断${Number(details.log_tail_original_count) > 0 ? `，原 ${Number(details.log_tail_original_count)} 条` : ""}）`
    : "";
  const detailText = detailLogs.length || detailTruncatedText
    ? `\n  详细日志${detailLogs.length ? `\n${detailLogs.map((line: string) => `    ${line}`).join("\n")}` : ""}${detailTruncatedText}`
    : "";
  const metaText = formatLogMeta(details);
  const _rawText = `[${record.timestamp}] [${_src}] [_LEVEL_] ${_msg} · ${_status}` +
    metaText +
    formatLogResults(details) +
    scanOptionsText +
    (record?.error_message ? `\n  错误：${record.error_message}` : "") +
    perfText +
    detailText;
  const level = normalizeLogLevel(record?.level, _rawText, record);
  const text = _rawText.replace("[_LEVEL_]", `[${level}]`);
  return text;
}

function formatLogResults(details: UnknownRecord) {
  const parts: string[] = [];
  for (const [key, label] of [['output_files', '输出文件'], ['warnings', '警告'], ['errors', '处理错误']]) {
    const values = details[key];
    if (!Array.isArray(values) || !values.length) continue;
    parts.push(`\n  ${label}：\n${values.map(value => `    ${typeof value === 'string' ? value : JSON.stringify(value)}`).join('\n')}`);
    if (details[`${key}_truncated`]) parts.push(`\n    （已截断，原 ${details[`${key}_original_count`] || '更多'} 条）`);
  }
  if (details.details_truncated) parts.push('\n  部分详细信息因大小限制已截断。');
  return parts.join('');
}

function formatDuration(seconds: unknown) {
  const value = Number(seconds);
  if (!Number.isFinite(value) || value <= 0) return "0ms";
  if (value < 1) return `${Math.round(value * 1000)}ms`;
  if (value < 60) return `${value.toFixed(2)}s`;
  const minutes = Math.floor(value / 60);
  return `${minutes}m${(value - minutes * 60).toFixed(1)}s`;
}

function formatScanOptions(rawOptions: unknown) {
  const options = asRecord(rawOptions);
  if (!Object.keys(options).length) return "";
  const modeMap: Record<string, string> = {
    auto: "自动",
    qrcode: "二维码",
    stamp: "印章",
    feature: "特征匹配",
  };
  const parts: string[] = [];
  const mode = String(options.detection_mode || "");
  if (mode) parts.push(`${modeMap[mode] || mode}模式`);
  if (Number.isFinite(Number(options.dpi))) parts.push(`DPI ${Number(options.dpi)}`);
  const roi = Array.isArray(options.reference_roi) ? options.reference_roi.map((item: unknown) => Number(item)) : null;
  const useRoi = options.use_roi === true || options.qrcode_use_roi === true;
  if (useRoi && roi && roi.length === 4 && roi.every(Number.isFinite)) {
    parts.push(`ROI 已启用 [x=${roi[0]}, y=${roi[1]}, w=${roi[2]}, h=${roi[3]}]`);
  } else if (useRoi) {
    parts.push("ROI 已启用但未框选区域");
  } else {
    parts.push("ROI 未启用");
  }
  if (options.qrcode_no_decode === true) parts.push("二维码不解码");
  const qrText = typeof options.qrcode_text_contains === "string" ? options.qrcode_text_contains.trim() : "";
  if (qrText) parts.push(`二维码内容包含“${qrText}”`);
  if (Number(options.qrcode_skip_pages) > 0) parts.push(`命中后跳过 ${Number(options.qrcode_skip_pages)} 页`);
  if (Number.isFinite(Number(options.qrcode_max_attempts))) {
    const value = Number(options.qrcode_max_attempts);
    const label = value < 24 ? "快速" : value < 72 ? "标准" : value < 144 ? "增强" : "极强";
    parts.push(`二维码识别强度 ${label}`);
  }
  const markerMode = options.exclude_marker_page === true
    ? "不输出标记页"
    : options.marker_as_first_page === false ? "标记页放上一份末尾" : "标记页放下一份开头";
  parts.push(markerMode);
  if (Number(options.max_segment_pages) > 0) parts.push(`疑似漏检提醒：超过 ${Number(options.max_segment_pages)} 页`);
  if (Number.isFinite(Number(options.nfeatures))) parts.push(`特征点 ${Number(options.nfeatures)}`);
  if (Number.isFinite(Number(options.min_matches))) parts.push(`最小匹配 ${Number(options.min_matches)}`);
  if (Number.isFinite(Number(options.ratio))) parts.push(`比例 ${Number(options.ratio)}`);
  if (Number.isFinite(Number(options.min_inlier_ratio))) parts.push(`内点比例 ${Number(options.min_inlier_ratio)}`);
  if (Number.isFinite(Number(options.ransac_reproj_threshold))) parts.push(`RANSAC ${Number(options.ransac_reproj_threshold)}`);
  if (options.qrcode_precheck === true) parts.push("二维码定位预检");
  const perfMode = performanceLabel(options.performance_mode);
  if (perfMode) parts.push(perfMode + "模式");
  if (!perfMode || options.performance_mode === "custom") {
    if (options.enable_multithread === true) parts.push("多线程处理");
    if (options.enable_gpu === true) parts.push("OpenCL 加速");
  }
  return parts.length ? `\n  配置：${parts.join(" · ")}` : "";
}

function formatLogMeta(rawDetails: unknown) {
  const details = asRecord(rawDetails);
  const parts: string[] = [];
  if (Array.isArray(details.marker_pages)) {
    parts.push(`标记页 ${Number(details.marker_pages_original_count) || details.marker_pages.length}`);
  }
  if (Array.isArray(details.output_files) && details.output_files.length) {
    parts.push(`输出 ${Number(details.output_files_original_count) || details.output_files.length}`);
  }
  if (Number.isFinite(Number(details.elapsed_ms))) parts.push(`耗时 ${formatDuration(Number(details.elapsed_ms) / 1000)}`);
  return parts.length ? `\n  摘要：${parts.join(" · ")}` : "";
}

function formatPerformanceStats(rawStats: unknown) {
  const stats = asRecord(rawStats);
  if (!Object.keys(stats).length) return "";
  const pagesScanned = Number(stats.pages_scanned || 0);
  const pagesSkipped = Number(stats.pages_skipped || 0);
  const markerCount = Number(stats.markers_found || 0);
  const lines = [
    `识别用时 ${formatDuration(stats.scan_seconds)} · 实际处理 ${pagesScanned} 页 · 跳过 ${pagesSkipped} 页 · 命中 ${markerCount} 页`,
    `累计用时（并行阶段可能重叠） · 渲染 ${formatDuration(stats.render_seconds)} · 二维码 ${formatDuration(stats.qr_seconds)} · 印章 ${formatDuration(stats.stamp_seconds)} · 特征 ${formatDuration(stats.feature_seconds)}`,
    `辅助：DPI兜底 ${formatDuration(stats.dpi_fallback_seconds)}（${Number(stats.dpi_fallback_hits || 0)}/${Number(stats.dpi_fallback_attempts || 0)}） · 分段 ${formatDuration(stats.build_seconds)} · 写入 ${formatDuration(stats.write_seconds)}`,
  ];
  const perf = scanPerformance(stats);
  if (perf) lines.unshift(perf);
  if (Number(stats.qr_precheck_pages)) lines.push(`二维码预检 ${stats.qr_precheck_pages} 页 · 其中 ${stats.qr_rejected_pages} 页无需进一步识别`);
  if (Number.isFinite(Number(stats.stamp_hits)) || Number.isFinite(Number(stats.qr_hits)) || Number.isFinite(Number(stats.feature_hits))) {
    lines.push(`命中来源：印章 ${Number(stats.stamp_hits || 0)} 页 · 二维码 ${Number(stats.qr_hits || 0)} 页 · 特征点 ${Number(stats.feature_hits || 0)} 页 · 全部未命中 ${Math.max(0, pagesScanned - markerCount)} 页`);
  }
  if (Number(stats.roi_clip_pages || 0) || Number(stats.roi_clip_fallback_pages || 0)) {
    lines.push(`ROI：局部渲染 ${Number(stats.roi_clip_pages || 0)} 页 · 回退 ${Number(stats.roi_clip_fallback_pages || 0)} 页`);
  }
  if (Number(stats.total_seconds || 0)) {
    lines.push(`总计：${formatDuration(stats.total_seconds)}`);
  }
  return `\n  耗时统计\n${lines.map((line) => `    ${line}`).join("\n")}`;
}

// 日志级别统一由后端 HistoryManager.infer_level() 推断，前端仅在缺失时做兜底映射
function normalizeLogLevel(value: unknown, _fallbackText: string, record?: LogRecord): Exclude<LogLevelFilter, "all"> {
  const level = String(value || "").toLowerCase();
  if (["error", "warning", "success", "info", "debug"].includes(level)) return level as Exclude<LogLevelFilter, "all">;
  // 兜底：后端未提供 level 时按 success 字段推断
  if (asRecord(record?.details).cancelled === true) return "warning";
  if (record?.success === false) return "error";
  const warnings = asRecord(record?.details).warnings;
  if (Array.isArray(warnings) && warnings.length) return "warning";
  if (record?.success === true) return "success";
  return "info";
}

function normalizeLogSource(operationType: string): LogSourceFilter {
  const type = String(operationType || "").toLowerCase();
  if (type.includes("rename")) return "rename";
  if (type.includes("pdf_tools")) return "pdf_tools";
  if (type.includes("pdf_split")) return "pdf_split";
  if (type.includes("scan_split")) return "scan_split";
  return "system";
}

const logItems = computed(() => logRaw.value.map((record) => {
  const text = formatLogRecord(record);
  return {
    text,
    title: String(record.message || record.description || "日志记录"),
    timestamp: String(record.timestamp || "时间未知"),
    level: normalizeLogLevel(record?.level, text, record),
    source: normalizeLogSource(String(record?.source || record?.operation_type || "")),
    record,
  };
}));

const filteredLogItems = computed(() => {
  const keyword = logSearch.value.trim().toLowerCase();
  return logItems.value.filter((item) => {
    if (logLevelFilter.value !== "all" && item.level !== logLevelFilter.value) return false;
    if (logSourceFilter.value !== "all" && item.source !== logSourceFilter.value) return false;
    if (keyword && !item.text.toLowerCase().includes(keyword)) return false;
    return true;
  });
});

const filteredLogLines = computed(() => filteredLogItems.value.map((item) => item.text));
const filteredLogRaw = computed(() => filteredLogItems.value.map((item) => item.record));

// 虚拟滚动：仅渲染可见范围内的日志条目
const visibleLogItems = computed(() => filteredLogItems.value.slice(0, logVisibleCount.value));
const hasMoreLogs = computed(() => logVisibleCount.value < filteredLogItems.value.length);

function setupLogSentinel(el: unknown) {
  logIo?.disconnect();
  if (!(el instanceof Element)) return;
  const root = logViewerRef.value || (el as HTMLElement).closest<HTMLElement>(".log-viewer");
  if (!root) return;
  logIo = new IntersectionObserver((entries) => {
    if (entries[0]?.isIntersecting) {
      logVisibleCount.value = Math.min(logVisibleCount.value + LOG_PAGE_SIZE, filteredLogItems.value.length);
    }
  }, { root, rootMargin: "120px" });
  logIo.observe(el);
}

function resetLogVisibleCount() {
  logVisibleCount.value = LOG_PAGE_SIZE;
}

watch(logSearch, () => resetLogVisibleCount());
watch(logLevelFilter, () => resetLogVisibleCount());
watch(logSourceFilter, () => resetLogVisibleCount());

onMounted(() => {
  syncUpdateView();
  if (activeSettingsTab.value === "logs") {
    refreshLogs();
    startLogAutoRefresh();
  }
});

onBeforeUnmount(() => {
  stopLogAutoRefresh();
  logRefreshGeneration += 1;
  viewingUpdates.value = false;
  logIo?.disconnect();
});

// KeepAlive 下 onMounted/onBeforeUnmount 不会在切面板时触发，
// 用 onActivated/onDeactivated 管理定时器避免后台空转
onActivated(() => {
  syncUpdateView();
  if (activeSettingsTab.value === "logs") {
    refreshLogs({ silent: true });
    startLogAutoRefresh();
  }
});

onDeactivated(() => {
  viewingUpdates.value = false;
  stopLogAutoRefresh();
});

watch(activeSettingsTab, (tab) => {
  syncUpdateView();
  if (tab === "logs") {
    refreshLogs({ silent: true });
    startLogAutoRefresh();
  } else {
    stopLogAutoRefresh();
  }
});

function startLogAutoRefresh() {
  if (logAutoRefreshTimer || activeSettingsTab.value !== "logs") return;
  logAutoRefreshTimer = window.setInterval(() => {
    if (typeof document !== "undefined" && document.hidden) return;
    if (!logRefreshPromise && !logClearing.value) refreshLogs({ silent: true });
  }, 2000);
}

function stopLogAutoRefresh() {
  if (!logAutoRefreshTimer) return;
  window.clearInterval(logAutoRefreshTimer);
  logAutoRefreshTimer = null;
}

async function refreshLogs(options: { silent?: boolean } = {}) {
  const engine = window.engine;
  if (!engine || logClearing.value) return;
  if (logRefreshPromise) {
    if (options.silent) return;
    logLoading.value = true;
    try {
      await logRefreshPromise;
    } finally {
      logLoading.value = false;
    }
    return;
  }

  const generation = logRefreshGeneration;
  if (!options.silent) logLoading.value = true;
  const request = (async () => {
    try {
      const res = await engine.history.get(100, { currentSession: false });
      if (generation !== logRefreshGeneration) return;
      logRaw.value = Array.isArray(res?.records) ? res.records.map(asRecord) : [];
      logError.value = res.storage_error ? `历史记录存储异常：${res.storage_error}` : "";
    } catch (error: unknown) {
      if (generation !== logRefreshGeneration) return;
      logError.value = `无法获取历史记录：${errorMessage(error)}`;
    }
  })();
  logRefreshPromise = request;
  try {
    await request;
  } finally {
    if (logRefreshPromise === request) logRefreshPromise = null;
    if (!options.silent) logLoading.value = false;
  }
}

async function clearLogs() {
  const engine = window.engine;
  if (!engine || !logRaw.value.length || logClearing.value) return;
  logClearing.value = true;
  try {
    const confirmed = await dialog.confirm({
      title: "清空历史记录",
      message: "此操作不可撤销，确定要清空全部历史记录吗？",
      kind: "warning",
      confirmText: "清空",
    });
    if (!confirmed) return;
    logRefreshGeneration += 1;
    logError.value = "";
    const res = await engine.history.clear();
    if (!res?.cleared) throw new Error(res?.error || "历史记录未能写入磁盘");
    logRaw.value = [];
    resetLogVisibleCount();
    toast.success("已清空历史记录");
  } catch (e: unknown) {
    const message = errorMessage(e);
    logError.value = `清空历史记录失败：${message}`;
    toast.error("清空失败：" + message);
  } finally {
    logClearing.value = false;
  }
}

async function exportLogsTxt() {
  await exportLogs('txt');
}

async function exportLogsJson() {
  await exportLogs('json');
}

async function exportLogs(format: 'txt' | 'json') {
  if (!filteredLogRaw.value.length || logExporting.value || logClearing.value) return;
  const saveFile = window.desktopAPI?.saveFile;
  if (!saveFile) { toast.error('导出功能尚未连接'); return; }
  logExporting.value = true;
  try {
    const now = new Date();
    const date = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, '0')}-${String(now.getDate()).padStart(2, '0')}`;
    const result = await saveFile({
      content: format === 'txt' ? filteredLogLines.value.join('\n') : JSON.stringify(filteredLogRaw.value, null, 2),
      defaultName: `filekit-logs-${date}.${format}`,
      filters: [{ name: format === 'txt' ? '文本文件' : 'JSON 文件', extensions: [format] }],
    });
    if (result.saved) toast.success('已导出筛选后的日志');
  } catch (e: unknown) {
    toast.error("导出失败：" + errorMessage(e));
  } finally {
    logExporting.value = false;
  }
}

async function checkUpdate() {
  activeSettingsTab.value = "updates";
  await checkForUpdates();
}

function showVersionDetails() {
  void showSettingsTab("updates");
  if (!updateHasRelease.value) void checkForUpdates();
}

async function downloadUpdate() {
  const updateApi = window.desktopAPI?.update;
  if (!updateApi || updateBusy.value) return;
  updateActionPending.value = true;
  try { await readUpdateStatus(() => updateApi.download(), "下载更新失败"); }
  finally { updateActionPending.value = false; }
}

async function openUpdateRelease() {
  const url = updateStatus.value.url || "https://github.com/LuneInk/file-toolbox/releases";
  try {
    await window.desktopAPI?.openExternal(url);
  } catch (e: unknown) {
    toast.error(errorMessage(e, "无法打开发布页"));
  }
}

async function installUpdate() {
  const updateApi = window.desktopAPI?.update;
  if (!updateApi || updateBusy.value || updateStatus.value.state !== "downloaded") return;
  updateActionPending.value = true;
  try {
    const confirmed = await dialog.confirm({
      title: "重启并安装更新",
      message: "应用将退出并安装新版本。正在运行的文件处理任务会被终止，确定继续吗？",
      kind: "warning",
      confirmText: "重启并安装",
    });
    if (!confirmed || updateStatus.value.state !== 'downloaded') return;
    await readUpdateStatus(async () => (await updateApi.install()).status, '无法启动安装程序');
  } finally { updateActionPending.value = false; }
}

function formatBytes(value: unknown) {
  const bytes = Math.max(0, Number(value) || 0);
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

async function onReleaseBodyClick(event: MouseEvent) {
  const target = event.target as HTMLElement | null;
  const anchor = target?.closest?.("a[href]") as HTMLAnchorElement | null;
  if (!anchor) return;
  const href = anchor.getAttribute("href")?.trim();
  if (!href || href.startsWith("#")) return;
  event.preventDefault();
  if (!window.desktopAPI?.openExternal) return;
  try {
    await window.desktopAPI.openExternal(href);
  } catch (err) {
    toast.error(`无法打开链接：${errorMessage(err)}`);
  }
}

async function openProjectLink(e: Event, section: "" | "/issues" = "") {
  if (!window.desktopAPI) return;
  e.preventDefault();
  try {
    await window.desktopAPI.openExternal(`https://github.com/LuneInk/file-toolbox${section}`);
  } catch (error) {
    toast.error(`无法打开链接：${errorMessage(error)}`);
  }
}

async function openDataDir() {
  if (!window.desktopAPI) return;
  dataDirMsg.value = "";
  try {
    const dir = await window.desktopAPI.openDataDir();
    dataDirMsg.value = `已打开数据目录：${dir}`;
  } catch (e: unknown) {
    dataDirMsg.value = `无法打开数据目录：${errorMessage(e)}`;
  }
}
</script>

<template>
  <div class="about-shell panel-shell panel-shell-responsive">
    <header class="settings-heading">
      <div class="settings-heading-left">
        <h1>设置</h1>
        <span class="settings-heading-note">运行日志、版本更新与本地处理说明</span>
      </div>
      <AppTabs id="settings" class="settings-tabs" :model-value="activeSettingsTab" label="设置分组" :options="settingsTabs.map((tab) => ({ value: tab.key, label: tab.label }))" @update:model-value="activeSettingsTab = $event as SettingsTab" />
    </header>

    <div class="settings-content">
      <Transition name="settings-view">
      <div v-if="activeSettingsTab === 'logs'" key="logs" id="settings-logs-panel" role="tabpanel" aria-labelledby="settings-logs-tab" class="settings-section logs-section glass-card section-card">
        <div class="logs-toolbar section-toolbar">
          <button class="log-tool-button log-refresh-button" @click="() => refreshLogs()" :disabled="logLoading || logClearing">
            {{ logLoading ? "刷新中…" : "刷新" }}
          </button>
          <AppSelect class="log-filter-select" v-model="logLevelFilter" :options="logLevelOptions" min-width="128px" />
          <AppSelect class="log-filter-select" v-model="logSourceFilter" :options="logSourceOptions" min-width="136px" />
          <input v-model="logSearch" aria-label="搜索日志" class="input log-search" placeholder="搜索日志..." />
          <button class="log-tool-button" :disabled="!logRaw.length || logClearing" @click="clearLogs">
            {{ logClearing ? "清空中…" : "清空" }}
          </button>
          <AppSelect class="log-export-select" model-value="" ariaLabel="导出日志格式" min-width="100px" :disabled="!filteredLogItems.length || logExporting || logClearing" :options="[{ label: '导出日志', value: '', disabled: true }, { label: '文本 TXT', value: 'txt' }, { label: '结构 JSON', value: 'json' }]" @update:model-value="$event === 'txt' ? exportLogsTxt() : exportLogsJson()" />
          <button class="log-tool-button" @click="openDataDir">数据目录</button>
        </div>
        <div v-if="dataDirMsg" class="settings-message">{{ dataDirMsg }}</div>
        <div v-if="logError" class="settings-message log-error" role="alert">{{ logError }}</div>

        <div ref="logViewerRef" class="log-viewer">
          <div v-if="!filteredLogItems.length && !logLoading" class="log-placeholder">
            {{ logRaw.length ? "没有符合筛选条件的日志" : logError ? "当前无法显示历史记录" : "暂无操作记录" }}
          </div>
          <div v-else class="log-record-list selectable">
            <details v-for="(item, index) in visibleLogItems" :key="String(item.record?.id || `${item.record?.timestamp || index}-${index}`)" class="log-record" :class="`log-record-${item.level}`">
              <summary class="log-record-summary">
                <span class="log-level-badge">{{ logLevelOptions.find((option) => option.value === item.level)?.label || item.level }}</span>
                <span class="log-record-title" :title="item.title">{{ item.title }}</span>
                <span class="log-record-source">{{ logSourceOptions.find((option) => option.value === item.source)?.label || item.source }}</span>
                <time class="log-record-time">{{ item.timestamp }}</time>
              </summary>
              <pre class="log-text log-record-detail">{{ item.text }}</pre>
            </details>
            <div
              v-if="hasMoreLogs"
              :ref="setupLogSentinel"
              class="log-sentinel"
            >
              加载更多…
            </div>
          </div>
        </div>
      </div>

      <div v-else-if="activeSettingsTab === 'updates'" key="updates" id="settings-updates-panel" role="tabpanel" aria-labelledby="settings-updates-tab" class="settings-section updates-section glass-card section-card">
        <div class="app-brand compact">
          <span class="app-logo"><AppIcon name="package" :size="28" /></span>
          <div>
            <span class="app-name">FileKit</span>
            <div class="version-pills">
              <span class="version-pill">v{{ updateStatus.current || '未知' }}</span>
              <span class="version-pill version-pill-sub">{{ updatePackageLabel }}</span>
            </div>
          </div>
          <span class="flex-1" />
          <button class="btn btn-primary btn-sm" @click="checkUpdate" :disabled="updateBusy || updateStatus.state === 'downloaded'">
            {{ updateCheckButtonLabel }}
          </button>
        </div>

        <div class="update-preference">
          <div>
            <label for="startup-updates">启动时自动检查更新</label>
            <p id="startup-updates-hint">启动后向 GitHub 查询正式版。发现新版时提醒，不自动下载或安装。</p>
          </div>
          <button
            id="startup-updates"
            class="update-switch"
            role="switch"
            type="button"
            aria-describedby="startup-updates-hint"
            :aria-checked="autoCheck"
            @click="setAutoCheck(!autoCheck)"
          />
        </div>

        <div
          v-if="updateMessage && ['checking', 'downloading', 'downloaded', 'installing', 'error'].includes(updateStatus.state)"
          class="update-status"
          :class="updateStatusTone"
          :role="updateStatus.state === 'error' ? 'alert' : 'status'"
          aria-live="polite"
        >
          <span v-if="['checking', 'downloading', 'installing'].includes(updateStatus.state)" class="spinner"></span>
          <AppIcon v-else-if="updateStatusTone === 'ok'" name="success" :size="14" />
          <AppIcon v-else-if="updateStatusTone === 'error'" name="alert" :size="14" />
          <AppIcon v-else name="info" :size="14" />
          {{ updateMessage }}
        </div>

        <Transition name="update-state" mode="out-in">
        <div v-if="updateHasRelease" class="release-panel has-update">
          <div class="release-topline">
            <span class="release-badge" :class="{ current: updateStatus.state === 'downloaded' }">
              {{ updateStatus.state === 'downloaded' ? '已准备安装' : updateStatus.state === 'downloading' ? '正在下载' : updateStatus.state === 'installing' ? '正在安装' : '发现新版本' }}
            </span>
            <span class="release-versions">当前 {{ updateStatus.current || '未知' }} → 最新 {{ updateStatus.latest || '未知' }}</span>
          </div>
          <h4>{{ updateStatus.name || `FileKit ${updateStatus.latest || ''}` }}</h4>

          <div v-if="updateStatus.state === 'downloading'" class="update-download-progress">
            <div class="progress">
              <div class="progress-bar" :style="{ width: `${updatePercent}%` }" />
            </div>
            <div class="update-progress-meta">
              <strong>{{ updatePercent }}%</strong>
              <span>
                {{ formatBytes(updateStatus.transferred) }} / {{ formatBytes(updateStatus.total) }}
                <template v-if="Number(updateStatus.bytesPerSecond) > 0"> · {{ formatBytes(updateStatus.bytesPerSecond) }}/s</template>
              </span>
            </div>
          </div>

          <div v-if="updateStatus.body" class="release-body selectable" v-html="releaseBodyHtml" @click="onReleaseBodyClick" />
          <p v-else class="settings-hint">该版本暂未提供更新说明。</p>
          <div class="release-actions">
            <button
              v-if="updateStatus.state === 'available' && updateStatus.supported"
              class="btn btn-primary"
              type="button"
              @click="downloadUpdate"
              :disabled="updateBusy"
            >立即下载</button>
            <button
              v-else-if="updateStatus.state === 'available'"
              class="btn btn-primary"
              type="button"
              @click="openUpdateRelease"
            >打开发布页</button>
            <button
              v-else-if="updateStatus.state === 'downloaded'"
              class="btn btn-primary"
              type="button"
              @click="installUpdate"
              :disabled="updateBusy"
            >重启并安装</button>
          </div>
        </div>

        <div v-else-if="updateStatus.state === 'up-to-date'" class="release-panel current-version">
          <div class="release-topline">
            <span class="release-badge current">{{ updateStatus.latest && updateStatus.latest !== updateStatus.current ? "当前版本较新" : "当前已是最新版本" }}</span>
            <span class="release-versions">v{{ updateStatus.current || '未知' }}</span>
          </div>
          <p v-if="updateStatus.latest && updateStatus.latest !== updateStatus.current">线上最新正式版为 v{{ updateStatus.latest }}，无需更新。</p>
          <p v-else-if="updateStatus.latest">已安装最新正式版，无需更新。</p>
          <p v-else>未发现可用的正式更新。</p>
          <div v-if="updateStatus.url" class="release-actions">
            <button class="btn btn-sm" type="button" @click="openUpdateRelease">查看发布说明</button>
          </div>
        </div>

        <div v-else-if="updateStatus.state === 'unsupported'" class="release-panel update-unsupported">
          <div class="release-topline">
            <span class="release-badge manual">{{ updatePackageLabel }}</span>
            <span class="release-versions">v{{ updateStatus.current || '未知' }}</span>
          </div>
          <h4>{{ updatePackageLabel }}更新方式</h4>
          <p>{{ updateStatus.error }}</p>
          <div v-if="updateStatus.url" class="release-actions">
            <button class="btn btn-primary" type="button" @click="openUpdateRelease">打开发布页</button>
          </div>
        </div>

        <div v-else-if="updateStatus.state === 'error'" class="release-panel update-error-panel">
          <p>也可以在 GitHub 发布页查看版本说明，手动下载适合的安装包或便携版。</p>
          <div class="release-actions">
            <button class="btn btn-primary" type="button" @click="openUpdateRelease">打开发布页</button>
          </div>
        </div>

        <div v-else-if="updateStatus.state === 'idle' || updateStatus.state === 'checking'" class="update-empty-card">
          <span class="update-empty-icon"><AppIcon name="package" :size="28" /></span>
          <div class="update-empty-title">版本检查</div>
          <p>当前版本 v{{ updateStatus.current || '未知' }}</p>
          <p class="update-idle-help">点击右上角检查更新，查看新版内容。<br />文件处理始终在本机完成。</p>
        </div>
        </Transition>
      </div>

      <div v-else key="about" id="settings-about-panel" role="tabpanel" aria-labelledby="settings-about-tab" class="settings-section glass-card section-card about-section">
        <header class="about-header">
          <div class="about-brand-block">
            <span class="about-brand-icon"><AppIcon name="package" :size="22" /></span>
            <div>
              <h2>FileKit</h2>
              <p>本地桌面文件批处理与 PDF 工具箱</p>
            </div>
          </div>
          <div class="about-version-bar">
            <span class="version-pill">{{ updateStatus.current ? `v${updateStatus.current}` : "开发预览版" }}</span>
            <span class="version-pill version-pill-sub">{{ updatePackageLabel }}</span>
            <button class="btn btn-primary btn-sm" @click="showVersionDetails">
              {{ updateHasRelease ? `查看 v${updateStatus.latest}` : "检查更新" }}
            </button>
          </div>
        </header>

        <section class="about-capabilities" aria-label="功能概览">
          <article v-for="feature in aboutFeatures" :key="feature.label" class="about-cap-card">
            <div class="about-cap-head">
              <AppIcon :name="feature.icon" :size="16" />
              <h3>{{ feature.label }}</h3>
            </div>
            <p>{{ feature.description }}</p>
          </article>
        </section>

        <footer class="about-footer">
          <div class="about-local-note">
            <AppIcon name="folder" :size="17" />
            <span>所有文件处理均在本机离线完成，仅在检查或下载更新时连接 GitHub。</span>
          </div>
          <div class="about-links">
            <button class="about-link-btn" @click="showSettingsTab('logs')">查看运行日志</button>
            <a href="https://github.com/LuneInk/file-toolbox" target="_blank" rel="noopener noreferrer" @click="openProjectLink($event)">项目主页 ↗</a>
            <a href="https://github.com/LuneInk/file-toolbox/issues" target="_blank" rel="noopener noreferrer" @click="openProjectLink($event, '/issues')">反馈问题 ↗</a>
          </div>
        </footer>

        <details class="about-technical">
          <summary>技术信息与处理架构</summary>
          <ul class="arch-list"><li v-for="item in aboutArchitecture" :key="item">{{ item }}</li></ul>
        </details>
      </div>
      </Transition>
    </div>

  </div>
</template>

<style scoped>
.settings-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
  min-height: 46px;
  padding: 6px 14px;
  background: var(--color-surface);
  border: 1px solid var(--color-border);
  border-radius: var(--radius-lg);
  box-shadow: var(--surface-top-rim), var(--glass-shadow-soft);
  flex-shrink: 0;
}
.settings-heading-left {
  display: flex;
  align-items: baseline;
  gap: 12px;
  flex-wrap: wrap;
  min-width: 0;
}
.settings-heading h1 {
  font-size: 16px;
  font-weight: 650;
  color: var(--color-gray-900);
  margin: 0;
}
.settings-heading-note {
  font-size: 12px;
  color: var(--color-text-secondary);
}
.settings-tabs {
  align-items: center;
  flex-shrink: 0;
  width: 240px;
  max-width: 100%;
}
.settings-tab {
  min-width: 74px;
  height: 30px;
  padding: 0 12px;
  font-size: var(--font-md);
  font-weight: 600;
}
.settings-content {
  flex: 1;
  min-height: 0;
  display: flex;
  position: relative;
}
.settings-section {
  flex: 1;
  overflow: auto;
}
.updates-section {
  display: flex;
  flex-direction: column;
  padding: 12px 14px;
}

.update-preference {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 18px;
  flex-shrink: 0;
  padding: 14px 2px;
  border-bottom: 1px solid var(--color-border);
}
.update-preference label {
  color: var(--color-gray-900);
  font-size: var(--font-md);
  font-weight: 600;
  cursor: pointer;
}
.update-preference p {
  margin: 4px 0 0;
  font-size: var(--font-sm);
  color: var(--color-gray-600);
}
.update-switch {
  display: flex;
  align-items: center;
  flex-shrink: 0;
  width: 38px;
  height: 22px;
  padding: 3px;
  border: 0;
  border-radius: 999px;
  background: var(--color-gray-500);
  cursor: pointer;
  transition: background-color var(--transition-fast);
}
.update-switch::after {
  content: "";
  width: 16px;
  height: 16px;
  border-radius: 50%;
  background: #fff;
  transition: transform var(--transition-fast);
}
.update-switch[aria-checked="true"] { background: var(--color-primary); }
.update-switch[aria-checked="true"]::after { transform: translateX(16px); }
.update-switch:focus-visible { outline: 2px solid var(--color-primary); outline-offset: 3px; }

.settings-view-enter-active,
.settings-view-leave-active {
  transition: opacity 0.14s ease, transform 0.16s cubic-bezier(0.2, 0.8, 0.2, 1);
}
.settings-view-leave-active { position: absolute; inset: 0; pointer-events: none; }
.settings-view-enter-from {
  opacity: 0;
  transform: translateY(3px);
}
.settings-view-leave-to {
  opacity: 0;
  transform: translateY(-2px);
}

/* 左：应用介绍 */
.app-brand {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 14px;
}
.app-brand.compact {
  margin-bottom: 0;
  padding-bottom: 12px;
  border-bottom: 1px solid var(--color-border);
}
.app-logo {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 32px;
  height: 32px;
  border-radius: var(--radius);
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
}
.app-name {
  font-size: var(--font-lg);
  font-weight: 700;
  color: var(--color-gray-900);
}
.version-pills {
  display: flex;
  align-items: center;
  gap: 6px;
  margin-top: 4px;
}
.version-pill {
  display: inline-flex;
  align-items: center;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: var(--font-sm);
  font-weight: 600;
  background: var(--color-primary-bg);
  color: var(--color-primary-dark);
}
.version-pill-sub {
  background: var(--color-gray-100);
  color: var(--color-gray-600);
  font-weight: 500;
}
.about-section { padding: 18px 22px; gap: 16px; container-type: inline-size; }
.about-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 16px;
  padding-bottom: 16px;
  border-bottom: 1px solid var(--color-border);
}
.about-brand-block {
  display: flex;
  align-items: center;
  gap: 12px;
}
.about-brand-icon {
  display: grid;
  place-items: center;
  width: 40px;
  height: 40px;
  border-radius: var(--radius-lg);
  color: #ffffff;
  background: var(--color-primary);
  flex-shrink: 0;
}
.about-brand-block h2 {
  margin: 0;
  font-size: 17px;
  font-weight: 650;
  color: var(--color-gray-900);
}
.about-brand-block p {
  margin: 2px 0 0;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.about-version-bar {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}
.about-capabilities {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: 10px;
}
.about-cap-card {
  padding: 12px 14px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
}
.about-cap-head {
  display: flex;
  align-items: center;
  gap: 8px;
  color: var(--color-primary-dark);
  margin-bottom: 6px;
}
.about-cap-head h3 {
  margin: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--color-gray-900);
}
.about-cap-card p {
  margin: 0;
  font-size: 12px;
  line-height: 1.65;
  color: var(--color-text-secondary);
}
.about-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 12px;
  padding-top: 12px;
  border-top: 1px solid var(--color-border);
}
.about-local-note {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 12px;
  color: var(--color-text-secondary);
}
.about-links {
  display: flex;
  align-items: center;
  gap: 14px;
  font-size: 12px;
}
.about-link-btn,
.about-links a {
  color: var(--color-primary-dark);
  text-decoration: none;
  font-size: 12px;
}
.about-link-btn:hover,
.about-links a:hover {
  text-decoration: underline;
  text-underline-offset: 3px;
}
.about-technical {
  color: var(--color-text-secondary);
  font-size: 12px;
}
.about-technical summary {
  list-style: none;
  display: inline-flex;
  align-items: center;
  gap: 8px;
  cursor: pointer;
  width: fit-content;
  padding: 4px 0;
  font-weight: 600;
  color: var(--color-gray-700);
  user-select: none;
}
.about-technical summary::-webkit-details-marker {
  display: none;
}
.about-technical summary::before {
  content: "";
  width: 6px;
  height: 6px;
  flex-shrink: 0;
  border-right: 1.6px solid var(--color-gray-500);
  border-bottom: 1.6px solid var(--color-gray-500);
  transform: translateX(-1px) rotate(-45deg);
  transition: transform var(--transition-fast), border-color var(--transition-fast);
}
.about-technical[open] > summary::before {
  transform: translateY(-1px) rotate(45deg);
}
.about-technical summary:hover {
  color: var(--color-gray-900);
}
.about-technical summary:hover::before {
  border-color: var(--color-primary);
}
.arch-list {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  column-gap: 24px;
  row-gap: 4px;
  padding-left: 18px;
  margin-top: 8px;
  line-height: 1.7;
}
@container (max-width: 620px) {
  .about-capabilities,
  .arch-list {
    grid-template-columns: 1fr;
  }
}
.settings-message {
  margin: 0 0 8px;
  padding: 7px 10px;
  border-radius: var(--radius-sm);
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
  font-size: var(--font-md);
}
.settings-hint {
  color: var(--color-gray-500);
  font-size: var(--font-sm);
}

/* 更新页 */
.update-status {
  font-size: var(--font-sm);
  min-height: 32px;
  padding: 6px 10px;
  border: 1px solid transparent;
  border-radius: var(--radius);
  margin-top: 10px;
  display: flex;
  align-items: center;
  gap: 6px;
}
.update-status.loading { border-color: var(--color-border); background: var(--color-surface-subtle); color: var(--color-text-secondary); }
.update-status.error { border-color: var(--color-danger-border); background: var(--color-danger-surface); color: var(--color-danger-text); }
.update-status.ok { border-color: var(--color-success-border); background: var(--color-success-surface); color: var(--color-success-text); }
.update-status.info { border-color: var(--color-info-border); background: var(--color-info-surface); color: var(--color-info-text); }
.release-panel {
  flex: 1;
  min-height: 0;
  margin-top: 12px;
  padding: 16px 2px 2px;
  border-top: 1px solid var(--color-border);
  background: transparent;
}
.update-empty-card {
  flex: 1;
  min-height: 220px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  margin-top: 12px;
  padding: 24px;
  border-top: 1px solid var(--color-border);
  background: transparent;
  text-align: center;
}
.update-empty-icon {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 48px;
  height: 48px;
  margin-bottom: 2px;
  border-radius: var(--radius);
  color: var(--color-primary);
  background: var(--color-primary-bg);
  border: 1px solid var(--color-info-border);
}
.release-panel.has-update {
  display: flex;
  flex-direction: column;
}
.release-panel:not(.has-update),
.update-empty-card {
  margin-top: 0;
  border-top: 0;
}
.release-panel:not(.has-update) .release-actions {
  justify-content: flex-start;
}
.release-topline {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  flex-wrap: wrap;
  margin-bottom: 8px;
}
.release-badge {
  display: inline-flex;
  align-items: center;
  min-height: 24px;
  padding: 2px 9px;
  border-radius: 999px;
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
  font-size: var(--font-xs);
  font-weight: 800;
}
.release-badge.current {
  color: var(--color-success);
  background: var(--color-success-bg);
}
.release-badge.manual {
  color: var(--color-gray-700);
  background: var(--color-gray-100);
}
.release-badge.error {
  color: var(--color-danger);
  background: var(--color-danger-bg);
}
.release-versions {
  color: var(--color-gray-600);
  font-size: var(--font-sm);
}
.release-panel h4,
.update-empty-title {
  margin: 0 0 8px;
  color: var(--color-gray-900);
  font-size: var(--font-lg);
}
.release-panel p,
.update-empty-card p {
  margin: 0;
  color: var(--color-gray-600);
  font-size: var(--font-sm);
  line-height: 1.65;
}
.update-empty-card p {
  max-width: 360px;
  margin-bottom: 4px;
}
.release-panel h4 {
  flex: 0 0 auto;
}
.release-body {
  flex: 1;
  min-height: 0;
  margin: 12px -4px 0;
  padding: 0 4px 4px;
  overflow: auto;
  color: var(--color-gray-700);
  font-size: var(--font-sm);
  line-height: 1.65;
}
.release-body :deep(h1),
.release-body :deep(h2),
.release-body :deep(h3) {
  margin: 10px 0 4px;
  font-size: var(--font-md);
  font-weight: 700;
  color: var(--color-gray-800);
}
.release-body :deep(h1):first-child,
.release-body :deep(h2):first-child {
  margin-top: 0;
}
.release-body :deep(ul) {
  margin: 4px 0 8px;
  padding-left: 18px;
}
.release-body :deep(li) {
  margin-bottom: 3px;
}
.release-body :deep(p) {
  margin: 4px 0;
}
.release-actions {
  display: flex;
  justify-content: flex-end;
  gap: var(--space-2);
  flex-wrap: wrap;
  flex: 0 0 auto;
  margin-top: 12px;
}
.update-state-enter-active,
.update-state-leave-active {
  transition: opacity 0.14s ease, transform 0.16s cubic-bezier(0.2, 0.8, 0.2, 1);
}
.update-state-enter-from {
  opacity: 0;
  transform: translateY(4px);
}
.update-state-leave-to {
  opacity: 0;
  transform: translateY(-2px);
}
.update-download-progress {
  margin: 10px 0 2px;
  padding: 10px 12px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
}
.update-download-progress .progress {
  height: 7px;
}
.update-progress-meta {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-top: 7px;
  color: var(--color-gray-600);
  font-size: var(--font-sm);
}
.update-progress-meta strong {
  color: var(--color-primary-dark);
  font-variant-numeric: tabular-nums;
}
@media (max-width: 520px) {
  .updates-section .app-brand {
    flex-wrap: wrap;
  }

  .updates-section .app-brand > .btn {
    width: 100%;
  }

  .update-progress-meta {
    align-items: flex-start;
    flex-direction: column;
    gap: 3px;
  }

  .updates-section .release-actions .btn {
    flex: 1 1 120px;
  }
}
.spinner {
  width: 14px; height: 14px;
  border: 2px solid var(--color-gray-300);
  border-top-color: var(--color-primary);
  border-radius: 50%;
  animation: spin 0.8s linear infinite;
  display: inline-block;
}
@keyframes spin { to { transform: rotate(360deg); } }
.log-viewer {
  flex: 1;
  min-height: 140px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
  padding: 8px;
  overflow-y: auto;
}
.logs-section {
  overflow: hidden;
}
.logs-toolbar {
  flex-wrap: nowrap;
  gap: 8px;
}
.log-tool-button {
  height: 32px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
  padding: 0 11px;
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius);
  background: var(--color-surface);
  color: var(--color-gray-700);
  font-size: var(--font-sm);
  font-weight: 500;
  transition: background-color var(--transition-fast), border-color var(--transition-fast), color var(--transition-fast);
  white-space: nowrap;
}
.log-tool-button:hover:not(:disabled) {
  border-color: var(--color-gray-300);
  background: var(--color-hover);
  color: var(--color-gray-900);
}
.log-tool-button:disabled {
  cursor: not-allowed;
  opacity: 0.45;
}
.log-filter-select {
  flex: 0 0 132px;
}
.logs-toolbar .log-filter-select:nth-of-type(2) {
  flex-basis: 140px;
}
.log-search {
  flex: 1 1 180px;
  min-width: 140px;
  height: 32px;
}
.log-error {
  color: var(--color-danger-text);
  background: var(--color-danger-surface);
  border: 1px solid var(--color-danger-border);
}
.log-placeholder {
  padding: 12px;
  color: var(--color-gray-500);
  font-size: var(--font-md);
}
.log-record-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}
.log-sentinel {
  text-align: center;
  padding: 8px;
  font-size: var(--font-sm);
  color: var(--color-gray-400);
}
.log-text {
  margin: 0;
  font-family: ui-monospace, SFMono-Regular, "JetBrains Mono", Consolas, monospace;
  font-size: 13px;
  line-height: 1.62;
  color: var(--color-gray-900);
  white-space: pre-wrap;
  word-break: break-word;
}
.log-record {
  padding: 8px 12px 8px 14px;
  border: 1px solid var(--color-border);
  border-left: 3px solid transparent;
  border-radius: var(--radius);
  background: var(--color-surface);
  content-visibility: auto;
  contain-intrinsic-size: auto 46px;
}
.log-export-select { flex: 0 0 110px; }
.log-record-summary { display: flex; align-items: center; gap: 10px; cursor: pointer; font-size: 12px; }
.log-record-summary::before { content: '›'; color: var(--color-gray-500); transform: rotate(0deg); transition: transform 140ms ease; font-size: 16px; }
.log-record[open] .log-record-summary::before { transform: rotate(90deg); }
.log-record-title { flex: 1; min-width: 0; color: var(--color-gray-900); white-space: nowrap; text-overflow: ellipsis; overflow: hidden; font-size: 13px; }
.log-level-badge { flex-shrink: 0; font-weight: 600; }
.log-record-source, .log-record-time { color: var(--color-text-secondary); flex-shrink: 0; }
.log-record-detail { padding: 10px 0 2px; margin-top: 8px; border-top: 1px solid var(--color-border); }
.update-idle-help { margin-top: 12px; font-size: 12px; line-height: 1.8; }
.log-record-success {
  border-left-color: var(--color-success);
  background: var(--color-success-surface);
}
.log-record-warning {
  border-left-color: var(--color-warning);
  background: var(--color-warning-surface);
}
.log-record-error {
  border-left-color: var(--color-danger);
  background: var(--color-danger-surface);
}
.log-record-debug {
  border-left-color: var(--color-purple);
  background: var(--color-debug-surface);
}
.log-record-debug .log-level-badge {
  color: var(--color-debug-text);
}
.log-record-info {
  border-left-color: var(--color-info);
  background: var(--color-info-surface);
}

@media (max-width: 900px) {
  .logs-toolbar {
    flex-wrap: wrap;
    align-items: stretch;
  }

  .log-filter-select {
    flex: 1 1 128px;
    min-width: 112px !important;
  }

  .logs-toolbar .log-filter-select:nth-of-type(2) {
    flex-basis: 136px;
  }

  .log-search {
    flex: 1 1 220px;
  }
}

@media (max-width: 520px) {
  .logs-toolbar {
    gap: 6px;
  }

  .log-search {
    flex: 1 1 100%;
    min-width: 0;
  }

  .log-tool-button {
    flex: 1 1 68px;
    min-width: 0;
    padding-inline: 6px;
  }

  .log-refresh-button {
    flex-grow: 0;
  }

  .log-viewer {
    padding: 8px;
  }

  .log-text {
    font-size: 12px;
  }
}

</style>
