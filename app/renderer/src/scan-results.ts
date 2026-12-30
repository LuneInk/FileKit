import type { OcrStatus, ScanMarkerEvidence, ScanSuspectPage } from "../../shared/api-types";

export const suspectLabels: Record<ScanSuspectPage["reason"], string> = {
  qr_undecoded: "二维码未解出",
  stamp_borderline: "印章接近阈值",
  stamp_weak: "疑似淡章或细小章",
  stamp_frame: "印章或矩形红框",
  feature_borderline: "特征接近阈值",
};

// Keep hints independent of the editable markers. Drop extra properties
// before passing these records to the workspace or a text report.
function normalizeSuspects(items: unknown, total: number): ScanSuspectPage[] | undefined {
  if (!Array.isArray(items) || !Number.isSafeInteger(total) || items.length > total) return;
  const pages: ScanSuspectPage[] = [];
  for (const item of items) {
    if (!item || !Number.isSafeInteger(item.page_index) || item.page_index < 0 ||
        item.page_index >= total || item.page_index <= (pages.at(-1)?.page_index ?? -1) ||
        typeof item.reason !== "string" || !Object.hasOwn(suspectLabels, item.reason)) continue;
    pages.push({ page_index: item.page_index, reason: item.reason });
  }
  return pages;
}

export type ScanSegment = {
  index: number; start_page: number; end_page: number; page_count: number;
  min_pages?: number; max_pages?: number; reason?: "short" | "long";
};
export type ScanSplitTaskResult = {
  marker_evidence?: ScanMarkerEvidence[];
  suspect_pages?: ScanSuspectPage[];
  ocr?: OcrStatus;
  output_files: string[]; marker_pages: number[]; total_pages: number;
  suspect_segments: ScanSegment[]; warnings: string[]; error: string;
  failed_segments: ScanSegment[]; pending_segments: ScanSegment[];
};

export function normalizeScanSplitResult(payload: unknown): ScanSplitTaskResult {
  const value = payload && typeof payload === "object" ? payload as Record<string, unknown> : {};
  const segments = (items: unknown): ScanSegment[] => Array.isArray(items)
    ? items.filter((item) => item && typeof item === "object").map((item) => ({
      index: Number(item.index), start_page: Number(item.start_page), end_page: Number(item.end_page),
      page_count: Number(item.page_count), max_pages: item.max_pages == null ? undefined : Number(item.max_pages),
      min_pages: item.min_pages == null ? undefined : Number(item.min_pages),
      reason: item.reason === "short" || item.reason === "long" ? item.reason : undefined,
    })) : [];
  return {
    output_files: Array.isArray(value.output_files) ? value.output_files.map(String) : [],
    marker_pages: Array.isArray(value.marker_pages) ? value.marker_pages.map(Number) : [],
    suspect_pages: normalizeSuspects(value.suspect_pages, Number(value.total_pages)),
    marker_evidence: Array.isArray(value.marker_evidence) ? value.marker_evidence.filter(
      (item) => item && Number.isSafeInteger(item.page_index) && Array.isArray(item.hits)
    ) : undefined,
    ocr: value.ocr && typeof value.ocr === "object" && "available" in value.ocr &&
      typeof value.ocr.available === "boolean" ? value.ocr as OcrStatus : undefined,
    total_pages: Number(value.total_pages || 0),
    suspect_segments: segments(value.suspect_segments),
    warnings: Array.isArray(value.warnings) ? value.warnings.map(String) : [],
    error: typeof value.error === "string" ? value.error : "",
    failed_segments: segments(value.failed_segments), pending_segments: segments(value.pending_segments),
  };
}

export type ScanReportInput = {
  outputFiles: string[];
  totalPages: number;
  markerPages: number[];
  suspectPages?: ScanSuspectPage[];
  error?: string;
  warnings?: string[];
  suspectSegments?: ScanSegment[];
  failedSegments?: ScanSegment[];
  pendingSegments?: ScanSegment[];
};

export function formatScanReport(report: ScanReportInput): string {
  const lines = [
    `生成文件：${report.outputFiles.length}`,
    `总页数：${report.totalPages}`,
    `标记页：${report.markerPages.map((p) => p + 1).join(", ") || "无"}`,
    ...(report.error ? [`写入失败：${report.error}`] : []),
    ...(report.warnings || []),
    ...(report.suspectPages || []).map(p => `扫描疑似页 · 第 ${p.page_index + 1} 页 · ${suspectLabels[p.reason]}`),
    ...(report.suspectSegments || []).map((segment) => {
      const label = segment.reason === "short" ? "疑似误拆" : "疑似漏检";
      return `${label}：第 ${segment.index} 段，第 ${segment.start_page}-${segment.end_page} 页，共 ${segment.page_count} 页`;
    }),
    ...(report.failedSegments || []).map(
      (segment) => `失败分段：第 ${segment.index} 段，第 ${segment.start_page}-${segment.end_page} 页`,
    ),
    ...(report.pendingSegments || []).map(
      (segment) => `待处理分段：第 ${segment.index} 段，第 ${segment.start_page}-${segment.end_page} 页`,
    ),
    ...report.outputFiles,
  ];
  return lines.join("\n");
}

export function scanCompletionNotice(result: ScanSplitTaskResult) {
  const details = [`生成文件：${result.output_files.length} 个`, `标记页：${result.marker_pages.length} 页`];
  if (result.error) {
    details.unshift(result.error, `已保留 ${result.output_files.length} 个已生成文件`);
    details.push(`失败分段：${result.failed_segments.length}，待处理分段：${result.pending_segments.length}`);
  }
  details.push(...result.warnings);
  if (!result.marker_pages.length && !result.warnings.length) details.push("未发现标记页，未发生拆分");
  for (const segment of result.suspect_segments.slice(0, 10)) {
    const label = segment.reason === "short" ? "疑似误拆" : "疑似漏检";
    details.push(`${label}：第 ${segment.index} 段，第 ${segment.start_page}-${segment.end_page} 页，共 ${segment.page_count} 页`);
  }
  const warning = result.warnings.length > 0 || result.suspect_segments.length > 0 || !result.marker_pages.length;
  return {
    title: result.error ? "扫描写入失败" : warning ? "扫描完成，请检查结果" : "扫描任务完成",
    kind: result.error ? "danger" as const : warning ? "warning" as const : "success" as const,
    message: details.join("\n"),
  };
}

export function scanPhaseLabel(phase: string) {
  return ({ start: "准备中", scanning: "扫描中", writing: "写入中" } as Record<string, string>)[phase] || phase;
}
