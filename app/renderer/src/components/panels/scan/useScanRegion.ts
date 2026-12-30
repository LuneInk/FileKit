import { computed, nextTick, onBeforeUnmount, onDeactivated, ref, watch, type Ref } from "vue";
import { formatEngineError } from "../../../utils";
import { detectors, expandedRoi, validReferencePage, type Roi, type ScanForm } from "./scan-options";

type Size = { width: number; height: number };
const emptySize = (): Size => ({ width: 0, height: 0 });
const minSelection = 6;

export function useScanRegion(
  reference: Ref<string>,
  options: Ref<ScanForm>,
  activity: Ref<string>,
  locked: Readonly<Ref<boolean>>,
) {
  const previewDataUrl = ref("");
  const previewSignature = ref("");
  const previewLoading = ref(false);
  const previewError = ref("");
  const keypointInfo = ref("");
  const previewStageRef = ref<HTMLDivElement | null>(null);
  const previewImgRef = ref<HTMLImageElement | null>(null);
  const roiImgRef = ref<HTMLImageElement | null>(null);
  const roiStageRef = ref<HTMLElement | null>(null);
  const roiDialogRef = ref<HTMLElement | null>(null);
  const roiConfirmBtnRef = ref<HTMLButtonElement | null>(null);
  const previewNaturalSize = ref(emptySize());
  const roiNaturalSize = ref(emptySize());
  const roiDialogOpen = ref(false);
  const roiDrawMode = ref(false);
  const selectionStart = ref<{ x: number; y: number } | null>(null);
  const selectionDraft = ref<Roi | null>(null);
  // Dragging and clearing in the expanded editor must never change a saved
  // selection (or invalidate a review) until the user actually accepts it.
  const dialogSelection = ref<Roi | null>(null);
  // A document page is just a draft until a valid rectangle is accepted.
  // Keep the reference and the scan settings untouched while dragging.
  const draftSource = ref<{ path: string; pageIndex: number } | null>(null);
  const dialogPageIndex = computed(() =>
    draftSource.value?.pageIndex ?? (/\.pdf$/i.test(reference.value) ? options.value.reference_page_index : null)
  );
  const previewZoom = ref(1);
  const interactionHint = ref("");
  const pendingRoi = computed(() => selectionDraft.value ?? (
    roiDialogOpen.value ? dialogSelection.value : options.value.reference_roi
  ));
  const size = computed(() => roiDialogOpen.value ? roiNaturalSize.value : previewNaturalSize.value);
  const previewCanvasStyle = computed(() => {
    const { width, height } = size.value;
    if (!width || !height) return {};
    return { width: width * previewZoom.value + "px", height: height * previewZoom.value + "px" };
  });
  const paddedRoi = computed(() => {
    const selected = pendingRoi.value;
    const d = detectors(options.value);
    if (!selected || options.value.roi_strict || (!d.qr && !d.stamp)) return null;
    if (!roiDialogOpen.value && !selectionDraft.value && !options.value.qrcode_use_roi) return null;
    return expandedRoi(selected, size.value);
  });
  function outline([x, y, width, height]: Roi) {
    const zoom = previewZoom.value;
    return { left: x * zoom + "px", top: y * zoom + "px", width: width * zoom + "px", height: height * zoom + "px" };
  }

  let token = 0;
  let loadedReference = "";
  let loadedPage = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  function clearPreview() {
    previewDataUrl.value = "";
    previewSignature.value = "";
    previewNaturalSize.value = emptySize();
    roiNaturalSize.value = emptySize();
    keypointInfo.value = "";
    previewError.value = "";
  }
  async function requestPreview(path: string, pageIndex: number, version: number, draft = false) {
    const o = options.value;
    const showKeypoints = detectors(o).feature;
    const roi = !draft && o.qrcode_use_roi && o.reference_roi ? [...o.reference_roi] as Roi : null;
    try {
      const result = await window.engine?.scanSplit.previewReference(path, {
        nfeatures: o.nfeatures, roi, referencePageIndex: pageIndex, showKeypoints,
      });
      if (version !== token || (!draft && (reference.value !== path || options.value.reference_page_index !== pageIndex))) return;
      if (!result?.ok || !result.data_url) throw new Error(result?.error || "无法生成参考预览");
      if (result.width && result.height) {
        previewNaturalSize.value = roiNaturalSize.value = { width: result.width, height: result.height };
      }
      if (draft) interactionHint.value = "";
      previewError.value = "";
      previewDataUrl.value = result.data_url;
      previewSignature.value = result.reference_signature || "";
      keypointInfo.value = !showKeypoints ? "" : roi && result.keypoints_in_roi != null
        ? `选区内 ${result.keypoints_in_roi} 个特征点`
        : `全页 ${result.keypoints_total ?? 0} 个特征点`;
    } catch (cause) {
      if (version !== token) return;
      clearPreview();
      if (draft) interactionHint.value = formatEngineError(cause);
      else previewError.value = formatEngineError(cause);
    } finally {
      if (version === token) previewLoading.value = false;
    }
  }
  function loadReferencePreview() {
    if (draftSource.value) return;
    const version = ++token;
    clearTimeout(timer);
    const path = reference.value;
    const pageIndex = options.value.reference_page_index;
    previewLoading.value = Boolean(path);
    if (path !== loadedReference || pageIndex !== loadedPage || !path) {
      clearPreview();
      cancelInteraction();
      interactionHint.value = "";
      loadedReference = path;
      loadedPage = pageIndex;
    }
    if (path) timer = setTimeout(() => void requestPreview(path, pageIndex, version), 160);
  }

  // Keep zoom and selection coordinates in original reference pixels.
  let fitted = 1, dialogFit = 1, needsFit = false;
  function fit(stage: HTMLElement | null, natural: Size, pad: number) {
    if (!stage || stage.clientWidth <= pad || stage.clientHeight <= pad || !natural.width || !natural.height) return null;
    return Math.min(1, (stage.clientWidth - pad) / natural.width, (stage.clientHeight - pad) / natural.height);
  }
  function fitPreviewToStage(preserveZoom = false) {
    const nextFit = fit(previewStageRef.value, previewNaturalSize.value, 16);
    if (!nextFit) { needsFit = true; return; }
    const wasFitted = Math.abs(previewZoom.value - fitted) < 0.001;
    fitted = nextFit;
    previewZoom.value = !preserveZoom || needsFit || wasFitted ? fitted : Math.max(fitted, previewZoom.value);
    needsFit = false;
  }
  function fitRoiDialogToStage() {
    const image = roiImgRef.value;
    if (image?.naturalWidth && image.naturalHeight) {
      roiNaturalSize.value = { width: image.naturalWidth, height: image.naturalHeight };
    }
    const nextFit = fit(roiStageRef.value, roiNaturalSize.value, 24);
    if (nextFit) previewZoom.value = dialogFit = nextFit;
  }
  function setPreviewZoom(value: number) {
    previewZoom.value = Math.min(3, Math.max(roiDialogOpen.value ? dialogFit : fitted, value));
  }
  function zoomPreview(delta: number) {
    setPreviewZoom(Number((previewZoom.value + delta).toFixed(3)));
  }
  function onPreviewWheel(event: WheelEvent) {
    if (!event.ctrlKey || !event.deltaY) return;
    event.preventDefault();
    zoomPreview(event.deltaY > 0 ? -0.1 : 0.1);
  }
  function onPreviewLoaded() {
    const image = previewImgRef.value;
    if (image?.naturalWidth && image.naturalHeight) {
      previewNaturalSize.value = roiNaturalSize.value = { width: image.naturalWidth, height: image.naturalHeight };
    }
    fitPreviewToStage();
  }
  function onPreviewLoadError() {
    clearPreview();
    previewError.value = "参考预览加载失败，请重新选择文件。";
  }
  let observer: ResizeObserver | undefined;
  watch(previewStageRef, stage => {
    observer?.disconnect();
    if (!stage || typeof ResizeObserver === "undefined") return;
    observer = new ResizeObserver(() => {
      if (stage.clientWidth && stage.clientHeight && !roiDialogOpen.value) fitPreviewToStage(true);
    });
    observer.observe(stage);
  }, { flush: "post" });
  watch(activity, async tab => {
    if (tab === "reference" && needsFit) {
      await nextTick();
      fitPreviewToStage();
    }
  });

  function point(event: PointerEvent) {
    const image = roiDialogOpen.value ? roiImgRef.value : previewImgRef.value;
    const { width, height } = size.value;
    if (!image || !width || !height) return null;
    const rect = image.getBoundingClientRect();
    return {
      x: Math.min(width, Math.max(0, Math.round((event.clientX - rect.left) * width / (rect.width || width * previewZoom.value)))),
      y: Math.min(height, Math.max(0, Math.round((event.clientY - rect.top) * height / (rect.height || height * previewZoom.value)))),
    };
  }
  let pan: {x: number; y: number; left: number; top: number} | null = null;
  const stage = () => roiDialogOpen.value ? roiStageRef.value : previewStageRef.value;
  function onStagePointerDown(event: PointerEvent) {
    const viewport = stage();
    if (locked.value || event.button !== 0 || !viewport || !previewDataUrl.value) return;
    interactionHint.value = "";
    if (roiDrawMode.value) {
      const origin = point(event);
      if (!origin) return;
      selectionStart.value = origin;
      selectionDraft.value = [origin.x, origin.y, 0, 0];
    } else {
      pan = { x: event.clientX, y: event.clientY, left: viewport.scrollLeft, top: viewport.scrollTop };
      viewport.style.cursor = "grabbing";
    }
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  }
  function onStagePointerMove(event: PointerEvent) {
    const start = selectionStart.value;
    if (start) {
      const end = point(event);
      if (!end) return;
      selectionDraft.value = [
        Math.min(start.x, end.x), Math.min(start.y, end.y), Math.abs(start.x - end.x), Math.abs(start.y - end.y),
      ];
      return;
    }
    const viewport = stage();
    if (!pan || !viewport) return;
    viewport.scrollLeft = pan.left + pan.x - event.clientX;
    viewport.scrollTop = pan.top + pan.y - event.clientY;
  }
  function cancelInteraction(event?: PointerEvent) {
    selectionStart.value = null;
    selectionDraft.value = null;
    pan = null;
    const viewport = stage();
    if (viewport?.style) viewport.style.cursor = "";
    if (event) {
      const target = event.currentTarget as HTMLElement;
      if (target.hasPointerCapture?.(event.pointerId)) target.releasePointerCapture(event.pointerId);
    }
  }
  function commit(value: Roi | null) {
    options.value.reference_roi = value;
    options.value.qrcode_use_roi = Boolean(value);
    interactionHint.value = "";
  }
  function onStagePointerUp(event: PointerEvent) {
    if (selectionStart.value && !locked.value) {
      onStagePointerMove(event);
      const value = selectionDraft.value;
      if (value && value[2] >= minSelection && value[3] >= minSelection) {
        if (roiDialogOpen.value) dialogSelection.value = value;
        else commit(value);
      } else interactionHint.value = "选区过小，请重新拖动框选。";
    }
    cancelInteraction(event);
  }
  function clearRoi() {
    if (locked.value) return;
    cancelInteraction();
    interactionHint.value = "";
    if (roiDialogOpen.value) {
      dialogSelection.value = null;
      // Clearing disables the button which held keyboard focus.
      nextTick(() => { if (roiDialogOpen.value) roiConfirmBtnRef.value?.focus(); });
    }
    else commit(null);
  }

  let previousFocus: HTMLElement | null = null;
  let previousZoom = 1, previousDraw = false;
  function startDialog(initial: Roi | null) {
    cancelInteraction();
    previousFocus = document.activeElement as HTMLElement | null;
    previousZoom = previewZoom.value;
    previousDraw = roiDrawMode.value;
    interactionHint.value = "";
    dialogSelection.value = initial;
    roiDialogOpen.value = true;
    roiDrawMode.value = true;
    nextTick(() => {
      if (!roiDialogOpen.value) return;
      roiDialogRef.value?.focus();
      requestAnimationFrame(() => { if (roiDialogOpen.value) fitRoiDialogToStage(); });
    });
  }
  function openRoiDialog() {
    if (locked.value || !previewDataUrl.value || roiDialogOpen.value) return;
    startDialog(options.value.reference_roi);
  }
  function openDocumentRoi(path: string, pageIndex: number) {
    if (locked.value || roiDialogOpen.value || reference.value || !path || !validReferencePage(pageIndex)) return;
    clearTimeout(timer);
    clearPreview();
    draftSource.value = { path, pageIndex };
    startDialog(null);
    previewLoading.value = true;
    interactionHint.value = `正在生成第 ${pageIndex + 1} 页预览…`;
    void requestPreview(path, pageIndex, ++token, true);
  }
  function closeRoiDialog() {
    if (!roiDialogOpen.value) return;
    cancelInteraction();
    if (draftSource.value) {
      token++;
      draftSource.value = null;
      clearPreview();
      previewLoading.value = false;
    }
    interactionHint.value = "";
    dialogSelection.value = null;
    roiDialogOpen.value = false;
    roiDrawMode.value = previousDraw;
    previewZoom.value = previousZoom;
    const restore = previousFocus;
    previousFocus = null;
    nextTick(() => {
      fitPreviewToStage(true);
      if (restore?.isConnected) restore.focus();
    });
  }
  function confirmRoiDialog() {
    if (locked.value || !roiDialogOpen.value || !previewDataUrl.value || selectionDraft.value) return;
    const value = dialogSelection.value;
    const source = draftSource.value;
    if (!value && (source || !options.value.reference_roi)) {
      interactionHint.value = "请先拖动鼠标框选识别范围。";
      return;
    }
    if (source) {
      // Reuse the draft image while the selected-area keypoints are refreshed.
      draftSource.value = null;
      loadedReference = reference.value = source.path;
      loadedPage = options.value.reference_page_index = source.pageIndex;
      activity.value = "reference";
    }
    closeRoiDialog();
    commit(value);
  }
  function onRoiDialogKeydown(event: KeyboardEvent) {
    if (!roiDialogOpen.value) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      closeRoiDialog();
      return;
    }
    if (event.key !== "Tab") return;
    const controls = roiDialogRef.value?.querySelectorAll<HTMLElement>("button:not([disabled])");
    if (!controls?.length) return;
    const first = controls[0], last = controls[controls.length - 1];
    const active = document.activeElement;
    const outside = !roiDialogRef.value?.contains(active);
    if (event.shiftKey && (active === first || active === roiDialogRef.value || outside)) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && (active === last || outside)) {
      event.preventDefault();
      first.focus();
    }
  }
  watch(roiDialogOpen, open => {
    if (open) document.addEventListener("keydown", onRoiDialogKeydown, true);
    else document.removeEventListener("keydown", onRoiDialogKeydown, true);
  });
  onDeactivated(() => {
    cancelInteraction();
    if (roiDialogOpen.value) closeRoiDialog();
  });
  onBeforeUnmount(() => {
    token++;
    document.removeEventListener("keydown", onRoiDialogKeydown, true);
    clearTimeout(timer);
    observer?.disconnect();
    previousFocus = null;
  });
  return {
    previewDataUrl, previewSignature, previewLoading, previewError, keypointInfo, previewStageRef, previewImgRef,
    roiImgRef, roiStageRef, roiDialogRef, roiConfirmBtnRef, previewNaturalSize, roiNaturalSize,
    roiDialogOpen, roiDrawMode, selectionStart, selectionDraft, pendingRoi, paddedRoi,
    previewZoom, previewCanvasStyle, interactionHint, outline, loadReferencePreview,
    fitPreviewToStage, fitRoiDialogToStage, setPreviewZoom, zoomPreview, onPreviewWheel,
    onPreviewLoaded, onPreviewLoadError, onStagePointerDown, onStagePointerMove,
    onStagePointerUp, onRoiPointerCancel: cancelInteraction, clearRoi, openRoiDialog, closeRoiDialog,
    confirmRoiDialog, openDocumentRoi, dialogPageIndex,
  };
}
