import { mount, flushPromises, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { EngineAPI, EngineNotificationPayload, ScanMarkerEvidence, ScanSplitOptions } from "../../../env";
import type { WorkspaceState } from "../../../../../shared/workspace-types";
import ScanSplitPanel from "../ScanSplitPanel.vue";
import ScanReview from "../ScanReview.vue";
import ProcessingPresets from "../../common/ProcessingPresets.vue";

type Request = Parameters<EngineAPI["scanSplit"]["scanOnly"]>[0];
const documentPath = "C:/filekit/synthetic.pdf";
const valid = { valid: true, page_count: 6, signature: "test-signature", message: "" };
const long = { ...valid, page_count: 36 };
const markers = [0, 2, 4];
const evidence: ScanMarkerEvidence[] = markers.map(page_index => ({ page_index, hits: [{ kind: "stamp", bbox: [0.64, 0.1, 0.2, 0.2] }] }));
const support = { available: true, languages: ["chi_sim", "eng"] };
let wrapper: VueWrapper;

async function fixture(options: { saved?: WorkspaceState; validate?: () => Promise<typeof valid> } = {}) {
  const listeners = new Set<(payload: EngineNotificationPayload) => void>();
  const validate = vi.fn(options.validate || (async () => valid));
  const scanOnly = vi.fn(async ({ taskId }: Request) => ({ task_id: taskId }));
  const probePage = vi.fn(async ({ taskId }: Request & { pageIndex: number }) => ({ task_id: taskId }));
  const cancelTask = vi.fn(async (id: string) => ({ task_id: id, cancelled: true }));
  const ocrStatus = vi.fn(async () => ({ ...support, available: false, message: "需重新解压检测模型" }));
  const run = vi.fn(async (action: string, _files: string[], request: { pages: { index: number }[] }, taskId: string) => {
    queueMicrotask(() => notify(taskId, { action, thumbnails: [{ data_url: "data:image/png;base64,cG5n" }], errors: [] }));
    return { task_id: taskId };
  });
  function notify(task_id: string, result: unknown, cancelled = false) {
    const payload = { method: "task.complete", params: { task_id, result, ok: !cancelled, cancelled } };
    for (const listener of [...listeners]) listener(payload);
  }
  vi.stubGlobal("engine", {
    onNotification(fn: (payload: EngineNotificationPayload) => void) { listeners.add(fn); return () => listeners.delete(fn); },
    presets: { list: async () => [] },
    pdfSplit: { validate }, pdfTools: { ocrStatus, run },
    scanSplit: { scanOnly, probePage, previewReference: vi.fn(async () => ({
      ok: true, data_url: "data:image/png;base64,dGVzdA==", width: 1050, height: 1488, keypoints_total: 42,
    })) }, cancelTask,
  });
  vi.stubGlobal("desktopAPI", {
    openFileDialog: async () => [documentPath],
    workspace: options.saved && {
      load: async () => ({ state: options.saved, sources: [{ status: "ready", path: documentPath, index: 0 }], savedAt: null }),
      save: vi.fn(async () => ({ savedAt: "now" })), flush: vi.fn(),
    },
  });
  wrapper = mount(ScanSplitPanel, { attachTo: document.body, global: { stubs: { ScanReview: true } } });
  await flushPromises();
  function button(text: string) {
    const item = wrapper.findAll("button").find(item => item.text() === text);
    if (!item) throw new Error("Missing button " + text);
    return item;
  }
  async function choose() { await button("选择 PDF").trigger("click"); await flushPromises(); }
  const vm = wrapper.vm as unknown as {
    opts: Required<ScanSplitOptions>; canRun: boolean; pdfSignature: string; review: unknown;
    previewDataUrl: string; snapshotScanWorkspace: () => WorkspaceState;
    submit: (action: string) => Promise<void>; activityTab: string; probePageIndex: number;
    referenceImage: string; roiDialogOpen: boolean; pendingRoi: number[] | null;
  };
  return { button, vm, choose, validate, notify, probePage, scanOnly, cancelTask, run, ocrStatus, listeners };
}

afterEach(() => {
  wrapper?.unmount();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("scan workflow", () => {
  it("passes the large-scan grant, shows progress and preserves review when only scheduling changes", async () => {
    const f = await fixture();
    await f.choose();
    expect(f.validate).toHaveBeenCalledWith(documentPath, true);
    await f.vm.submit("scan_review");
    const req = f.scanOnly.mock.calls[0][0];
    expect(req.options).toMatchObject({ performance_mode: "smart", qrcode_precheck: true, qrcode_skip_pages: 0 });
    for (const listener of f.listeners) listener({
      method: "task.progress",
      params: { task_id: req.taskId, phase: "scanning", current: 4, total: 6, saved_markers: 2, eta_seconds: 7 },
    });
    await nextTick();
    expect(wrapper.text()).toContain("已记录 2 个标记 · 预计还需 7 秒");
    f.notify(req.taskId!, { total_pages: 6, marker_pages: markers, marker_evidence: evidence, file_signature: valid.signature, ocr: support });
    await nextTick();
    const review = f.vm.review;
    expect(review).toBeTruthy();
    f.vm.opts.performance_mode = "custom";
    f.vm.opts.enable_gpu = f.vm.opts.enable_multithread = true;
    await nextTick();
    expect(f.vm.review).toBe(review);
    f.vm.opts.qrcode_precheck = false;
    await nextTick();
    expect(f.vm.review).toBeNull();
  });

  it("blocks invalid PDFs, ignores stale validation and gives the preview and scan the same signature", async () => {
    let first = true, resolveOld!: (value: typeof valid) => void;
    const old = new Promise<typeof valid>(resolve => { resolveOld = resolve; });
    const f = await fixture({ validate: async () => {
      if (first) { first = false; return old; }
      return valid;
    } });
    await f.choose();
    expect(f.vm.canRun).toBe(false);
    await f.choose();
    resolveOld({ ...valid, valid: false, message: "已失效" });
    await flushPromises();
    expect(f.vm.canRun).toBe(true);
    expect(f.vm.pdfSignature).toBe(valid.signature);
    expect(wrapper.find("#scan-quick-pages").exists()).toBe(true);
    expect((wrapper.get("#scan-quick-pages").element as HTMLInputElement).value).toBe("3");
    expect(wrapper.find("#scan-prefix").exists()).toBe(false);
    await vi.waitFor(() => expect(f.run).toHaveBeenCalledTimes(1));
    expect(f.run.mock.calls[0][2]).toMatchObject({ signatures: [valid.signature], pages: [{ source: 0, index: 0 }] });
    await f.button("测试单页").trigger("click");
    expect(f.probePage.mock.calls[0][0]).toMatchObject({ fileSignature: valid.signature, pageIndex: 0 });
    const id = f.probePage.mock.calls[0][0].taskId!;
    f.notify(id, { page_index: 0, hits: evidence[0].hits, marked: true, reason: "印章" });
    await nextTick();
    expect(wrapper.text()).toContain("单页测试完成，命中");
    expect(wrapper.find("[data-kind=stamp]").exists()).toBe(true);
    f.validate.mockResolvedValueOnce({ ...valid, valid: false, message: "PDF 已损坏" });
    await f.choose();
    expect(f.vm.canRun).toBe(false);
    expect(wrapper.text().match(/PDF 已损坏/g)).toHaveLength(1);
    expect(wrapper.find(".status.warning").exists()).toBe(false);
    f.vm.activityTab = "logs";
    await nextTick();
    expect(wrapper.get(".status.warning").text()).toContain("PDF 已损坏");
    await f.button("查看原件").trigger("click");
    expect(f.vm.activityTab).toBe("document");
    expect(wrapper.find(".status.warning").exists()).toBe(false);
  });

  it("shows partial evidence without marking the page as a successful all-condition match", async () => {
    const f = await fixture();
    await f.choose();
    f.vm.opts.auto_match = "all";
    await nextTick();
    await f.button("测试单页").trigger("click");
    f.notify(f.probePage.mock.calls[0][0].taskId!, {
      page_index: 0, hits: evidence[0].hits, marked: false, reason: "缺少二维码",
    });
    await nextTick();
    expect(wrapper.text()).toContain("单页测试完成，未命中");
    expect(wrapper.get(".hit-label.partial").text()).toContain("仅发现印章");
    await vi.waitFor(() => expect(wrapper.find("[data-kind=stamp]").exists()).toBe(true));
  });

  it("checks the reference when all selected conditions are needed and preserves an applied scheme's custom DPI", async () => {
    const f = await fixture();
    await f.choose();
    const apply = (options: ScanSplitOptions) => wrapper.getComponent(ProcessingPresets).vm.$emit("apply", { options });
    apply({ detection_mode: "feature", dpi: 270 });
    await nextTick();
    expect(f.vm.opts.dpi).toBe(270);
    expect(f.vm.canRun).toBe(false);
    apply({ detection_mode: "auto", auto_detect_feature: true, auto_match: "all", dpi: 245 });
    await nextTick();
    expect(f.vm.canRun).toBe(false);
    expect(f.vm.activityTab).toBe("reference");
    f.vm.opts.auto_match = "any";
    await nextTick();
    expect(f.vm.canRun).toBe(true);
    await f.button("二维码").trigger("click");
    expect(f.vm.opts.dpi).toBe(245);
    await wrapper.get("#scan-qr-text").setValue("合同");
    f.vm.opts.qrcode_no_decode = true;
    await nextTick();
    expect(wrapper.get("#scan-qr-text").attributes("disabled")).toBeDefined();
    await f.vm.submit("probe");
    expect(f.probePage.mock.calls[0][0].options).toMatchObject({ qrcode_text_contains: "", qrcode_no_decode: true, qrcode_dpi_retries: 0 });
  });

  it.each([true, false])("checks the source again before reusing a signed whole-file trial (unchanged %s)", async same => {
    const f = await fixture({ validate: async () => long });
    await f.choose();
    await wrapper.get("#scan-quick-pages").setValue("36");
    await f.button("快速扫描").trigger("click");
    f.notify(f.scanOnly.mock.calls[0][0].taskId!, {
      marker_pages: markers, marker_evidence: evidence, total_pages: 36,
      file_signature: valid.signature, ocr: support,
    });
    await nextTick();
    expect(f.vm.review).toBeNull();
    f.validate.mockResolvedValueOnce({ ...long, signature: same ? valid.signature : "changed" });
    await f.button("直接复核").trigger("click");
    await flushPromises();
    expect(f.scanOnly).toHaveBeenCalledOnce();
    expect(Boolean(f.vm.review)).toBe(same);
    if (same) {
      expect(f.vm.snapshotScanWorkspace().review?.markerEvidence).toEqual(evidence);
      expect(wrapper.getComponent(ScanReview).props("active")).toBe(true);
    } else {
      expect(wrapper.text()).toContain("重新选择");
    }
  });

  it.each([true, false])("revalidates the external template before opening a full trial (unchanged %s)", async same => {
    const f = await fixture({ validate: async () => long });
    await f.choose();
    const preview = vi.mocked(window.engine!.scanSplit.previewReference);
    preview.mockResolvedValue({
      ok: true, data_url: "data:image/png;base64,dGVzdA==", width: 1050, height: 1488, reference_signature: "template-v1",
    });
    f.vm.referenceImage = "C:/test/stamp.png";
    f.vm.opts.qrcode_use_roi = true;
    f.vm.opts.reference_roi = [120, 40, 300, 200];
    await nextTick();
    await vi.waitFor(() => expect(f.vm.canRun).toBe(true));
    await wrapper.get("#scan-quick-pages").setValue("36");
    await f.button("快速扫描").trigger("click");
    const request = f.scanOnly.mock.calls[0][0];
    expect(request.referenceSignature).toBe("template-v1");
    f.notify(request.taskId!, { marker_pages: markers, total_pages: 36, file_signature: long.signature });
    await nextTick();
    preview.mockResolvedValueOnce(same ? { ok: true, reference_signature: "template-v1" } : { ok: false });
    await f.button("直接复核").trigger("click");
    await flushPromises();
    expect(preview).toHaveBeenLastCalledWith("C:/test/stamp.png", { verifyOnly: true, referenceSignature: "template-v1" });
    expect(Boolean(f.vm.review)).toBe(same);
    expect(f.scanOnly).toHaveBeenCalledOnce();
    if (!same) {
      expect(f.vm.activityTab).toBe("reference");
      expect(wrapper.text().match(/参考文件已变化/g)).toHaveLength(1);
      expect(wrapper.find(".status.warning").exists()).toBe(false);
      f.vm.activityTab = "document";
      await nextTick();
      expect(wrapper.get(".status.warning").text()).toContain("参考文件已变化");
      expect(wrapper.findAll("button").filter(button => button.text() === "查看参考")).toHaveLength(1);
      await f.button("查看参考").trigger("click");
      expect(f.vm.activityTab).toBe("reference");
      expect(wrapper.find(".status.warning").exists()).toBe(false);
      expect(wrapper.text()).not.toContain("直接复核");
      expect(f.vm.canRun).toBe(false);
    }
  });

  it("never promotes a partial trial or the earlier settings' results to a full review", async () => {
    const f = await fixture({ validate: async () => long });
    await f.choose();
    for (const total_pages of [2, 36]) {
      await wrapper.get("#scan-quick-pages").setValue(String(total_pages));
      await f.button("快速扫描").trigger("click");
      f.notify(f.scanOnly.mock.calls.at(-1)![0].taskId!, {
        marker_pages: [0], total_pages, file_signature: valid.signature, ocr: support,
      });
      await nextTick();
      expect(wrapper.text().includes("直接复核")).toBe(total_pages === 36);
    }
    f.vm.opts.dpi = 280;
    await nextTick();
    expect(wrapper.text()).not.toContain("直接复核");
    expect(f.vm.review).toBeNull();
  });

  it("jumps to each hit, rejects duplicate submits and keeps unsigned trials separate from full review", async () => {
    const f = await fixture({ validate: async () => long });
    await f.choose();
    await wrapper.get("#scan-quick-pages").setValue("36");
    await f.button("快速扫描").trigger("click");
    await f.vm.submit("scan_review");
    expect(f.scanOnly).toHaveBeenCalledOnce();
    const quick = f.scanOnly.mock.calls[0][0];
    expect(quick).toMatchObject({ pageLimit: 36, fileSignature: valid.signature });
    f.notify(quick.taskId!, { marker_pages: markers, total_pages: 36, marker_evidence: evidence });
    await nextTick();
    expect(f.vm.review).toBe(null);
    await wrapper.get('[aria-label="查看第 3 页"]').trigger("click");
    expect(f.vm.probePageIndex).toBe(3);
    await f.button("全量扫描并复核").trigger("click");
    const full = f.scanOnly.mock.calls[1][0];
    expect(full.pageLimit).toBe(0);
    f.notify(full.taskId!, {
      total_pages: 36, marker_pages: markers, marker_evidence: evidence, file_signature: valid.signature, ocr: support,
    });
    await nextTick();
    const review = wrapper.getComponent(ScanReview);
    expect(review.props("markerEvidence")).toEqual(evidence);
    expect(review.props("ocrSupport")).toEqual(support);
    const segments = [[0, 1, 2, 3], Array.from({ length: 32 }, (_, i) => i + 4)];
    review.vm.$emit("change", { markers, segments });
    review.vm.$emit("back");
    await nextTick();
    f.vm.opts.min_segment_pages = 3;
    await nextTick();
    const saved = f.vm.snapshotScanWorkspace();
    expect(saved.review?.segments).toEqual(segments);
    expect(saved.review?.markerEvidence).toEqual(evidence);
    expect(saved.review?.options.min_segment_pages).toBe(3);
    expect(saved.review).not.toHaveProperty("ocrSupport");
    expect(review.props("active")).toBe(false);
  });

  it.each([true, false])("only restores hand edits after a fresh identity check (unchanged %s)", async same => {
    const f = await fixture();
    await f.choose();
    await f.vm.submit("scan_review");
    f.notify(f.scanOnly.mock.calls[0][0].taskId!, {
      total_pages: 6, marker_pages: markers, marker_evidence: evidence, file_signature: valid.signature, ocr: support,
    });
    await nextTick();
    const review = wrapper.getComponent(ScanReview);
    review.vm.$emit("change", { markers, segments: [[0, 1, 2, 3], [4, 5]] });
    review.vm.$emit("back");
    await nextTick();
    f.vm.opts.dpi = 270;
    await nextTick();
    expect(f.vm.review).toBe(null);
    f.validate.mockResolvedValueOnce({ ...valid, signature: same ? valid.signature : "unexpected" });
    await f.button("恢复原设置和复核").trigger("click");
    await flushPromises();
    expect(f.validate).toHaveBeenCalledTimes(2);
    expect(wrapper.text()).not.toContain("恢复原设置和复核");
    if (same) {
      expect(f.vm.snapshotScanWorkspace().review?.segments).toEqual([[0, 1, 2, 3], [4, 5]]);
      expect(f.vm.opts.dpi).toBe(220);
    } else {
      expect(f.vm.review).toBe(null);
      expect(f.vm.canRun).toBe(false);
      expect(wrapper.text()).toContain("源文件与原复核记录不符");
    }
  });

  it.each([true, false])("keeps routine rescans free from recovery prompts (undone %s)", async undo => {
    const f = await fixture();
    await f.choose();
    await f.vm.submit("scan_review");
    f.notify(f.scanOnly.mock.calls[0][0].taskId!, {
      total_pages: 6, marker_pages: markers, marker_evidence: evidence, file_signature: valid.signature, ocr: support,
    });
    await nextTick();
    const review = wrapper.getComponent(ScanReview);
    if (undo) {
      review.vm.$emit("change", { markers, segments: [[0, 1, 2, 3], [4, 5]] });
      review.vm.$emit("change", { markers, segments: [[0, 1], [2, 3], [4, 5]] });
    }
    review.vm.$emit("back");
    await nextTick();
    f.vm.opts.dpi = 270;
    await nextTick();
    expect(f.vm.review).toBe(null);
    expect(wrapper.text()).not.toContain("恢复原设置和复核");
  });

  it("refuses to review a changed signature and cancels a second run without replacing it with success", async () => {
    const f = await fixture();
    await f.choose();
    await f.vm.submit("scan_review");
    f.notify(f.scanOnly.mock.calls[0][0].taskId!, { total_pages: 6, marker_pages: [], file_signature: "different" });
    await nextTick();
    expect(f.vm.review).toBe(null);
    expect(wrapper.text()).toContain("更改");
    await f.vm.submit("scan_review");
    await f.button("停止").trigger("click");
    const id = f.scanOnly.mock.calls[1][0].taskId!;
    expect(f.cancelTask).toHaveBeenCalledWith(id);
    f.notify(id, { marker_pages: [0] }, true);
    await nextTick();
    expect(f.vm.review).toBe(null);
    expect(wrapper.text()).toContain("扫描任务已取消");
  });

  it("refreshes runtime status for a restored review without persisting that status", async () => {
    const saved = {
      version: 1, sources: [{ path: documentPath, signature: valid.signature, name: "synthetic.pdf", page_count: 6, kind: "pdf", size: 1, role: "document" }],
      settings: { options: { detection_mode: "stamp" } }, pages: [],
      review: { source: 0, markers, markerEvidence: evidence, options: {}, segments: [[0, 1], [2, 3], [4, 5]], total: 6, expanded: true },
    } satisfies WorkspaceState;
    const f = await fixture({ saved });
    expect(f.ocrStatus).toHaveBeenCalledOnce();
    expect(wrapper.getComponent(ScanReview).props("ocrSupport")?.available).toBe(false);
    expect(f.vm.snapshotScanWorkspace().review?.markerEvidence).toEqual(evidence);
    expect(JSON.stringify(f.vm.snapshotScanWorkspace())).not.toContain("检测模型");
  });

  it("supports quick scan on short documents, copies quick-scan report, and reuses full-coverage trials without rescanning", async () => {
    const f = await fixture();
    const copyText = vi.fn(async (_text: string) => {});
    vi.stubGlobal("desktopAPI", { ...window.desktopAPI, copyText });
    await f.choose();
    // 6-page document offers quick scan with smart trial default (3 pages).
    expect((wrapper.get("#scan-quick-pages").element as HTMLInputElement).value).toBe("3");
    await f.button("快速扫描").trigger("click");
    const partialReq = f.scanOnly.mock.calls[0][0];
    expect(partialReq.pageLimit).toBe(3);
    f.notify(partialReq.taskId!, {
      marker_pages: [0, 2], marker_evidence: evidence.slice(0, 2), total_pages: 3,
      file_signature: valid.signature, warnings: ["发现 1 个超长分段"],
      suspect_segments: [{ index: 1, start_page: 1, end_page: 3, page_count: 3, reason: "long" }],
      output_files: [],
    });
    await nextTick();
    expect(wrapper.text()).toContain("快速扫描完成 · 前 3 页命中 2 页");
    expect(wrapper.text()).not.toContain("直接复核");
    await f.button("复制结果").trigger("click");
    await flushPromises();
    expect(copyText).toHaveBeenCalledOnce();
    const copied = String(copyText.mock.calls[0][0]);
    expect(copied).toContain("生成文件：0");
    expect(copied).toContain("总页数：3");
    expect(copied).toContain("标记页：1, 3");
    expect(copied).toContain("发现 1 个超长分段");
    expect(copied).toContain("疑似漏检：第 1 段，第 1-3 页，共 3 页");

    // Quick-scanning all 6 pages enables direct review without a second scan.
    await wrapper.get("#scan-quick-pages").setValue("6");
    await f.button("快速扫描").trigger("click");
    f.notify(f.scanOnly.mock.calls[1][0].taskId!, {
      marker_pages: markers, marker_evidence: evidence, total_pages: 6,
      file_signature: valid.signature, ocr: support,
    });
    await nextTick();
    expect(wrapper.text()).toContain("直接复核");
    await f.button("直接复核").trigger("click");
    await flushPromises();
    expect(f.scanOnly).toHaveBeenCalledTimes(2);
    expect(f.vm.review).not.toBeNull();
  });

  it("discards dialog edits on Escape, including when the Clear button loses focus", async () => {
    const f = await fixture();
    await f.choose();
    await f.button("添加参考").trigger("click");
    await f.button("使用源文件首页").trigger("click");
    await vi.waitFor(() => expect(f.vm.previewDataUrl).toBeTruthy());
    f.vm.opts.reference_roi = [100, 50, 200, 300];
    f.vm.opts.qrcode_use_roi = true;
    await nextTick();
    await f.button("展开预览").trigger("click");
    const clear = wrapper.get('[role="dialog"] .modal-footer button');
    await clear.trigger("click");
    expect(f.vm.pendingRoi).toBe(null);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await nextTick();
    expect(f.vm.roiDialogOpen).toBe(false);
    expect(f.vm.opts.reference_roi).toEqual([100, 50, 200, 300]);
    expect(f.vm.opts.qrcode_use_roi).toBe(true);
  });
});
