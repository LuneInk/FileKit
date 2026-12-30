import type { ScanMarkerEvidence, ScanMarkerHit, ScanSplitOptions } from "../../../env";
import { normalizeScanSplitResult, type ScanReportInput } from "../../../scan-results";
import { modeNames } from "./scan-options";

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
  lines.push(`第 ${page} 页 · ${modeNames[mode]}${mode === "auto" ? (all ? "（全部命中）" : "（任一命中）") : ""} · ${params.dpi ?? options.dpi} DPI`);
  if (stamp.executed) {
    lines.push(`印章${stamp.present ? "命中" : "未命中"}，候选 ${Number(stamp.candidates || 0)} 个，面积占比 ${fixed(Number(stamp.area_ratio) * 100)}%，圆度 ${fixed(stamp.circularity)}`);
  }
  if (qr.executed) {
    const count = Array.isArray(qr.infos) ? qr.infos.length : 0;
    const status = options.qrcode_no_decode ? "只判断是否存在" : `解码 ${count} 个`;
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
      error: result.error,
      warnings: result.warnings,
      suspectSegments: result.suspect_segments,
      failedSegments: result.failed_segments,
      pendingSegments: result.pending_segments,
    },
  };
}
