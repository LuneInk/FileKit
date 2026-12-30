import type { ScanMarkerEvidence, ScanMarkerHit, ScanSplitOptions } from "../../../env";
import { normalizeScanSplitResult, suspectLabels, type ScanReportInput } from "../../../scan-results";
import { modeNames, performanceLabel } from "./scan-options";

export function scanProgressDetail(saved?: number, seconds?: number) {
  const parts: string[] = [];
  if (saved !== undefined && Number.isSafeInteger(saved) && saved >= 0) parts.push(`已记录 ${saved} 个标记`);
  if (seconds && seconds > 0 && Number.isFinite(seconds)) {
    const left = Math.ceil(seconds);
    parts.push(`预计还需 ${left < 60 ? left + " 秒" : Math.ceil(left / 60) + " 分钟"}`);
  }
  return parts.join(" · ");
}

export function scanPerformance(raw: unknown) {
  const stats = asRecord(raw);
  const name = performanceLabel(stats.performance_mode);
  if (!name) return "";
  const parts = [`${name}模式`, `${stats.threads} 个识别线程`];
  if (Number(stats.peak_in_flight) > 1) parts.push(`最多并行处理 ${stats.peak_in_flight} 页`);
  if (stats.gpu_fallback === true) parts.push("OpenCL 已回退至 CPU");
  else if (Number(stats.gpu_passes)) parts.push(`OpenCL 运算 ${stats.gpu_passes} 次`);
  else parts.push("CPU 处理");
  return parts.join(" · ");
}

export interface TuneResult {
  title: string;
  lines: string[];
  matched?: boolean;
  page?: number;
  markers?: number[];
  evidence?: ScanMarkerEvidence[];
  report?: ScanReportInput;
}

export function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function fixed(value: unknown, digits = 2) {
  const n = Number(value);
  return Number.isFinite(n) ? n.toFixed(digits) : "–";
}

export function formatProbe(payload: unknown, options: ScanSplitOptions): TuneResult {
  const value = asRecord(payload);
  const index = Number(value.page_index ?? 0);
  const page = Number(value.page_number || index + 1);
  const matched = value.marked === true;
  const hits: ScanMarkerHit[] = Array.isArray(value.hits) ? value.hits : [];
  const stamp = asRecord(value.stamp);
  const qr = asRecord(value.qrcode);
  const feature = asRecord(value.feature);
  const lines = [];
  const params = asRecord(value.params);
  const mode = options.detection_mode || "auto";
  const all = mode === "auto" && options.auto_match === "all";
  const reason = hits.length && matched
    ? hits.map(hit => modeNames[hit.kind]).join("、")
    : String(value.reason || "");
  const hint = value.suspect_reason;
  lines.push(`第 ${page} 页 · ${modeNames[mode]}${mode === "auto" ? (all ? "（全部命中）" : "（任一命中）") : ""} · ${params.dpi ?? options.dpi} DPI`);
  if (typeof hint === "string" && Object.hasOwn(suspectLabels, hint)) {
    lines.push(`建议复核 · ${suspectLabels[hint as keyof typeof suspectLabels]}`);
  }
  if (stamp.executed) {
    lines.push(`印章${stamp.present ? "命中" : "未命中"}，候选 ${Number(stamp.candidates || 0)} 个，面积占比 ${fixed(Number(stamp.area_ratio) * 100)}%，圆度 ${fixed(stamp.circularity)}`);
  }
  if (qr.executed) {
    const count = Array.isArray(qr.infos) ? qr.infos.length : 0;
    const status = qr.variant === "precheck" ? "未找到定位图案，可关闭预检后重试"
      : options.qrcode_no_decode ? "只判断是否存在" : `解码 ${count} 个`;
    lines.push(`二维码${qr.present || count ? "有候选" : "无候选"}，${status}`);
  }
  if (feature.executed) {
    lines.push(`特征匹配 ${Number(feature.good_matches || 0)} 个，内点 ${Number(feature.inliers || 0)} 个，内点比例 ${fixed(Number(feature.inlier_ratio) * 100)}%`);
  }
  for (const [label, detector] of [["印章", stamp], ["二维码", qr], ["参考特征", feature]] as const) {
    if (!detector.executed && detector.skipped_reason && detector.skipped_reason !== "当前模式未启用") {
      lines.push(`${label}未执行（${detector.skipped_reason}）`);
    }
    if (Array.isArray(detector.diagnostics)) lines.push(...detector.diagnostics.map(item => `${label} · ${String(item)}`));
  }
  return {
    title: `第 ${page} 页 · 单页测试完成，${matched ? "命中" : "未命中"}${reason && reason !== "未命中" ? "（" + reason + "）" : ""}`,
    matched, page, lines, evidence: [{ page_index: page - 1, hits }],
  };
}

export function formatQuickScan(payload: unknown, whole = false): TuneResult {
  const result = normalizeScanSplitResult(payload);
  const markers = result.marker_pages.map(i => i + 1);
  const stats = asRecord(asRecord(payload).performance_stats);
  const skipped = Number(stats.pages_skipped) || 0;
  const short = result.suspect_segments.filter(item => item.reason === "short").length;
  const long = result.suspect_segments.length - short;
  const lines: string[] = [];
  const perf = scanPerformance(stats);
  if (perf) lines.push(perf);
  if (result.suspect_pages?.length) {
    const hints = result.suspect_pages;
    const sample = hints.slice(0, 6).map(p => p.page_index + 1).join("、");
    lines.push(`有 ${hints.length} 页建议复核，见第 ${sample}${hints.length > 6 ? " 等" : ""} 页。`);
  }
  if (Number(stats.qr_rejected_pages)) lines.push(`已逐页定位，${stats.qr_rejected_pages} 页无需进一步识别二维码。`);
  if (skipped) lines.push(`已检查 ${Number(stats.pages_scanned) || result.total_pages - skipped} 页，按设置跳过 ${skipped} 页`);
  if (short || long) lines.push(`发现 ${short} 个短段、${long} 个长段。${whole ? "" : "试扫的最后一段可能不完整。"}`);
  if (!markers.length) lines.push("未找到标记。可切换识别方式，或选择一页测试具体原因。");
  return {
    title: `快速扫描完成 · ${whole ? "全部" : "前"} ${result.total_pages} 页命中 ${markers.length} 页`,
    matched: markers.length > 0, markers, lines, evidence: result.marker_evidence,
    report: {
      outputFiles: result.output_files,
      totalPages: result.total_pages,
      markerPages: result.marker_pages,
      suspectPages: result.suspect_pages,
      error: result.error,
      warnings: result.warnings,
      suspectSegments: result.suspect_segments,
      failedSegments: result.failed_segments,
      pendingSegments: result.pending_segments,
    },
  };
}
