import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { EngineNotificationPayload, PdfToolAction, PdfToolOptions } from "../../../../shared/api-types";
import type { WorkspaceState } from "../../../../shared/workspace-types";
import { dialogState, resolveDialog } from "../../composables/useAppDialog";
import ScanReview from "./ScanReview.vue";
import ScanSplitPanel from "./ScanSplitPanel.vue";

type Props = InstanceType<typeof ScanReview>["$props"];
const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  if (dialogState.open) resolveDialog(false);
  vi.unstubAllGlobals();
});

function runtime(saved?: WorkspaceState) {
  const listeners = new Set<(event: EngineNotificationPayload) => void>();
  const exports: PdfToolOptions[] = [];
  const pick = vi.fn(async () => "C:/verified");
  const revealDocument = vi.fn(async () => {});
  const respond = vi.fn((options: PdfToolOptions): {
    output_files: string[];
    errors: string[];
    warnings?: string[];
    cancelled: boolean;
  } => ({
    output_files: options.segments!.map((_, i) => `C:/verified/${i}.pdf`),
    errors: [] as string[], cancelled: false,
  }));
  vi.stubGlobal("desktopAPI", {
    openDirectoryDialog: pick,
    openFileDialog: async () => ["C:/next.pdf"],
    revealDocument,
    workspace: saved && {
      load: async () => ({ state: saved, sources: [{ status: "ready", path: saved.sources[0].path, index: 0 }], savedAt: null }),
      save: async () => ({ savedAt: "now" }), flush: async () => {},
    },
  });
  vi.stubGlobal("engine", {
    presets: { list: async () => [] },
    pdfSplit: { validate: async () => ({ valid: true, page_count: 6, signature: "doc-hash" }) },
    onNotification(listener: (event: EngineNotificationPayload) => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    pdfTools: {
      async run(action: PdfToolAction, _files: string[], options: PdfToolOptions, taskId: string) {
        const result = action === "thumbnails"
          ? { thumbnails: options.pages!.map(() => ({ data_url: "data:image/png;base64,QQ==" })) }
          : (exports.push(options), respond(options));
        queueMicrotask(() => {
          for (const notify of listeners) notify({
            method: "task.complete",
            params: {
              ok: true, task_id: taskId,
              result: { action, bytes_before: 100, bytes_after: 80, ...result },
            },
          });
        });
        return { task_id: taskId };
      },
    },
    cancelTask: async () => ({ cancelled: true }),
  });
  return { pick, exports, respond, revealDocument };
}

function review(extra: Partial<Props> = {}) {
  const tools = runtime();
  const wrapper = mount(ScanReview, {
    attachTo: document.body,
    props: {
      pdfPath: "C:/paper.pdf", signature: "doc-hash", total: 6, initialMarkers: [0, 2, 4], options: {},
      outputDir: "C:/out", prefix: "", compression: "none", ocr: false, ...extra,
    },
  });
  disposers.push(() => wrapper.unmount());
  const submit = () => wrapper.get<HTMLButtonElement>(".review-export .btn-primary");
  const last = () => wrapper.emitted("change")?.at(-1)?.[0];
  return { wrapper, submit, last, ...tools };
}

describe("scan review", () => {
  it("returns to the same hints batch after navigating into a long original", async () => {
    const { wrapper, last } = review({
      total: 3000,
      initialMarkers: Array.from({ length: 750 }, (_, i) => i * 4),
      suspectPages: Array.from({ length: 30 }, (_, i) => ({ page_index: 100 * i + 1, reason: "stamp_weak" })),
    });
    await flushPromises();
    const filter = wrapper.get(".suspect-filter");
    const batch = wrapper.get<HTMLInputElement>("input[aria-label='页面组']");
    await filter.trigger("click");
    await batch.setValue("3");
    await flushPromises();
    await wrapper.get("button[aria-label^='在全文中查看第 2802 页']").trigger("click");
    await flushPromises();
    expect(wrapper.find("[data-review-page='2801']").exists()).toBe(true);
    expect(batch.element.value).toBe("234");
    await filter.trigger("click");
    await flushPromises();
    expect(batch.element.value).toBe("3");
    expect(wrapper.find("[data-review-page='2801']").exists()).toBe(true);
    expect(last()).toBeUndefined();
  });

  it("shows near misses and marginal hits, keeping hints stable across edits and undo", async () => {
    const { wrapper, last } = review({ suspectPages: [
      { page_index: 1, reason: "qr_undecoded" },
      { page_index: 2, reason: "stamp_borderline" },
      { page_index: 5, reason: "feature_borderline" },
    ] });
    await flushPromises();
    const filter = wrapper.get(".suspect-filter");
    expect(filter.text()).toContain("疑似页 3");
    await filter.trigger("click");
    const visible = () => wrapper.findAll("[data-review-page]").map(b => b.attributes("data-review-page"));
    expect(visible()).toEqual(["1", "2", "5"]);
    expect(wrapper.findAll(".page-hint").map(b => b.text())).toEqual([
      "二维码未解出 ↗", "印章接近阈值 ↗", "特征接近阈值 ↗",
    ]);
    expect(last()).toBeUndefined();
    await wrapper.get("[data-review-page='1']").trigger("click");
    expect(last()).toMatchObject({ markers: [0, 1, 2, 4] });
    await wrapper.get("[data-review-page='2']").trigger("click");
    expect(last()).toMatchObject({ markers: [0, 1, 4] });
    await wrapper.get("button[title='撤销修改 (Ctrl+Z)']").trigger("click");
    expect(last()).toMatchObject({ markers: [0, 1, 2, 4] });
    expect(visible()).toEqual(["1", "2", "5"]);
    expect(filter.attributes("aria-pressed")).toBe("true");
    await wrapper.get("button.page-hint").trigger("click");
    expect(filter.attributes("aria-pressed")).toBe("false");
    expect(visible()).toHaveLength(6);
  });

  it("jumps across groups to an outlier and can disable automatic hints without changing the plan", async () => {
    const markers = Array.from({ length: 60 }, (_, i) => i * 4);
    const { wrapper, last } = review({ total: 248, initialMarkers: markers });
    await flushPromises();
    expect(wrapper.get(".jump-issue").text()).toContain("1 份页数异常");
    await wrapper.get(".jump-issue").trigger("click");
    await flushPromises();
    expect(wrapper.get(".segment-item.active").text()).toContain("第 237–248 页");
    await wrapper.get('input[aria-label="按常见页数提示异常分段"]').setValue(false);
    expect(wrapper.find(".jump-issue").exists()).toBe(false);
    expect(last()).toBeUndefined();
  });

  it("keeps the real rule form, review, workspace snapshot and export in sync after restoring a job", async () => {
    const { exports } = runtime({
      version: 1, pages: [], settings: { options: { detection_mode: "stamp" } },
      sources: [{ path: "C:/paper.pdf", signature: "doc-hash", name: "paper.pdf", page_count: 6, kind: "pdf", size: 100, role: "document" }],
      review: { source: 0, total: 6, expanded: true, markers: [0, 2, 4], segments: [[0, 1, 2, 3], [4, 5]], options: {},
        suspectPages: [{ page_index: 3, reason: "qr_undecoded" }] },
    });
    const panel = mount(ScanSplitPanel, { attachTo: document.body });
    disposers.push(() => panel.unmount());
    await flushPromises();
    const child = panel.getComponent(ScanReview);
    const snapshot = () => (panel.vm as unknown as { snapshotScanWorkspace(): WorkspaceState }).snapshotScanWorkspace();
    await child.get("#scan-prefix").setValue("存档");
    expect(child.get(".suspect-filter").text()).toContain("疑似页 1");
    expect(snapshot().review?.suspectPages).toEqual([{ page_index: 3, reason: "qr_undecoded" }]);
    await child.findAll(".policy-switch button")[2].trigger("click");
    const excluded = { marker_as_first_page: false, exclude_marker_page: true };
    expect(snapshot()).toMatchObject({
      settings: { prefix: "存档", options: excluded },
      review: { options: excluded, markers: [0, 2, 4], segments: [[1, 3], [5]] },
    });
    await child.get(".review-header-actions button:last-child").trigger("click");
    expect(panel.findAll(".placement button")[2].attributes("aria-pressed")).toBe("true");
    await panel.findAll(".placement button")[1].trigger("click");
    expect(snapshot().review?.segments).toEqual([[0], [1, 2, 3, 4], [5]]);
    expect(child.emitted("change")).toHaveLength(2);
    expect(child.emitted("policy")).toHaveLength(1);
    await panel.get(".scan-actions .btn-primary").trigger("click");
    await child.get("button[title='撤销修改 (Ctrl+Z)']").trigger("click");
    expect(snapshot().review?.segments).toEqual([[1, 3], [5]]);
    expect(panel.findAll(".placement button")[2].attributes("aria-pressed")).toBe("true");
    await child.get(".review-export .btn-primary").trigger("click");
    await flushPromises();
    expect(exports[0]).toMatchObject({ filename: "存档", segments: [[1, 3], [5]], excluded_pages: [0, 2, 4] });
    expect(panel.text()).toContain("分段已保存");
    await child.get(".review-header-actions .btn-primary").trigger("click");
    await flushPromises();
    expect(snapshot().sources[0].path).toBe("C:/next.pdf");
    expect(panel.findComponent(ScanReview).exists()).toBe(false);
  });

  it("syncs policy changes once and undoes external and local changes without losing manual edits", async () => {
    const { wrapper, last } = review();
    const previous = { marker_as_first_page: false, exclude_marker_page: false };
    const excluded = { marker_as_first_page: false, exclude_marker_page: true };
    const undo = () => wrapper.get("button[title='撤销修改 (Ctrl+Z)']").trigger("click");
    const selected = () => wrapper.get(".policy-switch [aria-pressed=true]").text();
    expect(selected()).toBe("下一份开头");
    await wrapper.get(".merge-segments").trigger("click");
    await wrapper.get("[data-review-page='3']").trigger("click");
    await wrapper.findAll(".policy-switch button")[1].trigger("click");
    expect(selected()).toBe("上一份末尾");
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0], [1, 2, 3], [4], [5]] });
    expect(wrapper.emitted("policy")).toEqual([[previous]]);
    await wrapper.setProps({ options: previous });
    await wrapper.findAll(".policy-switch button")[1].trigger("click");
    expect(wrapper.emitted("change")).toHaveLength(3);
    await wrapper.setProps({ active: false, options: excluded });
    expect(selected()).toBe("不输出标记页");
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[1], [5]] });
    expect(wrapper.emitted("policy")).toEqual([[previous]]);
    await wrapper.setProps({ active: true, options: { ...excluded, max_segment_pages: 3 } });
    expect(wrapper.emitted("change")).toHaveLength(4);
    await undo();
    expect(selected()).toBe("上一份末尾");
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0], [1, 2, 3], [4], [5]] });
    await wrapper.setProps({ options: previous });
    await undo();
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0, 1, 2], [3], [4, 5]] });
    expect(wrapper.emitted("policy")).toEqual([[previous], [previous], [{ marker_as_first_page: true, exclude_marker_page: false }]]);
    expect(wrapper.emitted("change")).toHaveLength(6);
  });

  it("keeps the marker filter through merges and removals until none remain, and restores it on undo", async () => {
    const { wrapper } = review();
    const filter = wrapper.findAll(".scope-switch button")[1];
    await filter.trigger("click");
    await wrapper.get(".merge-segments").trigger("click");
    await wrapper.get("[data-review-page='2']").trigger("click");
    expect(filter.attributes("aria-pressed")).toBe("true");
    expect(wrapper.findAll(".page-num").map(el => el.text())).toEqual(["第 1 页", "第 5 页"]);
    await wrapper.get(".marker-toggle").trigger("click");
    expect(wrapper.findAll(".page-num")).toHaveLength(1);
    await wrapper.get(".marker-toggle").trigger("click");
    expect(filter.attributes("aria-pressed")).toBe("false");
    expect(wrapper.findAll(".page-num")).toHaveLength(6);
    await wrapper.get("button[title='撤销修改 (Ctrl+Z)']").trigger("click");
    expect(filter.attributes("aria-pressed")).toBe("true");
    expect(wrapper.get(".page-num").text()).toBe("第 5 页");
  });

  it("follows the merged group, then the edited page or nearest retained page in single-group view", async () => {
    const { wrapper } = review();
    const shown = () => wrapper.findAll(".page-num").map(el => el.text());
    expect(wrapper.findAll(".part-start").map(el => el.text())).toEqual(["第 1 份 · 首页", "第 2 份 · 首页", "第 3 份 · 首页"]);
    await wrapper.findAll(".segment-label")[1].trigger("click");
    await wrapper.get(".merge-segments").trigger("click");
    expect(shown()).toEqual(["第 1 页", "第 2 页", "第 3 页", "第 4 页"]);
    expect(wrapper.get(".segment-item.active b").text()).toBe("01");
    await wrapper.get("[data-review-page='1']").trigger("click");
    expect(shown()).toEqual(["第 2 页", "第 3 页", "第 4 页"]);
    expect(wrapper.get(".segment-item.active b").text()).toBe("02");
    await wrapper.get(".unmerge").trigger("click");
    expect(shown()).toEqual(["第 3 页", "第 4 页"]);
    await wrapper.findAll(".policy-switch button")[2].trigger("click");
    expect(shown()).toEqual(["第 4 页"]);
    await wrapper.get(".marker-toggle").trigger("click");
    expect(shown()).toEqual(["第 6 页"]);
    await wrapper.get(".marker-toggle").trigger("click");
    expect(shown()).toHaveLength(6);
    expect(wrapper.text()).toContain("已排除全部页面");
  });

  it("applies edits atomically, lets the user restore one merged boundary and ignores Ctrl+Z while hidden", async () => {
    const { wrapper, last } = review();
    await wrapper.get(".merge-segments").trigger("click");
    expect(last()).toEqual({ markers: [0, 2, 4], segments: [[0, 1, 2, 3], [4, 5]] });
    await wrapper.findAll(".marker-toggle")[3].trigger("click");
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0, 1, 2], [3], [4, 5]] });
    await wrapper.get(".unmerge").trigger("click");
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0, 1], [2], [3], [4, 5]] });
    await wrapper.setProps({ active: false });
    const undo = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "z", ctrlKey: true, cancelable: true }));
    undo();
    await nextTick();
    expect(wrapper.emitted("change")).toHaveLength(3);
    await wrapper.setProps({ active: true });
    undo();
    await nextTick();
    expect(wrapper.emitted("change")).toHaveLength(4);
    expect(last()).toEqual({ markers: [0, 2, 3, 4], segments: [[0, 1, 2], [3], [4, 5]] });
  });

  it("shows detector evidence on thumbnails and in the preview, and hides removed markers", async () => {
    const { wrapper } = review({
      markerEvidence: [
        { page_index: 0, hits: [{ kind: "stamp", bbox: [0.25, 0.5, 0.25, 0.125] }] },
        { page_index: 2, hits: [{ kind: "feature" }, { kind: "qrcode" }] },
      ],
    });
    await flushPromises();
    expect(wrapper.get(".hit-box").attributes("style")).toContain("left: 25%");
    expect(wrapper.findAll(".page-card")[2].text()).toContain("特征匹配、二维码");
    await wrapper.get(".thumbnail").trigger("click");
    await flushPromises();
    expect(wrapper.get("dialog .hit-box").attributes("data-kind")).toBe("stamp");
    expect(wrapper.get("dialog .dialog-reason").text()).toBe("印章");
    await wrapper.get("dialog button[aria-pressed=true]").trigger("click");
    expect(wrapper.findAll(".hit-box")).toHaveLength(0);
  });

  it("jumps to the next unusual segment even when it is on a later navigation page", async () => {
    const { wrapper } = review({
      total: 85, initialMarkers: Array.from({ length: 42 }, (_, i) => i * 2),
      options: { min_segment_pages: 2, max_segment_pages: 2 },
    });
    expect(wrapper.findAll(".segment-item")).toHaveLength(40);
    await wrapper.get(".jump-issue").trigger("click");
    expect(wrapper.get(".segment-item.active").text()).toContain("过长");
    expect(wrapper.get(".page-num").text()).toBe("第 83 页");
    await wrapper.findAll(".scope-switch button")[1].trigger("click");
    expect(wrapper.get(".page-num").text()).toBe("第 1 页");
    expect(wrapper.findAll(".page-num")[1].text()).toBe("第 3 页");
  });

  it("keeps the currently visible rows and batch in place while editing a long document", async () => {
    const { wrapper } = review({ total: 36, initialMarkers: [0, 12, 24] });
    await wrapper.get("button[aria-label='下一组页面']").trigger("click");
    const viewport = wrapper.get<HTMLElement>(".preview-viewport").element;
    viewport.scrollTop = 300;
    await wrapper.findAll(".marker-toggle")[9].trigger("click");
    expect(wrapper.get(".page-num").text()).toBe("第 13 页");
    expect(viewport.scrollTop).toBe(300);
    await wrapper.get("button[title='撤销修改 (Ctrl+Z)']").trigger("click");
    expect(wrapper.get(".page-num").text()).toBe("第 13 页");
    expect(viewport.scrollTop).toBe(300);
    await wrapper.get(".merge-segments").trigger("click");
    await wrapper.findAll(".policy-switch button")[2].trigger("click");
    expect(wrapper.get(".page-num").text()).toBe("第 13 页");
    expect(viewport.scrollTop).toBe(300);
  });

  it("never re-exports excluded pages after merging and editing a different marker", async () => {
    const { wrapper, submit, exports } = review({ options: { exclude_marker_page: true, marker_as_first_page: false } });
    expect(wrapper.get(".policy-switch [aria-pressed=true]").text()).toBe("不输出标记页");
    await wrapper.get(".merge-segments").trigger("click");
    await wrapper.findAll(".marker-toggle")[5].trigger("click");
    await submit().trigger("click");
    await flushPromises();
    expect(exports).toHaveLength(1);
    expect(exports[0]).toMatchObject({
      signatures: ["doc-hash"], segments: [[1, 3]], excluded_pages: [0, 2, 4, 5], output_dir: "C:/out",
    });
  });

  it("asks before saving an unmarked document intact and blocks exports when every page is excluded", async () => {
    const { submit, exports } = review({ initialMarkers: [] });
    await submit().trigger("click");
    expect(dialogState.title).toBe("没有分隔标记");
    resolveDialog(false);
    await flushPromises();
    expect(exports).toHaveLength(0);
    await submit().trigger("click");
    resolveDialog(true);
    await flushPromises();
    expect(exports[0].segments).toEqual([[0, 1, 2, 3, 4, 5]]);
    const excluded = review({ total: 2, initialMarkers: [0, 1], options: { exclude_marker_page: true } });
    expect(excluded.submit().element.disabled).toBe(true);
    expect(excluded.wrapper.text()).toContain("已排除全部页面");
  });

  it("locks the whole action before the directory picker opens and uses the newly authorized path", async () => {
    const { wrapper, submit, pick, exports } = review({ outputNeedsSelection: true });
    let choose!: (path: string) => void;
    pick.mockReturnValueOnce(new Promise(resolve => { choose = resolve; }));
    const button = submit().element;
    button.click();
    button.click();
    await nextTick();
    expect(pick).toHaveBeenCalledTimes(1);
    expect(wrapper.get<HTMLButtonElement>(".merge-segments").element.disabled).toBe(true);
    expect(wrapper.findAll<HTMLButtonElement>(".policy-switch button").every(el => el.element.disabled)).toBe(true);
    choose("C:/selected");
    await flushPromises();
    expect(exports).toHaveLength(1);
    expect(exports[0].output_dir).toBe("C:/selected");
    expect(wrapper.emitted("busy")).toEqual([[true], [false]]);
    expect(wrapper.get(".review-summary").text()).toContain("已输出 3 份");
  });

  it("submits the chosen exclusion policy and reports every transition between review and results", async () => {
    const { wrapper, submit, exports, revealDocument } = review();
    await wrapper.get("#scan-prefix").setValue("经办件");
    expect(wrapper.emitted("update:prefix")).toEqual([["经办件"]]);
    await wrapper.setProps({ prefix: "经办件" });
    await wrapper.findAll(".policy-switch button")[2].trigger("click");
    await submit().trigger("click");
    await flushPromises();
    expect(exports[0]).toMatchObject({ filename: "经办件", segments: [[1], [3], [5]], excluded_pages: [0, 2, 4] });
    expect(wrapper.get("h3").text()).toBe("导出完成");
    await wrapper.get(".scan-destination button").trigger("click");
    expect(revealDocument).toHaveBeenCalledWith("C:/verified/0.pdf");
    expect(wrapper.get(".review-header-actions .btn-primary").text()).toBe("拆分下一份 PDF");
    await wrapper.get(".review-header-actions .btn-primary").trigger("click");
    expect(wrapper.emitted("next")).toHaveLength(1);
    await wrapper.get(".review-header-actions button").trigger("click");
    expect(wrapper.get("h3").text()).toBe("分段复核");
    await wrapper.get(".review-header-actions button").trigger("click");
    expect(wrapper.get("h3").text()).toBe("导出完成");
    await wrapper.setProps({ options: { marker_as_first_page: false } });
    expect(wrapper.find(".review-results-section").exists()).toBe(false);
    expect(wrapper.emitted("resultVisible")).toEqual([[true], [false], [true], [false]]);
  });

  it("invalidates pending directory selection when the policy changes externally", async () => {
    const { wrapper, submit, pick, exports, last } = review({ outputDir: "" });
    let choose!: (path: string) => void;
    pick.mockReturnValueOnce(new Promise(resolve => { choose = resolve; }));
    await submit().trigger("click");
    await wrapper.setProps({ options: { exclude_marker_page: true } });
    choose("C:/verified");
    await flushPromises();
    expect(exports).toHaveLength(0);
    expect(wrapper.get(".review-export [role=alert]").text()).toContain("复核内容已变化");
    expect(last()).toEqual({ markers: [0, 2, 4], segments: [[1], [3], [5]] });
    await submit().trigger("click");
    await flushPromises();
    expect(exports[0]).toMatchObject({ segments: [[1], [3], [5]], excluded_pages: [0, 2, 4] });
  });

  it("does not export a stale selection if an input changes while a dialog is open", async () => {
    const { wrapper, submit, pick, exports } = review({ outputDir: "" });
    let choose!: (path: string) => void;
    pick.mockReturnValueOnce(new Promise(resolve => { choose = resolve; }));
    await submit().trigger("click");
    await wrapper.setProps({ unavailable: true });
    choose("C:/verified");
    await flushPromises();
    expect(exports).toHaveLength(0);
    expect(wrapper.get(".review-export [role=alert]").text()).toContain("复核内容已变化");
  });

  it("preserves an unavailable OCR selection until deliberately unchecked and still allows ordinary output", async () => {
    const { wrapper, submit, exports } = review({ ocr: true, ocrSupport: { available: false, message: "缺少模型。" } });
    expect(submit().element.disabled).toBe(true);
    expect(wrapper.text()).toContain("缺少模型");
    const ocr = wrapper.findAll<HTMLInputElement>(".review-export input[type=checkbox]")[1];
    await ocr.setValue(false);
    expect(wrapper.emitted("update:ocr")).toEqual([[false]]);
    await wrapper.setProps({ ocr: false });
    expect(ocr.element.disabled).toBe(true);
    await submit().trigger("click");
    await flushPromises();
    expect(exports[0].ocr).toBe(false);
  });

  it("keeps the review editable after failure and accurately reports cancelled outputs", async () => {
    const { wrapper, submit, respond } = review();
    respond.mockImplementationOnce(() => { throw new Error("原文件已变化"); });
    await submit().trigger("click");
    await flushPromises();
    expect(wrapper.get(".review-export [role=alert]").text()).toContain("原文件已变化");
    expect(submit().element.disabled).toBe(false);
    respond.mockReturnValueOnce({ cancelled: true, errors: [], output_files: ["C:/verified/1.pdf"] });
    await submit().trigger("click");
    await flushPromises();
    expect(wrapper.get(".review-results-section").text()).toContain("已保留 1 份");
    expect(wrapper.get(".review-results-section").text()).not.toContain("已输出 1 份");
  });

  it("reports a partial result if the worker returned fewer files than expected without an explicit error", async () => {
    const { wrapper, submit, respond } = review();
    respond.mockReturnValueOnce({ cancelled: false, errors: [], output_files: ["C:/verified/first.pdf"] });
    await submit().trigger("click");
    await flushPromises();
    expect(wrapper.get(".review-results-section").text()).toContain("预计导出 3 份，实际返回 1 份");
    expect(wrapper.get(".review-summary").text()).not.toContain("已输出");
  });

  it("copies full scan export report via desktopAPI.copyText including suspect, failed, pending segments and handles failure", async () => {
    const copyText = vi.fn(async (_text: string) => {});
    const { wrapper, submit, respond } = review({
      options: { max_segment_pages: 1 },
    });
    vi.stubGlobal("desktopAPI", { ...window.desktopAPI, copyText });
    respond.mockReturnValueOnce({
      cancelled: false,
      errors: ["磁盘空间不足"],
      warnings: ["保留已写入文件"],
      output_files: ["C:/verified/part1.pdf"],
    });
    await submit().trigger("click");
    await flushPromises();

    const copyBtn = wrapper.findAll("button").find(b => b.text() === "复制结果");
    expect(copyBtn).toBeDefined();
    await copyBtn!.trigger("click");
    await flushPromises();
    expect(copyText).toHaveBeenCalledTimes(1);
    const report = String(copyText.mock.calls[0][0]);
    expect(report).toContain("生成文件：1");
    expect(report).toContain("总页数：6");
    expect(report).toContain("标记页：1, 3, 5");
    expect(report).toContain("写入失败：磁盘空间不足");
    expect(report).toContain("保留已写入文件");
    expect(report).toContain("疑似漏检：第 1 段，第 1-2 页，共 2 页");
    expect(report).toContain("失败分段：第 2 段，第 3-4 页");
    expect(report).toContain("待处理分段：第 3 段，第 5-6 页");
    expect(report).toContain("C:/verified/part1.pdf");
    expect(wrapper.text()).toContain("结果已复制");

    copyText.mockRejectedValueOnce(new Error("clipboard denied"));
    await copyBtn!.trigger("click");
    await flushPromises();
    expect(copyText).toHaveBeenCalledTimes(2);
  });
});
