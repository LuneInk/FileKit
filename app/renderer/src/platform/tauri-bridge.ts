import type {
  AppUpdateStatus,
  DesktopAPI,
  EngineAPI,
  EngineNotificationPayload,
  ExecuteSummary,
  OcrStatus,
  PdfSplitConfig,
  PdfSplitPlan,
  PdfSplitPreviewMany,
  PdfToolAction,
  PdfToolOptions,
  PresetScope,
  RenamePreviewItem,
  RenameRule,
  SavedPreset,
  ScanRequest,
  UndoResult,
} from "../../../shared/api-types";
import type { FileAccessResult, FilePathStat } from "../../../shared/ipc-types";
import type { TaskRecord } from "../../../shared/task-types";
import type { WorkspaceLoadResult, WorkspaceScope, WorkspaceState } from "../../../shared/workspace-types";

type InvokeFn = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
type ListenFn = <T>(
  event: string,
  handler: (event: { payload: T }) => void,
) => Promise<() => void>;

type EngineStatusResponse = {
  status: "starting" | "ready" | "error";
  error?: string;
};

export function normalizeTauriError(error: unknown): Error {
  if (error instanceof Error) return error;
  if (typeof error === "string") return new Error(error);
  if (error && typeof error === "object" && "message" in error) {
    const record = error as { code?: unknown; message?: unknown };
    const normalized = new Error(String(record.message || "桌面操作失败")) as Error & {
      code?: string;
    };
    if (typeof record.code === "string") {
      normalized.code = record.code;
    }
    return normalized;
  }
  return new Error(String(error));
}

function scanParameters(request: ScanRequest) {
  return {
    pdf_path: request.pdfPath,
    ...(request.fileSignature ? { file_signature: request.fileSignature } : {}),
    reference_image_path: request.referenceImagePath,
    ...(request.referenceSignature ? { reference_signature: request.referenceSignature } : {}),
    options: request.options,
    task_id: request.taskId,
  };
}

export function createTauriBridge(deps: {
  invoke: InvokeFn;
  listen: ListenFn;
}): { engine: EngineAPI; desktop: DesktopAPI; ready: Promise<unknown> } {
  const { invoke: rawInvoke, listen } = deps;

  const invoke = async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
    try {
      return await rawInvoke<T>(command, args);
    } catch (error) {
      throw normalizeTauriError(error);
    }
  };

  const engineCall = <T>(method: string, params: Record<string, unknown>): Promise<T> =>
    invoke<T>("engine_call", { method, params });

  function subscribe<T>(event: string, callback: (payload: T) => void): () => void {
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen<T>(event, (received) => {
      if (active) {
        callback(received.payload);
      }
    })
      .then((dispose) => {
        if (active) {
          unlisten = dispose;
        } else {
          dispose();
        }
      })
      .catch(() => {
        // Keep bridge usable if event subscription fails during teardown.
      });

    return () => {
      if (!active) return;
      active = false;
      unlisten?.();
    };
  }

  // Register once for this WebView, before a fast task can send its first event.
  // Removing an individual listener in Rust can race the next queued notification.
  const subscribers = new Set<(payload: EngineNotificationPayload) => void>();
  const ready = listen<EngineNotificationPayload>("engine-notification", ({ payload }) => {
    for (const receive of [...subscribers]) {
      if (!subscribers.has(receive)) continue;
      try { receive(payload); }
      catch (error) { console.error("Engine notification handler failed", error); }
    }
  });

  const engine: EngineAPI = {
    tasks: {
      list: () => engineCall<{ tasks: TaskRecord[]; storage_error?: string }>("tasks.list", {}),
      pause: (task_id: string) =>
        engineCall<{ task_id: string; state: string; paused: boolean }>("task.pause", { task_id }),
      resume: (task_id: string) =>
        engineCall<{ task_id: string; state: string; resumed: boolean }>("task.resume", { task_id }),
      retry: (task_id: string) =>
        engineCall<{ task_id: string; queued?: boolean; position?: number }>("tasks.retry", { task_id }),
      reveal: async (task_id: string) => {
        await engineCall<void>("tasks.reveal", { task_id });
      },
    },
    pdfTools: {
      ocrStatus: () => engineCall<OcrStatus>("pdf_tools.ocr_status", {}),
      run: (action: PdfToolAction, files: string[], options: PdfToolOptions, taskId: string) =>
        engineCall<{ task_id: string; queued?: boolean; position?: number }>("pdf_tools.run", {
          action,
          files,
          options,
          task_id: taskId,
        }),
    },
    presets: {
      list: (scope: PresetScope) => engineCall<SavedPreset[]>("presets.list", { scope }),
      save: (scope: PresetScope, name: string, settings: Record<string, unknown>) =>
        engineCall<SavedPreset>("presets.save", { scope, name, settings }),
      delete: (scope: PresetScope, id: string) =>
        engineCall<{ deleted: boolean }>("presets.delete", { scope, id }),
    },
    status: () => invoke<EngineStatusResponse>("engine_status"),
    ping: () => engineCall<{ pong: boolean }>("ping", {}),
    rename: {
      preview: (files: string[], rules: RenameRule[]) =>
        engineCall<RenamePreviewItem[]>("rename.preview", { files, rules }),
      execute: (
        files: string[],
        rules: RenameRule[],
        saveMethod: "copy" | "overwrite" = "copy",
        outputDir = "",
      ) =>
        engineCall<ExecuteSummary>("rename.execute", {
          files,
          rules,
          save_method: saveMethod,
          output_dir: outputDir,
        }),
      undo: (undoToken: string) =>
        engineCall<UndoResult>("rename.undo", { undo_token: undoToken }),
    },
    pdfSplit: {
      validate: (pdfPath: string, scanSource = false) =>
        engineCall<{ valid: boolean; message: string; page_count: number | null; signature?: string }>(
          "pdf_split.validate",
          { pdf_path: pdfPath, ...(scanSource ? { scan_source: true } : {}) },
        ),
      preview: (pdfPath: string, config: PdfSplitConfig) =>
        engineCall<PdfSplitPlan>("pdf_split.preview", { pdf_path: pdfPath, config }),
      previewMany: (pdfPaths: string[], config: PdfSplitConfig) =>
        engineCall<PdfSplitPreviewMany>("pdf_split.preview_many", { pdf_paths: pdfPaths, config }),
      executeAsync: (pdfPaths: string[], config: PdfSplitConfig, taskId?: string) =>
        engineCall<{ task_id: string; queued?: boolean; position?: number }>(
          "pdf_split.execute_async",
          {
            pdf_paths: pdfPaths,
            config,
            task_id: taskId,
          },
        ),
    },
    scanSplit: {
      previewReference: (referenceImagePath, opts) =>
        engineCall("scan_split.preview_reference", {
          reference_image_path: referenceImagePath,
          reference_page_index: opts?.referencePageIndex ?? 0,
          show_keypoints: opts?.showKeypoints ?? false,
          ...(opts?.verifyOnly ? { verify_only: true } : {}),
          ...(opts?.referenceSignature ? { reference_signature: opts.referenceSignature } : {}),
          nfeatures: opts?.nfeatures,
          roi: opts?.roi,
        }),
      probePage: (params) =>
        engineCall("scan_split.probe_page", { ...scanParameters(params), page_index: params.pageIndex }),
      scanOnly: (params) =>
        engineCall("scan_split.scan_only", { ...scanParameters(params), page_limit: params.pageLimit }),
      executeAsync: (params) =>
        engineCall("scan_split.execute_async", {
          ...scanParameters(params),
          output_dir: params.outputDir ?? "",
          prefix: params.prefix ?? "",
        }),
    },
    cancelTask: (taskId: string) =>
      engineCall<{ cancelled: boolean; task_id: string }>("task.cancel", { task_id: taskId }),
    history: {
      get: (count?: number, options: { operationType?: string; currentSession?: boolean; sessionId?: string } = {}) =>
        engineCall<{ records: unknown[]; session_id: string; storage_error?: string | null }>(
          "history.get",
          {
            count: count ?? 100,
            operation_type: options.operationType,
            current_session: options.currentSession ?? true,
            session_id: options.sessionId,
          },
        ),
      clear: () =>
        engineCall<{ cleared: boolean; session_id: string; error?: string }>("history.clear", {}),
    },
    onNotification: (callback: (payload: EngineNotificationPayload) => void) => {
      const receive = (payload: EngineNotificationPayload) => callback(payload);
      subscribers.add(receive);
      return () => { subscribers.delete(receive); };
    },
  };

  const desktop: DesktopAPI = {
    workspace: {
      load: (scope: WorkspaceScope) =>
        invoke<WorkspaceLoadResult>("workspace_load", { scope }),
      save: (scope: WorkspaceScope, state: WorkspaceState) =>
        invoke<{ savedAt: string }>("workspace_save", { scope, statePayload: state }),
      clear: (scope: WorkspaceScope) =>
        invoke<void>("workspace_clear", { scope }),
      flush: () => invoke<void>("workspace_flush"),
      relocate: (scope: WorkspaceScope, sourceIndex: number) =>
        invoke<WorkspaceLoadResult | null>("workspace_relocate", { scope, sourceIndex }),
      onFlushRequested: (callback: (token: string) => void) =>
        subscribe<string>("workspace-flush-requested", callback),
      flushed: (token: string, error?: string) => {
        void invoke<void>("workspace_flushed", { token, error }).catch(() => {});
      },
    },
    openFileDialog: (options) => invoke<string[]>("open_files", { options }),
    openDirectoryDialog: (options) =>
      invoke<string>("open_directory", { title: options?.title }),
    statPaths: (paths: string[]) =>
      invoke<FileAccessResult<FilePathStat>[]>("stat_paths", { paths }),
    readDirFiles: (dirPath: string, exts?: string[]) =>
      invoke<FileAccessResult<string[]>>("read_dir_files", { dirPath, exts }),
    getFilePreviewUrl: (filePath: string) =>
      invoke<FileAccessResult<string>>("get_file_preview_url", { filePath }),
    update: {
      getStatus: () => invoke<AppUpdateStatus>("update_get_status"),
      check: () => invoke<AppUpdateStatus>("update_check"),
      download: () => invoke<AppUpdateStatus>("update_download"),
      install: () =>
        invoke<{ accepted: boolean; status: AppUpdateStatus }>("update_install"),
      onStatus: (callback: (status: AppUpdateStatus) => void) =>
        subscribe<AppUpdateStatus>("app-update-status", callback),
    },
    openExternal: (url: string) => invoke<void>("open_external", { url }),
    openDataDir: () => invoke<string>("open_data_dir"),
    openDocument: (path: string) => invoke<void>("document_open", { path }),
    revealDocument: (path: string) => invoke<void>("document_reveal", { path }),
    copyText: (text: string) => invoke<void>("clipboard_write_text", { text }),
    saveTextCopy: (path: string) =>
      invoke<{ saved: boolean; path?: string }>("document_save_text_copy", { path }),
    restartEngine: () => invoke<void>("engine_restart"),
    saveFile: (options) =>
      invoke<{ saved: boolean; path?: string }>("save_file", { options }),
    onFileDrop: (callback: (paths: string[]) => void) =>
      subscribe<string[]>("desktop-file-drop", callback),
    onFileDragState: (callback: (dragging: boolean) => void) => {
      const unsubEnter = subscribe<boolean>("desktop-file-drag-enter", () => callback(true));
      const unsubLeave = subscribe<boolean>("desktop-file-drag-leave", () => callback(false));
      return () => {
        unsubEnter();
        unsubLeave();
      };
    },
    setWindowTheme: (theme: "system" | "light" | "dark") =>
      invoke<void>("set_window_theme", { theme }),
  };

  return { engine, desktop, ready };
}

export async function installDesktopBridge(): Promise<void> {
  const { isTauri, invoke } = await import("@tauri-apps/api/core");
  if (!isTauri()) return;
  const { listen } = await import("@tauri-apps/api/event");
  const bridge = createTauriBridge({
    invoke: invoke as InvokeFn,
    listen: listen as ListenFn,
  });
  await bridge.ready;
  window.engine = bridge.engine;
  window.desktopAPI = bridge.desktop;
}
