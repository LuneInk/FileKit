import type { ScanDetectionMode, ScanSplitOptions } from "../../../env";

export type ScanForm = Required<Omit<ScanSplitOptions, "use_roi">>;
export type Roi = NonNullable<ScanForm["reference_roi"]>;
export type FeaturePreset = "" | "balanced" | "strict" | "loose" | "high_recall";

export const featurePresets = {
  balanced: { nfeatures: 1200, min_matches: 25, ratio: 0.75, ransac_reproj_threshold: 5, min_inlier_ratio: 0.45 },
  strict: { nfeatures: 1000, min_matches: 35, ratio: 0.7, ransac_reproj_threshold: 4, min_inlier_ratio: 0.55 },
  loose: { nfeatures: 2000, min_matches: 18, ratio: 0.85, ransac_reproj_threshold: 6, min_inlier_ratio: 0.35 },
  high_recall: { nfeatures: 3000, min_matches: 12, ratio: 0.9, ransac_reproj_threshold: 8, min_inlier_ratio: 0.25 },
};

export const modeNames = { auto: "自动识别", stamp: "印章", qrcode: "二维码", feature: "特征匹配" };
export const recommendedDpi = { auto: 220, stamp: 220, qrcode: 200, feature: 180 };
export const performanceModes = {
  smart: "智能", eco: "节能", performance: "高性能", custom: "自定义",
} satisfies Record<ScanForm["performance_mode"], string>;

export function performanceLabel(mode: unknown) {
  return typeof mode === "string" && Object.hasOwn(performanceModes, mode)
    ? performanceModes[mode as ScanForm["performance_mode"]] : "";
}

export function defaultScanForm(): ScanForm {
  return {
    detection_mode: "auto",
    auto_match: "any",
    auto_detect_stamp: true,
    auto_detect_qrcode: true,
    // Feature matching is opt-in. An unconfigured reference must not turn
    // "all" into an impossible condition for an otherwise valid new workspace.
    auto_detect_feature: false,
    feature_strict: true,
    ...featurePresets.balanced,
    dpi: recommendedDpi.auto,
    qrcode_text_contains: "",
    qrcode_no_decode: false,
    qrcode_precheck: true,
    qrcode_use_roi: false,
    reference_roi: null,
    reference_page_index: 0,
    roi_strict: true,
    qrcode_skip_pages: 0,
    qrcode_max_attempts: 144,
    qrcode_dpi_retries: 2,
    marker_as_first_page: true,
    exclude_marker_page: false,
    min_segment_pages: 0,
    max_segment_pages: 10,
    performance_mode: "smart",
    enable_multithread: false,
    enable_gpu: false,
  };
}

export function clamp(value: number, min: number, max: number) {
  return Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : min;
}

export function readRoi(value: unknown): Roi | null {
  if (!Array.isArray(value) || value.length !== 4) return null;
  if (value.some((n) => !Number.isSafeInteger(n) || n < 0 || n >= 1_000_000)) return null;
  if (!value[2] || !value[3]) return null;
  return [...value] as Roi;
}

export function validReferencePage(value: unknown): value is number {
  // The Rust PDF reader limits each individual source to 10,000 pages.
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value < 10_000;
}

export function readScanForm(raw: unknown): ScanForm {
  const o = defaultScanForm();
  if (!raw || typeof raw !== "object") return o;
  const saved = raw as Record<string, unknown>;
  for (const key of Object.keys(o) as (keyof ScanForm)[]) {
    const value = saved[key];
    if (typeof value === "boolean" && typeof o[key] === "boolean") Object.assign(o, { [key]: value });
  }
  if (typeof saved.detection_mode === "string" && Object.hasOwn(modeNames, saved.detection_mode)) {
    o.detection_mode = saved.detection_mode as ScanDetectionMode;
  }
  if (performanceLabel(saved.performance_mode)) {
    o.performance_mode = saved.performance_mode as ScanForm["performance_mode"];
  } else if (saved.enable_multithread === true || saved.enable_gpu === true) {
    o.performance_mode = "custom";
  }
  o.auto_match = saved.auto_match === "all" ? "all" : "any";
  if (typeof saved.qrcode_use_roi !== "boolean" && saved.use_roi === true) o.qrcode_use_roi = true;
  o.reference_roi = readRoi(saved.reference_roi);
  const page = saved.reference_page_index;
  if (validReferencePage(page)) o.reference_page_index = page;
  if (typeof saved.qrcode_text_contains === "string") o.qrcode_text_contains = saved.qrcode_text_contains.slice(0, 200);
  const number = (key: keyof ScanForm, min: number, max: number, integer = true) => {
    const value = saved[key];
    if (typeof value !== "number" || !Number.isFinite(value)) return;
    Object.assign(o, { [key]: clamp(integer ? Math.floor(value) : value, min, max) });
  };
  o.dpi = recommendedDpi[o.detection_mode];
  number("dpi", 72, 300);
  number("qrcode_skip_pages", 0, 50);
  number("qrcode_max_attempts", 12, 144);
  o.qrcode_max_attempts = [144, 72, 24, 12].find((n) => o.qrcode_max_attempts >= n) ?? 12;
  number("qrcode_dpi_retries", 0, 2);
  number("min_segment_pages", 0, 10000);
  if (saved.max_segment_pages !== 0) number("max_segment_pages", 1, 10000);
  number("nfeatures", 100, 10000);
  number("min_matches", 1, 1000);
  number("ratio", 0.1, 1, false);
  number("min_inlier_ratio", 0.01, 1, false);
  number("ransac_reproj_threshold", 0.1, 50, false);
  return o;
}

export function detectors(o: ScanForm) {
  const auto = o.detection_mode === "auto";
  const stamp = auto ? o.auto_detect_stamp : o.detection_mode === "stamp";
  const qr = auto ? o.auto_detect_qrcode : o.detection_mode === "qrcode";
  const feature = auto ? o.auto_detect_feature : o.detection_mode === "feature";
  const all = auto && o.auto_match === "all";
  return {
    stamp, qr, feature, all,
    count: Number(stamp) + Number(qr) + Number(feature),
    needsReference: feature && (all || (!stamp && !qr)),
  };
}

export function scanProblem(
  o: ScanForm,
  useMaximum: boolean,
  hasReference: boolean,
  size?: { width: number; height: number },
) {
  const d = detectors(o);
  if (!d.count) return "请至少勾选一种标记。";
  if (d.needsReference && !hasReference) return "特征匹配需要参考文件，请添加参考或取消该条件。";
  if (o.qrcode_use_roi) {
    if (!hasReference) return "请在源文件当前页框选位置，或另选参考文件。";
    const roi = readRoi(o.reference_roi);
    if (!roi) return "请在参考页框选识别范围，或关闭局部识别。";
    if (size?.width && size.height && (roi[0] + roi[2] > size.width || roi[1] + roi[3] > size.height)) {
      return "选区超出当前参考页，请重新框选。";
    }
  }
  if (useMaximum && o.min_segment_pages > o.max_segment_pages) return "短段提醒的页数不能大于长段提醒。";
  return "";
}

// The editor remembers inactive controls. Submit only the effective settings
// without mutating reactive input during computed getters or workspace saves.
export function buildOptions(form: ScanForm, useMaximum: boolean): ScanSplitOptions {
  const o = readScanForm(form);
  const d = detectors(o);
  const noDecode = d.qr && o.qrcode_no_decode;
  const enabled = o.qrcode_use_roi;
  return {
    ...o,
    auto_match: d.all ? "all" : "any",
    enable_multithread: o.performance_mode === "custom" && o.enable_multithread,
    enable_gpu: o.performance_mode === "custom" && o.enable_gpu,
    qrcode_precheck: d.qr && o.qrcode_precheck,
    qrcode_no_decode: noDecode,
    qrcode_text_contains: d.qr && !noDecode ? o.qrcode_text_contains.trim() : "",
    qrcode_dpi_retries: noDecode ? 0 : Math.min(o.qrcode_dpi_retries, o.detection_mode === "auto" ? 1 : 2),
    max_segment_pages: useMaximum ? o.max_segment_pages : 0,
    use_roi: enabled,
    qrcode_use_roi: enabled,
    reference_roi: enabled ? o.reference_roi : null,
    roi_strict: !enabled || o.roi_strict,
  };
}

export function expandedRoi([x, y, width, height]: Roi, size: { width: number; height: number }): Roi {
  const dx = Math.round(width * 0.45);
  const dy = Math.round(height * 0.45);
  const left = Math.max(0, x - dx);
  const top = Math.max(0, y - dy);
  return [left, top, Math.min(size.width, x + width + dx) - left, Math.min(size.height, y + height + dy) - top];
}
