use crate::{open_file_identity, FileIdentity};
use filekit_core::path_utils::normalize_case_key;
#[cfg(windows)]
use filekit_core::win32::{open_for_protected_rename, rename_open_handle};
use filekit_core::DesktopError;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Bind deferred reads and protected renames to file identities captured at IPC entry.
/// Restrict reads to files whose identities were authorized by the host.
#[derive(Debug, Clone, Default)]
pub struct InputGuard {
    identities: Option<HashMap<String, FileIdentity>>,
}

impl InputGuard {
    pub fn unguarded() -> Self {
        Self { identities: None }
    }

    pub fn enforced(identities: HashMap<String, FileIdentity>) -> Self {
        Self {
            identities: Some(identities),
        }
    }

    pub fn from_json_map(
        raw: Option<&serde_json::Value>,
        required: bool,
    ) -> Result<Self, DesktopError> {
        let Some(val) = raw else {
            return if required {
                Err(DesktopError::new(
                    "MISSING_INPUT_IDENTITY",
                    "缺少输入文件授权信息",
                ))
            } else {
                Ok(Self::unguarded())
            };
        };
        let Some(obj) = val.as_object() else {
            return Err(DesktopError::new(
                "MISSING_INPUT_IDENTITY",
                "缺少输入文件授权信息",
            ));
        };
        let mut map = HashMap::with_capacity(obj.len());
        for (k, v) in obj {
            let id: FileIdentity = serde_json::from_value(v.clone())
                .map_err(|_| DesktopError::new("INVALID_INPUT_IDENTITY", "输入文件授权信息无效"))?;
            map.insert(k.clone(), id);
        }
        Ok(Self::enforced(map))
    }

    pub fn is_enforced(&self) -> bool {
        self.identities.is_some()
    }

    fn expected_for(&self, path: &str) -> Result<Option<&FileIdentity>, DesktopError> {
        let Some(map) = self.identities.as_ref() else {
            return Ok(None);
        };
        if let Some(id) = map.get(path) {
            return Ok(Some(id));
        }
        let target_key = normalize_case_key(Path::new(path));
        for (k, v) in map {
            if normalize_case_key(Path::new(k)) == target_key {
                return Ok(Some(v));
            }
        }
        Err(DesktopError::new(
            "INPUT_NOT_AUTHORIZED",
            "输入文件未经授权，请重新选择",
        ))
    }

    /// Open `path` and verify handle-based identity matches the authorized grant.
    pub fn open_input(&self, path: &str, for_rename: bool) -> Result<File, DesktopError> {
        let expected = self.expected_for(path)?;
        let file = {
            #[cfg(windows)]
            {
                if for_rename {
                    open_for_protected_rename(Path::new(path))?
                } else {
                    File::open(path).map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?
                }
            }
            #[cfg(not(windows))]
            {
                let _ = for_rename;
                File::open(path).map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?
            }
        };

        let meta = file
            .metadata()
            .map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?;
        if !meta.is_file() {
            return Err(DesktopError::new("INVALID_INPUT", "输入路径不是普通文件"));
        }

        if let Some(exp) = expected {
            verify_open_handle_identity(&file, path, exp)?;
        }
        Ok(file)
    }

    /// Read full file bytes with pre-read size bound and post-read TOCTOU verification.
    pub fn read_input_bytes(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>, DesktopError> {
        self.read_input_chunks(path, max_bytes, |_| Ok(()))
    }

    /// Process each bounded chunk while the same verified handle remains open.
    /// Allows cancellation and hashing without a second walk over a large PDF.
    pub fn read_input_chunks(
        &self,
        path: &str,
        max_bytes: u64,
        consume: impl FnMut(&[u8]) -> Result<(), DesktopError>,
    ) -> Result<Vec<u8>, DesktopError> {
        self.input_chunks(path, max_bytes, true, consume)
    }

    /// Hash-only checks have the same identity and change checks as a full
    /// read, but can reuse one buffer even for a gigabyte-sized reference.
    pub fn visit_input_chunks(
        &self,
        path: &str,
        max_bytes: u64,
        consume: impl FnMut(&[u8]) -> Result<(), DesktopError>,
    ) -> Result<(), DesktopError> {
        self.input_chunks(path, max_bytes, false, consume).map(drop)
    }

    fn input_chunks(
        &self,
        path: &str,
        max_bytes: u64,
        retain: bool,
        mut consume: impl FnMut(&[u8]) -> Result<(), DesktopError>,
    ) -> Result<Vec<u8>, DesktopError> {
        const CHUNK: usize = 4 * 1024 * 1024;
        let mut file = self.open_input(path, false)?;
        let before = capture_handle_stat(&file)?;
        if before.0 > max_bytes {
            return Err(DesktopError::new(
                "FILE_TOO_LARGE",
                "输入文件超过允许的大小上限",
            ));
        }
        if retain && before.0 > crate::MAX_INPUT_PDF_FILE_SIZE {
            filekit_core::budget::check_memory(before.0 + 128 * filekit_core::budget::MIB, None)?;
        }
        let size = usize::try_from(before.0)
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or_else(|| DesktopError::new("FILE_TOO_LARGE", "文件过大"))?;
        let mut buf = Vec::new();
        buf.try_reserve_exact(if retain { size } else { size.min(CHUNK) })
            .map_err(|_| {
                DesktopError::new("MEMORY_BUDGET_EXCEEDED", "可用内存不足，无法载入文件")
            })?;
        let mut total = 0;
        while total < size {
            if !retain {
                buf.clear();
            }
            let start = buf.len();
            let chunk = (size - total).min(CHUNK);
            let read = (&mut file)
                .take(chunk as u64)
                .read_to_end(&mut buf)
                .map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?;
            total += read;
            consume(&buf[start..])?;
            if read < chunk {
                break;
            }
        }
        let after = capture_handle_stat(&file)?;
        if (total as u64) > max_bytes {
            return Err(DesktopError::new(
                "FILE_TOO_LARGE",
                "输入文件超过允许的大小上限",
            ));
        }
        if (total as u64) != before.0 || after != before {
            return Err(DesktopError::new(
                "INPUT_CHANGED",
                "输入文件已发生变化，请重新选择后重试",
            ));
        }
        Ok(buf)
    }

    /// Protected handle-based rename (`SetFileInformationByHandle` on Windows) with rollback.
    pub fn rename_input(&self, path: &str, destination: &str) -> Result<(), DesktopError> {
        #[cfg(windows)]
        {
            let file = self.open_input(path, true)?;
            let original_abs = std::path::PathBuf::from(path);
            let destination_abs = std::path::PathBuf::from(destination);
            rename_open_handle(&file, &original_abs, &destination_abs)
        }
        #[cfg(not(windows))]
        {
            if self.is_enforced() {
                return Err(DesktopError::new(
                    "UNSUPPORTED",
                    "当前平台不支持受保护的原地重命名",
                ));
            }
            std::fs::rename(path, destination)
                .map_err(|e| DesktopError::new("RENAME_FAILED", e.to_string()))
        }
    }
}

fn capture_handle_stat(file: &File) -> Result<(u64, String), DesktopError> {
    let meta = file
        .metadata()
        .map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos().to_string())
        .unwrap_or_default();
    Ok((meta.len(), mtime))
}

fn verify_open_handle_identity(
    file: &File,
    path: &str,
    expected: &FileIdentity,
) -> Result<(), DesktopError> {
    let observed = open_file_identity(file, path)?;
    let wrong_path = expected.canonical.as_deref().is_some_and(|canonical| {
        normalize_case_key(Path::new(&observed.canonical))
            != normalize_case_key(Path::new(canonical))
    });
    if wrong_path
        || observed.dev != expected.dev
        || observed.ino != expected.ino
        || observed.size != expected.size
        || observed.mtime_ns != expected.mtime_ns
    {
        return Err(DesktopError::new(
            "INPUT_CHANGED",
            "输入文件已发生变化，请重新选择后重试",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_checks_cover_every_chunk_and_stop_on_change_or_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("large.pdf");
        let path = file.to_str().unwrap();
        let size = 4 * 1024 * 1024 + 137;
        File::create(path).unwrap().set_len(size).unwrap();
        let guard = InputGuard::unguarded();
        let mut seen = vec![];
        guard
            .visit_input_chunks(path, size, |bytes| {
                seen.push(bytes.len());
                Ok(())
            })
            .unwrap();
        assert_eq!(seen, [4 * 1024 * 1024, 137]);
        assert_eq!(
            guard.read_input_bytes(path, size).unwrap().len(),
            size as usize
        );
        assert!(guard
            .visit_input_chunks(path, size - 1, |_| panic!("too large"))
            .is_err());
        assert!(guard
            .visit_input_chunks(path, size, |_| Err(DesktopError::cancelled()))
            .unwrap_err()
            .is_cancelled());
        let changed = guard.visit_input_chunks(path, size, |_| {
            File::options().write(true).open(path)?.set_len(1)?;
            Ok(())
        });
        assert_eq!(changed.unwrap_err().code, "INPUT_CHANGED");
    }
}
