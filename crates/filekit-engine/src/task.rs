//! A job owns its immutable IPC grants. A preview never opens the task store.
use super::{notify, Result, Stores};
use filekit_core::{CancelCheck, DesktopError, TaskControl};
use filekit_pdf::{output::Events, split, workbench, InputGuard, Job};
use filekit_security::{capture_document, output_guard::OutputGuard, same_path};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Progress {
    sent: Option<Instant>,
    persisted: Option<Instant>,
    warned: bool,
    scan_origin: Option<(Instant, usize)>,
    saved_markers: usize,
}

impl Progress {
    fn scan_eta(&mut self, now: Instant, current: usize, total: usize) -> Option<u64> {
        let (start, first) = *self.scan_origin.get_or_insert((now, current));
        let elapsed = now.duration_since(start).as_secs_f64();
        let pages = current.saturating_sub(first);
        if pages < 8 || elapsed < 3. || current >= total {
            return None;
        }
        Some((elapsed * (total - current) as f64 / pages as f64).ceil() as u64)
    }
}
#[derive(Default)]
struct LogTail {
    lines: Vec<String>,
    total: usize,
}
pub(crate) struct Task {
    pub id: String,
    pub ctl: TaskControl,
    pub previously_queued: bool,
    kind: &'static str,
    method: String,
    params: Value,
    input: InputGuard,
    output: OutputGuard,
    stores: Option<Arc<Stores>>,
    progress: Mutex<Progress>,
    logs: Mutex<LogTail>,
}
impl Task {
    pub fn create(
        id: String,
        method: String,
        kind: &'static str,
        p: Value,
        queued: bool,
        stores: Option<Arc<Stores>>,
    ) -> Result<Arc<Self>> {
        let input = InputGuard::from_json_map(p.get("_input_identities"), true)?;
        let output = OutputGuard::from_params(&method, &p)?;
        if let Some(s) = &stores {
            s.journal.lock().create(&id, &method, &p)?;
        }
        let task = Arc::new(Self {
            id,
            method,
            kind,
            params: p,
            input,
            output,
            stores,
            previously_queued: queued,
            ctl: TaskControl::new(),
            progress: Mutex::new(Progress::default()),
            logs: Mutex::new(LogTail::default()),
        });
        let weak = Arc::downgrade(&task);
        task.ctl.set_state_listener(Arc::new(move |state| {
            if let Some(t) = weak.upgrade() {
                t.state(state);
            }
        }));
        task.ctl.set_queued(true);
        Ok(task)
    }
    fn warn(&self, e: DesktopError) {
        notify(
            "task.warning",
            json!({"task_id":self.id,"message":format!("记录保存失败：{e}")}),
        );
    }
    pub fn state(&self, state: &str) {
        if self.ctl.is_finished() {
            return;
        }
        if matches!(state, "paused" | "running") {
            self.progress.lock().scan_origin = None;
        }
        if let Some(s) = &self.stores {
            if let Err(e) = s.journal.lock().state(&self.id, state) {
                self.warn(e);
            }
        }
        notify("task.state", json!({"task_id":self.id,"state":state}));
    }
    pub fn begin(&self) {
        self.ctl.set_queued(false);
        if self.previously_queued {
            notify(
                "task.queued",
                json!({"task_id":self.id,"queued":false,"position":0}),
            );
        }
        self.state("running");
    }
    pub fn run(&self) -> Result<Value> {
        self.ctl.check()?;
        let job = Job {
            guard: &self.input,
            ctl: &self.ctl,
            events: self,
        };
        match self.kind {
            "pdf_tools" => workbench::run(&self.params, &job),
            "pdf_split" => split::run(&self.params, &job),
            "scan_only" => {
                let mut result = filekit_vision::scan::run(&self.method, &self.params, &job)?;
                result["ocr"] = workbench::ocr_status();
                Ok(result)
            }
            _ => filekit_vision::scan::run(&self.method, &self.params, &job),
        }
    }
    fn description(&self) -> String {
        let base = self.params["pdf_path"]
            .as_str()
            .and_then(|p| Path::new(p).file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty());
        match self.kind {
            "pdf_tools" => format!(
                "PDF 工作台 · {}",
                self.params["action"].as_str().unwrap_or_default()
            ),
            "scan_probe" => match base {
                Some(name) => format!("单页测试 {name}"),
                None => "单页测试".into(),
            },
            "scan_only" => {
                let limit = self.params["page_limit"].as_u64().unwrap_or(0);
                let label = if limit > 0 {
                    "快速扫描"
                } else {
                    "全量扫描"
                };
                match base {
                    Some(name) => format!("{label} {name}"),
                    None => label.into(),
                }
            }
            "scan_split" => match base {
                Some(name) => format!("扫描拆分 {name}"),
                None => "扫描拆分".into(),
            },
            _ => "PDF 拆分".into(),
        }
    }
    pub fn finish(&self, outcome: Result<Value>, elapsed: Duration) {
        self.ctl.mark_finished();
        let has_result = outcome.is_ok();
        let mut cancelled = self.ctl.is_cancelled();
        let (mut data, mut message) = match outcome {
            Ok(r) => {
                cancelled |= r["cancelled"] == true;
                let errors = r["errors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(20)
                    .collect::<Vec<_>>()
                    .join("；");
                let message = if errors.is_empty() {
                    r["error"].as_str().unwrap_or_default().to_owned()
                } else {
                    errors
                };
                (r, message)
            }
            Err(e) => {
                cancelled |= e.is_cancelled();
                (json!({}), e.message)
            }
        };
        if cancelled {
            message = "已取消".to_owned();
        }
        let ok = message.is_empty();
        let state = if ok {
            "completed"
        } else if cancelled {
            "cancelled"
        } else {
            "failed"
        };
        data["cancelled"] = json!(cancelled);
        data["elapsed_ms"] = json!(elapsed.as_millis());
        if let Some(s) = &self.stores {
            if let Err(e) = s.journal.lock().finish(&self.id, state, &data, &message) {
                self.warn(e);
            }
            let op = if self.kind.starts_with("scan_") {
                "scan_split"
            } else {
                self.kind
            };
            let mut history_payload = data.clone();
            if self.kind.starts_with("scan_") {
                if let Some(opts) = self.params.get("options").filter(|v| v.is_object()) {
                    history_payload["options"] = opts.clone();
                }
                for key in ["pdf_path", "output_dir", "prefix"] {
                    if let Some(v) = self.params.get(key).filter(|v| v.is_string()) {
                        history_payload[key] = v.clone();
                    }
                }
            }
            {
                let tail = self.logs.lock();
                if !tail.lines.is_empty() {
                    history_payload["log_tail"] = json!(tail.lines);
                    if tail.total > tail.lines.len() {
                        history_payload["log_tail_truncated"] = json!(true);
                        history_payload["log_tail_original_count"] = json!(tail.total);
                    }
                }
            }
            if let Err(e) = s.records.lock().add(
                op,
                &self.description(),
                &history_payload,
                ok,
                (!ok).then_some(&message),
            ) {
                self.warn(e);
            }
        }
        let mut event = json!({"task_id":self.id,"task_type":self.kind,"ok":ok,"elapsed_ms":elapsed.as_millis(),
            "cancelled":cancelled});
        // Renderer consumers distinguish a partial result (with actual output
        // lists) from an operation that failed before producing any result.
        if has_result {
            event["result"] = data;
        }
        if !ok {
            event["error"] = json!(message);
        }
        notify("task.complete", event);
    }
}

// Old checkpoints may spell an output directory using its Windows 8.3 alias.
// Only accept the requested or authorized parent. Never read a path supplied
// by the journal directly, or resolve a leaf symlink before receipt() checks it.
fn receipt_path(path: &Path, requested: &Path, authorized: &str) -> Option<PathBuf> {
    let parent = path.parent()?.to_str()?;
    if !path.is_absolute()
        || !(same_path(parent, authorized) || same_path(parent, requested.to_str()?))
    {
        return None;
    }
    let root = Path::new(authorized);
    let resolved = root.join(path.file_name()?);
    (resolved.parent() == Some(root)).then_some(resolved)
}

fn receipt(path: &Path) -> Result<Value> {
    let meta = fs::symlink_metadata(path)?;
    if !path.is_absolute() || !meta.file_type().is_file() {
        return Err(DesktopError::new("OUTPUT_CHANGED", "输出不是普通文件"));
    }
    let id = capture_document(&path.to_string_lossy(), meta.len())?;
    if !same_path(&id.canonical, &path.to_string_lossy()) {
        return Err(DesktopError::new("OUTPUT_CHANGED", "输出路径已变化"));
    }
    Ok(json!({"path":path,"size":meta.len(),"sha256":id.sha256}))
}

impl Events for Task {
    fn progress(&self, phase: &str, current: usize, total: usize) {
        let mut p = self.progress.lock();
        let done = current == total;
        if !done
            && p.sent
                .is_some_and(|t| t.elapsed() < Duration::from_millis(60))
        {
            return;
        }
        p.sent = Some(Instant::now());
        if let Some(s) = &self.stores {
            if p.persisted
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(300))
                || done
            {
                p.persisted = p.sent;
                if let Err(e) = s.journal.lock().progress(&self.id, phase, current, total) {
                    if !p.warned {
                        self.warn(e);
                        p.warned = true;
                    }
                }
            }
        }
        let mut event = json!({"task_id":self.id,"phase":phase,"current":current,"total":total});
        if phase == "scanning" {
            event["saved_markers"] = json!(p.saved_markers);
            if let Some(eta) = p.scan_eta(Instant::now(), current, total) {
                event["eta_seconds"] = json!(eta);
            }
        }
        notify("task.progress", event);
    }
    fn authorize_output(&self, dir: &Path) -> Result<()> {
        self.output.check(dir)
    }
    fn cached(&self, dir: &Path, unit: &str, kind: &str) -> Result<Option<PathBuf>> {
        let Some(s) = &self.stores else {
            return Ok(None);
        };
        // Release the journal lock before hashing a large file.
        let Some(mut saved) = s.journal.lock().saved(&self.id, unit, kind) else {
            return Ok(None);
        };
        self.ctl.check()?;
        let root = self.output.resolve_authorized(dir)?;
        let recorded = Path::new(saved["path"].as_str().unwrap_or_default());
        if let Some(path) = receipt_path(recorded, dir, &root) {
            saved["path"] = json!(path);
            if fs::symlink_metadata(&path).is_ok_and(|m| saved["size"] == m.len())
                && receipt(&path).is_ok_and(|v| v == saved)
            {
                self.log(&format!("复用校验通过的输出 {}", path.display()));
                return Ok(Some(path));
            }
        }
        self.log("原输出已变化或缺失，将重新生成这一项并保留已有文件");
        Ok(None)
    }
    fn commit(&self, unit: &str, kind: &str, path: &Path) -> Result<()> {
        if let Some(s) = &self.stores {
            let invalid = || DesktopError::new("OUTPUT_CHANGED", "输出文件路径无效");
            let dir = path.parent().ok_or_else(invalid)?;
            let root = self.output.resolve_authorized(dir)?;
            let saved = receipt(&receipt_path(path, dir, &root).ok_or_else(invalid)?)?;
            s.journal.lock().commit(&self.id, unit, kind, saved)?;
        }
        Ok(())
    }
    fn scan_resume(&self) -> Option<Value> {
        let saved = self.stores.as_ref()?.journal.lock().saved_scan(&self.id)?;
        self.progress.lock().saved_markers = saved["markers"].as_array().map_or(0, Vec::len);
        Some(saved)
    }
    fn scan_progress(&self, _page: usize, _total: usize, data: &Value) -> Result<()> {
        if let Some(s) = &self.stores {
            s.journal.lock().scan(&self.id, data)?;
        }
        self.progress.lock().saved_markers += data["markers_delta"].as_array().map_or(0, Vec::len);
        Ok(())
    }
    fn log(&self, message: &str) {
        {
            let mut tail = self.logs.lock();
            tail.total += 1;
            if tail.lines.len() >= 80 {
                tail.lines.remove(0);
            }
            tail.lines.push(message.chars().take(512).collect());
        }
        notify("task.log", json!({"task_id":self.id,"message":message}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn eta_waits_for_samples_and_ignores_the_pre_resume_range() {
        let mut progress = Progress::default();
        let start = Instant::now();
        assert_eq!(progress.scan_eta(start, 1200, 3000), None);
        assert_eq!(
            progress.scan_eta(start + Duration::from_secs(1), 1209, 3000),
            None
        );
        assert_eq!(
            progress.scan_eta(start + Duration::from_secs(4), 1240, 3000),
            Some(176)
        );
        progress.scan_origin = None;
        assert_eq!(
            progress.scan_eta(start + Duration::from_secs(180), 1241, 3000),
            None
        );
        assert_eq!(
            progress.scan_eta(start + Duration::from_secs(200), 3000, 3000),
            None
        );
    }

    #[test]
    fn receipts_stay_in_the_authorized_directory() {
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("SHORT~1");
        let real = dir.path().join("Short name");
        let root = real.to_str().unwrap();
        let expected = real.join("part1.pdf");
        assert_eq!(
            receipt_path(&alias.join("part1.pdf"), &alias, root).as_ref(),
            Some(&expected)
        );
        assert_eq!(
            receipt_path(&expected, &alias, root).as_ref(),
            Some(&expected)
        );
        assert!(receipt_path(&dir.path().join("other/part1.pdf"), &alias, root).is_none());
        assert!(receipt_path(Path::new("part1.pdf"), &alias, root).is_none());
    }

    #[test]
    fn retry_verifies_content_even_if_size_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let saved = filekit_security::capture_identity(
            root.path().to_str().unwrap(),
            filekit_security::PathKind::Directory,
        )
        .unwrap();
        let canonical = PathBuf::from(&saved.canonical);
        let stores = Arc::new(Stores::new(root.path()));
        let p =
            json!({"_input_identities":{},"_output_identities":{(saved.canonical.clone()):saved}});
        let task = Task::create(
            "a".into(),
            "pdf_tools.run".into(),
            "pdf_tools",
            p,
            false,
            Some(stores),
        )
        .unwrap();
        let path = root.path().join("res.pdf");
        fs::write(&path, b"test").unwrap();
        task.commit("g", "pdf", &path).unwrap();
        assert_eq!(
            task.cached(root.path(), "g", "pdf").unwrap(),
            Some(canonical.join("res.pdf"))
        );
        let other = root.path().join("other");
        fs::create_dir(&other).unwrap();
        assert!(task.cached(&other, "g", "pdf").unwrap().is_none());
        fs::write(&path, b"oops").unwrap();
        assert!(task.cached(root.path(), "g", "pdf").unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), b"oops");
    }
}
