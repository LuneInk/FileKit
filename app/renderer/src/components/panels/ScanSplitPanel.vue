<script setup lang="ts">
import { ref, shallowRef, computed, watch, nextTick, onMounted, onBeforeUnmount, onActivated, onDeactivated } from "vue";
import type { OcrStatus, PdfToolResult, ScanSplitOptions } from "../../env";
import { useEngineTask, generateTaskId } from "../../composables/useEngineTask";
import { dialogState, useAppDialog } from "../../composables/useAppDialog";
import { useToast } from "../../composables/useToast";
import { useWorkspacePersistence } from "../../composables/useWorkspacePersistence";
import { fileBasename, positiveInt, formatEngineError } from "../../utils";
import PanelBanner from "../common/PanelBanner.vue";
import AppTabs from "../common/AppTabs.vue";
import AppIcon from "../common/AppIcon.vue";
import ScanReview from "./ScanReview.vue";
import ScanDocumentPreview from "./scan/ScanDocumentPreview.vue";
import ScanFeedback from "./scan/ScanFeedback.vue";
import ScanRules from "./scan/ScanRules.vue";
import ScanNumber from "./scan/ScanNumber.vue";
import ProcessingPresets from "../common/ProcessingPresets.vue";
import { scanPhaseLabel } from "../../scan-results";
import type { WorkspaceState, WorkspaceSource } from "../../../../shared/workspace-types";
import type { MarkerPolicy } from "../../scan-review";
import { reviewSegments } from "../../pdf-workbench";
import { useScanRegion } from "./scan/useScanRegion";
import { buildOptions, defaultScanForm, detectors, readScanForm, scanProblem } from "./scan/scan-options";
import { asRecord, formatProbe, formatQuickScan, scanProgressDetail, type TuneResult } from "./scan/scan-feedback";

import { reviewSnapshot, type Review, type ScanAction, type Submission } from "./scan/scan-snapshot";

const dialog = useAppDialog();
const toast = useToast();
const pdfPath = ref("");
const pdfPageCount = ref<number | null>(null);
const pdfSignature = ref("");
const checkingPdf = ref(false);
const pdfProblem = ref("");
const referenceImage = ref("");
const outputDir = ref("");
const outputNeedsSelection = ref(false);
const prefix = ref("");
const error = ref("");
const tuneResult = ref<TuneResult | null>(null);
const review = ref<Review | null>(null);
const completeTrial = shallowRef<Review | null>(null);
const reviewBusy = ref(false);
const reviewExpanded = ref(true);
const reviewInvalidated = ref(false);
const reviewEdited = ref(false);
const resultVisible = ref(false);
const exportSucceeded = ref(false);
const QUICK_SCAN_LIMIT = 30;
const offerQuickScan = computed(() => (pdfPageCount.value || 0) >= 1);
function defaultQuickScanLimit(pageCount: number) {
  if (pageCount > QUICK_SCAN_LIMIT) return QUICK_SCAN_LIMIT;
  if (pageCount > 10) return 10;
  if (pageCount <= 2) return Math.max(1, pageCount);
  return Math.max(1, Math.ceil(pageCount / 2));
}
// Keep one in-memory fallback when editing the settings of a hand-corrected
// review. It is never an export candidate until the source is checked again.
const previousReview = shallowRef<{ plan: Review; reference: string } | null>(null);
const reviewVersion = ref(0);
const scanOutputCompression = ref<"none" | "lossless">("lossless");
const scanOutputOcr = ref(false);
const opts = ref(defaultScanForm());
const useMaxSegment = ref(false);
const probePageIndex = ref(1);
const quickScanPageLimit = ref(QUICK_SCAN_LIMIT);
const activityTab = ref("document");
const panelActive = ref(true);
const submitting = ref(false);
const submission = ref<Submission | null>(null);
const restoredSourceMetadata = new Map<string, WorkspaceSource>();
let restoringWorkspace = false;
let disposed = false;
let pdfPageCountToken = 0;
let unsubscribeNativeDrop: (() => void) | null = null;
let unsubscribeEngineStatus: (() => void) | null = null;

const {
  state: taskState, logs, busy: scanTaskBusy, cancellable: taskCancellable,
  start: startTask, markSubmitted, markQueued, cancel: cancelTask, reset: resetTask,
} = useEngineTask({
  onComplete(payload) {
    const sent = submission.value;
    submission.value = null;
    submitting.value = false;
    if (disposed) return;
    if (payload.cancelled || asRecord(payload.result).cancelled === true) {
      error.value = "";
      tuneResult.value = { title: "扫描任务已取消", lines: [] };
      toast.info("扫描任务已取消");
      return;
    }
    if (!payload.ok) {
      error.value = formatEngineError(payload);
      tuneResult.value = null;
      if (!panelActive.value) toast.error("扫描任务失败，请在任务中心查看详情");
      return;
    }
    if (!sent || sent.configuration !== reviewConfiguration()) {
      error.value = "输入或识别参数已变化，请重新扫描后复核。";
      return;
    }
    error.value = "";
    activityTab.value = "document";
    if (sent.kind === "probe") {
      tuneResult.value = formatProbe(payload.result, sent.options);
      return;
    }
    try {
      const plan = reviewSnapshot(asRecord(payload.result), sent, pdfPageCount.value, pdfSignature.value);
      if (sent.kind === "scan_only") {
        tuneResult.value = formatQuickScan(payload.result, Boolean(plan));
        // Testing must never silently replace an existing, edited review.
        if (!review.value && !previousReview.value) completeTrial.value = plan;
      } else if (plan) {
        openReview(plan);
      }
    } catch (cause) {
      error.value = formatEngineError(cause);
    }
  },
});

function openReview(plan: Review, edited = false) {
  resultVisible.value = exportSucceeded.value = false;
  review.value = plan;
  reviewVersion.value++;
  previousReview.value = null;
  completeTrial.value = null;
  reviewEdited.value = edited;
  reviewExpanded.value = true;
  error.value = "";
  tuneResult.value = null;
  if (!plan.ocrSupport) void refreshOcrStatus(reviewVersion.value);
}

const taskBusy = computed(() => submitting.value || scanTaskBusy.value || reviewBusy.value ||
  workspace.restoring.value || !workspace.ready.value);
const {
  openDocumentRoi, dialogPageIndex, previewDataUrl, previewSignature, previewLoading, previewError, keypointInfo, previewStageRef, previewImgRef, roiImgRef,
  roiStageRef, roiDialogRef, roiConfirmBtnRef, previewNaturalSize, roiNaturalSize, roiDialogOpen,
  roiDrawMode, selectionStart, selectionDraft, pendingRoi, paddedRoi, previewZoom, previewCanvasStyle,
  interactionHint, outline, loadReferencePreview, fitPreviewToStage, fitRoiDialogToStage, setPreviewZoom,
  zoomPreview, onPreviewWheel, onPreviewLoaded, onPreviewLoadError, onStagePointerDown, onStagePointerMove,
  onStagePointerUp, onRoiPointerCancel, clearRoi, openRoiDialog, closeRoiDialog, confirmRoiDialog,
} = useScanRegion(referenceImage, opts, activityTab, taskBusy);

const detection = computed(() => detectors(opts.value));
const showingReview = computed(() => Boolean(review.value && reviewExpanded.value));
const activePreview = computed(() => panelActive.value && !showingReview.value && activityTab.value === "document");
const previewHits = computed(() => {
  const evidence = tuneResult.value ? tuneResult.value.evidence : review.value?.markerEvidence;
  return evidence?.find(item => item.page_index === probePageIndex.value - 1)?.hits ?? [];
});
const quickScanPageLimitExceeded = computed(() => !!pdfPageCount.value && quickScanPageLimit.value > pdfPageCount.value);
const quickScanPageLimitHint = computed(() => quickScanPageLimitExceeded.value ? `PDF 共 ${pdfPageCount.value} 页，请输入 1–${pdfPageCount.value}。` : "");
const validationIssue = computed(() => {
  if (sourceProblems.value.length) return "请重新定位缺失或发生变化的来源。";
  if (checkingPdf.value) return "正在读取源文件…";
  if (pdfProblem.value) return pdfProblem.value;
  const problem = scanProblem(opts.value, useMaxSegment.value, !!referenceImage.value, previewNaturalSize.value);
  if (problem) return problem;
  if (referenceImage.value && (opts.value.qrcode_use_roi || detection.value.feature)) {
    if (previewLoading.value) return "正在读取参考文件…";
    if (previewError.value) return previewError.value;
  }
  return "";
});
const canRun = computed(() => !!pdfPath.value && !!pdfPageCount.value && !taskBusy.value &&
  !roiDialogOpen.value && !validationIssue.value);
// Source errors have a recovery control in the matching preview. Only show
// the full explanation beside the scan button when that preview is hidden.
const issueTab = computed(() => {
  if (error.value || sourceProblems.value.length) return null;
  if (pdfProblem.value) return "document";
  if (previewError.value && validationIssue.value === previewError.value) return "reference";
  return null;
});
const actionIssue = computed(() => {
  if (previousReview.value || issueTab.value === activityTab.value) return "";
  if (error.value) return error.value;
  if (!pdfPath.value || sourceProblems.value.length || checkingPdf.value || previewLoading.value) return "";
  return validationIssue.value;
});
const progressText = computed(() => {
  const { phase, current, total, queued } = taskState.value;
  const status = scanPhaseLabel(phase) || (queued ? "排队中" : "准备扫描");
  return total ? `${status} · ${current}/${total}` : status;
});
const progressDetail = computed(() => taskState.value.phase === "scanning"
  ? scanProgressDetail(taskState.value.savedMarkers, taskState.value.etaSeconds) : "");
const scanBannerKind = computed(() => {
  if (scanTaskBusy.value || reviewBusy.value) return "info";
  if (error.value || (pdfPath.value && validationIssue.value && !checkingPdf.value && !previewLoading.value)) return "warning";
  return review.value ? "success" : "info";
});
const scanBannerMessage = computed(() => {
  if (reviewBusy.value) return "正在导出已复核的分段…";
  if (scanTaskBusy.value) return progressText.value;
  if (error.value) return actionIssue.value && !showingReview.value ? "本次扫描未完成" : error.value;
  if (showingReview.value && resultVisible.value) return exportSucceeded.value
    ? "分段已保存，原件保持不变。可打开输出文件夹或继续处理下一份 PDF。"
    : "已保留成功写入的文件，请核对导出结果。";
  if (showingReview.value && review.value) return `共 ${review.value.total} 页，${review.value.markers.length} 个标记。调整分段不会改动原文件。`;
  if (!pdfPath.value) return "选择 PDF，按印章、二维码或参考图找出分隔页。";
  if (issueTab.value === "document") return "请检查原件预览";
  if (issueTab.value === "reference") return "请检查参考与选区";
  if (actionIssue.value) return "请检查识别设置";
  if (validationIssue.value) return validationIssue.value;
  if (completeTrial.value) return "快速扫描已覆盖全部页面，可直接复核分段。";
  if (review.value) return "已保留复核结果。更改识别规则后需要重新扫描。";
  return "可先测试单页或试扫前几页。全量扫描后先复核，确认导出才会写入文件。";
});

const effectiveOptions = computed(() => buildOptions(opts.value, useMaxSegment.value));
const savedScanSettings = computed(() => ({
  options: effectiveOptions.value, prefix: prefix.value, useMaxSegment: useMaxSegment.value,
  compression: scanOutputCompression.value, ocr: scanOutputOcr.value,
}));
function applySavedScan(settings: Record<string, unknown>) {
  const saved = asRecord(settings.options);
  const referencePage = opts.value.reference_page_index;
  opts.value = readScanForm(saved);
  // A preset describes detection rules. The selected page belongs to the
  // current reference and is restored only with that workspace's source.
  if (!restoringWorkspace) opts.value.reference_page_index = referencePage;
  if (typeof settings.prefix === "string") prefix.value = settings.prefix.slice(0, 100);
  useMaxSegment.value = settings.useMaxSegment === true ||
    (settings.useMaxSegment === undefined && Number(saved.max_segment_pages) > 0);
  scanOutputCompression.value = settings.compression === "none" ? "none" : "lossless";
  scanOutputOcr.value = settings.ocr === true;
  if (!restoringWorkspace && (opts.value.qrcode_use_roi || detection.value.needsReference)) activityTab.value = "reference";
}

// The marker policy and page-count warnings can be edited in review
// without running the detector again.
function reviewConfiguration() {
  const {
    min_segment_pages, max_segment_pages, marker_as_first_page, exclude_marker_page,
    performance_mode, enable_multithread, enable_gpu, ...rules
  } = effectiveOptions.value;
  return JSON.stringify([pdfPath.value, referenceImage.value, rules]);
}
watch([reviewConfiguration, referenceImage], ([, reference], [, previousReference]) => {
  if (restoringWorkspace) return;
  tuneResult.value = null;
  completeTrial.value = null;
  if (!review.value) { error.value = ""; return; }
  if (reviewBusy.value) { reviewInvalidated.value = true; return; }
  if (reviewEdited.value && !exportSucceeded.value && review.value.pdfPath === pdfPath.value && (!previousReference || previousReference === reference)) {
    previousReview.value = { plan: review.value, reference: previousReference };
  }
  resultVisible.value = exportSucceeded.value = false;
  review.value = null;
  error.value = "输入或识别参数已变化，请重新扫描后复核。";
});
function syncPolicy(policy: MarkerPolicy) {
  Object.assign(opts.value, policy);
  if (review.value) Object.assign(review.value.options, policy);
}
watch(() => [opts.value.marker_as_first_page, opts.value.exclude_marker_page] as const, ([first, exclude], previous) => {
  if (restoringWorkspace || (previous && first === previous[0] && exclude === previous[1])) return;
  if (completeTrial.value) completeTrial.value = { ...completeTrial.value, options: { ...effectiveOptions.value } };
  if (review.value) Object.assign(review.value.options, { marker_as_first_page: first, exclude_marker_page: exclude });
  // Length warnings belong to the old partition, even though the hits are still correct.
  if (tuneResult.value?.markers) tuneResult.value = { ...tuneResult.value, lines: [] };
});
watch(() => [effectiveOptions.value.min_segment_pages, effectiveOptions.value.max_segment_pages], ([min, max], prev) => {
  if (restoringWorkspace || (prev && min === prev[0] && max === prev[1])) return;
  if (tuneResult.value?.markers) tuneResult.value = null;
  if (completeTrial.value) completeTrial.value = { ...completeTrial.value, options: { ...effectiveOptions.value } };
  if (!review.value) return;
  review.value.options.min_segment_pages = min;
  review.value.options.max_segment_pages = max;
});
watch(reviewBusy, busy => {
  if (!busy && reviewInvalidated.value) {
    review.value = null;
    reviewInvalidated.value = false;
    error.value = "输入或识别参数已变化，本次输出沿用原复核快照。再次输出前请重新扫描。";
  }
});

function canReplaceSource() {
  return panelActive.value && !disposed && !taskBusy.value && !roiDialogOpen.value
    && !dialogState.open && !document.querySelector?.("dialog[open]");
}
async function unchangedSources(plan: Review, reference: string) {
  const checked = await window.engine!.pdfSplit.validate(plan.pdfPath, true);
  if (!checked.valid || !checked.signature || checked.signature !== plan.signature || checked.page_count !== plan.total) {
    return "document";
  }
  // A region on the source PDF is covered by the document check above.
  if (reference && reference !== plan.pdfPath && plan.referenceSignature) {
    const verified = await window.engine!.scanSplit.previewReference(reference, {
      verifyOnly: true, referenceSignature: plan.referenceSignature,
    }).catch(() => null);
    if (!verified?.ok || verified.reference_signature !== plan.referenceSignature) return "reference";
  }
  return null;
}

function showChangedSource(source: "document" | "reference") {
  tuneResult.value = null;
  error.value = "";
  activityTab.value = source;
  if (source === "document") {
    pdfProblem.value = "源文件与原复核记录不符，请重新选择 PDF 后扫描。";
  } else {
    previewError.value = "参考文件已变化或无法读取，请重新选择参考文件后扫描。";
  }
}

async function openCompletedTrial() {
  const plan = completeTrial.value;
  if (!plan || !canRun.value || !window.engine?.pdfSplit?.validate) return;
  submitting.value = true;
  try {
    const changed = await unchangedSources(plan, referenceImage.value);
    if (disposed || completeTrial.value !== plan) return;
    if (changed) {
      completeTrial.value = null;
      showChangedSource(changed);
      return;
    }
    openReview(plan);
  } catch (cause) {
    error.value = formatEngineError(cause);
  } finally { submitting.value = false; }
}

async function restorePreviousReview() {
  const backup = previousReview.value;
  if (!backup || !canReplaceSource() || !window.engine?.pdfSplit?.validate) return;
  const { plan, reference } = backup;
  if (plan.pdfPath !== pdfPath.value || (reference && reference !== referenceImage.value) || sourceProblems.value.length) {
    previousReview.value = null;
    error.value = "来源已变化，请重新扫描。";
    return;
  }
  submitting.value = true;
  try {
    const changed = await unchangedSources(plan, reference);
    if (disposed || backup !== previousReview.value) return;
    if (changed) {
      previousReview.value = null;
      showChangedSource(changed);
      return;
    }
    if (!reference) referenceImage.value = "";
    opts.value = readScanForm(plan.options);
    useMaxSegment.value = Boolean(plan.options.max_segment_pages);
    await nextTick();
    if (disposed || backup !== previousReview.value) return;
    openReview(plan, true);
  } catch (cause) {
    error.value = formatEngineError(cause);
  } finally { submitting.value = false; }
}
function setScanInputs(pdf?: string, reference?: string) {
  if (!canReplaceSource() || (!pdf && reference === undefined)) return;
  // An area selected on the old source is not an external template.
  if (pdf && pdfPath.value && pdf !== pdfPath.value && reference === undefined && referenceImage.value === pdfPath.value) {
    reference = "";
    opts.value.qrcode_use_roi = false;
  }
  resultVisible.value = exportSucceeded.value = false;
  const changed = new Set([pdf, reference].filter((path): path is string => Boolean(path)));
  for (const path of changed) restoredSourceMetadata.delete(path);
  workspace.statuses.value = workspace.statuses.value.filter(item => {
    if (item.role === "document") return item.path !== pdf;
    if (item.role === "reference") return item.path !== reference;
    return !changed.has(item.path);
  });
  review.value = null;
  completeTrial.value = null;
  previousReview.value = null;
  reviewEdited.value = false;
  tuneResult.value = null;
  error.value = "";
  activityTab.value = reference && !pdf ? "reference" : "document";
  resetTask();
  if (pdf) {
    if (pdf === pdfPath.value) void updatePdfPageCount();
    else {
      probePageIndex.value = 1;
      quickScanPageLimit.value = QUICK_SCAN_LIMIT;
      pdfPath.value = pdf;
    }
  }
  if (reference !== undefined) {
    if (reference === referenceImage.value && opts.value.reference_page_index !== 0) {
      opts.value.reference_roi = null;
      opts.value.qrcode_use_roi = false;
    }
    opts.value.reference_page_index = 0;
    if (reference === referenceImage.value) loadReferencePreview();
    else referenceImage.value = reference;
  }
  workspace.markDirty();
}

async function allowReplacement() {
  if (exportSucceeded.value || (!previousReview.value && (!review.value || !reviewEdited.value)) || documentUnavailable.value) return true;
  const approved = await dialog.confirm({
    title: "更换扫描来源", message: "更换文件会清除当前人工复核的标记和合并结果。是否继续？",
    confirmText: "更换文件", kind: "warning",
  });
  return approved && canReplaceSource();
}
async function pickPdf() {
  if (!canReplaceSource()) return;
  try {
    const paths = await window.desktopAPI?.openFileDialog({
      multi: false, filters: [{ name: "PDF 文件", extensions: ["pdf"] }],
    });
    if (paths?.[0] && await allowReplacement()) setScanInputs(paths[0]);
  } catch (cause) { error.value = formatEngineError(cause); }
}
async function pickReference(useDocument = false) {
  if (!canReplaceSource()) return;
  try {
    const paths = useDocument ? [pdfPath.value] : await window.desktopAPI?.openFileDialog({
      multi: false, filters: [{ name: "图像 / PDF", extensions: ["png", "jpg", "jpeg", "bmp", "tif", "tiff", "webp", "gif", "pdf"] }],
    });
    if (paths?.[0] && await allowReplacement()) setScanInputs(undefined, paths[0]);
  } catch (cause) { error.value = formatEngineError(cause); }
}
async function clearReference() {
  const previous = referenceImage.value;
  if (!previous || !canReplaceSource()) return;
  if ((review.value || previousReview.value) && !await dialog.confirm({
    title: "移除参考文件", message: "移除后会清除当前选区和复核标记，原始文件会保留。是否继续？",
    confirmText: "移除参考", kind: "warning",
  })) return;
  if (!canReplaceSource() || previous !== referenceImage.value) return;
  if (pdfPath.value !== previous) restoredSourceMetadata.delete(previous);
  workspace.statuses.value = workspace.statuses.value.filter(item => item.path !== previous || item.role === "document");
  opts.value.qrcode_use_roi = false;
  setScanInputs(undefined, "");
}
watch(referenceImage, (_, previous) => {
  if (restoringWorkspace) return;
  // Applying a saved preset before picking its first reference must keep its
  // ROI. A replacement reference cannot safely inherit the previous box.
  if (previous) opts.value.reference_roi = null;
  selectionDraft.value = null;
  roiDrawMode.value = opts.value.qrcode_use_roi && !opts.value.reference_roi;
  loadReferencePreview();
});
watch(() => [detection.value.feature, opts.value.nfeatures, opts.value.qrcode_use_roi, opts.value.reference_roi, opts.value.reference_page_index], () => {
  if (!restoringWorkspace && referenceImage.value && !referenceUnavailable.value) loadReferencePreview();
});
watch(pdfPath, () => { if (!restoringWorkspace) void updatePdfPageCount(); });
async function updatePdfPageCount() {
  const token = ++pdfPageCountToken;
  const path = pdfPath.value;
  const initialLimit = quickScanPageLimit.value;
  pdfPageCount.value = null;
  pdfSignature.value = "";
  pdfProblem.value = "";
  checkingPdf.value = Boolean(path && window.engine?.pdfSplit?.validate);
  if (!path || !window.engine?.pdfSplit?.validate) return;
  try {
    const result = await window.engine.pdfSplit.validate(path, true);
    if (token !== pdfPageCountToken || path !== pdfPath.value) return;
    if (!result.valid || !result.page_count) {
      pdfProblem.value = result.message || "无法读取此 PDF，请重新选择文件。";
      return;
    }
    pdfPageCount.value = result.page_count;
    pdfSignature.value = result.signature || "";
    probePageIndex.value = Math.min(positiveInt(probePageIndex.value), result.page_count);
    if (quickScanPageLimit.value === initialLimit) {
      quickScanPageLimit.value = initialLimit === QUICK_SCAN_LIMIT
        ? defaultQuickScanLimit(result.page_count)
        : Math.min(result.page_count, positiveInt(initialLimit, QUICK_SCAN_LIMIT));
    }
  } catch (cause) {
    if (token === pdfPageCountToken) pdfProblem.value = formatEngineError(cause);
  } finally {
    if (token === pdfPageCountToken) checkingPdf.value = false;
  }
}

const selectablePage = computed(() => pdfPageCount.value && !documentUnavailable.value && !checkingPdf.value && !pdfProblem.value
  ? probePageIndex.value : 0);
const referenceLabel = computed(() => {
  if (!referenceImage.value) return "";
  const name = fileBasename(referenceImage.value);
  return /\.pdf$/i.test(name) ? `${name} · 第 ${(opts.value.reference_page_index || 0) + 1} 页` : name;
});
function showReference(draw = false) {
  if (draw && !referenceImage.value && selectablePage.value) {
    void openDocumentRoi(pdfPath.value, selectablePage.value - 1);
    return;
  }
  activityTab.value = "reference";
  if (draw) openRoiDialog();
  else if (opts.value.qrcode_use_roi && !opts.value.reference_roi) roiDrawMode.value = true;
}
function showPage(page: number) {
  probePageIndex.value = Math.min(positiveInt(page), pdfPageCount.value || 1);
  activityTab.value = "document";
}

async function submit(kind: ScanAction) {
  if (!canRun.value || (kind === "scan_only" && quickScanPageLimitExceeded.value)) return;
  if (!window.engine?.scanSplit) { error.value = "扫描引擎未就绪，请稍后重试。"; return; }
  if (kind === "scan_review" && review.value && reviewEdited.value && !exportSucceeded.value) {
    const approved = await dialog.confirm({
      title: "重新扫描", message: "本次扫描成功后，会替换已经人工复核的标记和分段。是否继续？",
      confirmText: "重新扫描", kind: "warning",
    });
    if (!approved || !canRun.value) return;
  }
  submitting.value = true;
  error.value = "";
  tuneResult.value = null;
  activityTab.value = "document";
  const taskId = generateTaskId(kind);
  const options = { ...effectiveOptions.value };
  const referenceSignature = referenceImage.value && (options.use_roi || detection.value.feature)
    ? previewSignature.value || undefined : undefined;
  const request = {
    pdfPath: pdfPath.value, fileSignature: pdfSignature.value || undefined,
    referenceImagePath: referenceImage.value, referenceSignature, options, taskId,
  };
  const pageLimit = kind === "scan_only" ? quickScanPageLimit.value : 0;
  if (kind === "scan_only") completeTrial.value = null;
  submission.value = { kind, pdfPath: pdfPath.value, referenceSignature, options, configuration: reviewConfiguration(), pageLimit };
  try {
    startTask(taskId);
    const response = kind === "probe"
      ? await window.engine.scanSplit.probePage({ ...request, pageIndex: probePageIndex.value - 1 })
      : await window.engine.scanSplit.scanOnly({ ...request, pageLimit });
    markSubmitted(taskId);
    if (response?.queued) markQueued(response.position || 1, taskId);
  } catch (cause) {
    if (taskState.value.taskId !== taskId) return;
    submission.value = null;
    error.value = formatEngineError(cause);
    submitting.value = false;
    resetTask();
  }
}

function snapshotScanWorkspace(): WorkspaceState {
  const sources: WorkspaceSource[] = [];
  if (pdfPath.value) {
    const known = restoredSourceMetadata.get(pdfPath.value);
    const current = review.value?.pdfPath === pdfPath.value ? review.value : null;
    sources.push({
      path: pdfPath.value, name: fileBasename(pdfPath.value), kind: "pdf", role: "document",
      size: known?.size || 0, signature: current?.signature || known?.signature || pdfSignature.value,
      page_count: current?.total || pdfPageCount.value || known?.page_count || 0,
    });
  }
  if (referenceImage.value) {
    const known = restoredSourceMetadata.get(referenceImage.value);
    sources.push({
      path: referenceImage.value, name: fileBasename(referenceImage.value),
      kind: /\.pdf$/i.test(referenceImage.value) ? "pdf" : "image", role: "reference",
      size: known?.size || 0, signature: review.value?.referenceSignature || previewSignature.value || known?.signature || "", page_count: 0,
    });
  }
  const state: WorkspaceState = {
    version: 1, sources, pages: [],
    settings: {
      ...savedScanSettings.value, options: { ...opts.value }, outputDir: outputDir.value,
      probePageIndex: probePageIndex.value, quickScanPageLimit: quickScanPageLimit.value,
    },
  };
  const r = review.value;
  if (r && r.pdfPath === pdfPath.value) {
    state.review = {
      source: 0, total: r.total, markers: [...r.markers],
      segments: r.segments?.map(group => [...group]) || reviewSegments(r.total, r.markers, r.options.marker_as_first_page !== false, !!r.options.exclude_marker_page),
      options: { ...r.options }, expanded: reviewExpanded.value, markerEvidence: r.markerEvidence, suspectPages: r.suspectPages,
    };
  }
  return state;
}
const workspace = useWorkspacePersistence("scan", snapshotScanWorkspace, async saved => {
  restoringWorkspace = true;
  completeTrial.value = null;
  pdfPageCountToken++;
  try {
    restoredSourceMetadata.clear();
    saved.sources.forEach(source => restoredSourceMetadata.set(source.path, source));
    const source = saved.sources.find(s => s.role !== "reference");
    const reference = saved.sources.find(s => s.role === "reference");
    pdfPath.value = source?.path || "";
    referenceImage.value = reference?.path || "";
    pdfPageCount.value = source?.page_count || null;
    pdfSignature.value = source?.signature || "";
    checkingPdf.value = false;
    pdfProblem.value = "";
    applySavedScan(saved.settings);
    outputDir.value = String(saved.settings.outputDir || "");
    outputNeedsSelection.value = Boolean(outputDir.value);
    probePageIndex.value = Math.min(positiveInt(Number(saved.settings.probePageIndex)), pdfPageCount.value || 1);
    quickScanPageLimit.value = positiveInt(Number(saved.settings.quickScanPageLimit), QUICK_SCAN_LIMIT);
    const r = saved.review;
    const reviewedSource = r ? saved.sources[r.source] : null;
    review.value = r && reviewedSource ? {
      pdfPath: reviewedSource.path, signature: reviewedSource.signature, total: r.total,
      referenceSignature: reference?.signature || undefined,
      markers: [...r.markers], segments: r.segments.map(group => [...group]),
      options: r.options as ScanSplitOptions, markerEvidence: r.markerEvidence, suspectPages: r.suspectPages,
    } : null;
    reviewExpanded.value = r?.expanded !== false;
    previousReview.value = null;
    reviewEdited.value = review.value ? hasManualEdits(review.value) : false;
    reviewVersion.value++;
    tuneResult.value = null;
    error.value = "";
    activityTab.value = "document";
    if (review.value) void refreshOcrStatus(reviewVersion.value);
    await nextTick();
  } finally { restoringWorkspace = false; }
});
const sourceProblems = computed(() => {
  const current = [
    ...(pdfPath.value ? [{ path: pdfPath.value, role: "document" }] : []),
    ...(referenceImage.value ? [{ path: referenceImage.value, role: "reference" }] : []),
  ];
  return workspace.statuses.value.filter(item => item.status !== "ready")
    .map(item => ({ ...item, index: current.findIndex(source => source.path === item.path && (!item.role || item.role === source.role)) }))
    .filter(item => item.index >= 0);
});
const documentUnavailable = computed(() => sourceProblems.value.some(item => item.path === pdfPath.value && item.role !== "reference"));
const referenceUnavailable = computed(() => sourceProblems.value.some(item => item.path === referenceImage.value && item.role !== "document"));
watch(workspace.restoring, restoring => {
  if (restoring) return;
  if (!documentUnavailable.value && pdfPath.value && window.engine?.pdfSplit?.validate) void updatePdfPageCount();
  if (!referenceUnavailable.value) loadReferencePreview();
});
async function refreshOcrStatus(version: number) {
  const check = window.engine?.pdfTools?.ocrStatus;
  if (!check) return;
  let support: OcrStatus;
  try {
    support = await check();
  } catch (cause) {
    support = { available: false, languages: [], message: formatEngineError(cause) };
  }
  if (review.value && reviewVersion.value === version && !disposed) review.value.ocrSupport = support;
}
function hasManualEdits(plan: Review) {
  if (plan.markerEvidence) {
    const detected = new Set(plan.markerEvidence.map(item => item.page_index));
    if (plan.markers.length !== detected.size || plan.markers.some(page => !detected.has(page))) return true;
  }
  if (!plan.segments) return false;
  const original = reviewSegments(plan.total, plan.markers, plan.options.marker_as_first_page !== false, !!plan.options.exclude_marker_page);
  return original.length !== plan.segments.length || plan.segments.some((group, i) =>
    group.length !== original[i].length || group.some((page, j) => original[i][j] !== page)
  );
}
function onReviewFinished(result: PdfToolResult) {
  exportSucceeded.value = Boolean(result.output_files?.length) && !result.cancelled && !result.errors?.length;
}
function saveReviewEdits(value: { markers: number[]; segments: number[][] }) {
  if (!review.value) return;
  exportSucceeded.value = false;
  review.value = { ...review.value, markers: value.markers, segments: value.segments };
  // Older snapshots have no detection evidence to compare manually edited markers with.
  reviewEdited.value = !review.value.markerEvidence || hasManualEdits(review.value);
}
function reviewOutputSelected(path: string) { outputDir.value = path; outputNeedsSelection.value = false; }

onActivated(() => {
  panelActive.value = true;
  nextTick(() => { if (previewDataUrl.value && activityTab.value === "reference") fitPreviewToStage(true); });
});
onDeactivated(() => { panelActive.value = false; });
onMounted(() => {
  unsubscribeNativeDrop = window.desktopAPI?.onFileDrop?.(paths => {
    if (!canReplaceSource() || showingReview.value) return;
    const pdf = paths.find(path => /\.pdf$/i.test(path));
    const image = paths.find(path => /\.(png|jpe?g|bmp|tiff?|webp|gif)$/i.test(path));
    const usePdfAsReference = activityTab.value === "reference" && Boolean(pdf) && !image && Boolean(pdfPath.value);
    const nextPdf = usePdfAsReference ? undefined : pdf;
    const nextRef = usePdfAsReference ? pdf : image;
    if (nextPdf || nextRef) {
      if (previousReview.value || (review.value && reviewEdited.value)) void allowReplacement().then(ok => { if (ok) setScanInputs(nextPdf, nextRef); });
      else setScanInputs(nextPdf, nextRef);
    }
    if (paths.length > Number(!!nextPdf) + Number(!!nextRef)) {
      toast.info("每次可拖入一份 PDF 和一张参考图，其他文件已跳过。");
    }
  }) ?? null;
  unsubscribeEngineStatus = window.engine?.onNotification?.(({ method, params }) => {
    if (disposed || method !== "engine.status" || params?.status !== "ready" || workspace.restoring.value) return;
    if (pdfPath.value && !documentUnavailable.value && (pdfProblem.value || !pdfPageCount.value) && !checkingPdf.value) {
      void updatePdfPageCount();
    }
    if (referenceImage.value && !referenceUnavailable.value && (previewError.value || !previewDataUrl.value) && !previewLoading.value) {
      loadReferencePreview();
    }
    if (review.value && !review.value.ocrSupport) {
      void refreshOcrStatus(reviewVersion.value);
    }
  }) ?? null;
});
onBeforeUnmount(() => {
  disposed = true;
  pdfPageCountToken++;
  unsubscribeNativeDrop?.();
  unsubscribeEngineStatus?.();
  if (taskCancellable.value) void cancelTask();
});
</script>


<template>
  <div class="scan-shell panel-shell panel-shell-responsive">
    <PanelBanner :kind="scanBannerKind" :icon="scanBannerKind === 'warning' ? 'alert' : scanBannerKind === 'success' ? 'check' : 'scan'"
      title="扫描拆分" :message="scanBannerMessage" :hint="workspace.label.value" />
    <div v-if="workspace.error.value || workspace.restoring.value || sourceProblems.length" class="restore-status" role="status">
      <span v-if="workspace.restoring.value">{{ workspace.label.value }}</span>
      <span v-if="workspace.error.value">{{ workspace.error.value }}
        <button class="btn btn-sm" :disabled="workspace.restoring.value" @click="workspace.retry">{{ workspace.ready.value ? '重试保存' : '重试恢复' }}</button>
      </span>
      <div v-for="item in sourceProblems" :key="item.index">
        {{ fileBasename(item.path) }} {{ item.status === 'missing' ? '来源缺失' : '来源已变化' }}，复核标记已保留。
        <button class="btn btn-sm" :disabled="taskBusy" @click="workspace.relocate(item.index)">重新定位相同内容</button>
      </div>
    </div>

    <div v-show="showingReview" class="scan-review-page glass-card">
      <ScanReview v-if="review" :key="reviewVersion" :active="reviewExpanded && panelActive"
        :pdf-path="review.pdfPath" :signature="review.signature" :total="review.total"
        :initial-markers="review.markers" :initial-segments="review.segments" :options="review.options"
        :marker-evidence="review.markerEvidence" :suspect-pages="review.suspectPages" :ocr-support="review.ocrSupport"
        :output-dir="outputDir" v-model:prefix="prefix" :unavailable="documentUnavailable"
        :output-needs-selection="outputNeedsSelection"
        v-model:compression="scanOutputCompression" v-model:ocr="scanOutputOcr"
        @change="saveReviewEdits" @output-selected="reviewOutputSelected" @busy="reviewBusy = $event"
        @back="reviewExpanded = false" @policy="syncPolicy" @complete="onReviewFinished"
        @next="pickPdf" @result-visible="resultVisible = $event" />
    </div>
    <div v-show="!showingReview" class="scan-grid panel-grid">
      <section class="left-col">
        <section class="scan-workspace glass-card section-card">
          <div class="source-row">
            <span class="file-icon"><AppIcon name="pdf" :size="19" /></span>
            <div class="source-label">
              <strong class="truncate" :title="pdfPath">{{ pdfPath ? fileBasename(pdfPath) : "待拆分的 PDF" }}</strong>
              <input id="scan-pdf" aria-label="源文件路径" :value="pdfPath" :title="pdfPath" readonly placeholder="可同时拖入一张参考图" />
            </div>
            <span v-if="pdfPageCount" class="page-count">共 {{ pdfPageCount }} 页</span>
            <button class="btn" :class="pdfPath ? 'btn-outline' : 'btn-primary'" :disabled="taskBusy" @click="pickPdf">选择 PDF</button>
          </div>
          <AppTabs id="scan-activity" v-model="activityTab" label="扫描预览与日志" :options="[
            { value: 'document', label: '原件预览' },
            { value: 'reference', label: '参考与选区' },
            { value: 'logs', label: logs.length ? '运行日志 · ' + logs.length : '运行日志' }
          ]" />

          <section v-show="activityTab === 'document'" id="scan-activity-document-panel" class="workspace-view"
            role="tabpanel" aria-labelledby="scan-activity-document-tab">
            <button v-if="!pdfPath" type="button" class="drop-area" :disabled="taskBusy" @click="pickPdf">
              <svg width="118" height="88" viewBox="0 0 118 88" fill="none" aria-hidden="true">
                <g stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">
                  <g transform="rotate(-10 40 45)" opacity=".38"><rect x="14" y="15" width="46" height="59" rx="5" fill="var(--color-surface)" /></g>
                  <g transform="rotate(9 82 44)" opacity=".5"><rect x="59" y="13" width="44" height="59" rx="5" fill="var(--color-surface)" /></g>
                  <rect x="31" y="5" width="54" height="70" rx="6" fill="var(--color-surface)" />
                  <path d="M43 21h18m-18 9h29M43 37h24m-24 7h17M43 60h11" opacity=".55" />
                  <circle cx="71" cy="56" r="8" stroke="var(--color-danger)" /><circle cx="71" cy="56" r="5.5" stroke="var(--color-danger)" opacity=".75" />
                  <path d="M58 50v-6h6m14 0h6v6m0 12v6h-6m-14 0h-6v-6" stroke-width="2" />
                </g>
              </svg>
              <strong>拖入一份 PDF，或点击选择</strong>
              <span>先定位分隔标记，再按页复核</span>
            </button>
            <div v-else-if="documentUnavailable || pdfProblem || checkingPdf || !pdfPageCount" class="empty-preview" role="status">
              <AppIcon :name="pdfProblem || documentUnavailable ? 'alert' : 'pdf'" :size="25" />
              <strong>{{ documentUnavailable ? '请重新定位源文件' : pdfProblem || '正在读取源文件…' }}</strong>
              <button v-if="pdfProblem" class="btn btn-sm" @click="updatePdfPageCount">重新读取</button>
            </div>
            <ScanDocumentPreview v-else :path="pdfPath" :signature="pdfSignature" :page="probePageIndex"
              :active="activePreview" :hits="previewHits" :partial="tuneResult?.matched === false && tuneResult?.page === probePageIndex" />
          </section>

          <section v-show="activityTab === 'reference'" id="scan-activity-reference-panel" class="workspace-view reference-view"
            role="tabpanel" aria-labelledby="scan-activity-reference-tab">
            <div v-if="!referenceImage" class="empty-preview">
              <AppIcon name="scan" :size="30" />
              <strong>{{ detection.needsReference ? "添加参考页，匹配固定版式" : "按需限定识别区域" }}</strong>
              <p>参考图用于定位固定页眉、印章或二维码。选择 PDF 时使用第一页。</p>
              <div class="row">
                <button v-if="pdfPageCount" class="btn btn-outline" :disabled="taskBusy || documentUnavailable" @click="pickReference(true)">使用源文件首页</button>
                <button class="btn btn-primary" :disabled="taskBusy" @click="pickReference()">选择参考</button>
              </div>
            </div>
            <template v-else>
              <div class="row reference-heading">
                <strong class="truncate" :title="referenceImage">{{ referenceLabel }}</strong>
                <button class="btn btn-outline btn-sm" :disabled="taskBusy" @click="pickReference()">更换参考</button>
                <button class="btn btn-sm" :disabled="taskBusy" @click="clearReference">移除参考</button>
              </div>
              <div v-if="referenceUnavailable || previewError || !previewDataUrl" class="empty-preview" role="status">
                <span>{{ referenceUnavailable ? "请重新定位参考文件。" : previewError || "正在生成参考预览…" }}</span>
                <div class="row">
                  <button v-if="previewError && !referenceUnavailable" :disabled="taskBusy" class="btn btn-sm" @click="loadReferencePreview">重试预览</button>
                  <button v-if="previewError && opts.reference_roi" :disabled="taskBusy" class="btn btn-sm btn-outline" @click="clearRoi">清除选区</button>
                </div>
              </div>
              <template v-else>
                <div class="row region-tools" role="group" aria-label="参考预览操作">
                  <button class="btn btn-sm" :aria-pressed="!roiDrawMode" :disabled="taskBusy" @click="roiDrawMode = false">拖动预览</button>
                  <button class="btn btn-sm" :aria-pressed="roiDrawMode" :disabled="taskBusy" @click="roiDrawMode = true">框选区域</button>
                  <span class="spacer" />
                  <button class="btn btn-outline btn-sm" :disabled="taskBusy" @click="openRoiDialog">展开预览</button>
                </div>
                <div class="preview-wrap">
                  <div ref="previewStageRef" class="preview-stage" :class="{ drawing: roiDrawMode }" @dblclick="openRoiDialog"
                    @wheel="onPreviewWheel" @pointerdown="onStagePointerDown" @pointermove="onStagePointerMove"
                    @pointerup="onStagePointerUp" @pointercancel="onRoiPointerCancel">
                    <div class="preview-canvas" :style="previewCanvasStyle">
                      <img ref="previewImgRef" class="preview-img" alt="识别区域参考页" :src="previewDataUrl"
                        @load="onPreviewLoaded" @error="onPreviewLoadError" draggable="false" />
                      <div v-if="paddedRoi" class="roi-padding" :style="outline(paddedRoi)" />
                      <div v-if="pendingRoi" class="roi-box" :class="{ inactive: !opts.qrcode_use_roi && !selectionDraft }" :style="outline(pendingRoi)" />
                    </div>
                  </div>
                  <div class="row zoom-control">
                    <button class="btn btn-ghost btn-sm" aria-label="缩小参考" @click="zoomPreview(-0.1)">−</button>
                    <span>{{ Math.round(previewZoom * 100) }}%</span>
                    <button class="btn btn-ghost btn-sm" aria-label="放大参考" @click="zoomPreview(0.1)">＋</button>
                    <button class="btn btn-ghost btn-sm" @click="fitPreviewToStage()">适应窗口</button>
                  </div>
                </div>
                <div class="row region-summary">
                  <div>
                    <span v-if="interactionHint || previewLoading">{{ interactionHint || "正在更新预览…" }}</span>
                    <span v-else-if="pendingRoi">{{ opts.qrcode_use_roi || selectionDraft ? "已选" : "未启用" }} {{ pendingRoi[2] }} × {{ pendingRoi[3] }} px</span>
                    <span v-else>{{ roiDrawMode ? "拖动鼠标框选后自动启用局部识别" : "可框选标记出现的位置" }}</span>
                    <span v-if="keypointInfo && detection.feature"> · {{ keypointInfo }}</span>
                  </div>
                  <button :disabled="taskBusy || !opts.reference_roi" class="btn btn-sm btn-ghost" @click="clearRoi">清除选区</button>
                </div>
              </template>
            </template>
          </section>
          <section v-show="activityTab === 'logs'" id="scan-activity-logs-panel" class="workspace-view"
            role="tabpanel" aria-labelledby="scan-activity-logs-tab">
            <div v-if="!logs.length" class="empty-preview">
              <AppIcon name="info" :size="23" />
              <span>{{ scanTaskBusy ? progressText : "开始扫描后，识别记录会显示在这里。" }}</span>
            </div>
            <div v-else class="log-list selectable">
              <div v-for="(line,index) in logs.slice().reverse()" :key="logs.length - index"
                :class="{ warning: /未命中|漏检|回退|失败|错误|不可用/.test(line) }">{{ line }}</div>
            </div>
          </section>
          <ScanFeedback v-if="tuneResult" :result="tuneResult" :page="probePageIndex"
            @jump="showPage" @close="tuneResult = null" />
        </section>
        <fieldset class="trial-bar glass-card section-card" :disabled="taskBusy || !pdfPageCount">
          <div class="row trial-actions">
            <div class="row">
              <button class="btn btn-sm" aria-label="上一页" :disabled="probePageIndex <= 1" @click="showPage(probePageIndex - 1)"><AppIcon name="chevron-left" :size="14" /></button>
              <ScanNumber id="scan-probe-page" v-model="probePageIndex" :min="1" :max="pdfPageCount || 10000" aria-label="单页测试页码" @focus="activityTab = 'document'" />
              <button class="btn btn-sm" aria-label="下一页" :disabled="probePageIndex >= (pdfPageCount || 1)" @click="showPage(probePageIndex + 1)"><AppIcon name="chevron-right" :size="14" /></button>
              <button class="btn btn-outline" :disabled="!canRun" @click="submit('probe')">测试单页</button>
            </div>
            <div v-if="offerQuickScan" class="row">
              <label for="scan-quick-pages">前</label>
              <ScanNumber id="scan-quick-pages" v-model="quickScanPageLimit" :min="1" :max="10000"
                aria-label="快速扫描页数" :aria-invalid="quickScanPageLimitExceeded" />页
              <button class="btn btn-outline" :disabled="!canRun || quickScanPageLimitExceeded" @click="submit('scan_only')">快速扫描</button>
            </div>
          </div>
          <p v-if="offerQuickScan && quickScanPageLimitExceeded" class="warning">{{ quickScanPageLimitHint }}</p>
        </fieldset>
      </section>

      <section class="right-col">
        <section class="settings-scroll glass-card section-card">
          <ScanRules v-model="opts" v-model:use-maximum="useMaxSegment" :disabled="taskBusy"
            :has-reference="!!referenceImage" :reference-active="activityTab === 'reference'" :reference-name="referenceLabel" :document-page="selectablePage"
            :preview-ready="!!previewDataUrl && !previewLoading && !previewError && !referenceUnavailable"
            @reference="showReference()" @draw="showReference(true)" />
          <ProcessingPresets scope="scan" :settings="savedScanSettings" :disabled="taskBusy" @apply="applySavedScan" />
        </section>
        <div v-if="scanTaskBusy" class="status" role="status">
          {{ progressText }}
          <div v-if="progressDetail" class="progress-detail">{{ progressDetail }}</div>
          <div class="progress" :class="{ indeterminate: !taskState.total }">
            <div class="progress-bar" :style="{ width: taskState.total ? taskState.current / taskState.total * 100 + '%' : undefined }" />
          </div>
        </div>
        <div v-else-if="actionIssue" class="status warning row" role="status">
          <span class="spacer">{{ actionIssue }}</span>
          <button v-if="issueTab === 'document'" class="btn btn-sm" @click="activityTab = 'document'">查看原件</button>
        </div>
        <div v-else-if="previousReview" class="status row" role="status">
          <span class="spacer">上次手工复核已暂存，全量扫描成功后替换。</span>
          <button class="btn btn-sm" :disabled="taskBusy" @click="restorePreviousReview">恢复原设置和复核</button>
        </div>
        <div class="row scan-actions">
          <template v-if="(review || completeTrial) && !scanTaskBusy">
            <button class="btn btn-lg btn-outline" :disabled="!canRun" @click="submit('scan_review')">重新扫描</button>
            <button v-if="completeTrial" class="btn btn-lg btn-primary" :disabled="!canRun" @click="openCompletedTrial">直接复核</button>
            <button v-else class="btn btn-lg btn-primary" :disabled="taskBusy" @click="reviewExpanded = true">进入复核工作区</button>
          </template>
          <template v-else>
            <button class="btn btn-primary btn-lg" :disabled="!canRun" :aria-busy="scanTaskBusy" @click="submit('scan_review')">
              <AppIcon name="scan" :size="17" />
              {{ scanTaskBusy ? (taskState.queued ? "排队中…" : "识别中…") : "全量扫描并复核" }}
            </button>
            <button v-if="scanTaskBusy" class="btn btn-secondary btn-lg" :disabled="!taskCancellable" @click="cancelTask">停止</button>
          </template>
        </div>
      </section>
    </div>

    <Transition name="overlay-fade">
      <div v-if="roiDialogOpen" ref="roiDialogRef" class="modal-backdrop" role="dialog"
        aria-modal="true" aria-labelledby="roi-dialog-title" @click.self="closeRoiDialog" tabindex="-1">
        <div class="roi-dialog modal-panel modal-panel-lg glass-card">
          <div class="modal-header">
            <h3 id="roi-dialog-title">{{ dialogPageIndex !== null ? `框选第 ${dialogPageIndex + 1} 页` : "框选识别范围" }}</h3>
            <span>确认后自动启用局部识别</span>
          </div>
          <div class="row region-tools">
            <button class="btn btn-sm" :aria-pressed="!roiDrawMode" @click="roiDrawMode = false">拖动预览</button>
            <button class="btn btn-sm" :aria-pressed="roiDrawMode" @click="roiDrawMode = true">框选区域</button>
            <span class="spacer" />
            <button class="btn btn-ghost btn-sm" aria-label="缩小选区预览" @click="zoomPreview(-0.1)">−</button>
            <span>{{ Math.round(previewZoom * 100) }}%</span>
            <button class="btn btn-ghost btn-sm" aria-label="放大选区预览" @click="zoomPreview(0.1)">＋</button>
            <button class="btn btn-ghost btn-sm" @click="fitRoiDialogToStage">适应窗口</button>
          </div>
          <div ref="roiStageRef" class="preview-stage" :class="{ drawing: roiDrawMode }" @wheel="onPreviewWheel"
            @pointerdown="onStagePointerDown" @pointermove="onStagePointerMove"
            @pointerup="onStagePointerUp" @pointercancel="onRoiPointerCancel">
            <div class="preview-canvas" :style="previewCanvasStyle">
              <img v-if="previewDataUrl" ref="roiImgRef" class="preview-img" :src="previewDataUrl" alt="参考页大图" @load="fitRoiDialogToStage" draggable="false" />
              <div v-if="paddedRoi" class="roi-padding" :style="outline(paddedRoi)" />
              <div v-if="pendingRoi" class="roi-box" :style="outline(pendingRoi)" />
            </div>
          </div>
          <div class="modal-footer">
            <button class="btn btn-secondary" :disabled="!pendingRoi" @click="clearRoi">清除选区</button>
            <span class="spacer" role="status">
              {{ interactionHint || (pendingRoi ? `${pendingRoi[2]} × ${pendingRoi[3]} px` : referenceImage && opts.reference_roi ? "确认后改为全页识别" : "请拖动鼠标框选区域") }}
            </span>
            <button class="btn btn-outline" @click="closeRoiDialog">取消</button>
            <button ref="roiConfirmBtnRef" class="btn btn-primary" :disabled="!!selectionDraft || !previewDataUrl" @click="confirmRoiDialog">确定</button>
          </div>
        </div>
      </div>
    </Transition>
  </div>
</template>

<style scoped>
.restore-status, .status {
  flex-shrink: 0;
  padding: 8px 12px;
  font-size: var(--font-sm);
  border-radius: var(--radius);
  overflow-wrap: anywhere;
  max-height: 86px;
  overflow: auto;
}
.restore-status, .status.warning {
  color: var(--color-warning-text);
  background: var(--color-warning-surface);
  border: 1px solid var(--color-warning-border);
}
.restore-status .btn { margin-left: 8px; }
.scan-review-page { flex: 1; min-height: 0; padding: 14px 18px; overflow: hidden; }
.scan-grid { --panel-grid-columns: minmax(436px, 1.08fr) minmax(418px, .92fr); }
.left-col, .right-col { display: flex; flex-direction: column; gap: var(--space-2_5); min-height: 0; }
.left-col { container-type: inline-size; }
.scan-workspace, .settings-scroll { flex: 1 1 0; padding: 14px; }
.scan-workspace { display: grid; grid-template-rows: auto auto minmax(0, 1fr) auto; gap: 10px; }
.scan-workspace:not(:has(.trial)) { grid-template-rows: auto auto minmax(0, 1fr); }
.source-row, .row { display: flex; align-items: center; gap: 8px; min-width: 0; }
.source-row { gap: 10px; }
.source-label, .spacer { flex: 1; min-width: 0; }
.source-label { display: grid; gap: 2px; font-size: var(--font-md); }
.source-label input {
  min-width: 0;
  border: 0;
  padding: 0;
  color: var(--color-text-secondary);
  background: transparent;
  text-overflow: ellipsis;
  font-size: var(--font-sm);
}
.source-label input::placeholder { color: var(--color-text-secondary); }
.file-icon {
  display: grid;
  place-items: center;
  height: 34px;
  width: 34px;
  border-radius: var(--radius);
  background: var(--color-primary-bg);
  color: var(--color-primary);
}
.page-count, .region-summary, .trial-bar, .output-settings, .zoom-control {
  font-size: var(--font-sm);
  color: var(--color-text-secondary);
}
.workspace-view { display: flex; min-width: 0; min-height: 0; flex-direction: column; overflow: hidden; }
.drop-area, .empty-preview {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-height: 0;
  gap: 9px;
  align-items: center;
  justify-content: center;
  padding: 16px;
  text-align: center;
  font-size: var(--font-sm);
  line-height: 1.55;
  color: var(--color-text-secondary);
  overflow: auto;
  border-radius: var(--radius);
  background: var(--color-surface-subtle);
}
.drop-area { border: 1px dashed var(--color-border-strong); transition: background var(--transition), border-color var(--transition); }
.drop-area:hover:not(:disabled) { background: var(--color-primary-bg); border-color: var(--color-primary); }
.drop-area svg, .empty-preview svg { color: var(--color-primary); }
.drop-area strong, .empty-preview strong {
  font-size: var(--font-base);
  color: var(--color-text-primary);
  font-weight: 600;
  max-width: 100%;
  overflow-wrap: anywhere;
}
.empty-preview p { margin: 0 0 4px; max-width: 300px; }
.reference-view { gap: 9px; }
.reference-heading strong { margin-right: auto; font-size: var(--font-md); }
.region-summary { justify-content: space-between; }
.region-tools button[aria-pressed=true] { background: var(--color-primary-bg); color: var(--color-primary-dark); border-color: var(--color-primary-light); }
.preview-wrap { position: relative; display: flex; flex: 1; min-height: 0; }
.preview-stage {
  display: flex;
  flex: 1;
  min-width: 0;
  min-height: 0;
  overflow: auto;
  background: var(--color-media-well);
  touch-action: none;
  overscroll-behavior: contain;
  cursor: grab;
  border-radius: var(--radius);
}
.preview-stage.drawing { cursor: crosshair; }
.preview-canvas { position: relative; margin: auto; flex: none; box-shadow: var(--shadow-sm); overflow: hidden; }
.preview-img { display: block; width: 100%; height: 100%; pointer-events: none; user-select: none; }
.roi-box, .roi-padding { position: absolute; pointer-events: none; }
.roi-box {
  border: 2px solid var(--color-primary);
  background: color-mix(in srgb, var(--color-primary) 14%, transparent);
  box-shadow: 0 0 0 10000px rgb(15 23 42 / 9%);
}
.roi-box.inactive { border-style: dashed; border-color: var(--color-gray-400); background: transparent; box-shadow: none; }
.roi-padding { border: 2px dashed var(--color-warning); background: color-mix(in srgb, var(--color-warning) 10%, transparent); }
.zoom-control {
  position: absolute;
  right: 9px;
  bottom: 9px;
  padding: 3px;
  gap: 4px;
  background: var(--glass-float-bg);
  backdrop-filter: blur(10px);
  border: 1px solid var(--glass-float-border);
  border-radius: var(--radius);
}
.roi-dialog { padding: 0 16px; font-size: var(--font-sm); background: var(--color-surface); backdrop-filter: none; }
.roi-dialog .modal-header, .roi-dialog .modal-footer { padding-left: 0; padding-right: 0; color: var(--color-text-secondary); }
.roi-dialog .region-tools { margin-bottom: 8px; }
.log-list {
  flex: 1;
  min-height: 0;
  padding: 6px 12px;
  overflow: auto;
  color: var(--color-text-secondary);
  background: var(--color-surface-subtle);
  border-radius: var(--radius);
  font-size: var(--font-sm);
  line-height: 1.5;
}
.log-list > div { padding: 6px 0; overflow-wrap: anywhere; }
.log-list > div + div { border-top: 1px solid var(--color-border); }
.warning { color: var(--color-warning-text); }
.trial-bar { flex-shrink: 0; margin: 0; gap: 7px; padding: 12px; }
.trial-actions { justify-content: space-between; flex-wrap: wrap; gap: 8px; }
.trial-actions .row { gap: 6px; }
.trial-actions .btn-sm { height: 32px; padding-inline: 6px; }
.trial-actions :deep(input) { padding-inline: 5px 2px; width: 74px; text-align: center; }
.trial-actions [aria-invalid=true] { border-color: var(--color-warning); }
.trial-bar p { margin: 2px 0 0; }
.settings-scroll { overflow-y: auto; overflow-x: hidden; overscroll-behavior: contain; }
.settings-scroll > * { flex-shrink: 0; }
.settings-scroll :deep(.processing-presets) { margin-top: 3px; }
.scan-actions { flex-shrink: 0; }
.scan-actions .btn-primary { flex: 1; }
.status { color: var(--color-info-text); background: var(--color-info-surface); }
.progress { margin-top: 5px; }
.progress-detail { margin-top: 3px; font-size: var(--font-sm); font-variant-numeric: tabular-nums; }
@container (max-width: 512px) {
  .trial-actions .row { gap: 4px; }
  .trial-actions .btn { font-size: var(--font-sm); padding-inline: 7px; }
  .trial-actions :deep(input) { width: 62px; }
}
@media (max-height: 759px) {
  .scan-workspace, .settings-scroll { padding: 10px 12px; }
  .scan-workspace { gap: 7px; }
}
@media (max-width: 895px) {
  .scan-grid { --panel-grid-columns: minmax(0, 1fr) minmax(0, 1fr); }
  .trial-actions { justify-content: center; }
}
@media (max-width: 860px) {
  .right-col { min-height: 620px; }
  .left-col, .scan-review-page { min-height: 580px; }
}
</style>
