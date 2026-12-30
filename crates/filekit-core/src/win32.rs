use crate::error::DesktopError;
use std::fs::File;
#[cfg(windows)]
use {
    crate::path_utils::strip_windows_verbatim_prefix,
    std::{
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::Path,
    },
    windows_sys::Win32::{
        Foundation::GENERIC_READ,
        Storage::FileSystem::{
            FileDispositionInfo, FileDispositionInfoEx, FileRenameInfo, GetFinalPathNameByHandleW,
            SetFileInformationByHandle, DELETE, FILE_DISPOSITION_FLAG_DELETE,
            FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFO,
            FILE_DISPOSITION_INFO_EX, FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO,
            FILE_SHARE_READ,
        },
    },
};

/// Deny writes and replacement until the caller finishes checking and using this file.
/// Opening the link itself also prevents operations from following a swapped symlink.
#[cfg(windows)]
fn open_protected(path: &Path, access: u32) -> Result<File, DesktopError> {
    let file = File::options()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(DesktopError::new("INVALID_INPUT", "操作对象不是普通文件"));
    }
    Ok(file)
}

#[cfg(windows)]
pub fn open_for_protected_rename(path: &Path) -> Result<File, DesktopError> {
    open_protected(path, GENERIC_READ | DELETE)
}

#[cfg(windows)]
pub fn hold_original(path: &Path) -> Result<File, DesktopError> {
    open_protected(path, GENERIC_READ)
}

/// Mark only the verified copy for deletion. Never clear read-only attributes
/// on a different object or fall back to deleting by a replaceable path.
#[cfg(windows)]
pub fn remove_open_copy(file: &File) -> Result<(), DesktopError> {
    let disposition = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: both calls use the same live DELETE handle and the type/length
    // corresponding to the information class. The kernel copies the flags.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfoEx,
            std::ptr::from_ref(&disposition).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    };
    if ok == 0 {
        // Older filesystems support the basic operation on writable files.
        let basic = FILE_DISPOSITION_INFO { DeleteFile: true };
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                std::ptr::from_ref(&basic).cast(),
                std::mem::size_of_val(&basic) as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
    }
    Ok(())
}

/// Query the live canonical path of an already-open file handle via `GetFinalPathNameByHandleW`.
#[cfg(windows)]
pub fn opened_file_canonical_path(file: &File) -> Result<String, DesktopError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let handle = file.as_raw_handle();
    let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
    if needed == 0 {
        return Err(DesktopError::new(
            "IO_ERROR",
            std::io::Error::last_os_error().to_string(),
        ));
    }
    let mut buf = vec![0u16; (needed as usize) + 1];
    let written =
        unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
    if written == 0 || (written as usize) >= buf.len() {
        return Err(DesktopError::new("IO_ERROR", "无法核实已打开文件的路径"));
    }
    let raw = OsString::from_wide(&buf[..written as usize])
        .to_string_lossy()
        .into_owned();
    Ok(strip_windows_verbatim_prefix(&raw))
}

#[cfg(not(windows))]
pub fn opened_file_canonical_path(_file: &File) -> Result<String, DesktopError> {
    Err(DesktopError::new(
        "UNSUPPORTED",
        "仅支持 Windows 句柄路径查询",
    ))
}

/// Handle-based rename via `SetFileInformationByHandle(FileRenameInfo=3, ReplaceIfExists=0)`.
/// Properly handles UTF-16 byte length & explicit NUL terminator across all filename alignments,
/// and rolls back on the same open handle if the final filename does not match the expected basename.
#[cfg(windows)]
pub fn rename_open_handle(
    file: &File,
    original_abs: &Path,
    destination_abs: &Path,
) -> Result<(), DesktopError> {
    use std::os::windows::ffi::OsStrExt;
    let move_handle = |target: &Path| -> Result<(), DesktopError> {
        let name: Vec<u16> = target.as_os_str().encode_wide().collect();
        if name.contains(&0) || name.len() > 32_767 || name.is_empty() {
            return Err(DesktopError::new("INVALID_PATH", "文件路径无效或过长"));
        }
        let bytes = name.len() * std::mem::size_of::<u16>();
        let length = (std::mem::offset_of!(FILE_RENAME_INFO, FileName) + bytes + 2)
            .max(std::mem::size_of::<FILE_RENAME_INFO>());
        // Start zeroed (no replacement, no root directory, trailing NUL) and
        // aligned for the platform's pointer width, including 32-bit builds.
        let mut storage = vec![0usize; length.div_ceil(std::mem::size_of::<usize>())];
        let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: length includes the entire variable-size FileName. Its pointer
        // is derived from the allocated storage, never a one-item slice.
        let ok = unsafe {
            (*info).FileNameLength = bytes as u32;
            let dest = storage
                .as_mut_ptr()
                .cast::<u8>()
                .add(std::mem::offset_of!(FILE_RENAME_INFO, FileName))
                .cast::<u16>();
            std::ptr::copy_nonoverlapping(name.as_ptr(), dest, name.len());
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfo,
                info.cast(),
                length as u32,
            )
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(DesktopError::new(
                "RENAME_FAILED",
                std::io::Error::last_os_error().to_string(),
            ))
        }
    };

    move_handle(destination_abs)?;

    let verified = opened_file_canonical_path(file).and_then(|actual| {
        let actual_name = Path::new(&actual).file_name();
        let expected_name = destination_abs.file_name();
        if actual_name != expected_name {
            Err(DesktopError::new(
                "RENAME_VERIFY_FAILED",
                "实际文件名与预览不符",
            ))
        } else {
            Ok(())
        }
    });

    if let Err(err) = verified {
        if let Err(rollback_err) = move_handle(original_abs) {
            return Err(DesktopError::new(
                "RENAME_ROLLBACK_FAILED",
                format!("无法核实重命名结果，恢复原名失败，请检查原目录：{rollback_err}"),
            ));
        }
        return Err(DesktopError::new(
            "RENAME_VERIFY_FAILED",
            format!("无法核实重命名结果，已恢复原名：{err}"),
        ));
    }
    Ok(())
}

/// Preserve file times and read-only state without reopening the destination by path.
pub fn copy_stream_metadata(source: &File, destination: &File) {
    if let Ok(metadata) = source.metadata() {
        let mut times = std::fs::FileTimes::new();
        if let Ok(t) = metadata.accessed() {
            times = times.set_accessed(t);
        }
        if let Ok(t) = metadata.modified() {
            times = times.set_modified(t);
        }
        let _ = destination.set_times(times);
        #[cfg(windows)]
        if metadata.permissions().readonly() {
            if let Ok(target) = destination.metadata() {
                let mut permissions = target.permissions();
                permissions.set_readonly(true);
                let _ = destination.set_permissions(permissions);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[cfg(windows)]
    #[test]
    fn handle_rename_works_across_filename_alignments() {
        let dir = tempdir().unwrap();
        for len in 1..=16 {
            let src = dir.path().join(format!("a_{len}.txt"));
            let dst = dir.path().join(format!("{}.txt", "测".repeat(len)));
            fs::write(&src, b"payload").unwrap();
            let file = open_for_protected_rename(&src).unwrap();
            rename_open_handle(&file, &src, &dst).unwrap();
            drop(file);
            assert!(!src.exists());
            assert_eq!(fs::read(&dst).unwrap(), b"payload");
        }
    }
}
