import type { OcrStatus, ScanMarkerEvidence, ScanSplitOptions, ScanSuspectPage } from "../../../env";
import { normalizeScanSplitResult } from "../../../scan-results";

export type Review = {
  pdfPath: string;
  referenceSignature?: string;
  signature: string;
  total: number;
  markers: number[];
  segments?: number[][];
  options: ScanSplitOptions;
  markerEvidence?: ScanMarkerEvidence[];
  suspectPages?: ScanSuspectPage[];
  ocrSupport?: OcrStatus;
};

export type ScanAction = "probe" | "scan_only" | "scan_review";
export type Submission = {
  kind: ScanAction;
  pdfPath: string;
  referenceSignature?: string;
  options: ScanSplitOptions;
  configuration: string;
  pageLimit: number;
};

// Both full scans and whole-file trials use scan_split.scan_only. A trial is
// reusable only when the worker actually processed this exact source through
// its final page. Never infer coverage from the page-limit control alone.
export function reviewSnapshot(
  raw: Record<string, unknown>, sent: Submission, pageCount: number | null, currentSignature: string,
): Review | null {
  const trial = sent.kind === "scan_only";
  const result = normalizeScanSplitResult(raw);
  const signature = typeof raw.file_signature === "string" ? raw.file_signature : "";
  if (signature && currentSignature && signature !== currentSignature) {
    throw new Error("源文件在预览后已被更改，请重新选择 PDF 后扫描。");
  }
  if (trial && (!pageCount || sent.pageLimit < pageCount || result.total_pages !== pageCount ||
      !currentSignature || !signature)) return null;
  if (!signature || !Number.isSafeInteger(result.total_pages) || result.total_pages < 1 ||
      result.total_pages !== pageCount || !Array.isArray(raw.marker_pages) ||
      raw.marker_pages.some((page, i, list) => !Number.isSafeInteger(page) || page < 0 ||
        page >= result.total_pages || (i > 0 && page <= list[i - 1]))) {
    throw new Error("扫描结果不完整，请重新选择 PDF 后扫描。");
  }
  return {
    pdfPath: sent.pdfPath, referenceSignature: sent.referenceSignature, signature, total: result.total_pages, markers: result.marker_pages,
    options: sent.options, markerEvidence: result.marker_evidence, suspectPages: result.suspect_pages, ocrSupport: result.ocr,
  };
}
