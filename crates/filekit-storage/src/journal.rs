//! Crash recovery compatible with the v1 snapshot and per-unit JSONL journal.
//! No stdout, credential, renderer preview or OCR content is persisted here.
use crate::records::{err, now, read, Result};
use filekit_core::{atomic::write_bytes_atomic, scan_types::read_suspects};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

const LIMIT: usize = 128 * 1024 * 1024;
const COMPACT: usize = 8 * 1024 * 1024;
const MAX_TASKS: usize = 200;
const RESERVE: usize = MAX_TASKS * 2048;

fn terminal(r: &Value) -> bool {
    matches!(
        r["state"].as_str(),
        Some("completed" | "cancelled" | "failed" | "interrupted")
    )
}
fn retryable(r: &Value) -> bool {
    terminal(r) && r["state"] != "completed" && r["retry_task_id"].is_null()
}
fn clean(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .filter(|(k, _)| {
                    !k.starts_with('_')
                        && !matches!(
                            k.to_ascii_lowercase().as_str(),
                            "task_id"
                                | "auth"
                                | "authorization"
                                | "auth_token"
                                | "engine_token"
                                | "token"
                                | "access_token"
                        )
                })
                .map(|(k, v)| (k.clone(), clean(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(clean).collect()),
        other => other.clone(),
    }
}
fn directories(m: &Value) -> Value {
    Value::Object(
        m.as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), json!([v["canonical"], v["dev"], v["ino"]])))
            .collect(),
    )
}
fn entries(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn outputs(r: &Value) -> &[Value] {
    let all = entries(&r["output_files"]);
    &all[..all.len().min(50)]
}

fn apply(r: &mut Value, changes: &Value) -> Result<()> {
    let invalid = || err("增量日志中存在无效的更新");
    let changes = changes.as_array().ok_or_else(invalid)?;
    for change in changes {
        let path = change[1].as_array().ok_or_else(invalid)?;
        let (last, start) = path.split_last().ok_or_else(invalid)?;
        let mut at = &mut *r;
        for key in start {
            at = at
                .get_mut(key.as_str().ok_or_else(invalid)?)
                .ok_or_else(invalid)?;
        }
        let map = at.as_object_mut().ok_or_else(invalid)?;
        let key = last.as_str().ok_or_else(invalid)?;
        match change[0].as_str() {
            Some("set") => {
                map.insert(key.into(), change.get(2).ok_or_else(invalid)?.clone());
            }
            Some("remove") => {
                map.remove(key);
            }
            Some("append") => {
                map.get_mut(key)
                    .and_then(Value::as_array_mut)
                    .ok_or_else(invalid)?
                    .extend_from_slice(change[2].as_array().ok_or_else(invalid)?);
            }
            _ => return Err(invalid()),
        }
    }
    Ok(())
}

pub struct Journal {
    path: PathBuf,
    events: PathBuf,
    rows: Vec<Value>,
    sequence: u64,
    snapshot_bytes: usize,
    event_bytes: usize,
    known: HashMap<String, HashSet<String>>,
    blocked: Option<String>,
}
impl Journal {
    pub fn open(root: &Path) -> Self {
        let mut this = Self {
            path: root.join("tasks.json"),
            events: root.join("tasks.events.jsonl"),
            rows: vec![],
            sequence: 0,
            snapshot_bytes: 0,
            event_bytes: 0,
            known: HashMap::new(),
            blocked: None,
        };
        if let Err(e) = this.load() {
            this.blocked = Some(format!(
                "任务记录无法安全恢复，已保留原文件，暂不可新增任务。{e}"
            ));
        }
        this
    }
    fn load(&mut self) -> Result<()> {
        let mut ids = HashSet::new();
        let invalid = || err("任务快照或日志格式不正确");
        if let Some(mut data) = read(&self.path, LIMIT as u64)? {
            if data["version"] != 1 {
                return Err(invalid());
            }
            self.sequence = data
                .get("sequence")
                .map_or(Some(0), Value::as_u64)
                .ok_or_else(invalid)?;
            self.rows = data["tasks"]
                .as_array_mut()
                .map(std::mem::take)
                .ok_or_else(invalid)?;
        }
        for r in &self.rows {
            if !ids.insert(r["task_id"].as_str().ok_or_else(invalid)?.to_owned()) {
                return Err(invalid());
            }
        }
        let mut rewrite = false;
        match fs::File::open(&self.events) {
            Ok(log) => {
                if log.metadata()?.len() > LIMIT as u64 {
                    return Err(err("任务增量日志超出容量限制"));
                }
                let mut buf = BufReader::new(log);
                let mut line = vec![];
                loop {
                    line.clear();
                    if buf.read_until(b'\n', &mut line)? == 0 {
                        break;
                    }
                    rewrite = true;
                    if !line.ends_with(b"\n") {
                        break;
                    } // torn last write
                    let e: Value = serde_json::from_slice(&line).map_err(err)?;
                    let seq = e["sequence"].as_u64().ok_or_else(invalid)?;
                    if seq <= self.sequence {
                        continue;
                    } // snapshot replaced before log truncation
                    if Some(seq) != self.sequence.checked_add(1) {
                        return Err(err("任务增量日志序号不连续"));
                    }
                    let r = self
                        .rows
                        .iter_mut()
                        .find(|r| r["task_id"] == e["task_id"])
                        .ok_or_else(invalid)?;
                    apply(r, &e["changes"])?;
                    self.sequence = seq;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        for r in &mut self.rows {
            if !(r["params"].is_object() && r["method"].is_string() && r["task_id"].is_string()) {
                return Err(invalid());
            }
            if !terminal(r) {
                if !matches!(
                    r["state"].as_str(),
                    Some("queued" | "running" | "pausing" | "paused" | "cancelling")
                ) {
                    return Err(invalid());
                }
                r["state"] = json!("interrupted");
                r["updated_at"] = json!(now());
                r["error"] = json!("引擎已重启，等待手动续做");
                rewrite = true;
            }
        }
        if rewrite {
            self.snapshot(0)?;
        }
        Ok(())
    }
    fn writable(&self) -> Result<()> {
        if let Some(m) = &self.blocked {
            return Err(err(m));
        }
        Ok(())
    }
    fn snapshot(&mut self, reserve: usize) -> Result<()> {
        let bytes =
            serde_json::to_vec(&json!({"version":1,"sequence":self.sequence,"tasks":self.rows}))
                .map_err(err)?;
        if bytes.len() + reserve > LIMIT {
            return Err(err("任务记录容量已满，已保留恢复数据"));
        }
        write_bytes_atomic(&self.path, &bytes)?;
        self.snapshot_bytes = bytes.len();
        // Even a failed truncation leaves the new snapshot authoritative.
        if self.events.exists() {
            if let Err(e) = fs::File::create(&self.events).and_then(|f| f.sync_all()) {
                self.blocked = Some(format!("任务增量日志无法重置：{e}"));
            }
        }
        self.event_bytes = 0;
        Ok(())
    }
    fn index(&self, id: &str) -> Result<usize> {
        self.rows
            .iter()
            .position(|r| r["task_id"] == id)
            .ok_or_else(|| err("任务不存在"))
    }
    fn change(&mut self, id: &str, mut changes: Vec<Value>, terminal_change: bool) -> Result<()> {
        self.writable()?;
        let index = self.index(id)?;
        if terminal(&self.rows[index]) {
            return Ok(());
        }
        changes.push(json!(["set", ["updated_at"], now()]));
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| err("任务增量日志序号过大"))?;
        let event = json!({"sequence":sequence,"task_id":id,"changes":changes});
        let mut line = serde_json::to_vec(&event).map_err(err)?;
        line.push(b'\n');
        let reserve = if terminal_change { 0 } else { RESERVE };
        if self.event_bytes >= COMPACT
            || self.snapshot_bytes + self.event_bytes + line.len() + reserve > LIMIT
        {
            self.snapshot(0)?;
            self.writable()?;
            if self.snapshot_bytes + line.len() + reserve > LIMIT {
                return Err(err("任务记录容量不足，已保留现有输出"));
            }
        }
        if let Err(e) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.events)
            .and_then(|mut f| {
                f.write_all(&line)?;
                f.sync_data()
            })
        {
            self.blocked = Some(format!("增量记录写入失败，已保留现有输出。{e}"));
            return Err(e.into());
        }
        self.sequence = sequence;
        self.event_bytes += line.len();
        apply(&mut self.rows[index], &event["changes"])
    }
    pub fn create(&mut self, id: &str, method: &str, p: &Value) -> Result<()> {
        self.writable()?;
        if id.is_empty() || id.len() > 256 || self.index(id).is_ok() {
            return Err(err("任务 ID 无效或已存在，请使用新任务 ID"));
        }
        let params = clean(p);
        let inputs = p.get("_input_identities").cloned().unwrap_or(json!({}));
        let outputs = p.get("_output_identities").cloned().unwrap_or(json!({}));
        let mut files = json!([]);
        let mut checkpoint = json!({"version":2,"units":{}});
        let time = now();
        let mut updated = self.rows.clone();
        if let Some(parent) = p["_resume_task_id"].as_str() {
            let row = &mut updated[self.index(parent)?];
            if !retryable(row) {
                return Err(err("此任务无法续做，请检查最新任务状态"));
            }
            if row["method"] != method
                || row["params"] != params
                || row["input_identities"] != inputs
                || directories(&row["output_identities"]) != directories(&outputs)
            {
                return Err(err("续做参数或文件身份与原任务不一致"));
            }
            files = row["output_files"].clone();
            if !files.is_array() {
                files = json!([]);
            }
            if !row["checkpoint"].is_null() {
                if !matches!(row["checkpoint"]["version"].as_u64(), Some(1 | 2))
                    || !row["checkpoint"]["units"].is_object()
                {
                    return Err(err("原任务检查点损坏，已保留原有文件"));
                }
                checkpoint = row["checkpoint"].take();
                if checkpoint["version"] == 1
                    && method == "scan_split.execute_async"
                    && !checkpoint["scan"].is_null()
                {
                    let scan = &checkpoint["scan"];
                    if !scan["total_pages"].is_u64() || !scan["markers"].is_array() {
                        return Err(err("旧版扫描检查点无效"));
                    }
                    checkpoint["scan"] = json!({"legacy_complete":true,"total":scan["total_pages"],"next":scan["total_pages"],"markers":scan["markers"]});
                }
                checkpoint["version"] = json!(2);
            }
            row["retry_task_id"] = json!(id);
            row["updated_at"] = json!(time);
        }
        updated.push(json!({"task_id":id,"method":method,"state":"queued","params":params,
            "input_identities":inputs,"output_identities":outputs,"checkpoint":checkpoint,"created_at":time,
            "updated_at":time,"phase":"","current":0,"total":0,"file":"","error":"","output_files":files}));
        while updated.len() > MAX_TASKS {
            let i = updated
                .iter()
                .position(|r| r["state"] == "completed" || r["retry_task_id"].is_string())
                .or_else(|| updated.iter().position(terminal))
                .ok_or_else(|| err("任务记录已满，等待当前任务完成"))?;
            updated.remove(i);
        }
        let old = std::mem::replace(&mut self.rows, updated);
        if let Err(e) = self.snapshot(RESERVE) {
            self.rows = old;
            return Err(e);
        }
        self.writable()
    }
    pub fn list(&self, limit: usize) -> Value {
        // Only expose the task center fields. Retry grants and checkpoints can
        // contain thousands of records, and belong to the worker's journal.
        let tasks = self
            .rows
            .iter()
            .rev()
            .take(limit.clamp(1, 200))
            .map(|row| {
                let mut item = json!({
                    "output_files": outputs(row),
                    "output_count": entries(&row["output_files"]).len(),
                    "can_retry": self.blocked.is_none() && retryable(row)
                });
                for key in [
                    "task_id",
                    "method",
                    "state",
                    "phase",
                    "current",
                    "total",
                    "file",
                    "error",
                    "created_at",
                    "updated_at",
                    "scan_summary",
                ] {
                    if let Some(value) = row.get(key) {
                        item[key] = value.clone();
                    }
                }
                if row["method"] == "scan_split.scan_only" {
                    let limit = row["params"]["page_limit"].as_u64().unwrap_or_default();
                    item["scan_kind"] = Value::from(if limit > 0 { "quick" } else { "review" });
                }
                item
            })
            .collect::<Vec<_>>();
        let mut v = json!({"tasks":tasks});
        if let Some(e) = &self.blocked {
            v["storage_error"] = json!(e);
        }
        v
    }
    pub fn spec(&self, id: &str, retry: bool) -> Result<Value> {
        self.writable()?;
        let r = &self.rows[self.index(id)?];
        if !retry {
            return Ok(
                json!({"output_files":outputs(r),"output_identities":r["output_identities"]}),
            );
        }
        if !retryable(r) {
            return Err(err("仅可续做尚未重试的失败、取消或中断任务"));
        }
        Ok(
            json!({"method":r["method"],"params":r["params"],"input_identities":r["input_identities"],"output_identities":r["output_identities"]}),
        )
    }
    pub fn state(&mut self, id: &str, state: &str) -> Result<()> {
        self.change(id, vec![json!(["set", ["state"], state])], false)
    }
    pub fn progress(&mut self, id: &str, phase: &str, current: usize, total: usize) -> Result<()> {
        self.change(
            id,
            vec![
                json!(["set", ["phase"], phase]),
                json!(["set", ["current"], current]),
                json!(["set", ["total"], total]),
            ],
            false,
        )
    }
    pub fn scan(&mut self, id: &str, data: &Value) -> Result<()> {
        // Store each detected page once. Serializing the entire scan after
        // every hit would grow the append-only journal quadratically.
        let invalid = || err("扫描增量与当前进度不一致");
        let prior = &self.rows[self.index(id)?]["checkpoint"]["scan"];
        let start = prior["next"].as_u64().unwrap_or_default();
        let next = data["next"].as_u64().ok_or_else(invalid)?;
        let total = data["total"].as_u64().ok_or_else(invalid)?;
        let signature = data["signature"].as_str().ok_or_else(invalid)?;
        let markers = data["markers_delta"].as_array().ok_or_else(invalid)?;
        let evidence = data["marker_evidence_delta"]
            .as_array()
            .ok_or_else(invalid)?;
        if next <= start
            || next > total
            || total > 10_000
            || signature.is_empty()
            || markers.len() != evidence.len()
            || (!prior.is_null()
                && (prior["signature"] != signature
                    || prior["total"] != total
                    || !prior["markers"].is_array()))
        {
            return Err(invalid());
        }
        let suspects = read_suspects(&data["suspect_pages_delta"], start as usize..next as usize)
            .ok_or_else(invalid)?;
        let mut lower = start;
        for (marker, hit) in markers.iter().zip(evidence) {
            let index = marker.as_u64().ok_or_else(invalid)?;
            if !(lower..next).contains(&index) || hit["page_index"] != index {
                return Err(invalid());
            }
            lower = index + 1;
        }
        let mut changes = Vec::new();
        if prior.is_null() {
            changes.push(json!(["set", ["checkpoint", "scan"], {
                "next": next, "total": total, "signature": signature, "markers": markers,
                "marker_evidence": evidence, "suspect_pages": suspects
            }]));
        } else {
            changes.push(json!(["set", ["checkpoint", "scan", "next"], next]));
            if !suspects.is_empty() {
                let op = if prior["suspect_pages"].is_array() {
                    "append"
                } else {
                    "set"
                };
                changes.push(json!([
                    op,
                    ["checkpoint", "scan", "suspect_pages"],
                    suspects
                ]));
            }
            if !markers.is_empty() {
                let op = if prior["marker_evidence"].is_array() {
                    "append"
                } else {
                    "set"
                };
                changes.push(json!([
                    "append",
                    ["checkpoint", "scan", "markers"],
                    markers
                ]));
                changes.push(json!([
                    op,
                    ["checkpoint", "scan", "marker_evidence"],
                    evidence
                ]));
            }
        }
        self.change(id, changes, false)
    }
    pub fn saved_scan(&self, id: &str) -> Option<Value> {
        self.rows[self.index(id).ok()?]["checkpoint"]
            .get("scan")
            .cloned()
    }
    pub fn saved(&self, id: &str, key: &str, kind: &str) -> Option<Value> {
        let units = &self.rows[self.index(id).ok()?]["checkpoint"]["units"];
        let legacy = key
            .strip_prefix("group:")
            .map(|i| format!("pdf:{i}"))
            .or_else(|| {
                key.strip_prefix("split:")
                    .or_else(|| key.strip_prefix("scan:"))
                    .map(str::to_owned)
            });
        let unit = units
            .get(key)
            .or_else(|| legacy.and_then(|k| units.get(k)))?;
        unit["files"].get(kind).cloned()
    }
    pub fn commit(&mut self, id: &str, key: &str, kind: &str, receipt: Value) -> Result<()> {
        let r = &self.rows[self.index(id)?];
        let path = receipt["path"]
            .as_str()
            .ok_or_else(|| err("缺少输出路径"))?
            .to_owned();
        let replaced = self
            .saved(id, key, kind)
            .and_then(|v| v["path"].as_str().map(str::to_owned))
            .filter(|old| old != &path);
        let mut unit = r["checkpoint"]["units"]
            .get(key)
            .cloned()
            .unwrap_or(json!({"files":{}}));
        if !unit["files"].is_object() {
            return Err(err("任务检查点无效"));
        }
        unit["files"][kind] = receipt;
        unit["complete"] = json!(true);
        let mut changes = vec![json!(["set", ["checkpoint", "units", key], unit])];
        let known = self.known.entry(id.to_owned()).or_insert_with(|| {
            entries(&r["output_files"])
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        });
        if let Some(old) = replaced.as_ref().filter(|old| known.contains(*old)) {
            // Preserve the edited file on disk and in the parent record. The
            // retried task reports only the new artifact, in its original slot.
            let mut outputs = entries(&r["output_files"]).to_vec();
            for item in &mut outputs {
                if item.as_str() == Some(old) {
                    *item = json!(path);
                }
            }
            changes.push(json!(["set", ["output_files"], outputs]));
        } else if !known.contains(&path) {
            changes.push(json!(["append", ["output_files"], [path]]));
        }
        self.change(id, changes, false)?;
        let known = self.known.entry(id.to_owned()).or_default();
        if let Some(old) = replaced {
            known.remove(&old);
        }
        known.insert(path);
        Ok(())
    }
    pub fn finish(&mut self, id: &str, state: &str, result: &Value, message: &str) -> Result<()> {
        let r = &self.rows[self.index(id)?];
        let mut changes = vec![
            json!(["set", ["state"], state]),
            json!([
                "set",
                ["error"],
                message.chars().take(1024).collect::<String>()
            ]),
        ];
        if state == "completed" {
            // Completed jobs cannot be retried. Keep the output list and
            // summary for the task center, release receipts and recognition data.
            changes.push(json!(["remove", ["checkpoint"]]));
            changes.push(json!(["remove", ["input_identities"]]));
            let params = if r["method"] == "scan_split.scan_only" {
                json!({"page_limit":r["params"]["page_limit"]})
            } else {
                json!({})
            };
            changes.push(json!(["set", ["params"], params]));
            changes.push(json!(["set", ["phase"], "done"]));
            changes.push(json!(["set", ["current"], r["total"]]));
            let summary = match r["method"].as_str() {
                Some("scan_split.scan_only") => {
                    let markers = entries(&result["marker_pages"]);
                    json!({"total_pages":result["total_pages"],"marker_count":markers.len(),"marker_pages":&markers[..markers.len().min(12)]})
                }
                Some("scan_split.probe_page") => {
                    json!({"page_number":result["page_number"],"marked":result["marked"]})
                }
                _ => Value::Null,
            };
            if !summary.is_null() {
                changes.push(json!(["set", ["scan_summary"], summary]));
            }
        }
        self.known.remove(id);
        self.change(id, changes, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    #[test]
    fn scan_deltas_survive_interruption_and_discard_completed_checkpoints() {
        let dir = tempdir().unwrap();
        let mut journal = Journal::open(dir.path());
        let method = "scan_split.scan_only";
        let mut params = json!({"page_limit":24,"options":{"detection_mode":"stamp"}});
        journal.create("scan", method, &params).unwrap();
        let delta = |next, index| {
            json!({"next":next, "total":24, "signature":"sig",
          "markers_delta":[index], "marker_evidence_delta":[{"page_index":index,"hits":[{"kind":"stamp"}]}]})
        };
        journal.scan("scan", &delta(8, 2)).unwrap();
        assert!(journal.scan("scan", &delta(8, 2)).is_err());
        assert!(journal.scan("scan", &delta(16, 4)).is_err());
        let mut second = delta(16, 10);
        second["suspect_pages_delta"] = json!([{"page_index":7,"reason":"qr_undecoded"}]);
        assert!(journal.scan("scan", &second).is_err());
        second["suspect_pages_delta"][0]["page_index"] = json!(9);
        journal.scan("scan", &second).unwrap();
        drop(journal);
        let mut journal = Journal::open(dir.path());
        params["_resume_task_id"] = json!("scan");
        journal.create("resume", method, &params).unwrap();
        let mut last = delta(24, 23);
        last["suspect_pages_delta"] = json!([{"page_index":23,"reason":"stamp_borderline"}]);
        journal.scan("resume", &last).unwrap();
        let saved = journal.saved_scan("resume").unwrap();
        assert_eq!(
            saved["suspect_pages"],
            json!([
                {"page_index":9,"reason":"qr_undecoded"},{"page_index":23,"reason":"stamp_borderline"}
            ])
        );
        assert_eq!(saved["markers"], json!([2, 10, 23]));
        assert_eq!(saved["marker_evidence"][1]["page_index"], 10);
        journal
            .finish(
                "resume",
                "completed",
                &json!({"total_pages":24,"marker_pages":[2,10,23]}),
                "",
            )
            .unwrap();
        drop(journal);
        let journal = Journal::open(dir.path());
        assert!(journal.saved_scan("resume").is_none());
        let list = journal.list(5);
        assert_eq!(list["tasks"][0]["scan_kind"], "quick");
        assert_eq!(list["tasks"][0]["scan_summary"]["marker_count"], 3);
    }
    #[test]
    fn incomplete_line_and_partial_work_survive_restart() {
        let tmp = tempdir().unwrap();
        let mut j = Journal::open(tmp.path());
        let mut p = json!({"task_id":"old","auth":"NO_EXPORT","options":{"_private":"NO_EXPORT","Token":"NO_EXPORT","ok":true}});
        j.create("old", "pdf_tools.execute_async", &p).unwrap();
        assert!(!fs::read_to_string(&j.path).unwrap().contains("NO_EXPORT"));
        j.state("old", "running").unwrap();
        j.commit(
            "old",
            "group:1",
            "pdf",
            json!({"path":"out.pdf","size":123}),
        )
        .unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&j.events)
            .unwrap()
            .write_all(b"{\"sequence\":")
            .unwrap();
        let mut j = Journal::open(tmp.path());
        let list = j.list(1);
        assert_eq!(list["tasks"][0]["state"], "interrupted");
        assert_eq!(list["tasks"][0]["can_retry"], true);
        p["_resume_task_id"] = json!("old");
        let mut changed = p.clone();
        changed["options"]["ok"] = json!(false);
        assert!(j
            .create("new", "pdf_tools.execute_async", &changed)
            .is_err());
        j.create("new", "pdf_tools.execute_async", &p).unwrap();
        assert!(j.spec("old", true).is_err());
        assert_eq!(j.saved("new", "group:1", "pdf").unwrap()["size"], 123);
        j.commit(
            "new",
            "group:1",
            "pdf",
            json!({"path":"out_2.pdf","size":123}),
        )
        .unwrap();
        assert_eq!(
            j.spec("new", false).unwrap()["output_files"],
            json!(["out_2.pdf"])
        );
        assert_eq!(
            j.spec("old", false).unwrap()["output_files"],
            json!(["out.pdf"])
        );
        j.finish("new", "completed", &json!({}), "").unwrap();
        let j = Journal::open(tmp.path());
        assert_eq!(j.list(1)["tasks"][0]["output_count"], 1);
        assert!(j.spec("new", true).is_err());
    }
    #[test]
    fn invalid_journal_never_overwrites_evidence() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("tasks.events.jsonl");
        fs::write(&file, b"{broken}\n").unwrap();
        let mut j = Journal::open(tmp.path());
        assert!(j.list(10)["storage_error"].is_string());
        assert!(j.create("1", "test", &json!({})).is_err());
        assert_eq!(fs::read(file).unwrap(), b"{broken}\n");
    }
    #[test]
    fn v1_scan_resume_uses_all_pages_and_keeps_markers() {
        let tmp = tempdir().unwrap();
        let r = json!({"version":1,"sequence":0,"tasks":[{"task_id":"a","state":"running","method":"scan_split.execute_async",
            "params":{"pdf_path":"a.pdf"},"input_identities":{},"output_identities":{},"output_files":[],
            "checkpoint":{"version":1,"scan":{"total_pages":6,"markers":[0,2,4]},"units":{}}}]});
        fs::write(tmp.path().join("tasks.json"), r.to_string()).unwrap();
        let mut j = Journal::open(tmp.path());
        assert!(j
            .create(
                "b",
                "scan_split.execute_async",
                &json!({"_resume_task_id":"a","pdf_path":"b.pdf"})
            )
            .is_err());
        j.create(
            "b",
            "scan_split.execute_async",
            &json!({"_resume_task_id":"a","pdf_path":"a.pdf"}),
        )
        .unwrap();
        let saved = j.saved_scan("b").unwrap();
        assert_eq!(saved["markers"], json!([0, 2, 4]));
        assert_eq!(saved["next"], 6);
        assert_eq!(saved["legacy_complete"], true);
    }
    #[test]
    fn legacy_snapshot_replays_delta_and_deduplicates_outputs() {
        let tmp = tempdir().unwrap();
        let r = json!({"version":1,"sequence":2,"tasks":[{"task_id":"a","state":"running","method":"pdf_split.execute_async",
            "params":{},"input_identities":{},"output_identities":{},"output_files":[],"checkpoint":{"version":1,"operation":"old","units":{}}}]});
        fs::write(tmp.path().join("tasks.json"), r.to_string()).unwrap();
        let delta = json!({"sequence":3,"task_id":"a","changes":[["append",["output_files"],["test.pdf"]],
            ["set",["checkpoint","units","0:1"],{"files":{"pdf":{"path":"test.pdf"}}}]]});
        fs::write(tmp.path().join("tasks.events.jsonl"), format!("{delta}\n")).unwrap();
        let mut j = Journal::open(tmp.path());
        j.create(
            "b",
            "pdf_split.execute_async",
            &json!({"_resume_task_id":"a"}),
        )
        .unwrap();
        assert_eq!(
            j.saved("b", "split:0:1", "pdf").unwrap()["path"],
            "test.pdf"
        );
        j.commit("b", "split:0:1", "pdf", json!({"path":"test.pdf"}))
            .unwrap();
        assert_eq!(j.list(1)["tasks"][0]["output_count"], 1);
    }
}
