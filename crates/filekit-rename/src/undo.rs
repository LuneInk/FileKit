use crate::engine::{abs_path_string, normalize_abs_case_key, FileOperationRecord};
use filekit_core::DesktopError;
use filekit_security::{capture_identity, capture_open_document, PathKind};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::path::Path;
use uuid::Uuid;

pub const MAX_UNDO_TOKENS: usize = 50;
pub const MAX_UNDO_OPERATIONS: usize = 50_000;

/// OS-level file object identity `(dev, ino, size, mtime_ns)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStatIdentity {
    pub dev: String,
    pub ino: String,
    pub size: String,
    pub mtime_ns: String,
}

/// Content-bound identity `(abs_path, size, sha256)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentIdentity {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// Full pre-undo identity binding both the file object and its cryptographic content digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameOutputIdentity {
    pub file: FileStatIdentity,
    pub content: ContentIdentity,
}

/// Stored undo operation entry inside `RenameUndoStore`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoOperation {
    pub original_path: String,
    pub new_path: String,
    pub operation_type: String,
    pub success: bool,
    pub identity: Option<RenameOutputIdentity>,
}

/// Successfully undone item returned in `UndoResult::restored`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoRestoredItem {
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
}

/// Failed undo item returned in `UndoResult::failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoFailedItem {
    pub path: String,
    pub error: String,
}

/// Result returned by `RenameUndoStore::undo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoResult {
    pub restored: Vec<UndoRestoredItem>,
    pub failed: Vec<UndoFailedItem>,
}

fn is_same_file(left: &str, right: &str) -> bool {
    let Ok(a) = capture_identity(left, PathKind::File) else {
        return false;
    };
    let Ok(b) = capture_identity(right, PathKind::File) else {
        return false;
    };
    a.dev == b.dev && a.ino == b.ino
}

/// Open the file itself without following a substituted symlink.
fn open_for_check(path: &str) -> Result<File, DesktopError> {
    #[cfg(windows)]
    return filekit_core::win32::hold_original(Path::new(path));
    #[cfg(not(windows))]
    {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(DesktopError::new(
                "INVALID_UNDO_TARGET",
                "撤销目标不是普通文件",
            ));
        }
        Ok(File::open(path)?)
    }
}

/// Hash the actual handle retained until the remove or rename operation.
fn checked_output(file: &mut File, path: &str) -> Result<RenameOutputIdentity, DesktopError> {
    let saved = capture_open_document(file, path, u64::MAX)?;
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(DesktopError::new(
            "INVALID_UNDO_TARGET",
            "撤销目标不是普通文件",
        ));
    }
    let invalid = || DesktopError::new("INVALID_UNDO_TARGET", "无法核实撤销目标");
    Ok(RenameOutputIdentity {
        content: ContentIdentity {
            path: abs_path_string(path),
            size: saved.size.parse().map_err(|_| invalid())?,
            sha256: saved.sha256.ok_or_else(invalid)?,
        },
        file: FileStatIdentity {
            dev: saved.dev,
            ino: saved.ino,
            size: saved.size,
            mtime_ns: saved.mtime_ns,
        },
    })
}

pub fn capture_output_identity(path: &str) -> Result<RenameOutputIdentity, DesktopError> {
    checked_output(&mut open_for_check(path)?, path)
}

/// Keep the original readable and unchanged until the verified copy is removed.
/// The original might have been edited, moved or deleted after the preview.
fn undo_one(op: &UndoOperation, copy: bool) -> Result<(), String> {
    let expected = op
        .identity
        .as_ref()
        .ok_or("目标身份或内容已发生变化，已保留文件；无法安全撤销")?;
    #[cfg(windows)]
    let mut target = filekit_core::win32::open_for_protected_rename(Path::new(&op.new_path))
        .map_err(|err| format!("无法锁定撤销目标，已保留文件：{}", err.message))?;
    #[cfg(not(windows))]
    let mut target = open_for_check(&op.new_path).map_err(|err| err.message)?;
    let actual = checked_output(&mut target, &op.new_path).map_err(|err| err.message)?;
    if &actual != expected {
        return Err("目标身份或内容已发生变化，已保留文件；无法安全撤销".into());
    }
    if copy {
        let missing = "原件缺失或无法核实，已保留副本。恢复原件后可重试。";
        let mut held_original = open_for_check(&op.original_path).map_err(|_| missing)?;
        let original =
            checked_output(&mut held_original, &op.original_path).map_err(|_| missing)?;
        if original.content.size != expected.content.size
            || original.content.sha256 != expected.content.sha256
        {
            return Err("原件内容已更改，已保留副本。恢复原件后可重试。".into());
        }
        #[cfg(windows)]
        return filekit_core::win32::remove_open_copy(&target).map_err(|err| err.message);
        #[cfg(not(windows))]
        return fs::remove_file(&op.new_path).map_err(|err| err.to_string());
    }
    let case_only = cfg!(windows)
        && normalize_abs_case_key(&op.original_path) == normalize_abs_case_key(&op.new_path);
    if fs::symlink_metadata(&op.original_path).is_ok()
        && !(case_only && is_same_file(&op.original_path, &op.new_path))
    {
        return Err("原路径已存在，跳过避免覆盖".into());
    }
    #[cfg(windows)]
    return filekit_core::win32::rename_open_handle(
        &target,
        Path::new(&abs_path_string(&op.new_path)),
        Path::new(&abs_path_string(&op.original_path)),
    )
    .map_err(|err| err.message);
    #[cfg(not(windows))]
    filekit_core::atomic::publish_exclusive(Path::new(&op.new_path), Path::new(&op.original_path))
        .map_err(|err| err.to_string())
}

/// Thread-safe, bounded FIFO store for rename undo tokens.
pub struct RenameUndoStore {
    max_tokens: usize,
    max_operations: usize,
    entries: Mutex<VecDeque<(String, Vec<UndoOperation>)>>,
}

impl Default for RenameUndoStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RenameUndoStore {
    pub fn new() -> Self {
        Self::with_limits(MAX_UNDO_TOKENS, MAX_UNDO_OPERATIONS)
    }

    pub fn with_limits(max_tokens: usize, max_operations: usize) -> Self {
        Self {
            max_tokens: max_tokens.max(1),
            max_operations: max_operations.max(1),
            entries: Mutex::new(VecDeque::new()),
        }
    }

    /// Capture output identities for all changed, successful rename operations and issue an undo token.
    /// Returns `None` if no operation changed a file path.
    pub fn record_operations(&self, operations: &[FileOperationRecord]) -> Option<String> {
        let mut undo_ops: Vec<UndoOperation> = Vec::new();
        for op in operations {
            if !op.success || op.new_path == op.original_path {
                continue;
            }
            // The rename succeeded, but an unverifiable output is never safe to delete.
            let identity = capture_output_identity(&op.new_path).ok();
            undo_ops.push(UndoOperation {
                original_path: op.original_path.clone(),
                new_path: op.new_path.clone(),
                operation_type: op.operation_type.clone(),
                success: true,
                identity,
            });
        }
        if undo_ops.is_empty() {
            return None;
        }

        let token = Uuid::new_v4().simple().to_string();
        self.insert_with_eviction(token.clone(), undo_ops);
        Some(token)
    }

    /// Insert pre-built undo operations under a specific token (useful for custom integrations and tests).
    pub fn insert_raw_for_token(&self, token: impl Into<String>, ops: Vec<UndoOperation>) {
        self.insert_with_eviction(token.into(), ops);
    }

    fn insert_with_eviction(&self, token: String, ops: Vec<UndoOperation>) {
        let mut entries = self.entries.lock();
        if let Some(pos) = entries.iter().position(|(k, _)| k == &token) {
            entries.remove(pos);
        }
        entries.push_back((token, ops));

        while entries.len() > self.max_tokens {
            entries.pop_front();
        }

        let mut total_ops: usize = entries.iter().map(|(_, list)| list.len()).sum();
        while total_ops > self.max_operations && entries.len() > 1 {
            if let Some((_, evicted)) = entries.pop_front() {
                total_ops = total_ops.saturating_sub(evicted.len());
            } else {
                break;
            }
        }
    }

    pub fn contains_token(&self, token: &str) -> bool {
        self.entries.lock().iter().any(|(k, _)| k == token)
    }

    pub fn token_count(&self) -> usize {
        self.entries.lock().len()
    }

    pub fn total_operations(&self) -> usize {
        self.entries.lock().iter().map(|(_, list)| list.len()).sum()
    }

    /// Undo a rename batch by token.
    ///
    /// - Verifies exact `(dev, ino, size, mtime_ns)` + SHA-256 identity before touching each file.
    /// - `"copy"` removes `new_path`; `"overwrite"` renames `new_path -> original_path` (guarding
    ///   against clobbering existing files while allowing Windows case-only restores).
    /// - Retains only failed items under the same token for retry; removes the token once empty.
    pub fn undo(&self, token: &str) -> UndoResult {
        if token.is_empty() {
            return UndoResult {
                restored: Vec::new(),
                failed: vec![UndoFailedItem {
                    path: String::new(),
                    error: "缺少撤销令牌".to_string(),
                }],
            };
        }

        let operations = {
            let mut entries = self.entries.lock();
            let position = entries.iter().position(|(key, _)| key == token);
            position.and_then(|i| entries.remove(i)).map(|(_, ops)| ops)
        };

        let Some(operations) = operations else {
            return UndoResult {
                restored: Vec::new(),
                failed: vec![UndoFailedItem {
                    path: String::new(),
                    error: "撤销令牌无效或已使用".to_string(),
                }],
            };
        };

        if operations.is_empty() {
            return UndoResult {
                restored: Vec::new(),
                failed: vec![UndoFailedItem {
                    path: String::new(),
                    error: "撤销令牌无效或已使用".to_string(),
                }],
            };
        }

        let mut restored: Vec<UndoRestoredItem> = Vec::new();
        let mut failed: Vec<UndoFailedItem> = Vec::new();
        let mut remaining: Vec<UndoOperation> = Vec::new();

        for op in operations {
            if !op.success {
                continue;
            }
            let op_kind = op.operation_type.to_ascii_lowercase();
            if op_kind != "copy" && op_kind != "overwrite" {
                failed.push(UndoFailedItem {
                    path: op.new_path.clone(),
                    error: "无法核实操作类型，已保留文件".to_string(),
                });
                remaining.push(op);
                continue;
            }
            if op.original_path.is_empty() || op.new_path.is_empty() {
                failed.push(UndoFailedItem {
                    path: op.new_path.clone(),
                    error: "撤销路径不完整，已保留文件".to_string(),
                });
                remaining.push(op);
                continue;
            }
            if abs_path_string(&op.original_path) == abs_path_string(&op.new_path) {
                failed.push(UndoFailedItem {
                    path: op.new_path.clone(),
                    error: "原文件与撤销目标相同，已保留文件".to_string(),
                });
                remaining.push(op);
                continue;
            }
            if !Path::new(&op.new_path).exists() {
                failed.push(UndoFailedItem {
                    path: op.new_path.clone(),
                    error: "目标不存在".to_string(),
                });
                remaining.push(op);
                continue;
            }

            match undo_one(&op, op_kind == "copy") {
                Ok(()) => restored.push(UndoRestoredItem {
                    from: op.new_path,
                    to: op.original_path,
                    operation: (op_kind == "copy").then(|| "copy".to_owned()),
                }),
                Err(error) => {
                    failed.push(UndoFailedItem {
                        path: op.new_path.clone(),
                        error,
                    });
                    remaining.push(op);
                }
            }
        }
        // The token is claimed before I/O, so two callers cannot undo the same copy.
        if !remaining.is_empty() {
            self.insert_with_eviction(token.to_owned(), remaining);
        }
        UndoResult { restored, failed }
    }
}
