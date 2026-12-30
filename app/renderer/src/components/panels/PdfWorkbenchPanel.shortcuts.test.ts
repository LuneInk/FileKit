import { mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { describe, expect, it } from "vitest";
import PdfWorkbenchPanel from "./PdfWorkbenchPanel.vue";

describe("PdfWorkbenchPanel keyboard shortcuts", () => {
  it("supports Ctrl+A, R, Delete, Ctrl+Z, Ctrl+Y and ignores shortcuts inside inputs", async () => {
    const wrapper = mount(PdfWorkbenchPanel, {
      attachTo: document.body,
    });
    const vm = wrapper.vm as unknown as {
      sources: unknown[];
      pages: { uid: string; source: number; index: number; rotation: number }[];
      selected: string[];
      edit: (next: { uid: string; source: number; index: number; rotation: number }[]) => void;
    };

    vm.edit([
      { uid: "0:0", source: 0, index: 0, rotation: 0 },
      { uid: "0:1", source: 0, index: 1, rotation: 0 },
    ]);
    await nextTick();

    // Ctrl+A selects all shown pages
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, cancelable: true }));
    await nextTick();
    expect(vm.selected).toEqual(["0:0", "0:1"]);

    // R rotates selected pages by 90 deg
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "r", cancelable: true }));
    await nextTick();
    expect(vm.pages.map((p) => p.rotation)).toEqual([90, 90]);

    // Shortcuts dispatched from an input element are ignored
    const input = document.createElement("input");
    document.body.appendChild(input);
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true }));
    await nextTick();
    expect(vm.pages.length).toBe(2);
    input.remove();

    // Delete removes selected pages
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", cancelable: true }));
    await nextTick();
    expect(vm.pages.length).toBe(0);

    // Ctrl+Z restores deleted pages
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "z", ctrlKey: true, cancelable: true }));
    await nextTick();
    expect(vm.pages.length).toBe(2);

    // Ctrl+Y reapplies deletion
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "y", ctrlKey: true, cancelable: true }));
    await nextTick();
    expect(vm.pages.length).toBe(0);

    wrapper.unmount();
  });
});
