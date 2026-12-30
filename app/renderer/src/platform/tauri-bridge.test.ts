import { describe, expect, it, vi } from "vitest";
import { createTauriBridge, normalizeTauriError } from "./tauri-bridge";
import type { WorkspaceState } from "../../../shared/workspace-types";

describe("createTauriBridge", () => {
  function setup() {
    const listeners = new Map<string, (event: { payload: unknown }) => void>();
    const unlistenFns = new Map<string, ReturnType<typeof vi.fn>>();
    const invoke = vi.fn(async (command: string, args?: Record<string, unknown>) => ({
      command,
      args,
    }));
    const listen = vi.fn(async (event: string, handler: (event: { payload: unknown }) => void) => {
      listeners.set(event, handler);
      const unlisten = vi.fn();
      unlistenFns.set(event, unlisten);
      return unlisten;
    });
    const bridge = createTauriBridge({
      invoke: invoke as never,
      listen: listen as never,
    });
    return { bridge, invoke, listen, listeners, unlistenFns };
  }

  it("passes reference identities separately from the source signature", async () => {
    const { bridge, invoke } = setup();
    const params = {
      pdfPath: "input.pdf", referenceImagePath: "template.png", referenceSignature: "image-v1",
      fileSignature: "document-v2", options: {},
    };
    await bridge.engine.scanSplit.previewReference(params.referenceImagePath, { verifyOnly: true, referenceSignature: "image-v1" });
    expect(invoke).toHaveBeenLastCalledWith("engine_call", {
      method: "scan_split.preview_reference",
      params: expect.objectContaining({ verify_only: true, reference_signature: "image-v1", show_keypoints: false }),
    });
    await bridge.engine.scanSplit.scanOnly({ ...params, pageLimit: 17 });
    expect(invoke).toHaveBeenLastCalledWith("engine_call", {
      method: "scan_split.scan_only",
      params: expect.objectContaining({ reference_signature: "image-v1", file_signature: "document-v2", page_limit: 17 }),
    });
  });

  it("keeps one engine subscription while task listeners join and leave", async () => {
    const { bridge, listen, listeners, unlistenFns } = setup();
    const app = vi.fn();
    const task = vi.fn();
    const stopApp = bridge.engine.onNotification(app);
    const stopTask = bridge.engine.onNotification(task);
    await Promise.resolve();
    const emit = listeners.get("engine-notification")!;
    emit({ payload: { method: "task.complete", params: {} } });
    stopTask();
    stopTask();
    emit({ payload: { method: "engine.status", params: { status: "ready" } } });
    expect(app).toHaveBeenCalledTimes(2);
    expect(task).toHaveBeenCalledTimes(1);
    expect(listen.mock.calls.filter(([name]) => name === "engine-notification")).toHaveLength(1);
    expect(unlistenFns.get("engine-notification")).not.toHaveBeenCalled();
    stopApp();
    emit({ payload: { method: "engine.status", params: { status: "error" } } });
    expect(app).toHaveBeenCalledTimes(2);
  });

  it("forwards workspace persistence and close-flush handshake commands", async () => {
    const { bridge, invoke, listeners } = setup();
    const state: WorkspaceState = {
      version: 1,
      sources: [],
      pages: [],
      settings: { filename: "demo" },
    };

    await bridge.desktop.workspace.load("workbench");
    await bridge.desktop.workspace.save("workbench", state);
    await bridge.desktop.workspace.clear("scan");
    await bridge.desktop.workspace.flush();
    await bridge.desktop.workspace.relocate("workbench", 2);

    expect(invoke).toHaveBeenCalledWith("workspace_load", { scope: "workbench" });
    expect(invoke).toHaveBeenCalledWith("workspace_save", {
      scope: "workbench",
      statePayload: state,
    });
    expect(invoke).toHaveBeenCalledWith("workspace_clear", { scope: "scan" });
    expect(invoke).toHaveBeenCalledWith("workspace_flush", undefined);
    expect(invoke).toHaveBeenCalledWith("workspace_relocate", {
      scope: "workbench",
      sourceIndex: 2,
    });

    const onFlush = vi.fn();
    const unsub = bridge.desktop.workspace.onFlushRequested(onFlush);
    await Promise.resolve();
    listeners.get("workspace-flush-requested")?.({ payload: "tok-123" });
    expect(onFlush).toHaveBeenCalledWith("tok-123");

    bridge.desktop.workspace.flushed("tok-123");
    expect(invoke).toHaveBeenCalledWith("workspace_flushed", {
      token: "tok-123",
      error: undefined,
    });
    unsub();
  });

  it("forwards task center, pdfTools, presets, history, and cancellation commands", async () => {
    const { bridge, invoke } = setup();

    await bridge.engine.tasks.list();
    await bridge.engine.tasks.pause("t1");
    await bridge.engine.tasks.resume("t1");
    await bridge.engine.tasks.retry("t1");
    await bridge.engine.tasks.reveal("t1");
    await bridge.engine.pdfTools.run("ocr", ["C:\\a.pdf"], { language: "chi_sim+eng" }, "job-1");
    await bridge.engine.presets.list("workbench");
    await bridge.engine.presets.save("workbench", "发票归档", { dpi: 150 });
    await bridge.engine.presets.delete("workbench", "p1");
    await bridge.engine.cancelTask("job-1");
    await bridge.engine.history.get(50, { currentSession: false, operationType: "pdf_tools" });
    await bridge.engine.history.clear();

    expect(invoke).toHaveBeenCalledWith("engine_call", { method: "tasks.list", params: {} });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "task.pause",
      params: { task_id: "t1" },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "task.resume",
      params: { task_id: "t1" },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "tasks.retry",
      params: { task_id: "t1" },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "tasks.reveal",
      params: { task_id: "t1" },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "pdf_tools.run",
      params: {
        action: "ocr",
        files: ["C:\\a.pdf"],
        options: { language: "chi_sim+eng" },
        task_id: "job-1",
      },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "presets.save",
      params: { scope: "workbench", name: "发票归档", settings: { dpi: 150 } },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", {
      method: "history.get",
      params: {
        count: 50,
        operation_type: "pdf_tools",
        current_session: false,
        session_id: undefined,
      },
    });
    expect(invoke).toHaveBeenCalledWith("engine_call", { method: "history.clear", params: {} });
  });

  it("forwards update lifecycle, document actions, file dialogs, and native drops", async () => {
    const { bridge, invoke, listeners } = setup();

    await bridge.desktop.update.getStatus();
    await bridge.desktop.update.check();
    await bridge.desktop.update.download();
    await bridge.desktop.update.install();
    await bridge.desktop.openExternal("https://github.com/LuneInk/file-toolbox");
    await bridge.desktop.openDataDir();
    await bridge.desktop.openDocument("C:\\out\\a.pdf");
    await bridge.desktop.revealDocument("C:\\out\\a.pdf");
    await bridge.desktop.copyText("hello");
    await bridge.desktop.saveTextCopy("C:\\out\\a.txt");
    await bridge.desktop.saveFile({ content: "log", defaultName: "log.txt" });
    await bridge.desktop.readDirFiles("C:\\dir", [".pdf"]);
    await bridge.desktop.getFilePreviewUrl("C:\\img.png");
    await bridge.desktop.setWindowTheme?.("dark");

    expect(invoke).toHaveBeenCalledWith("update_get_status", undefined);
    expect(invoke).toHaveBeenCalledWith("update_check", undefined);
    expect(invoke).toHaveBeenCalledWith("update_download", undefined);
    expect(invoke).toHaveBeenCalledWith("update_install", undefined);
    expect(invoke).toHaveBeenCalledWith("document_open", { path: "C:\\out\\a.pdf" });
    expect(invoke).toHaveBeenCalledWith("document_reveal", { path: "C:\\out\\a.pdf" });
    expect(invoke).toHaveBeenCalledWith("clipboard_write_text", { text: "hello" });
    expect(invoke).toHaveBeenCalledWith("document_save_text_copy", { path: "C:\\out\\a.txt" });
    expect(invoke).toHaveBeenCalledWith("read_dir_files", { dirPath: "C:\\dir", exts: [".pdf"] });
    expect(invoke).toHaveBeenCalledWith("get_file_preview_url", { filePath: "C:\\img.png" });
    expect(invoke).toHaveBeenCalledWith("set_window_theme", { theme: "dark" });

    const onUpdate = vi.fn();
    const unsubUpdate = bridge.desktop.update.onStatus(onUpdate);
    const onDrop = vi.fn();
    const unsubDrop = bridge.desktop.onFileDrop?.(onDrop);
    const onDragState = vi.fn();
    const unsubDragState = bridge.desktop.onFileDragState?.(onDragState);
    await Promise.resolve();

    listeners.get("app-update-status")?.({ payload: { state: "available", latest: "2.8.0" } });
    listeners.get("desktop-file-drag-enter")?.({ payload: true });
    listeners.get("desktop-file-drop")?.({ payload: ["C:\\dropped.pdf"] });
    listeners.get("desktop-file-drag-leave")?.({ payload: false });

    expect(onUpdate).toHaveBeenCalledWith({ state: "available", latest: "2.8.0" });
    expect(onDrop).toHaveBeenCalledWith(["C:\\dropped.pdf"]);
    expect(onDragState).toHaveBeenNthCalledWith(1, true);
    expect(onDragState).toHaveBeenNthCalledWith(2, false);
    unsubUpdate();
    unsubDrop?.();
    unsubDragState?.();
  });

  it("normalizes structured Rust DesktopError objects into readable Error instances", async () => {
    const bridge = createTauriBridge({
      invoke: vi.fn(async () => {
        throw { code: "PATH_NOT_AUTHORIZED", message: "路径尚未授权" };
      }) as never,
      listen: vi.fn(async () => vi.fn()) as never,
    });

    await expect(bridge.engine.ping()).rejects.toMatchObject({
      message: "路径尚未授权",
      code: "PATH_NOT_AUTHORIZED",
    });

    const normalized = normalizeTauriError({ code: "TEST", message: "可读错误" });
    expect(normalized).toBeInstanceOf(Error);
    expect(String(normalized)).toContain("可读错误");
  });
});
