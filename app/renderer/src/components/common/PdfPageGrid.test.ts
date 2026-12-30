import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { describe, expect, it, vi } from "vitest";
import PdfPageGrid from "./PdfPageGrid.vue";
import type { EngineNotificationPayload, PdfSource, PdfToolOptions } from "../../../../shared/api-types";
import type { WorkPage } from "../../pdf-workbench";

const sources: PdfSource[] = [
  { path: "C:/docs/a.pdf", name: "a.pdf", kind: "pdf", page_count: 30, size: 1024, signature: "sig-a", pages: [] },
];
const pages: WorkPage[] = Array.from({ length: 30 }, (_, index) => ({
  uid: `0:${index}`,
  source: 0,
  index,
  rotation: 0,
}));

function controlledPreviews() {
  const listeners = new Set<(event: EngineNotificationPayload) => void>();
  const pending: { page: number; finish: (error?: string) => void }[] = [];
  const cancel = vi.fn(async () => ({ cancelled: true }));
  vi.stubGlobal("engine", {
    cancelTask: cancel,
    onNotification(callback: (event: EngineNotificationPayload) => void) {
      listeners.add(callback);
      return () => listeners.delete(callback);
    },
    pdfTools: {
      async run(_action: string, _files: string[], options: PdfToolOptions, id: string) {
        const items = options.pages!;
        const finish = (error?: string) => {
          const thumbnails = items.map(page => ({ data_url: `data:image/png;base64,page${page.index}` }));
          const result = error ? undefined : { thumbnails };
          listeners.forEach(notify => notify({ method: "task.complete", params: { task_id: id, ok: !error, result, error } }));
        };
        if (options.thumbnail_size === 1400) pending.push({ page: items[0].index, finish });
        else queueMicrotask(() => finish());
        return { task_id: id };
      },
    },
  });
  return { pending, cancel, listeners };
}

describe("PdfPageGrid", () => {
  it.each([true, false])("coalesces rapid page changes without displaying a stale preview (selectable=%s)", async selectable => {
    const { pending, listeners } = controlledPreviews();
    const wrapper = mount(PdfPageGrid, { props: { sources, pages, selectable, rotatable: selectable } });
    try {
      await flushPromises();
      await wrapper.get(selectable ? ".zoom-trigger" : ".thumbnail").trigger("click");
      await flushPromises();
      const dialog = wrapper.get("dialog");
      await dialog.trigger("keydown", { key: "ArrowRight" });
      await dialog.trigger("keydown", { key: "ArrowRight" });
      expect(dialog.text()).toContain("第 3 / 30 页");
      expect(pending.map(page => page.page)).toEqual([0]);
      pending[0].finish("旧请求已取消");
      await flushPromises();
      expect(pending.map(page => page.page)).toEqual([0, 2]);
      expect(dialog.text()).not.toContain("旧请求已取消");
      pending[1].finish();
      await flushPromises();
      expect(dialog.get("img").attributes("src")).toContain("page2");
      expect(listeners.size).toBe(0);
    } finally {
      wrapper.unmount();
      vi.unstubAllGlobals();
    }
  });

  it("lets a failed detail preview retry and drops queued work when closed", async () => {
    const { pending, listeners, cancel } = controlledPreviews();
    const wrapper = mount(PdfPageGrid, { props: { sources, pages, selectable: false } });
    try {
      await wrapper.get(".thumbnail").trigger("click");
      await flushPromises();
      const dialog = wrapper.get("dialog");
      pending[0].finish("当前页预览失败");
      await flushPromises();
      expect(dialog.text()).toContain("当前页预览失败");
      await dialog.get(".large-page button").trigger("click");
      await flushPromises();
      await dialog.trigger("keydown", { key: "ArrowRight" });
      await dialog.trigger("cancel");
      pending[1].finish();
      await flushPromises();
      expect(pending.map(page => page.page)).toEqual([0, 0]);
      expect(cancel).toHaveBeenCalledTimes(1);
      expect(listeners.size).toBe(0);
      expect(dialog.find("img").exists()).toBe(false);
    } finally {
      wrapper.unmount();
      vi.unstubAllGlobals();
    }
  });

  it("refreshes a changed source, closes an unavailable page and releases listeners on unmount", async () => {
    const { pending, listeners } = controlledPreviews();
    const wrapper = mount(PdfPageGrid, { props: { sources, pages, selectable: false } });
    try {
      await wrapper.get(".thumbnail").trigger("click");
      await flushPromises();
      pending[0].finish();
      await flushPromises();
      await wrapper.setProps({ sources: [{ ...sources[0], signature: "updated" }] });
      await flushPromises();
      expect(pending.map(p => p.page)).toEqual([0, 0]);
      expect(wrapper.find("dialog img").exists()).toBe(false);
      await wrapper.setProps({ unavailableSources: [0] });
      pending[1].finish();
      await flushPromises();
      expect(wrapper.find("dialog[open]").exists()).toBe(false);
      await wrapper.setProps({ unavailableSources: [] });
      await wrapper.get(".thumbnail").trigger("click");
      await flushPromises();
      await wrapper.get("dialog").trigger("keydown", { key: "ArrowRight" });
    } finally {
      wrapper.unmount();
      vi.unstubAllGlobals();
    }
    await flushPromises();
    expect(listeners.size).toBe(0);
    expect(pending.map(p => p.page)).toEqual([0, 0, 0]);
  });

  it("supports switching batch page size while chunking thumbnail requests to 24 pages max", async () => {
    const listeners = new Set<(event: EngineNotificationPayload) => void>();
    const requestSizes: number[] = [];
    vi.stubGlobal("engine", {
      cancelTask: vi.fn(async () => ({ cancelled: true })),
      onNotification(callback: (event: EngineNotificationPayload) => void) {
        listeners.add(callback);
        return () => listeners.delete(callback);
      },
      pdfTools: {
        async run(_action: string, _files: string[], options: PdfToolOptions, id: string) {
          const items = options.pages!;
          requestSizes.push(items.length);
          const error = items.length > 24 ? "每批缩略图最多 24 页，高清预览每次只处理一页" : undefined;
          const thumbnails = items.map(page => ({ data_url: `data:image/png;base64,page${page.index}` }));
          queueMicrotask(() => {
            listeners.forEach(notify => notify({
              method: "task.complete",
              params: { task_id: id, ok: !error, result: error ? undefined : { thumbnails }, error },
            }));
          });
          return { task_id: id };
        },
      },
    });
    const manySources: PdfSource[] = [
      { path: "C:/docs/big.pdf", name: "big.pdf", kind: "pdf", page_count: 50, size: 2048, signature: "sig-big", pages: [] },
    ];
    const manyPages: WorkPage[] = Array.from({ length: 50 }, (_, index) => ({
      uid: `0:${index}`,
      source: 0,
      index,
      rotation: 0,
    }));
    const wrapper = mount(PdfPageGrid, {
      props: { sources: manySources, pages: manyPages, rotatable: true },
    });
    try {
      await flushPromises();
      expect(wrapper.findAll(".page-card").length).toBe(12);

      const size48Btn = wrapper.findAll(".density-btn").find((b) => b.text() === "48");
      expect(size48Btn).toBeDefined();
      await size48Btn!.trigger("click");
      await flushPromises();
      expect(wrapper.findAll(".page-card").length).toBe(48);
      expect(wrapper.find(".grid-error").exists()).toBe(false);
      expect(requestSizes.every((size) => size <= 24)).toBe(true);
      // 12 initially + 36 remaining chunked as 24 + 12
      expect(requestSizes).toEqual([12, 24, 12]);
      expect(wrapper.findAll(".page-card img").length).toBe(48);
    } finally {
      wrapper.unmount();
      vi.unstubAllGlobals();
    }
  });

  it("selects on single thumbnail click when selectable and opens lightbox with prev/next/rotate", async () => {
    const wrapper = mount(PdfPageGrid, {
      props: { sources, pages: pages.slice(0, 3), rotatable: true },
    });
    const dialogEl = wrapper.find("dialog").element as HTMLDialogElement;
    dialogEl.showModal = vi.fn(() => {
      dialogEl.setAttribute("open", "");
    });
    dialogEl.close = vi.fn(() => {
      dialogEl.removeAttribute("open");
    });

    await wrapper.find(".thumbnail").trigger("click");
    expect(wrapper.emitted("select")?.[0]).toEqual(["0:0", false]);

    await wrapper.find(".zoom-trigger").trigger("click");
    await nextTick();
    expect(dialogEl.showModal).toHaveBeenCalledTimes(1);
    expect(wrapper.find(".lightbox-meta").text()).toContain("第 1 / 3 页");

    await wrapper.find('button[aria-label="下一页"]').trigger("click");
    await nextTick();
    expect(wrapper.find(".lightbox-meta").text()).toContain("第 2 / 3 页");

    await wrapper.find('button[title="旋转 90° (R)"]').trigger("click");
    expect(wrapper.emitted("rotate-page")?.[0]).toEqual(["0:1"]);

    await wrapper.find("dialog").trigger("keydown", { key: "ArrowLeft" });
    await nextTick();
    expect(wrapper.find(".lightbox-meta").text()).toContain("第 1 / 3 页");

    wrapper.unmount();
  });
});
