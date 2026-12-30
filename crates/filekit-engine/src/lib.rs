//! Native JSON-RPC worker hosted by the same Tauri executable. Uses private
//! inherited pipes so a PDF decoder failure cannot bring down the UI.
mod queue;
mod task;

use filekit_core::{path_utils::app_data_dir, task_control::NoopCancel, DesktopError};
use filekit_pdf::{InputGuard, Job};
use filekit_rename::{RenameEngine, RenameRule, RenameUndoStore};
use filekit_security::output_guard::OutputGuard;
use filekit_storage::{journal::Journal, records::Records};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::Path,
    sync::{mpsc, Arc},
    thread,
};

type Result<T> = std::result::Result<T, DesktopError>;
const FRAME_LIMIT: u64 = 64 * 1024 * 1024;
struct Stores {
    journal: Mutex<Journal>,
    records: Mutex<Records>,
}
impl Stores {
    fn new(root: &Path) -> Self {
        Self {
            journal: Mutex::new(Journal::open(root)),
            records: Mutex::new(Records::open(root)),
        }
    }
}

fn send(value: Value) {
    let Ok(mut bytes) = serde_json::to_vec(&value) else {
        return;
    };
    bytes.push(b'\n');
    let mut pipe = io::stdout().lock();
    let _ = pipe.write_all(&bytes).and_then(|_| pipe.flush());
}
fn notify(method: &str, params: Value) {
    send(json!({"jsonrpc":"2.0","method":method,"params":params}));
}
fn error(id: &Value, code: i32, message: &str) {
    send(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}));
}
fn reply(id: &Value, result: Result<Value>) {
    match result {
        Ok(v) => send(json!({"jsonrpc":"2.0","id":id,"result":v})),
        Err(e) => error(
            id,
            match e.code.as_str() {
                "METHOD_NOT_FOUND" => -32601,
                "ENGINE_PROTOCOL" => -32602,
                _ => -32000,
            },
            &e.message,
        ),
    }
}
fn unknown() -> DesktopError {
    DesktopError::new("METHOD_NOT_FOUND", "未知引擎请求")
}

fn rename(method: &str, p: &Value, undo: &RenameUndoStore, stores: &Stores) -> Result<Value> {
    if method == "rename.undo" {
        let token = p["undo_token"].as_str().unwrap_or_default();
        let result = undo.undo(token);
        let ok = result.failed.is_empty();
        let _ = stores.records.lock().add(
            "rename",
            "撤销重命名",
            &json!({"successful":result.restored.len(),"failed":result.failed.len()}),
            ok,
            None,
        );
        return Ok(json!(result));
    }
    let guard = InputGuard::from_json_map(p.get("_input_identities"), true)?;
    let engine = RenameEngine::new()
        .with_pdf_text_extractor(Arc::new(|_, bytes| {
            filekit_pdf::source::first_page_text(bytes)
        }))
        .with_pdf_title_extractor(Arc::new(|_, bytes| {
            filekit_pdf::source::document_title(bytes)
        }))
        .with_output_guard(OutputGuard::from_params(method, p)?);
    let rules = RenameRule::parse_rules(p["rules"].as_array().map_or(&[], Vec::as_slice));
    let files: Vec<String> = serde_json::from_value(p["files"].clone())
        .map_err(|_| DesktopError::protocol("请指定文件列表"))?;
    if files.len() > 5000 {
        return Err(DesktopError::protocol("每批最多重命名 5000 个文件"));
    }
    if method == "rename.preview" {
        return Ok(json!(engine.preview_batch(&files, &rules, &guard)?));
    }
    let result = engine.execute_rename_with_undo(
        &files,
        &rules,
        p["save_method"].as_str().unwrap_or("copy"),
        p["output_dir"].as_str(),
        &guard,
        undo,
    )?;
    let ok = result.failed == 0 && result.errors.is_empty();
    let summary = format!(
        "批量重命名 · 成功 {}，失败 {}",
        result.successful, result.failed
    );
    let mut data = json!(result);
    if let Err(e) = stores.records.lock().add(
        "rename",
        &summary,
        &data,
        ok,
        result.errors.first().map(String::as_str),
    ) {
        data["storage_error"] = json!(e.message);
    }
    Ok(data)
}

fn slow(method: &str, p: &Value, undo: &RenameUndoStore, stores: Option<&Stores>) -> Result<Value> {
    if method == "pdf_tools.ocr_status" {
        return Ok(filekit_pdf::workbench::ocr_status());
    }
    if method.starts_with("rename.") {
        return rename(method, p, undo, stores.ok_or_else(unknown)?);
    }
    let input = InputGuard::from_json_map(p.get("_input_identities"), true)?;
    let job = Job {
        guard: &input,
        ctl: &NoopCancel,
        events: &(),
    };
    if method == "scan_split.preview_reference" {
        return Ok(filekit_vision::scan::preview(p, &job)
            .unwrap_or_else(|e| json!({"ok":false,"error":e.message})));
    }
    filekit_pdf::split::preview(method, p, &job)
}
fn task_kind(method: &str) -> Option<&'static str> {
    match method {
        "pdf_tools.run" => Some("pdf_tools"),
        "pdf_split.execute_async" => Some("pdf_split"),
        "scan_split.execute_async" => Some("scan_split"),
        "scan_split.scan_only" => Some("scan_only"),
        "scan_split.probe_page" => Some("scan_probe"),
        _ => None,
    }
}
struct Request {
    id: Value,
    method: String,
    params: Value,
}
enum Direct {
    Run(Request),
    LatestReference,
}
struct Router {
    queue: Arc<queue::Queue>,
    stores: Option<Arc<Stores>>,
    slow: mpsc::SyncSender<Direct>,
    reference: Arc<Mutex<Option<Request>>>,
}
impl Router {
    fn enqueue(&self, request: Request) -> Result<()> {
        let full = || DesktopError::new("QUEUE_FULL", "操作队列已满，请稍后重试");
        if request.method != "scan_split.preview_reference" {
            return self.slow.try_send(Direct::Run(request)).map_err(|_| full());
        }
        // A single wakeup represents the most recent pending ROI edit. Always
        // reply to displaced callers so the host can release their request IDs.
        let mut pending = self.reference.lock();
        if let Some(old) = pending.replace(request) {
            drop(pending);
            reply(
                &old.id,
                Ok(json!({"ok":false,"cancelled":true,"error":"已有新的参考预览请求"})),
            );
        } else if self.slow.try_send(Direct::LatestReference).is_err() {
            pending.take();
            return Err(full());
        }
        Ok(())
    }
    fn dispatch(&self, id: &Value, method: &str, p: Value) -> Result<()> {
        let task_id = p["task_id"].as_str().unwrap_or_default();
        let preview = method == "scan_split.preview_reference"
            || (method == "pdf_tools.run"
                && matches!(p["action"].as_str(), Some("inspect" | "thumbnails")));
        if self.stores.is_none()
            && !preview
            && !matches!(
                method,
                "ping" | "task.cancel" | "task.pause" | "task.resume"
            )
        {
            return Err(unknown());
        }
        if let Some(kind) = task_kind(method) {
            if kind == "pdf_tools" && !filekit_pdf::workbench::valid_action(&p["action"]) {
                return Err(DesktopError::protocol("未知 PDF 操作"));
            }
            return self.queue.submit(
                id,
                method,
                kind,
                p,
                if preview { None } else { self.stores.clone() },
            );
        }
        let result = match method {
            "ping" => json!({"pong":true}),
            "task.pause" | "task.resume" | "task.cancel" => self.queue.control(method, task_id),
            "rename.preview"
            | "rename.execute"
            | "rename.undo"
            | "pdf_split.validate"
            | "pdf_split.preview"
            | "pdf_split.preview_many"
            | "pdf_tools.ocr_status"
            | "scan_split.preview_reference" => {
                return self.enqueue(Request {
                    id: id.clone(),
                    method: method.into(),
                    params: p,
                });
            }
            _ => {
                let stores = self.stores.as_ref().ok_or_else(unknown)?;
                match method {
                    "tasks.list" => stores
                        .journal
                        .lock()
                        .list(p["limit"].as_u64().unwrap_or(100) as usize),
                    "tasks.retry_spec" | "tasks.output_spec" => stores
                        .journal
                        .lock()
                        .spec(task_id, method == "tasks.retry_spec")?,
                    "history.get" | "history.clear" => stores.records.lock().history(method, &p)?,
                    "presets.list" | "presets.save" | "presets.delete" => {
                        stores.records.lock().preset(method, &p)?
                    }
                    _ => return Err(unknown()),
                }
            }
        };
        reply(id, Ok(result));
        Ok(())
    }

    fn serve(&self, token: &str) -> io::Result<()> {
        let mut input = io::stdin().lock();
        let mut line = Vec::<u8>::new();
        notify("ready", json!({}));
        loop {
            line.clear();
            if input
                .by_ref()
                .take(FRAME_LIMIT + 1)
                .read_until(b'\n', &mut line)?
                == 0
            {
                break;
            }
            if line.len() as u64 > FRAME_LIMIT {
                error(&Value::Null, -32600, "请求超过 64 MiB 限制");
                break;
            }
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let Ok(mut msg) = serde_json::from_slice::<Value>(&line) else {
                error(&Value::Null, -32700, "Parse error");
                continue;
            };
            let id = msg["id"].clone();
            if msg["auth"].as_str() != Some(token) {
                error(&id, -32010, "Unauthorized");
                continue;
            }
            let Some(method) = msg["method"].as_str().map(str::to_owned) else {
                error(&id, -32600, "Invalid request");
                continue;
            };
            if method == "shutdown" {
                reply(&id, Ok(json!({"ok":true})));
                break;
            }
            let p = msg
                .get_mut("params")
                .map(Value::take)
                .unwrap_or_else(|| json!({}));
            if !p.is_object() {
                error(&id, -32602, "参数必须为对象");
                continue;
            }
            let result = catch_unwind(AssertUnwindSafe(|| self.dispatch(&id, &method, p)))
                .unwrap_or_else(|_| Err(DesktopError::protocol("请求参数无法解析")));
            if let Err(e) = result {
                reply(&id, Err(e));
            }
        }
        Ok(())
    }
}

/// This path is entered before the Tauri runtime, single-instance lock or WebView is initialized.
pub fn run_worker() -> io::Result<()> {
    filekit_vision::accelerator::configure_loader();
    let token = env::var("FILE_TOOLBOX_ENGINE_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::PermissionDenied, "缺少桌面宿主授权"))?;
    let preview = env::var("FILE_TOOLBOX_PREVIEW_ENGINE").is_ok_and(|v| v == "1");
    let stores = if preview {
        None
    } else {
        let root = app_data_dir();
        fs::create_dir_all(&root)?;
        Some(Arc::new(Stores::new(&root)))
    };
    let queue = Arc::new(queue::Queue::default());
    let (tx, rx) = mpsc::sync_channel::<Direct>(8);
    let reference = Arc::new(Mutex::new(None::<Request>));
    let latest = reference.clone();
    let worker_stores = stores.clone();
    let direct = thread::Builder::new()
        .name("filekit-direct".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let undo = RenameUndoStore::new();
            for message in rx {
                let request = match message {
                    Direct::Run(request) => request,
                    Direct::LatestReference => {
                        let Some(request) = latest.lock().take() else {
                            continue;
                        };
                        request
                    }
                };
                let result = catch_unwind(AssertUnwindSafe(|| {
                    slow(
                        &request.method,
                        &request.params,
                        &undo,
                        worker_stores.as_deref(),
                    )
                }))
                .unwrap_or_else(|_| {
                    Err(DesktopError::new(
                        "ENGINE_ERROR",
                        "文件处理异常，本次操作已中止",
                    ))
                });
                reply(&request.id, result);
            }
        })?;
    let mut threads = Vec::new();
    for index in 0..queue::RUNNING {
        let q = queue.clone();
        threads.push(
            thread::Builder::new()
                .name(format!("filekit-worker-{index}"))
                .stack_size(8 * 1024 * 1024)
                .spawn(move || q.work())?,
        );
    }
    let result = Router {
        queue: queue.clone(),
        stores,
        slow: tx,
        reference,
    }
    .serve(&token);
    queue.stop();
    let _ = direct.join();
    for t in threads {
        let _ = t.join();
    }
    result
}
