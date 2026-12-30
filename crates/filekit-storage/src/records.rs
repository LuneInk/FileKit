use filekit_core::{atomic::write_bytes_atomic, DesktopError};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) type Result<T> = std::result::Result<T, DesktopError>;
pub(crate) fn err(msg: impl std::fmt::Display) -> DesktopError {
    DesktopError::new("STORAGE_ERROR", msg.to_string())
}
pub(crate) fn now() -> String {
    chrono::Local::now().to_rfc3339()
}
pub(crate) fn read(path: &Path, limit: u64) -> Result<Option<Value>> {
    let file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    use std::io::Read;
    let mut raw = vec![];
    file.take(limit + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > limit {
        return Err(err(format!("{} 文件过大，原内容已保留", path.display())));
    }
    serde_json::from_slice(&raw)
        .map(Some)
        .map_err(|e| err(format!("无法解析 {}，已保留原文件：{e}", path.display())))
}

pub struct Records {
    root: PathBuf,
    session: String,
    history: Vec<Value>,
    history_error: Option<String>,
    unreadable: bool,
}
impl Records {
    pub fn open(root: &Path) -> Self {
        let result =
            read(&root.join("history.json"), 10 * 1024 * 1024).and_then(|data| match data {
                Some(Value::Array(records)) => Ok(records),
                None => Ok(vec![]),
                _ => Err(err("历史记录格式错误，原文件已保留")),
            });
        let history_error = result.as_ref().err().map(ToString::to_string);
        Self {
            root: root.to_owned(),
            session: Uuid::new_v4().simple().to_string(),
            unreadable: history_error.is_some(),
            history: result.unwrap_or_default(),
            history_error,
        }
    }

    pub fn preset(&self, method: &str, p: &Value) -> Result<Value> {
        let scope = p["scope"].as_str().ok_or_else(|| err("方案类别无效"))?;
        if !matches!(scope, "workbench" | "scan") {
            return Err(err("方案类别无效"));
        }
        let path = self.root.join("presets.json");
        let mut records = match read(&path, 1_048_576)? {
            Some(mut data) if data["version"] == 1 && data["presets"].is_array() => data["presets"]
                .take()
                .as_array()
                .cloned()
                .unwrap_or_default(),
            Some(_) => return Err(err("方案文件格式无效，原文件已保留")),
            None => vec![],
        };
        if method == "presets.list" {
            records.retain(|r| r["scope"] == scope);
            return Ok(Value::Array(records));
        }
        let result = if method == "presets.save" {
            let name = p["name"].as_str().unwrap_or_default().trim();
            if !(1..=50).contains(&name.chars().count()) {
                return Err(err("方案名须为 1–50 个字符"));
            }
            let settings = &p["settings"];
            if !settings.is_object() || serde_json::to_vec(settings).map_err(err)?.len() > 16000 {
                return Err(err("方案内容无效或超过 16 KB"));
            }
            let id = records
                .iter()
                .find(|r| r["scope"] == scope && r["name"] == name)
                .and_then(|r| r["id"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| Uuid::new_v4().simple().to_string());
            records.retain(|r| r["id"] != id);
            if records.len() >= 50 {
                return Err(err("最多保存 50 个方案，请先删除不需要的方案"));
            }
            let saved = json!({"id":id,"scope":scope,"name":name,"settings":settings});
            records.push(saved.clone());
            saved
        } else if method == "presets.delete" {
            let id = p["id"].as_str().ok_or_else(|| err("缺少方案编号"))?;
            records.retain(|r| r["scope"] != scope || r["id"] != id);
            json!({"deleted":true})
        } else {
            return Err(err("方案操作无效"));
        };
        let bytes = serde_json::to_vec(&json!({"version":1,"presets":records})).map_err(err)?;
        if bytes.len() > 1_048_576 {
            return Err(err("方案文件过大"));
        }
        write_bytes_atomic(&path, &bytes)?;
        Ok(result)
    }

    pub fn add(
        &mut self,
        operation: &str,
        description: &str,
        result: &Value,
        success: bool,
        error: Option<&str>,
    ) -> Result<()> {
        if self.unreadable {
            return Err(err("历史记录暂不可写，原文件已保留"));
        }
        // Keep summaries bounded, without document contents or OCR text.
        let mut details = json!({});
        for key in [
            "total",
            "successful",
            "unchanged",
            "failed",
            "total_pages",
            "output_pages",
            "input_pages",
            "action",
            "bytes_after",
            "bytes_before",
            "output_count",
            "elapsed_ms",
            "page_number",
            "marked",
            "reason",
            "performance_stats",
            "cancelled",
            "pdf_path",
            "output_dir",
            "prefix",
            "options",
        ] {
            if let Some(v) = result.get(key) {
                if !v.is_null() {
                    details[key] = v.clone();
                }
            }
        }
        for key in [
            "errors",
            "output_files",
            "operations",
            "warnings",
            "suspect_segments",
            "failed_segments",
            "pending_segments",
            "marker_pages",
            "log_tail",
        ] {
            if let Some(items) = result[key].as_array() {
                let mut size = 0;
                let samples = items
                    .iter()
                    .take(80)
                    .take_while(|item| {
                        size += item.to_string().len();
                        size <= 8000
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let orig = result
                    .get(format!("{key}_original_count"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(items.len())
                    .max(items.len());
                if orig > samples.len() || result[format!("{key}_truncated")] == true {
                    details[format!("{key}_truncated")] = json!(true);
                    details[format!("{key}_original_count")] = json!(orig);
                }
                details[key] = json!(samples);
            }
        }
        let cancelled = result["cancelled"] == true;
        let has_warning = result["warnings"].as_array().is_some_and(|a| !a.is_empty())
            || result["suspect_segments"]
                .as_array()
                .is_some_and(|a| !a.is_empty());
        let level = if cancelled {
            "warning"
        } else if !success || error.is_some() {
            "error"
        } else if has_warning {
            "warning"
        } else {
            "success"
        };
        let entry = json!({"id":Uuid::new_v4().simple().to_string(),"operation_type":operation,"timestamp":now(),
            "description":description,"details":details,"session_id":self.session,"success":success,
            "error_message":error.map(|e|e.chars().take(2048).collect::<String>()),
            "level":level,"source":operation,"message":description});
        self.history.insert(0, entry);
        self.history.truncate(500);
        let mut bytes = serde_json::to_vec(&self.history).map_err(err)?;
        while bytes.len() > 10 * 1024 * 1024 && self.history.len() > 1 {
            self.history.truncate(self.history.len() * 9 / 10);
            bytes = serde_json::to_vec(&self.history).map_err(err)?;
        }
        let write = write_bytes_atomic(&self.root.join("history.json"), &bytes);
        self.history_error = write.as_ref().err().map(ToString::to_string);
        write
    }

    pub fn history(&mut self, method: &str, p: &Value) -> Result<Value> {
        if method == "history.clear" {
            let path = self.root.join("history.json");
            if self.unreadable && path.exists() {
                let backup_name = format!(
                    "history.json.corrupt.{}",
                    chrono::Local::now().format("%Y%m%d%H%M%S")
                );
                let _ = fs::rename(&path, self.root.join(backup_name));
            }
            write_bytes_atomic(&path, b"[]")?;
            self.history.clear();
            self.unreadable = false;
            self.history_error = None;
            return Ok(json!({"cleared":true,"session_id":self.session}));
        }
        let session = p["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| (p["current_session"] != false).then_some(self.session.as_str()));
        let op = p["operation_type"].as_str().filter(|s| !s.is_empty());
        let recent = self
            .history
            .iter()
            .filter(|r| {
                session.is_none_or(|s| r["session_id"] == s)
                    && op.is_none_or(|s| r["operation_type"] == s)
            })
            .take(p["count"].as_u64().unwrap_or(100).clamp(1, 500) as usize)
            .collect::<Vec<_>>();
        Ok(json!({"records":recent,"session_id":self.session,"storage_error":self.history_error}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preset_scopes_roundtrip_and_do_not_clobber_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let state = Records::open(dir.path());
        let a = json!({"scope":"scan","name":" 测试 ","settings":{"dpi":180}});
        let saved = state.preset("presets.save", &a).unwrap();
        assert_eq!(state.preset("presets.save", &a).unwrap()["id"], saved["id"]);
        assert_eq!(
            state
                .preset("presets.list", &json!({"scope":"workbench"}))
                .unwrap(),
            json!([])
        );
        let corrupt = dir.path().join("presets.json");
        fs::write(&corrupt, "invalid").unwrap();
        assert!(state.preset("presets.save", &a).is_err());
        assert_eq!(fs::read_to_string(corrupt).unwrap(), "invalid");
    }

    #[test]
    fn history_level_prioritizes_error_over_warning_and_recovers_corrupt_file_on_clear() {
        let dir = tempfile::tempdir().unwrap();
        let mut records = Records::open(dir.path());
        records
            .add(
                "scan_split",
                "扫描拆分 测试.pdf",
                &json!({
                    "warnings": ["发现 1 个超长分段"],
                    "options": {"detection_mode": "stamp", "dpi": 220},
                    "log_tail": ["line 1", "line 2"],
                    "log_tail_original_count": 120,
                    "log_tail_truncated": true,
                    "failed_segments": [{"index": 2, "start_page": 3, "end_page": 4, "page_count": 2}],
                    "pending_segments": [],
                }),
                false,
                Some("磁盘空间不足"),
            )
            .unwrap();
        let got = records
            .history("history.get", &json!({"current_session": false}))
            .unwrap();
        let first = &got["records"][0];
        assert_eq!(first["level"], "error");
        assert_eq!(first["details"]["options"]["dpi"], 220);
        assert_eq!(first["details"]["log_tail_original_count"], 120);
        assert_eq!(first["details"]["failed_segments"][0]["index"], 2);

        // Corrupt history.json is preserved on open, then backed up and recovered on clear.
        fs::write(dir.path().join("history.json"), b"{corrupt").unwrap();
        let mut broken = Records::open(dir.path());
        assert!(broken
            .add("rename", "test", &json!({}), true, None)
            .is_err());
        assert_eq!(
            broken.history("history.clear", &json!({})).unwrap()["cleared"],
            true
        );
        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("history.json.corrupt.")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(backups[0].path()).unwrap(), b"{corrupt");
        broken
            .add("rename", "recovered", &json!({}), true, None)
            .unwrap();
    }
}
