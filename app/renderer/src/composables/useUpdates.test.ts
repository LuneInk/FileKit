import { mount } from "@vue/test-utils";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AppPackageType, AppUpdateStatus } from "../env";
import App from "../App.vue";
import { toastState, useToast } from "./useToast";

const cleanup = new Set<() => void>();
beforeEach(() => {
  vi.useFakeTimers();
  for (const name of ["localStorage", "sessionStorage"]) {
    const items = new Map<string, string>();
    vi.stubGlobal(name, {
      get length() { return items.size; },
      key: (index: number) => [...items.keys()][index] ?? null,
      getItem: (key: string) => items.get(key) ?? null,
      setItem: (key: string, value: string) => items.set(key, value),
      removeItem: (key: string) => items.delete(key),
    });
  }
});
afterEach(() => {
  for (const unmount of cleanup) unmount();
  cleanup.clear();
  const toast = useToast();
  for (const item of [...toastState.items]) toast.dismiss(item.id);
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

async function start(kind: AppPackageType = "installer", initial?: AppUpdateStatus["state"]) {
  const base: AppUpdateStatus = {
    state: initial ?? (kind === "installer" ? "idle" : "unsupported"),
    supported: kind === "installer", current: "3.0.0", portable: kind === "portable", packageType: kind,
  };
  const unsubscribe = vi.fn();
  const update = {
    getStatus: vi.fn(async () => base),
    onStatus: vi.fn(() => unsubscribe),
    check: vi.fn(async (): Promise<AppUpdateStatus> => ({
      ...base, state: "available", latest: "3.0.1", url: "https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1",
    })),
    download: vi.fn(),
    install: vi.fn(),
  };
  const openExternal = vi.fn();
  vi.stubGlobal("desktopAPI", { update, openExternal });
  const view = mount(App, { global: { stubs: {
    PdfWorkbenchPanel: true, TaskCenterPanel: true, PdfSplitPanel: true, RenamePanel: true,
    ScanSplitPanel: true, AppDialogHost: true, ToastHost: true, StatusBar: true,
  } } });
  const close = () => {
    view.unmount();
    cleanup.delete(close);
  };
  cleanup.add(close);
  const settings = () => view.get('button[aria-label="设置"]').trigger("click");
  const open = async () => {
    await settings();
    await view.get("#settings-updates-tab").trigger("click");
  };
  await vi.advanceTimersByTimeAsync(0);
  return { view, close, update, settings, open, unsubscribe, openExternal };
}

describe("startup update settings", () => {
  it.each(["installer", "portable", "archive"] as const)("checks %s once and routes the notice without downloading", async kind => {
    const { view, update, settings, close, unsubscribe, openExternal } = await start(kind);
    expect(update.check).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5200);
    expect(update.check).toHaveBeenCalledTimes(1);
    expect(view.find(".update-dot").exists()).toBe(true);
    expect(toastState.items.at(-1)?.message).toContain("3.0.1");
    await settings();
    expect(view.find(".update-dot").exists()).toBe(false);
    expect(view.get("#settings-updates-panel").text()).toContain("3.0.1");
    const action = view.get(".release-actions button");
    expect(action.text()).toBe(kind === "installer" ? "立即下载" : "打开发布页");
    if (kind !== "installer") {
      await action.trigger("click");
      expect(openExternal).toHaveBeenCalledWith("https://github.com/LuneInk/file-toolbox/releases/tag/v3.0.1");
    }
    expect(update.download).not.toHaveBeenCalled();
    expect(update.install).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(60000);
    expect(update.check).toHaveBeenCalledTimes(1);
    expect(update.onStatus).toHaveBeenCalledTimes(1);
    close();
    expect(unsubscribe).toHaveBeenCalledTimes(1);
  });

  it("persists opt-out across restarts and still allows a manual check", async () => {
    const first = await start();
    await first.open();
    const toggle = first.view.get('#startup-updates');
    expect(toggle.attributes("aria-checked")).toBe("true");
    await toggle.trigger("click");
    await vi.advanceTimersByTimeAsync(8000);
    expect(first.update.check).not.toHaveBeenCalled();
    first.close();
    const next = await start();
    await vi.advanceTimersByTimeAsync(8000);
    expect(next.update.check).not.toHaveBeenCalled();
    await next.open();
    expect(next.view.get('#startup-updates').attributes("aria-checked")).toBe("false");
    await next.view.get(".updates-section .app-brand button").trigger("click");
    expect(next.update.check).toHaveBeenCalledTimes(1);
    await next.view.get('#startup-updates').trigger("click");
    await vi.advanceTimersByTimeAsync(8000);
    expect(next.update.check).toHaveBeenCalledTimes(1);
    next.close();
    const restored = await start();
    await vi.advanceTimersByTimeAsync(8000);
    expect(restored.update.check).toHaveBeenCalledTimes(1);
  });

  it("skips development, active downloads and disposed windows", async () => {
    for (const make of [() => start("development"), () => start("installer", "downloaded"), () => start("installer", "downloading")]) {
      const app = await make();
      await vi.advanceTimersByTimeAsync(8000);
      expect(app.update.check).not.toHaveBeenCalled();
      app.close();
    }
    const closed = await start();
    closed.close();
    await vi.advanceTimersByTimeAsync(8000);
    expect(closed.update.check).not.toHaveBeenCalled();
  });

  it("coalesces an early manual check with startup, including the About shortcut", async () => {
    const { settings, view, update } = await start();
    await settings();
    await view.get("#settings-about-tab").trigger("click");
    await view.get(".about-version-bar button").trigger("click");
    await vi.advanceTimersByTimeAsync(8000);
    expect(update.check).toHaveBeenCalledTimes(1);
    expect(view.find(".update-dot").exists()).toBe(false);
    expect(view.get("#settings-updates-panel").text()).toContain("3.0.1");
  });

  it("does not interrupt work offline, and exposes a manual fallback in settings", async () => {
    const { view, update, open, openExternal } = await start();
    update.check.mockRejectedValueOnce(new Error("离线"));
    await vi.advanceTimersByTimeAsync(8000);
    expect(toastState.items).toHaveLength(0);
    expect(view.find(".update-dot").exists()).toBe(false);
    await open();
    expect(view.get('[role="alert"]').text()).toContain("离线");
    await view.get(".release-actions button").trigger("click");
    expect(openExternal).toHaveBeenCalledWith("https://github.com/LuneInk/file-toolbox/releases");
  });
});
