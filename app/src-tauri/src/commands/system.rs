use crate::engine::error::DesktopError;
use crate::security::{validate_external_url, MAX_SAVE_FILE_CONTENT_SIZE};
use std::{fs, path::PathBuf};

pub fn app_data_dir() -> PathBuf {
    filekit_core::path_utils::app_data_dir()
}

#[cfg(windows)]
pub struct SingleInstanceGuard {
    handle: *mut std::ffi::c_void,
}

#[cfg(windows)]
unsafe impl Send for SingleInstanceGuard {}
#[cfg(windows)]
unsafe impl Sync for SingleInstanceGuard {}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(windows)]
pub fn acquire_single_instance_lock() -> Option<SingleInstanceGuard> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    const ERROR_ALREADY_EXISTS: u32 = 183;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn GetLastError() -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    let name: Vec<u16> = std::ffi::OsStr::new("Local\\FileToolboxTauriSingleInstanceLock")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        return Some(SingleInstanceGuard {
            handle: std::ptr::null_mut(),
        });
    }
    let last_error = unsafe { GetLastError() };
    if last_error == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        focus_existing_window();
        return None;
    }
    Some(SingleInstanceGuard { handle })
}

#[cfg(windows)]
fn focus_existing_window() {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    const SW_RESTORE: i32 = 9;

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
        fn IsIconic(hwnd: *mut c_void) -> i32;
        fn ShowWindow(hwnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    }

    let title: Vec<u16> = std::ffi::OsStr::new("FileKit")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
pub struct SingleInstanceGuard;

#[cfg(not(windows))]
pub fn acquire_single_instance_lock() -> Option<SingleInstanceGuard> {
    Some(SingleInstanceGuard)
}

#[cfg(windows)]
pub fn open_with_os(target: &str) -> Result<(), DesktopError> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let op: Vec<u16> = std::ffi::OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = std::ffi::OsStr::new(target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result <= 32 {
        return Err(DesktopError::new(
            "OS_OPEN_FAILED",
            format!("无法打开目标 (code={result})"),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn open_with_os(target: &str) -> Result<(), DesktopError> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(target)
        .spawn()
        .map_err(|error| DesktopError::new("OS_OPEN_FAILED", format!("无法打开目标: {error}")))?;
    Ok(())
}

#[cfg(windows)]
pub fn reveal_in_folder(path: &str) -> Result<(), DesktopError> {
    use std::os::windows::process::CommandExt;
    if path.contains('"') || path.bytes().any(|b| b < 0x20) {
        return Err(DesktopError::new(
            "PATH_NOT_AUTHORIZED",
            "文件路径包含非法字符",
        ));
    }
    std::process::Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .spawn()
        .map_err(|error| DesktopError::new("OS_REVEAL_FAILED", format!("无法定位文件: {error}")))?;
    Ok(())
}

#[cfg(not(windows))]
pub fn reveal_in_folder(path: &str) -> Result<(), DesktopError> {
    let parent = std::path::Path::new(path)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_owned());
    open_with_os(&parent)
}

#[cfg(windows)]
pub fn write_clipboard_text(text: &str) -> Result<(), DesktopError> {
    use std::ffi::c_void;
    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(DesktopError::new("CLIPBOARD_FAILED", "无法打开系统剪贴板"));
        }
        let result = (|| -> Result<(), DesktopError> {
            if EmptyClipboard() == 0 {
                return Err(DesktopError::new("CLIPBOARD_FAILED", "无法清空系统剪贴板"));
            }
            let h_mem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if h_mem.is_null() {
                return Err(DesktopError::new("CLIPBOARD_FAILED", "剪贴板内存分配失败"));
            }
            let ptr = GlobalLock(h_mem) as *mut u16;
            if ptr.is_null() {
                GlobalFree(h_mem);
                return Err(DesktopError::new("CLIPBOARD_FAILED", "剪贴板内存锁定失败"));
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), ptr, utf16.len());
            GlobalUnlock(h_mem);
            if SetClipboardData(CF_UNICODETEXT, h_mem).is_null() {
                GlobalFree(h_mem);
                return Err(DesktopError::new("CLIPBOARD_FAILED", "写入系统剪贴板失败"));
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

#[cfg(not(windows))]
pub fn write_clipboard_text(_text: &str) -> Result<(), DesktopError> {
    Err(DesktopError::new(
        "CLIPBOARD_FAILED",
        "当前平台未启用系统剪贴板写入",
    ))
}

#[tauri::command]
pub async fn open_external(url: String) -> Result<(), DesktopError> {
    let safe = validate_external_url(&url)?;
    open_with_os(&safe)
}

#[tauri::command]
pub async fn open_data_dir() -> Result<String, DesktopError> {
    let data_dir = app_data_dir();
    let _ = fs::create_dir_all(&data_dir);
    let path_str = data_dir.to_string_lossy().into_owned();
    open_with_os(&path_str)?;
    Ok(path_str)
}

#[tauri::command]
pub async fn clipboard_write_text(text: String) -> Result<(), DesktopError> {
    if text.len() > MAX_SAVE_FILE_CONTENT_SIZE {
        return Err(DesktopError::new("CLIPBOARD_FAILED", "复制内容无效或过大"));
    }
    write_clipboard_text(&text)
}

#[tauri::command]
pub async fn set_window_theme(
    window: tauri::WebviewWindow,
    theme: String,
) -> Result<(), DesktopError> {
    let target = match theme.as_str() {
        "dark" => Some(tauri::Theme::Dark),
        "light" => Some(tauri::Theme::Light),
        _ => None,
    };
    window
        .set_theme(target)
        .map_err(|error| DesktopError::new("THEME_FAILED", format!("设置窗口主题失败: {error}")))
}
