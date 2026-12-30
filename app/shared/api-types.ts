import type { FileAccessResult, FilePathStat } from "./ipc-types";
import type { TaskCenterAPI } from './task-types';
import type { WorkspaceAPI } from './workspace-types';

export type RenamePreviewItem = { old: string; new: string };

export type FileOperation = {
  original_path: string;
  new_path: string;
  operation_type: string;
  timestamp?: string;
  success: boolean;
  error_message?: string;
};

export type UndoResult = {
  restored: { from: string; to: string; operation?: string }[];
  failed: { path?: string; error?: string }[];
};

export type InsertTextRule = {
  type: "insert_text";
  text: string;
  position: "前缀" | "后缀" | "指定位置";
  index?: number | "";
};

export type InsertNumberRule = {
  type: "insert_number";
  prefix?: string;
  start: number | "";
  step: number | "";
  digits: number | "";
  position: "前缀" | "后缀";
};

export type DeleteCharsRule = {
  type: "delete_chars";
  delete_type: "删除指定字符" | "删除前N个字符" | "删除后N个字符" | "delete_patterns";
  chars?: string;
  count?: number | "";
  targets?: string[];
  custom_chars?: string;
};

export type ReplaceTextRule = {
  type: "replace_text";
  find: string;
  replace: string;
  case_sensitive: boolean;
};

export type ChangeExtensionRule = { type: "change_extension"; new_ext: string };
export type UniformNameRule = { type: "uniform_name"; base_name: string };

export type SmartRecognizeRule = {
  type: "smart_recognize";
  mode: "content_title" | "invoice_info";
  position: "覆盖原名" | "首位" | "末位" | "指定位置";
  index?: number | "";
};

export type KeepCharsRule = {
  type: "keep_chars";
  mode: "range" | "specified";
  range?: string;
  direction?: "从右往左" | "从左往右";
  chars?: string;
};

export type RenameRule =
  | InsertTextRule
  | InsertNumberRule
  | DeleteCharsRule
  | ReplaceTextRule
  | ChangeExtensionRule
  | UniformNameRule
  | SmartRecognizeRule
  | KeepCharsRule;

export type RenameRuleType = RenameRule["type"];
export type RenameRuleOf<T extends RenameRuleType> = Extract<RenameRule, { type: T }>;
export type RenameRulePatch<T extends RenameRuleType> = Partial<Omit<RenameRuleOf<T>, "type">>;

export type PdfSplitMode = "by_page_count" | "by_file_size" | "by_page_range" | "by_bookmark";

export type PdfSplitConfig = {
  mode: PdfSplitMode;
  signatures?: string[];
  page_count?: number | "";
  max_size?: number | "";
  size_unit?: "MB" | "KB";
  page_ranges?: string;
  bookmark_level?: number | "";
  output_dir?: string;
  file_prefix?: string;
};

export type PlannedOutput = { filename: string; page_range: [number, number] | null };

export type PdfSplitPlan = {
  valid: boolean;
  message: string;
  page_count: number | null;
  output_dir: string;
  outputs: PlannedOutput[];
};

export type PdfSplitPreviewMany = { lines: string[]; plans: Record<string, PdfSplitPlan> };

export type ExecuteSummary = {
  total: number;
  successful: number;
  /** Successful in-place operations whose filename did not change. */
  unchanged?: number;
  failed: number;
  errors: string[];
  operations: FileOperation[];
  output_files?: string[];
  undo_token?: string;
};

export type ScanDetectionMode = "qrcode" | "stamp" | "feature" | "auto";

export type OcrStatus = { available: boolean; languages: string[]; message?: string };
export type ScanMarkerHit = {
  kind: Exclude<ScanDetectionMode, "auto">;
  /** Left, top, width and height as fractions of the full rendered page. */
  bbox?: [number, number, number, number];
};
export type ScanMarkerEvidence = { page_index: number; hits: ScanMarkerHit[] };
export type ScanSuspectPage = {
  page_index: number;
  reason: "qr_undecoded" | "stamp_borderline" | "stamp_weak" | "stamp_frame" | "feature_borderline";
};

export type ScanSplitOptions = {
  detection_mode?: ScanDetectionMode;
  auto_match?: "any" | "all";
  roi_strict?: boolean;
  dpi?: number;
  nfeatures?: number;
  ratio?: number;
  min_matches?: number;
  ransac_reproj_threshold?: number;
  min_inlier_ratio?: number;
  marker_as_first_page?: boolean;
  exclude_marker_page?: boolean;
  reference_roi?: [number, number, number, number] | null;
  reference_page_index?: number;
  qrcode_text_contains?: string;
  qrcode_no_decode?: boolean;
  qrcode_precheck?: boolean;
  qrcode_skip_pages?: number;
  use_roi?: boolean;
  qrcode_use_roi?: boolean;
  qrcode_max_attempts?: number;
  min_segment_pages?: number;
  max_segment_pages?: number;
  performance_mode?: "smart" | "eco" | "performance" | "custom";
  enable_multithread?: boolean;
  enable_gpu?: boolean;
  auto_detect_stamp?: boolean;
  auto_detect_qrcode?: boolean;
  auto_detect_feature?: boolean;
  feature_strict?: boolean;
  qrcode_dpi_retries?: number;
};

export type EngineNotificationParams = {
  state?: string;
  task_id?: string;
  status?: string;
  phase?: string;
  current?: number;
  total?: number;
  saved_markers?: number;
  eta_seconds?: number;
  file?: string;
  message?: string;
  queued?: boolean;
  position?: number;
  ok?: boolean;
  result?: unknown;
  task_type?: string;
  elapsed_ms?: number;
  cancelled?: boolean;
  error?: string;
  trace?: string;
  remaining_queued?: number;
};

export type EngineNotificationPayload = {
  method: string;
  params: EngineNotificationParams;
};

export type TaskReceipt = { task_id: string; queued?: boolean; position?: number };

export type ScanRequest = {
  pdfPath: string;
  fileSignature?: string;
  referenceImagePath: string;
  referenceSignature?: string;
  options: ScanSplitOptions;
  taskId?: string;
};

export type ReferencePreviewOptions = {
  nfeatures?: number;
  roi?: [number, number, number, number] | null;
  referencePageIndex?: number;
  showKeypoints?: boolean;
  verifyOnly?: boolean;
  referenceSignature?: string;
};

export type ReferencePreview = {
  ok: boolean;
  reference_signature?: string;
  data_url?: string;
  width?: number;
  height?: number;
  error?: string;
  keypoints_total?: number;
  keypoints_in_roi?: number;
};

export interface EngineAPI {
  tasks: TaskCenterAPI;
  pdfTools: {
    ocrStatus: () => Promise<OcrStatus>;
    run: (action: PdfToolAction, files: string[], options: PdfToolOptions, taskId: string) => Promise<TaskReceipt>;
  };
  presets: {
    list: (scope: PresetScope) => Promise<SavedPreset[]>;
    save: (scope: PresetScope, name: string, settings: Record<string, unknown>) => Promise<SavedPreset>;
    delete: (scope: PresetScope, id: string) => Promise<{ deleted: boolean }>;
  };
  status: () => Promise<{ status: "starting" | "ready" | "error"; error?: string }>;
  ping: () => Promise<{ pong: boolean }>;
  rename: {
    preview: (files: string[], rules: RenameRule[]) => Promise<RenamePreviewItem[]>;
    execute: (files: string[], rules: RenameRule[], saveMethod?: "copy" | "overwrite", outputDir?: string) => Promise<ExecuteSummary>;
    undo: (undoToken: string) => Promise<UndoResult>;
  };
  pdfSplit: {
    validate: (pdfPath: string, scanSource?: boolean) => Promise<{ valid: boolean; message: string; page_count: number | null; signature?: string }>;
    preview: (pdfPath: string, config: PdfSplitConfig) => Promise<PdfSplitPlan>;
    previewMany: (pdfPaths: string[], config: PdfSplitConfig) => Promise<PdfSplitPreviewMany>;
    executeAsync: (pdfPaths: string[], config: PdfSplitConfig, taskId?: string) => Promise<TaskReceipt>;
  };
  scanSplit: {
    previewReference: (referenceImagePath: string, opts?: ReferencePreviewOptions) => Promise<ReferencePreview>;
    probePage: (params: ScanRequest & { pageIndex: number }) => Promise<TaskReceipt>;
    scanOnly: (params: ScanRequest & { pageLimit: number }) => Promise<TaskReceipt>;
    executeAsync: (params: ScanRequest & { outputDir?: string; prefix?: string }) => Promise<TaskReceipt>;
  };
  cancelTask: (taskId: string) => Promise<{ cancelled: boolean; task_id: string }>;
  history: {
    get: (count?: number, options?: { operationType?: string; currentSession?: boolean; sessionId?: string }) => Promise<{ records: unknown[]; session_id: string; storage_error?: string | null }>;
    clear: () => Promise<{ cleared: boolean; session_id: string; error?: string }>;
  };
  onNotification: (callback: (payload: EngineNotificationPayload) => void) => () => void;
}

export type AppUpdateState = "idle" | "checking" | "available" | "downloading" | "downloaded" | "installing" | "up-to-date" | "unsupported" | "error";

export type PresetScope = "scan" | "workbench";
export type SavedPreset = { id: string; scope: PresetScope; name: string; settings: Record<string, unknown> };
export type PdfToolAction = "inspect" | "thumbnails" | "assemble" | "interleave" | "detect_blank" | "export_images" | "extract_images" | "compress" | "ocr" | "segments";
export type PdfPageRef = { source: number; index: number; rotation?: number };
export type PdfToolOptions = {
  compact_inspect?: boolean; partial_inspect?: boolean;
  thumbnail_size?: number;
  pages?: PdfPageRef[]; signatures?: string[]; output_dir?: string; filename?: string;
  dpi?: number; quality?: number; compression?: "none" | "lossless" | "raster";
  reverse_back?: boolean; image_format?: "png" | "jpeg"; ocr?: boolean; ocr_text?: boolean;
  language?: "chi_sim+eng" | "chi_sim" | "eng"; segments?: number[][]; excluded_pages?: number[];
  output_mode?: 'single' | 'source' | 'chunks'; chunk_pages?: number;
};
export type PdfSource = { path: string; name: string; kind: "pdf" | "image"; page_count: number; signature: string; size: number;
  pages: { index: number; width: number; height: number; rotation: number }[] };
export type PdfToolResult = { action: PdfToolAction; output_files: string[]; errors: string[]; cancelled: boolean;
  text_files?: string[]; input_pages?: number; output_pages?: number; comparison_eligible?: boolean;
  ocr_pages?: { output_file: string; page: number; text: string; truncated: boolean }[];
  ocr_total_pages?: number; ocr_preview_limit?: number; ocr_preview_chars?: number;
  bytes_before: number; bytes_after: number; warnings?: string[]; recognized_text?: string[];
  sources?: PdfSource[]; ocr?: OcrStatus;
  thumbnails?: (PdfPageRef & { data_url: string })[];
  candidates?: (PdfPageRef & { ink_ratio: number; brightness: number })[]; checked?: number;
};
export type AppPackageType = "development" | "installer" | "portable" | "archive";

export type AppUpdateStatus = {
  state: AppUpdateState;
  supported: boolean;
  packageType: AppPackageType;
  portable: boolean;
  current: string;
  error?: string;
  latest?: string | null;
  name?: string;
  body?: string;
  url?: string;
  percent?: number;
  transferred?: number;
  total?: number;
  bytesPerSecond?: number;
};

export interface DesktopAPI {
  workspace: WorkspaceAPI;
  openFileDialog: (options?: { filters?: { name: string; extensions: string[] }[]; multi?: boolean; title?: string }) => Promise<string[]>;
  openDirectoryDialog: (options?: { title?: string }) => Promise<string>;
  statPaths: (paths: string[]) => Promise<FileAccessResult<FilePathStat>[]>;
  readDirFiles: (dirPath: string, exts?: string[]) => Promise<FileAccessResult<string[]>>;
  getFilePreviewUrl: (filePath: string) => Promise<FileAccessResult<string>>;
  update: {
    getStatus: () => Promise<AppUpdateStatus>;
    check: () => Promise<AppUpdateStatus>;
    download: () => Promise<AppUpdateStatus>;
    install: () => Promise<{ accepted: boolean; status: AppUpdateStatus }>;
    onStatus: (callback: (status: AppUpdateStatus) => void) => () => void;
  };
  openExternal: (url: string) => Promise<void>;
  openDataDir: () => Promise<string>;
  openDocument: (path: string) => Promise<void>;
  revealDocument: (path: string) => Promise<void>;
  copyText: (text: string) => Promise<void>;
  saveTextCopy: (path: string) => Promise<{ saved: boolean; path?: string }>;
  restartEngine: () => Promise<void>;
  saveFile: (options: { content: string; defaultName?: string; filters?: { name: string; extensions: string[] }[] }) => Promise<{ saved: boolean; path?: string }>;
  onFileDrop?: (callback: (paths: string[]) => void) => () => void;
  onFileDragState?: (callback: (dragging: boolean) => void) => () => void;
  setWindowTheme?: (theme: "system" | "light" | "dark") => Promise<void>;
}
