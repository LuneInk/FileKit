import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { EngineAPI, EngineNotificationPayload } from "../../../env";
import type { WorkspaceState } from "../../../../../shared/workspace-types";
import ScanSplitPanel from "../ScanSplitPanel.vue";
import ScanReview from "../ScanReview.vue";
import ProcessingPresets from "../../common/ProcessingPresets.vue";
import type { ScanForm } from "./scan-options";

const pdf = "C:/test/batch.pdf";
const valid = { valid: true, page_count: 6, signature: "batch-v1" };
const preview = { ok: true, width: 1000, height: 1500, data_url: "data:image/png;base64,dGVzdA==" };
const box = [100, 200, 300, 400];
let wrapper: VueWrapper;
type Scan = EngineAPI["scanSplit"];

function button(label: string) {
  const target = wrapper.findAll("button").find(node => node.text() === label);
  if (!target) throw new Error("Missing control " + label);
  return target;
}

async function mountScan(saved?: WorkspaceState) {
  const previewReference = vi.fn<Scan["previewReference"]>().mockResolvedValue(preview);
  const probePage = vi.fn<Scan["probePage"]>(async ({ taskId }) => ({ task_id: taskId! }));
  const scanOnly = vi.fn<Scan["scanOnly"]>(async ({ taskId }) => ({ task_id: taskId! }));
  const openFileDialog = vi.fn(async () => [pdf]);
  const listeners = new Set<(payload: EngineNotificationPayload) => void>();
  vi.stubGlobal("engine", {
    onNotification(listener: (payload: EngineNotificationPayload) => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    presets: { list: async () => [] },
    pdfSplit: { validate: async () => valid },
    scanSplit: { previewReference, probePage, scanOnly },
    cancelTask: async () => ({ cancelled: true }),
  });
  vi.stubGlobal("desktopAPI", {
    openFileDialog,
    workspace: saved && {
      load: async () => ({
        state: saved, savedAt: null,
        sources: saved.sources.map(({ path, role }, index) => ({ path, role, index, status: "ready" })),
      }),
      save: async () => ({ savedAt: "now" }), flush: vi.fn(),
    },
  });
  wrapper = mount(ScanSplitPanel, {
    attachTo: document.body,
    global: { stubs: { ScanReview: true, ScanDocumentPreview: true } },
  });
  await flushPromises();
  const vm = wrapper.vm as unknown as {
    opts: ScanForm; referenceImage: string; activityTab: string; previewDataUrl: string;
    pendingRoi: number[] | null; canRun: boolean; snapshotScanWorkspace(): WorkspaceState;
  };
  async function selectDocument() {
    await button("选择 PDF").trigger("click");
    await flushPromises();
    await wrapper.get("#scan-probe-page").setValue(3);
  }
  async function finish(task_id: string, result: unknown) {
    listeners.forEach(fn => fn({ method: "task.complete", params: { task_id, result, ok: true } }));
    await nextTick();
  }
  return { vm, selectDocument, finish, previewReference, probePage, scanOnly, openFileDialog };
}

async function dragBox() {
  await flushPromises();
  const stage = wrapper.get<HTMLElement>('[role="dialog"] .preview-stage');
  const img = wrapper.get<HTMLImageElement>('[role="dialog"] img');
  vi.spyOn(img.element, "getBoundingClientRect").mockReturnValue(new DOMRect(10, 10, 500, 750));
  stage.element.setPointerCapture = vi.fn();
  await stage.trigger("pointerdown", { button: 0, clientX: 60, clientY: 110 });
  await stage.trigger("pointerup", { button: 0, clientX: 210, clientY: 310 });
}

async function escape() {
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await nextTick();
  expect(wrapper.find('[role="dialog"]').exists()).toBe(false);
}

afterEach(() => {
  wrapper.unmount();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("selecting a region from the current document page", () => {
  it.each(["自动识别", "印章", "二维码"])("commits page 3 only on confirmation in %s mode", async mode => {
    const f = await mountScan();
    await f.selectDocument();
    await button(mode).trigger("click");
    await button("框选位置").trigger("click");
    expect(wrapper.get("#roi-dialog-title").text()).toContain("第 3 页");
    expect(f.previewReference).toHaveBeenCalledWith(pdf, expect.objectContaining({ referencePageIndex: 2, roi: null, showKeypoints: false }));
    await dragBox();
    expect(f.vm.pendingRoi).toEqual(box);
    expect(f.vm.referenceImage).toBe("");
    expect(f.vm.opts.qrcode_use_roi).toBe(false);
    await button("确定").trigger("click");
    expect(f.vm.referenceImage).toBe(pdf);
    expect(f.vm.opts).toMatchObject({ reference_page_index: 2, qrcode_use_roi: true, reference_roi: box });
    expect(wrapper.get(".reference-heading").text()).toContain("第 3 页");
    expect(f.vm.snapshotScanWorkspace().settings.options).toMatchObject({ reference_page_index: 2 });
    await vi.waitFor(() => expect(f.vm.canRun).toBe(true));
    expect(f.previewReference).toHaveBeenLastCalledWith(pdf, expect.objectContaining({ referencePageIndex: 2, roi: box }));
    await button("测试单页").trigger("click");
    expect(f.probePage.mock.calls[0][0]).toMatchObject({
      pageIndex: 2, pdfPath: pdf, referenceImagePath: pdf, fileSignature: valid.signature,
      options: { reference_page_index: 2, reference_roi: box, use_roi: true },
    });
    await f.finish(f.probePage.mock.calls[0][0].taskId!, { marked: true, page_index: 2 });
  });

  it("shows keypoints only while reference features are enabled", async () => {
    const f = await mountScan();
    await f.selectDocument();
    await button("框选位置").trigger("click");
    await dragBox();
    await button("确定").trigger("click");
    await vi.waitFor(() => expect(f.vm.canRun).toBe(true));
    for (const enabled of [true, false]) {
      f.vm.opts.auto_detect_feature = enabled;
      await vi.waitFor(() => expect(f.previewReference).toHaveBeenLastCalledWith(
        pdf, expect.objectContaining({ referencePageIndex: 2, showKeypoints: enabled }),
      ));
      expect(f.vm.opts.reference_roi).toEqual(box);
    }
  });

  it("escapes without discarding a probe result, manual merges or the active document tab", async () => {
    const f = await mountScan();
    await f.selectDocument();
    await button("全量扫描并复核").trigger("click");
    await f.finish(f.scanOnly.mock.calls[0][0].taskId!, {
      marker_pages: [0, 2, 4], file_signature: valid.signature, total_pages: 6, ocr: { available: false, languages: [] },
    });
    const review = wrapper.getComponent(ScanReview);
    review.vm.$emit("change", { markers: [0, 2, 4], segments: [[0, 1, 2, 3], [4, 5]] });
    review.vm.$emit("back");
    await nextTick();
    await button("测试单页").trigger("click");
    await f.finish(f.probePage.mock.calls[0][0].taskId!, { marked: true, page_index: 2 });
    const before = f.vm.snapshotScanWorkspace();
    expect(before.review?.segments).toEqual([[0, 1, 2, 3], [4, 5]]);
    const checkbox = wrapper.get<HTMLInputElement>(".reference input[type=checkbox]");
    await checkbox.setValue(true);
    await dragBox();
    expect(checkbox.element.checked).toBe(false);
    await escape();
    expect(f.vm.snapshotScanWorkspace()).toEqual(before);
    expect(f.vm.activityTab).toBe("document");
    expect(f.vm.previewDataUrl).toBe("");
    expect(f.vm.canRun).toBe(true);
    expect(wrapper.text()).toContain("单页测试完成，命中");
  });

  it("discards a slow reply after Escape and keeps failed drafts out of the workspace", async () => {
    const f = await mountScan();
    await f.selectDocument();
    let resolve!: (value: typeof preview) => void;
    f.previewReference.mockReturnValueOnce(new Promise(done => { resolve = done; }));
    await button("框选位置").trigger("click");
    expect(button("确定").attributes("disabled")).toBeDefined();
    await escape();
    f.previewReference.mockResolvedValueOnce({ ok: false, error: "无法读取第 4 页" });
    await wrapper.get("#scan-probe-page").setValue(4);
    await button("框选位置").trigger("click");
    resolve(preview);
    await flushPromises();
    expect(wrapper.get('[role="dialog"]').text()).toContain("无法读取第 4 页");
    expect(f.vm.previewDataUrl).toBe("");
    await escape();
    expect(f.vm.snapshotScanWorkspace().sources).toHaveLength(1);
    expect(f.vm.canRun).toBe(true);
  });

  it.each(["更换参考", "选择 PDF"])("resets a document-specific page and rectangle when using %s", async action => {
    const f = await mountScan();
    await f.selectDocument();
    await button("框选位置").trigger("click");
    await dragBox();
    await button("确定").trigger("click");
    if (action === "选择 PDF") f.openFileDialog.mockResolvedValueOnce(["C:/test/other.pdf"]);
    await button(action).trigger("click");
    await flushPromises();
    expect(f.vm.opts).toMatchObject({ reference_page_index: 0, reference_roi: null, qrcode_use_roi: false });
    expect(f.vm.referenceImage).toBe(action === "选择 PDF" ? "" : pdf);
  });

  it("keeps a preset's region when selecting a document for the first time", async () => {
    const f = await mountScan();
    wrapper.getComponent(ProcessingPresets).vm.$emit("apply", { options: { reference_roi: box, qrcode_use_roi: true } });
    await nextTick();
    await f.selectDocument();
    expect(f.vm.opts).toMatchObject({ reference_roi: box, qrcode_use_roi: true });
    expect(f.vm.canRun).toBe(false);
    await button("框选位置").trigger("click");
    await flushPromises();
    await button("确定").trigger("click");
    expect(wrapper.get('[role="dialog"]').text()).toContain("请先拖动");
    await escape();
    expect(f.vm.opts).toMatchObject({ reference_roi: box, qrcode_use_roi: true });
  });

  it("restores the chosen reference page independently of the active test page", async () => {
    const source = { name: "batch.pdf", path: pdf, signature: valid.signature, size: 1, kind: "pdf", page_count: 6 } as const;
    const f = await mountScan({
      version: 1, pages: [],
      sources: [{ ...source, role: "document" }, { ...source, role: "reference" }],
      settings: { probePageIndex: 5, options: { reference_page_index: 2, reference_roi: box, qrcode_use_roi: true } },
    });
    await vi.waitFor(() => expect(f.previewReference).toHaveBeenCalledOnce());
    expect(f.previewReference).toHaveBeenCalledWith(pdf, expect.objectContaining({ referencePageIndex: 2, roi: box }));
    expect(wrapper.get<HTMLInputElement>("#scan-probe-page").element.value).toBe("5");
    await button("调整选区").trigger("click");
    expect(wrapper.get("#roi-dialog-title").text()).toContain("第 3 页");
    await escape();
    expect(f.vm.opts.reference_roi).toEqual(box);
  });

  it("keeps an external reference when opening and cancelling local detection", async () => {
    const f = await mountScan();
    await f.selectDocument();
    const image = "C:/test/stamp.png";
    f.openFileDialog.mockResolvedValueOnce([image]);
    await button("添加参考").trigger("click");
    await button("选择参考").trigger("click");
    await vi.waitFor(() => expect(f.vm.previewDataUrl).toBeTruthy());
    expect(f.previewReference).toHaveBeenCalledWith(image, expect.objectContaining({ referencePageIndex: 0 }));
    await wrapper.get(".reference input[type=checkbox]").setValue(true);
    await dragBox();
    await escape();
    expect(f.vm.referenceImage).toBe(image);
    expect(f.vm.opts).toMatchObject({ reference_page_index: 0, reference_roi: null, qrcode_use_roi: false });
    expect(f.vm.previewDataUrl).toBe(preview.data_url);
  });
});
