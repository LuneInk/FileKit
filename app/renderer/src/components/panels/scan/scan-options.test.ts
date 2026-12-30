import { describe, expect, it } from "vitest";
import { buildOptions, defaultScanForm, detectors, expandedRoi, readScanForm, scanProblem } from "./scan-options";
import { formatProbe, formatQuickScan } from "./scan-feedback";

describe("scan rule boundaries", () => {
  it("defaults to independent stamp and QR detection and distinguishes any from all", () => {
    const form = defaultScanForm();
    expect(buildOptions(form, false)).toMatchObject({
      auto_match: "any", auto_detect_stamp: true, auto_detect_qrcode: true, auto_detect_feature: false,
      max_segment_pages: 0, min_segment_pages: 0, roi_strict: true,
    });
    expect(scanProblem(form, false, false)).toBe("");
    form.auto_detect_feature = true;
    expect(detectors(form).needsReference).toBe(false);
    form.auto_match = "all";
    expect(scanProblem(form, false, false)).toContain("参考文件");
    expect(scanProblem(form, false, true)).toBe("");
    form.auto_match = "any";
    form.auto_detect_stamp = form.auto_detect_qrcode = false;
    expect(detectors(form).needsReference).toBe(true);
    form.auto_detect_feature = false;
    expect(scanProblem(form, false, false)).toContain("至少");
  });

  it("keeps hidden settings editable but does not submit conflicting QR controls", () => {
    const form = defaultScanForm();
    form.qrcode_text_contains = "  档案  ";
    expect(buildOptions(form, false)).toMatchObject({ qrcode_text_contains: "档案", qrcode_dpi_retries: 1 });
    form.qrcode_no_decode = true;
    expect(buildOptions(form, true)).toMatchObject({ qrcode_no_decode: true, qrcode_text_contains: "", qrcode_dpi_retries: 0 });
    form.detection_mode = "stamp";
    expect(buildOptions(form, false)).toMatchObject({ qrcode_text_contains: "", qrcode_no_decode: false });
    form.detection_mode = "qrcode";
    form.qrcode_no_decode = false;
    expect(buildOptions(form, false)).toMatchObject({ qrcode_text_contains: "档案", qrcode_dpi_retries: 2 });
    expect(form.qrcode_text_contains).toBe("  档案  ");
  });

  it("prevents missing, empty or out-of-range boxes from silently becoming a full-page scan", () => {
    const form = readScanForm({ use_roi: true, reference_roi: [0, 5, 0, 100] });
    expect(form.roi_strict).toBe(true);
    expect(form.reference_roi).toBe(null);
    expect(scanProblem(form, false, false)).toContain("参考文件");
    expect(scanProblem(form, false, true)).toContain("框选");
    form.reference_roi = [30, 40, 200, 300];
    expect(scanProblem(form, false, true, { width: 229, height: 400 })).toContain("超出");
    expect(scanProblem(form, false, true, { width: 230, height: 340 })).toBe("");
    form.roi_strict = false;
    expect(buildOptions(form, false)).toMatchObject({ use_roi: true, reference_roi: [30, 40, 200, 300], roi_strict: false });
    form.qrcode_use_roi = false;
    expect(buildOptions(form, false)).toMatchObject({ use_roi: false, reference_roi: null });
    expect(form.reference_roi).toEqual([30, 40, 200, 300]);
  });

  it("clips padding independently at every edge and never moves excess padding across the selection", () => {
    const size = { width: 1050, height: 1488 };
    expect(expandedRoi([0, 50, 480, 350], size)).toEqual([0, 0, 696, 558]);
    expect(expandedRoi([980, 1390, 60, 80], size)).toEqual([953, 1354, 97, 134]);
  });

  it("preserves a zero-based reference PDF page across saves without reusing corrupt indexes", () => {
    const form = readScanForm({ reference_page_index: 4, reference_roi: [10, 20, 100, 200], use_roi: true });
    expect(readScanForm(buildOptions(form, false))).toMatchObject({
      reference_page_index: 4, reference_roi: [10, 20, 100, 200], qrcode_use_roi: true,
    });
    expect(readScanForm({ reference_page_index: 9999 }).reference_page_index).toBe(9999);
    for (const page of [undefined, null, -1, 0.5, "4", 10000, Number.MAX_VALUE, Number.NaN]) {
      expect(readScanForm({ reference_page_index: page }).reference_page_index).toBe(0);
    }
  });

  it("restores old schemes with bounded defaults and reports reversed alert limits", () => {
    const form = readScanForm({
      auto_match: "other", detection_mode: "qrcode", dpi: 260, qrcode_use_roi: true, roi_strict: false,
      qrcode_dpi_retries: 8, max_segment_pages: 3, min_segment_pages: 4, qrcode_skip_pages: -7,
      nfeatures: Number.NaN, reference_roi: [10, 10, 12, 12],
    });
    expect(form).toMatchObject({ dpi: 260, auto_match: "any", nfeatures: 1200, qrcode_skip_pages: 0, qrcode_dpi_retries: 2 });
    expect(scanProblem(form, true, true)).toContain("短段");
    expect(scanProblem(form, false, true)).toBe("");
    expect(buildOptions(form, false)).toMatchObject({ min_segment_pages: 4, max_segment_pages: 0 });
  });

  it("keeps per-detector evidence even when a required condition was not met", () => {
    const hits = [{ kind: "stamp", bbox: [0.3, 0.2, 0.1, 0.1] }];
    const result = formatProbe({
      marked: false, reason: "未全部命中", hits, page_index: 2, stamp: { executed: true, present: true },
      qrcode: { executed: true, present: false },
    }, { ...defaultScanForm(), auto_match: "all" });
    expect(result.page).toBe(3);
    expect(result.matched).toBe(false);
    expect(result.title).toContain("未全部命中");
    expect(result.evidence).toEqual([{ page_index: 2, hits }]);
  });

  it("reports skipped pages separately and counts short and long groups", () => {
    const result = formatQuickScan({
      total_pages: 10, marker_pages: [0, 3, 9],
      suspect_segments: [{ reason: "short" }, { reason: "long" }],
      performance_stats: { pages_skipped: 2, pages_scanned: 8 },
    });
    expect(result.markers).toEqual([1, 4, 10]);
    expect(result.lines.join(" ")).toMatch(/检查 8 页.*跳过 2 页.*1 个短段.*1 个长段/);
  });
});
