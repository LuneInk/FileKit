<script setup lang="ts">
import { computed, nextTick, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, shallowRef, watch } from "vue";
import type { OcrStatus, PdfSource, PdfToolResult, ScanMarkerEvidence, ScanSplitOptions, ScanSuspectPage } from "../../../../shared/api-types";
import type { WorkPage } from "../../pdf-workbench";
import {
  markerBox, markerMode, markerPolicies, mergedBoundaries, mergeReview, pageRange,
  regroupReview, restoreBoundary, restoreReview, reviewLengthHints, segmentWarning, toggleReviewMarker,
  type MarkerMode, type MarkerPolicy, type ReviewPlan,
} from "../../scan-review";
import { dialogState } from "../../composables/useAppDialog";
import { useToast } from "../../composables/useToast";
import { formatScanReport, suspectLabels, type ScanReportInput, type ScanSegment } from "../../scan-results";
import PdfPageGrid from "../common/PdfPageGrid.vue";
import PdfResults from "../common/PdfResults.vue";
import AppIcon from "../common/AppIcon.vue";
import ScanReviewExport from "./ScanReviewExport.vue";
import ScanHitOverlay from "./scan/ScanHitOverlay.vue";
import { modeNames } from "./scan/scan-options";

const props = withDefaults(defineProps<{
  pdfPath: string;
  signature: string;
  total: number;
  initialMarkers: number[];
  initialSegments?: number[][];
  markerEvidence?: ScanMarkerEvidence[];
  suspectPages?: ScanSuspectPage[];
  options: ScanSplitOptions;
  outputDir: string;
  prefix: string;
  compression: "none" | "lossless";
  ocr: boolean;
  ocrSupport?: Pick<OcrStatus, "available" | "message">;
  unavailable?: boolean;
  outputNeedsSelection?: boolean;
  active?: boolean;
}>(), { active: true });

const emit = defineEmits<{
  back: [];
  next: [];
  busy: [busy: boolean];
  complete: [result: PdfToolResult];
  resultVisible: [visible: boolean];
  policy: [policy: MarkerPolicy];
  "update:prefix": [value: string];
  "update:compression": [value: "none" | "lossless"];
  "update:ocr": [value: boolean];
  change: [state: { markers: number[]; segments: number[][] }];
  outputSelected: [path: string];
}>();

const ALL = -1, MARKED = -2, SUSPECT = -3, GROUP_SIZE = 40;
const hints = computed(() => new Map((props.suspectPages || [])
  .map(item => [item.page_index, suspectLabels[item.reason]] as const)));
const policyLabels: Record<MarkerMode, string> = {
  first: "下一份开头", previous: "上一份末尾", exclude: "不输出标记页",
};
const mode = ref(markerMode(props.options));
const policy = computed(() => markerPolicies[mode.value]);
const plan = shallowRef(restoreReview(props.total, props.initialMarkers, props.options, props.initialSegments));
const markers = computed(() => plan.value.markers);
const marked = computed(() => new Set(markers.value));
const segments = computed(() => plan.value.segments);
// Only offer to restore a boundary when doing so can create another group.
const merged = computed(() => plan.value.merged.size
  ? mergedBoundaries(markers.value, segments.value, policy.value)
  : plan.value.merged);
const focusSegment = ref(ALL);
const lastHint = ref<number>();
const past = shallowRef<{ plan: ReviewPlan; mode: MarkerMode; focus: number; anchor: number }[]>([]);
const toast = useToast();
const feedback = ref("");
const busy = ref(false);
const copying = ref(false);
const outcome = shallowRef<PdfToolResult | null>(null);
const showResult = ref(false);
watch(showResult, visible => emit("resultVisible", visible));
const exported = computed(() => showResult.value && outcome.value && !outcome.value.cancelled && !outcome.value.errors.length);
const autoWarnings = ref(true);
const lengthHints = computed(() => reviewLengthHints(segments.value, props.options));
const reviewLimits = computed(() => autoWarnings.value && lengthHints.value ? lengthHints.value : props.options);
function lengthWarning(length: number) {
  const warning = segmentWarning(length, reviewLimits.value);
  if (!warning || !autoWarnings.value || !lengthHints.value) return warning;
  return { ...warning, detail: `常见每份 ${lengthHints.value.typical} 页，请核对分隔标记` };
}
const exportReport = computed<ScanReportInput | null>(() => {
  const result = outcome.value;
  if (!result) return null;
  const toSegment = (group: number[], index: number, reason?: "short" | "long"): ScanSegment => ({
    index: index + 1,
    start_page: (group[0] ?? 0) + 1,
    end_page: (group.at(-1) ?? 0) + 1,
    page_count: group.length,
    reason,
  });
  const suspect: ScanSegment[] = [];
  segments.value.forEach((group, index) => {
    const warning = lengthWarning(group.length);
    if (warning) suspect.push(toSegment(group, index, warning.label === "过短" ? "short" : "long"));
  });
  const completedCount = result.output_files.length;
  const failedSegments: ScanSegment[] = [];
  const pendingSegments: ScanSegment[] = [];
  if (completedCount < segments.value.length) {
    const hasError = !result.cancelled && result.errors.length > 0;
    segments.value.slice(completedCount).forEach((group, offset) => {
      const seg = toSegment(group, completedCount + offset);
      if (hasError && offset === 0) failedSegments.push(seg);
      else pendingSegments.push(seg);
    });
  }
  const warnings = [...(result.warnings || [])];
  if (result.cancelled) warnings.push("导出已取消");
  return {
    outputFiles: result.output_files,
    totalPages: props.total,
    markerPages: markers.value,
    suspectPages: props.suspectPages,
    error: result.errors.join("；") || undefined,
    warnings,
    suspectSegments: suspect,
    failedSegments,
    pendingSegments,
  };
});
async function copyResults() {
  if (copying.value) return;
  if (!exportReport.value) {
    toast.info("暂无可复制的扫描结果");
    return;
  }
  copying.value = true;
  try {
    const text = formatScanReport(exportReport.value);
    if (window.desktopAPI?.copyText) await window.desktopAPI.copyText(text);
    else if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(text);
    else throw new Error("剪贴板不可用");
    feedback.value = "结果已复制";
    toast.success("结果已复制");
  } catch {
    toast.error("复制失败，请检查剪贴板权限");
  } finally {
    copying.value = false;
  }
}
const heading = computed(() => {
  if (!showResult.value) return "分段复核";
  if (exported.value) return "导出完成";
  return outcome.value?.cancelled ? "已取消导出" : "导出未完成";
});
const segmentListPage = ref(1);
const segmentList = ref<HTMLElement | null>(null);
const previewViewport = ref<HTMLElement | null>(null);
const jumpPage = ref(1);
const jumpToken = ref(0);
const showBoxes = ref(true);

const segmentListPages = computed(() => Math.max(1, Math.ceil(segments.value.length / GROUP_SIZE)));
const visibleSegments = computed(() => {
  const start = (segmentListPage.value - 1) * GROUP_SIZE;
  return segments.value.slice(start, start + GROUP_SIZE).map((group, offset) => ({
    group, index: start + offset, warning: lengthWarning(group.length),
  }));
});
const suspectSegments = computed(() => {
  const indices: number[] = [];
  segments.value.forEach((group, index) => {
    if (segmentWarning(group.length, reviewLimits.value)) indices.push(index);
  });
  return indices;
});
watch(segmentListPages, count => { segmentListPage.value = Math.min(segmentListPage.value, count); });
watch(segmentListPage, () => { if (segmentList.value) segmentList.value.scrollTop = 0; });

const source = computed<PdfSource[]>(() => [{
  path: props.pdfPath,
  name: props.pdfPath.split(/[\\/]/).pop() || "扫描文件",
  kind: "pdf",
  page_count: props.total,
  size: 0,
  signature: props.signature,
  pages: [],
}]);
const pages = computed<WorkPage[]>(() => {
  const indices = focusSegment.value === ALL
    ? Array.from({ length: props.total }, (_, index) => index)
    : focusSegment.value === SUSPECT ? [...hints.value.keys()]
    : focusSegment.value === MARKED ? markers.value : segments.value[focusSegment.value] || [];
  return indices.map(index => ({ uid: String(index), source: 0, index, rotation: 0 }));
});
const outputPages = computed(() => segments.value.reduce((sum, group) => sum + group.length, 0));
const assignments = computed(() => {
  const parts = new Uint32Array(props.total), positions = new Uint32Array(props.total);
  segments.value.forEach((group, index) => group.forEach((page, offset) => {
    parts[page] = index + 1;
    positions[page] = offset + 1;
  }));
  return { parts, positions };
});
const wholeDocument = computed(() => !markers.value.length && segments.value.length === 1);
const notice = computed(() => {
  if (!segments.value.length) return "已排除全部页面，请取消部分标记后再导出。";
  if (wholeDocument.value) return "未设置分隔标记。可在页面下方手动添加，或返回参数重新扫描。";
  if (segments.value.length === 1 && outputPages.value === props.total && !merged.value.size) {
    return "当前标记没有将文件分开，请检查标记位置或手动补充分隔。";
  }
  return "";
});

const originalMarkers = new Set(props.initialMarkers);
const evidence = computed(() => new Map((props.markerEvidence || [])
  .filter(entry => marked.value.has(entry.page_index))
  .map(entry => [entry.page_index, entry.hits] as const)));
const hasBoxes = computed(() => markers.value.some(index => evidence.value.get(index)?.some(markerBox)));
function reason(page: number) {
  if (!marked.value.has(page)) return "";
  return evidence.value.get(page)?.map(hit => modeNames[hit.kind]).join("、")
    || (originalMarkers.has(page) ? "分隔标记" : "手动标记");
}
const badges = computed(() => Object.fromEntries(markers.value.map(page => {
  const text = reason(page);
  return [String(page), merged.value.has(page) ? "已合并" : text.includes("、") ? "多项命中" : text];
})));
function markerAction(page: number) {
  if (!marked.value.has(page)) return "设为分隔标记";
  return policy.value.exclude_marker_page ? "取消标记并保留此页" : "移除分隔标记";
}

function selectView(index: number, anchor?: number) {
  if (index === SUSPECT && anchor === undefined) anchor = lastHint.value;
  if (focusSegment.value === SUSPECT && anchor !== undefined && hints.value.has(anchor)) {
    lastHint.value = anchor;
  }
  // Edits in the unfiltered view never change the visible pages.
  if (index === ALL && focusSegment.value === ALL && anchor !== undefined) return;
  focusSegment.value = index;
  const position = anchor === undefined ? 0 : pages.value.findIndex(page => page.index === anchor);
  jumpPage.value = Math.max(1, position + 1);
  jumpToken.value++;
  if (previewViewport.value) previewViewport.value.scrollTop = 0;
  if (position >= 0 && anchor !== undefined) {
    void nextTick(() => {
      previewViewport.value?.querySelector(`[data-review-page="${anchor}"]`)?.scrollIntoView?.({ block: "nearest" });
    });
  }
  if (index < 0) return;
  segmentListPage.value = Math.floor(index / GROUP_SIZE) + 1;
  void nextTick(() => segmentList.value?.querySelector(".segment-item.active")?.scrollIntoView?.({ block: "nearest" }));
}

function nextIssue() {
  const next = suspectSegments.value.find(index => index > focusSegment.value) ?? suspectSegments.value[0];
  if (next !== undefined) selectView(next);
}

function jumpToGroup(event: Event) {
  const input = event.target as HTMLInputElement;
  segmentListPage.value = Math.min(segmentListPages.value, Math.max(1, Math.trunc(Number(input.value)) || 1));
  input.value = String(segmentListPage.value);
}

function commit(next: ReviewPlan, message: string, nextMode: MarkerMode, external = false) {
  plan.value = next;
  if (nextMode !== mode.value) {
    mode.value = nextMode;
    if (!external) emit("policy", { ...policy.value });
  }
  feedback.value = message;
  outcome.value = null;
  showResult.value = false;
  // Emit once per complete edit, never a mixture of new markers and old groups.
  emit("change", { markers: [...next.markers], segments: next.segments.map(group => [...group]) });
}

function keepView(anchor: number) {
  if (focusSegment.value === ALL || focusSegment.value === SUSPECT) return;
  if (focusSegment.value === MARKED) {
    if (!markers.value.length) selectView(ALL, anchor);
    return;
  }
  // If the edited page was excluded, prefer the next retained page, then the
  // last page before the gap. An empty output can only be edited in All.
  const { parts } = assignments.value;
  let target = anchor;
  while (target < parts.length && !parts[target]) target++;
  if (target === parts.length) target = segments.value.at(-1)?.at(-1) ?? anchor;
  selectView(parts[target] ? parts[target] - 1 : ALL, target);
}

function edit(next: ReviewPlan, anchor: number, message: string, nextMode = mode.value, external = false) {
  if ((busy.value && !external) || next === plan.value) return;
  past.value = [...past.value.slice(-39), { plan: plan.value, mode: mode.value, focus: focusSegment.value, anchor }];
  commit(next, message, nextMode, external);
  keepView(anchor);
}

function changePolicy(nextMode: MarkerMode, external = false) {
  if (nextMode === mode.value) return;
  const firstShown = previewViewport.value?.querySelector<HTMLElement>("[data-review-page]");
  const anchor = Number(firstShown?.dataset.reviewPage ?? pages.value[0]?.index ?? 0);
  edit(regroupReview(plan.value, props.total, nextMode), anchor, "已更新标记页归属", nextMode, external);
}

// A parent acknowledgement is a no-op. Independent changes in the rule form
// enter the same undo stack without echoing the policy back to the form.
watch(() => markerMode(props.options), nextMode => changePolicy(nextMode, true));

function toggleMarker(page: number) {
  if (focusSegment.value === SUSPECT) lastHint.value = page;
  const action = marked.value.has(page) ? "移除" : "添加";
  edit(toggleReviewMarker(plan.value, page, props.total, policy.value), page, `已${action}第 ${page + 1} 页的标记`);
}

function merge(index: number) {
  const anchor = segments.value[index]?.[0] ?? 0;
  edit(mergeReview(plan.value, index, policy.value), anchor, `已合并第 ${index + 1}、${index + 2} 份`);
}

function unmerge(page: number) {
  edit(restoreBoundary(plan.value, page, props.total, policy.value), page, `已恢复第 ${page + 1} 页的分隔`);
}

function undo() {
  const previous = past.value.at(-1);
  if (!previous || busy.value) return;
  past.value = past.value.slice(0, -1);
  commit(previous.plan, "已撤销上次修改", previous.mode);
  selectView(previous.focus, previous.anchor);
}

function setBusy(value: boolean) {
  busy.value = value;
  emit("busy", value);
}

function finish(result: PdfToolResult) {
  outcome.value = result;
  showResult.value = true;
  feedback.value = "";
  emit("complete", result);
}

function backToParameters() {
  showResult.value = false;
  emit("back");
}

function onReviewKeydown(event: KeyboardEvent) {
  if (!props.active || busy.value || showResult.value || event.defaultPrevented || dialogState.open || document.querySelector?.("dialog[open]")) return;
  const target = event.target as HTMLElement | null;
  if (target && (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))) return;
  if ((event.ctrlKey || event.metaKey) && !event.shiftKey && event.key.toLowerCase() === "z" && past.value.length) {
    event.preventDefault();
    undo();
  }
}

const listen = () => window.addEventListener?.("keydown", onReviewKeydown);
const stop = () => window.removeEventListener?.("keydown", onReviewKeydown);
onMounted(listen);
onActivated(listen);
onDeactivated(stop);
onBeforeUnmount(stop);
</script>

<template>
  <section class="scan-review">
    <header class="review-header">
      <div class="review-heading">
        <div class="review-summary">
          <h3>{{ heading }}</h3>
          <strong role="status">{{ exported ? `已输出 ${outcome?.output_files.length} 份` : `${segments.length} 份` }}</strong>
          <span>输出 {{ outputPages }} / {{ total }} 页</span>
          <span v-if="total > outputPages" class="excluded">排除 {{ total - outputPages }} 个标记页</span>
          <span v-if="feedback" class="edit-feedback" role="status">{{ feedback }}</span>
        </div>
        <div class="review-source">
          <span :title="pdfPath">{{ source[0].name }}</span>
          <span v-if="showResult">· {{ mode === "exclude" ? policyLabels[mode] : "标记页归" + policyLabels[mode] }}</span>
          <div v-else class="policy-switch" role="group" aria-label="标记页归属">
            <span>标记页</span>
            <button
              v-for="(label, key) in policyLabels"
              :key="key"
              type="button"
              :aria-pressed="mode === key"
              :disabled="busy"
              @click="changePolicy(key)"
            >
              {{ label }}
            </button>
          </div>
        </div>
      </div>
      <div class="review-header-actions">
        <button v-if="outcome" class="btn btn-sm" :disabled="busy" @click="showResult = !showResult">
          {{ showResult ? "返回复核" : "查看导出结果" }}
        </button>
        <button v-if="outcome && showResult" class="btn btn-outline btn-sm" :disabled="busy || copying || !exportReport" @click="copyResults">
          复制结果
        </button>
        <button v-if="!showResult" class="btn btn-sm" :disabled="busy || !past.length" title="撤销修改 (Ctrl+Z)" @click="undo">
          撤销修改
        </button>
        <button v-if="exported" class="btn btn-primary btn-sm" :disabled="busy" @click="emit('next')">拆分下一份 PDF</button>
        <button v-else class="btn btn-sm" :disabled="busy" @click="backToParameters">返回参数</button>
      </div>
    </header>

    <section v-if="outcome && showResult" class="review-results-section">
      <p v-if="outcome.cancelled || outcome.errors.length" role="status">
        已保留 {{ outcome.output_files.length }} 份。如需继续处理，请在任务中心查看可续做的任务。
      </p>
      <PdfResults :result="outcome" :scan="true" />
    </section>

    <div v-show="!showResult" class="review-layout">
      <aside class="segment-sidebar" aria-label="分段导航">
        <div class="scope-switch">
          <button :aria-pressed="focusSegment === ALL" @click="selectView(ALL)">全部页面</button>
          <button :aria-pressed="focusSegment === MARKED" :disabled="!markers.length" @click="selectView(MARKED)">
            标记页 {{ markers.length }}
          </button>
        </div>
        <button v-if="hints.size" class="jump-issue suspect-filter" :aria-pressed="focusSegment === SUSPECT"
          title="复核未解出的二维码、可疑印章及接近阈值的特征页" @click="selectView(SUSPECT)">
          <AppIcon name="warning" :size="14" />
          <span>疑似页 {{ hints.size }}</span>
          <span>逐页复核</span>
          <AppIcon name="chevron-right" :size="14" />
        </button>
        <label v-if="lengthHints" class="checkbox length-hint"
          :title="`标出每份页数超出 ${lengthHints.min_segment_pages}–${lengthHints.max_segment_pages} 页的分段，仅供复核`">
          <input v-model="autoWarnings" type="checkbox" aria-label="按常见页数提示异常分段" />
          按常见 {{ lengthHints.typical }} 页提醒
        </label>
        <button
          v-if="suspectSegments.length"
          class="jump-issue"
          title="依次查看过短或过长的分段"
          @click="nextIssue"
        >
          <AppIcon name="warning" :size="14" />
          <span>{{ suspectSegments.length }} 份页数异常</span>
          <span>下一处</span>
          <AppIcon name="chevron-right" :size="14" />
        </button>
        <div ref="segmentList" class="segment-list">
          <div
            v-for="{ group, index, warning } in visibleSegments"
            :key="group[0]"
            class="segment-item"
            :class="{ active: focusSegment === index }"
          >
            <button class="segment-label" :aria-pressed="focusSegment === index" @click="selectView(index)">
              <b>{{ String(index + 1).padStart(2, "0") }}</b>
              <span>
                {{ pageRange(group) }}
                <small :class="{ flagged: warning }" :title="warning?.detail">
                  {{ group.length }} 页{{ warning ? " · " + warning.label : "" }}
                </small>
              </span>
            </button>
            <button
              v-if="index < segments.length - 1"
              class="merge-segments"
              :disabled="busy"
              :aria-label="`合并第 ${index + 1} 份和下一份`"
              @click="merge(index)"
            >
              合并下一份
            </button>
          </div>
        </div>
        <div v-if="segmentListPages > 1" class="segment-pagination">
          <button class="btn btn-sm" :disabled="segmentListPage <= 1" aria-label="上一组分段" @click="segmentListPage--">
            <AppIcon name="chevron-left" :size="14" />
          </button>
          <label>
            <input
              :value="segmentListPage"
              type="number"
              min="1"
              :max="segmentListPages"
              aria-label="分段导航组"
              @change="jumpToGroup"
            />
            / {{ segmentListPages }} 组
          </label>
          <button class="btn btn-sm" :disabled="segmentListPage >= segmentListPages" aria-label="下一组分段" @click="segmentListPage++">
            <AppIcon name="chevron-right" :size="14" />
          </button>
        </div>
      </aside>

      <section class="review-content">
        <div v-if="notice" class="review-context warning" role="status">{{ notice }}</div>
        <div ref="previewViewport" class="preview-viewport">
          <PdfPageGrid
            :sources="source"
            :pages="pages"
            :badges="badges"
            :selectable="false"
            :disabled="busy"
            :jump-page="jumpPage"
            :jump-token="jumpToken"
            :unavailable-sources="unavailable ? [0] : []"
          >
            <template #summary="{ count, loading }">
              <strong class="view-label">{{ focusSegment === ALL ? "全部" : focusSegment === MARKED ? "标记" : focusSegment === SUSPECT ? "疑似" : `第 ${focusSegment + 1} 份` }} · {{ count }} 页</strong>
              <span>{{ loading ? "生成预览中…" : focusSegment === SUSPECT ? "提示仅供复核，点击原因可查看前后页" : "单击放大，使用 ← → 翻页" }}</span>
              <label v-if="hasBoxes" class="checkbox box-toggle"><input type="checkbox" v-model="showBoxes" />显示识别框</label>
            </template>
            <template #overlay="{ page, enlarged }">
              <ScanHitOverlay v-if="showBoxes" :hits="evidence.get(page.index)" :enlarged="enlarged" />
            </template>
            <template #caption="{ page }">
              <button v-if="hints.has(page.index) && focusSegment !== ALL"
                type="button" class="page-hint" :aria-label="`在全文中查看第 ${page.index + 1} 页，${hints.get(page.index)}`"
                title="在全文中查看前后页" @click="selectView(ALL, page.index)">
                {{ hints.get(page.index) }} ↗
              </button>
              <span v-else-if="hints.has(page.index)" class="page-hint">{{ hints.get(page.index) }}</span>
              <div class="page-membership">
                <span v-if="assignments.parts[page.index]" :class="{ 'part-start': assignments.positions[page.index] === 1 }">
                  第 {{ assignments.parts[page.index] }} 份{{ assignments.positions[page.index] === 1 ? " · 首页" : "" }}
                </span>
                <span v-else class="excluded">不输出</span>
                <button
                  v-if="merged.has(page.index)"
                  class="unmerge"
                  :disabled="busy"
                  :aria-label="`恢复第 ${page.index + 1} 页的分隔`"
                  @click="unmerge(page.index)"
                >
                  恢复分隔
                </button>
                <span v-else-if="reason(page.index).includes('、')" class="marker-reason" :title="reason(page.index)">
                  {{ reason(page.index) }}
                </span>
                <span v-else-if="assignments.parts[page.index]">
                  {{ assignments.positions[page.index] === 1 ? "共" : assignments.positions[page.index] + " /" }}
                  {{ segments[assignments.parts[page.index] - 1].length }} 页
                </span>
              </div>
            </template>
            <template #action="{ page }">
              <button
                class="marker-toggle"
                :data-review-page="page.index"
                :disabled="busy"
                :aria-pressed="marked.has(page.index)"
                @click="toggleMarker(page.index)"
              >
                {{ markerAction(page.index) }}
              </button>
            </template>
            <template #dialog-action="{ page }">
              <span v-if="hints.has(page.index)" class="dialog-reason">{{ hints.get(page.index) }}</span>
              <span v-if="marked.has(page.index)" class="dialog-reason">{{ reason(page.index) }}</span>
              <button
                type="button"
                class="btn btn-sm"
                :class="marked.has(page.index) ? 'btn-secondary' : 'btn-primary'"
                :disabled="busy"
                :aria-pressed="marked.has(page.index)"
                @click="toggleMarker(page.index)"
              >
                {{ markerAction(page.index) }}
              </button>
            </template>
          </PdfPageGrid>
        </div>
      </section>
    </div>

    <ScanReviewExport
      v-show="!showResult"
      :pdf-path="pdfPath"
      :signature="signature"
      :segments="segments"
      :excluded-pages="policy.exclude_marker_page ? markers : []"
      :whole-document="wholeDocument"
      :prefix="prefix"
      :output-dir="outputDir"
      :output-needs-selection="outputNeedsSelection"
      :unavailable="unavailable"
      :compression="compression"
      :ocr="ocr"
      :ocr-support="ocrSupport"
      @busy="setBusy"
      @complete="finish"
      @output-selected="emit('outputSelected', $event)"
      @update:prefix="emit('update:prefix', $event)"
      @update:compression="emit('update:compression', $event)"
      @update:ocr="emit('update:ocr', $event)"
    />
  </section>
</template>

<style scoped>
.scan-review {
  height: 100%;
  min-height: 0;
  display: flex;
  flex-direction: column;
  gap: 12px;
  font-size: 12px;
  font-variant-numeric: tabular-nums;
}
.review-header, .review-summary, .review-source, .review-header-actions, .review-context, .page-membership {
  display: flex;
  align-items: center;
  gap: 10px;
}
.review-header {
  justify-content: space-between;
  border-bottom: 1px solid var(--color-border);
  padding-bottom: 10px;
}
.review-heading, .review-content, .segment-sidebar {
  min-width: 0;
}
.review-header-actions {
  gap: 6px;
  flex-shrink: 0;
}
.review-summary {
  flex-wrap: wrap;
  gap: 4px 12px;
  color: var(--color-text-secondary);
}
h3 {
  font-size: 16px;
  font-weight: 650;
  color: var(--color-gray-900);
  margin: 0;
}
.review-summary strong {
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
  border-radius: var(--radius-sm);
  padding: 2px 7px;
}
.review-source {
  color: var(--color-text-secondary);
  margin-top: 5px;
  gap: 10px;
  white-space: nowrap;
}
.review-source > span:first-child, .marker-reason {
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.policy-switch {
  display: flex;
  align-items: center;
  padding-left: 10px;
  border-left: 1px solid var(--color-border);
  gap: 2px;
}
.policy-switch span { margin-right: 3px; }
.policy-switch button {
  padding: 4px 7px;
  border-radius: var(--radius-sm);
  color: var(--color-text-secondary);
  font-size: 12px;
}
.policy-switch button[aria-pressed="true"], .policy-switch button:hover:not(:disabled) {
  color: var(--color-primary-dark);
  background: var(--color-primary-bg);
}
.policy-switch button[aria-pressed="true"] { font-weight: 600; }
.edit-feedback {
  color: var(--color-success-text);
}
.review-layout {
  flex: 1;
  min-height: 0;
  display: grid;
  grid-template-columns: clamp(232px, 21%, 244px) minmax(0, 1fr);
  gap: 16px;
}
.segment-sidebar, .review-content {
  display: flex;
  min-height: 0;
  flex-direction: column;
  gap: 10px;
}
.segment-sidebar {
  padding-right: 12px;
  border-right: 1px solid var(--color-border);
}
.scope-switch {
  display: flex;
  padding: 3px;
  background: var(--color-surface-2);
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
}
.scope-switch button {
  flex: 1;
  padding: 4px 2px;
  font-size: 12px;
  color: var(--color-text-secondary);
  border-radius: var(--radius-sm);
  white-space: nowrap;
}
.scope-switch button[aria-pressed="true"] {
  color: var(--color-primary-dark);
  background: var(--color-surface);
  box-shadow: var(--shadow-sm);
  font-weight: 600;
}
.length-hint { font-size: var(--font-sm); color: var(--color-text-secondary); margin: 4px 0; }
.jump-issue, .review-context.warning {
  color: var(--color-warning-text);
  background: var(--color-warning-surface);
  border: 1px solid var(--color-warning-border);
  border-radius: var(--radius);
  padding: 7px 9px;
}
.jump-issue {
  display: flex;
  align-items: center;
  gap: 5px;
}
.jump-issue span:first-of-type {
  margin-right: auto;
}
.suspect-filter[aria-pressed="true"] {
  border-color: var(--color-warning-text);
  font-weight: 600;
}
.page-hint {
  display: block;
  margin: 5px auto 0;
  font-size: 11px;
  color: var(--color-warning-text);
}
button.page-hint:hover { text-decoration: underline; }
.segment-list, .preview-viewport, .review-results-section {
  flex: 1;
  min-height: 0;
  overflow: auto;
  padding: 2px 4px 2px 2px;
}
.segment-item {
  display: flex;
  align-items: center;
  border: 1px solid var(--color-border);
  border-radius: var(--radius);
  overflow: hidden;
  background: var(--color-surface);
  transition: background-color var(--transition-fast), border-color var(--transition-fast);
}
.segment-item + .segment-item {
  margin-top: 7px;
}
.segment-item.active {
  border-color: var(--color-primary);
  background: var(--color-primary-bg);
  color: var(--color-primary-dark);
}
.segment-item button:focus-visible {
  outline-offset: -2px;
}
.segment-label {
  flex: 1;
  display: flex;
  align-items: center;
  gap: 7px;
  text-align: left;
  min-width: 0;
  padding: 9px 6px;
}
.segment-label b {
  font-size: 13px;
  color: var(--color-text-secondary);
}
.segment-label[aria-pressed="true"] b, .unmerge {
  color: var(--color-primary-dark);
}
.segment-label small {
  display: block;
  margin-top: 2px;
  font-size: 11px;
  color: var(--color-text-secondary);
}
.segment-label small.flagged, .excluded, .dialog-reason {
  color: var(--color-warning-text);
}
.merge-segments {
  padding: 7px 5px;
  border-left: 1px solid var(--color-border);
  color: var(--color-text-secondary);
  font-size: 11px;
  flex-shrink: 0;
}
.segment-label:hover, .merge-segments:hover:not(:disabled),
.marker-toggle:hover:not(:disabled), .scope-switch button:hover:not(:disabled) {
  color: var(--color-primary-dark);
  background: var(--color-hover);
}
.segment-pagination {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 4px;
}
.segment-pagination .btn { padding: 5px; }
.segment-pagination input {
  width: 56px;
  padding: 3px 5px;
  color: var(--color-gray-900);
  background: var(--color-surface);
  border: 1px solid var(--color-border-strong);
  border-radius: var(--radius-sm);
}
.view-label {
  color: var(--color-text-primary);
  font-size: 13px;
}
.box-toggle { margin-left: 8px; }
.preview-viewport {
  container-type: inline-size;
}
@container (min-width: 848px) {
  .preview-viewport :deep(.page-grid) {
    grid-template-columns: repeat(auto-fill, minmax(133px, 1fr));
    gap: 10px;
  }
}
.page-membership {
  margin-top: 7px;
  gap: 4px;
  color: var(--color-text-secondary);
  justify-content: space-between;
  font-size: 11px;
}
.page-membership span:first-child { flex-shrink: 0; }
.part-start { font-weight: 600; color: var(--color-primary-dark); }
.unmerge:hover { text-decoration: underline; }
.marker-toggle {
  width: 100%;
  margin-top: 7px;
  padding: 5px 3px;
  border: 1px solid var(--color-border);
  border-radius: var(--radius-sm);
  color: var(--color-text-secondary);
  background: var(--color-surface-subtle);
  font-size: 11px;
  transition: background-color var(--transition-fast), color var(--transition-fast);
}
.marker-toggle[aria-pressed="true"] {
  color: var(--color-warning-text);
  background: var(--color-warning-surface);
  border-color: var(--color-warning-border);
}
button:disabled { opacity: 0.5; }
.review-results-section p {
  margin: 0 0 10px;
  color: var(--color-text-secondary);
}
@media (max-width: 940px) {
  .review-layout { grid-template-columns: 197px minmax(0, 1fr); gap: 10px; }
  .segment-sidebar { padding-right: 8px; }
  .review-header { align-items: flex-start; }
  .review-header-actions { flex-wrap: wrap; justify-content: flex-end; }
}
@media (max-width: 760px) {
  .review-source { flex-wrap: wrap; gap: 4px; }
  .policy-switch { border: 0; padding: 0; }
  .policy-switch button { padding-inline: 4px; }
}
</style>
