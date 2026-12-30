//! Workspace replacement and new document publication have different overwrite
//! policies. Both stage bytes on the destination volume and sync before renaming.
use crate::error::DesktopError;
use crate::path_utils::{normalize_case_key, safe_output_name};
use crate::task_control::CancelCheck;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[cfg(windows)]
fn move_file(source: &Path, destination: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut data = path.as_os_str().encode_wide().collect::<Vec<_>>();
        if data.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "文件路径包含无效字符",
            ));
        }
        data.push(0);
        Ok(data)
    }
    let source = wide(source)?;
    let destination = wide(destination)?;
    let flags = MOVEFILE_WRITE_THROUGH
        | if replace {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    // SAFETY: both buffers are NUL-terminated and remain live for the call.
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Only for replacing an owned file, e.g. settings or an update cache.
pub fn replace_file_atomic(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return move_file(source, destination, true);
    #[cfg(not(windows))]
    fs::rename(source, destination)
}

/// Commit one document with an OS-enforced no-overwrite operation.
pub fn publish_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return move_file(source, destination, false);
    #[cfg(not(windows))]
    {
        fs::hard_link(source, destination)?;
        fs::remove_file(source)
    }
}

struct StagedFile(PathBuf);

impl StagedFile {
    fn write(
        dir: &Path,
        writer: impl FnOnce(&mut File) -> Result<(), DesktopError>,
    ) -> Result<Self, DesktopError> {
        fs::create_dir_all(dir)?;
        // Keep the temporary name short even if the user's filename is near
        // the Windows component length limit. Never clean up an unowned path.
        let path = dir.join(format!(".filekit-{}.tmp", Uuid::new_v4().simple()));
        let mut file = File::options()
            .write(true)
            .read(true)
            .create_new(true)
            .open(&path)?;
        let staged = Self(path);
        writer(&mut file)?;
        file.flush()?;
        file.sync_all()?;
        Ok(staged)
    }
    fn finish(mut self) {
        self.0.clear();
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

pub fn write_bytes_atomic(destination: &Path, bytes: &[u8]) -> Result<(), DesktopError> {
    let parent = destination
        .parent()
        .ok_or_else(|| DesktopError::new("INVALID_PATH", "没有有效的输出目录"))?;
    let staged = StagedFile::write(parent, |file| Ok(file.write_all(bytes)?))?;
    replace_file_atomic(&staged.0, destination)
        .map_err(|e| DesktopError::new("ATOMIC_REPLACE_FAILED", e.to_string()))?;
    staged.finish();
    Ok(())
}

/// Preview and publication must use the same suffix, normalization and limit.
fn candidates(dir: &Path, filename: &str) -> impl Iterator<Item = PathBuf> {
    let dir = dir.to_owned();
    let safe = safe_output_name(filename, "output", false);
    let path = Path::new(&safe);
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1..=10_000).map(move |n| {
        if n == 1 {
            dir.join(&safe)
        } else {
            dir.join(format!("{stem}_{n}{ext}"))
        }
    })
}

fn exhausted(filename: &str) -> DesktopError {
    DesktopError::new(
        "OUTPUT_CONFLICT",
        format!("无法生成唯一输出文件名，已尝试 10000 个名称：{filename}"),
    )
}

/// A preview is a read-only plan. It reserves names only within this batch.
pub fn plan_output_path(
    dir: &Path,
    filename: &str,
    used: &mut HashSet<String>,
) -> Result<PathBuf, DesktopError> {
    for candidate in candidates(dir, filename) {
        let key = normalize_case_key(&candidate);
        if used.contains(&key) {
            continue;
        }
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                used.insert(key);
                return Ok(candidate);
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(exhausted(filename))
}

pub fn write_new_output(
    dir: &Path,
    filename: &str,
    writer: impl FnOnce(&mut File) -> Result<(), DesktopError>,
    check: &dyn CancelCheck,
) -> Result<PathBuf, DesktopError> {
    check.check()?;
    let staged = StagedFile::write(dir, writer)?;
    for candidate in candidates(dir, filename) {
        // The user may cancel or replace the directory while a large file
        // is being written. Recheck immediately before each publish.
        check.check()?;
        match publish_exclusive(&staged.0, &candidate) {
            Ok(()) => {
                staged.finish();
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(exhausted(filename))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_control::{NoopCancel, TaskControl};

    #[test]
    fn failed_or_cancelled_writes_leave_original_intact_and_no_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("扫描.pdf");
        write_bytes_atomic(&path, b"old").unwrap();
        write_bytes_atomic(&path, b"current").unwrap();
        let ctl = TaskControl::default();
        let failed = write_new_output(
            dir.path(),
            "扫描.pdf",
            |file| {
                file.write_all(b"partial")?;
                Err(DesktopError::new("TEST", "interrupted"))
            },
            &ctl,
        );
        assert_eq!(failed.unwrap_err().code, "TEST");
        let cancelled = write_new_output(
            dir.path(),
            "扫描.pdf",
            |file| {
                file.write_all(b"complete")?;
                ctl.cancel();
                Ok(())
            },
            &ctl,
        );
        assert!(cancelled.unwrap_err().is_cancelled());
        assert_eq!(fs::read(&path).unwrap(), b"current");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn concurrent_writers_commit_distinct_files_even_with_the_same_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut planned = HashSet::new();
        let mut expected = (0..8)
            .map(|_| plan_output_path(root, "同名.pdf", &mut planned).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        let mut actual = std::thread::scope(|scope| {
            let threads = (0..8u8)
                .map(|n| {
                    scope.spawn(move || {
                        let file = write_new_output(
                            root,
                            "同名.pdf",
                            |f| Ok(f.write_all(&[n])?),
                            &NoopCancel,
                        )
                        .unwrap();
                        assert_eq!(fs::read(&file).unwrap(), [n]);
                        file
                    })
                })
                .collect::<Vec<_>>();
            threads
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect::<Vec<_>>()
        });
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected);
    }
}
