#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use filekit_portable::{default_cache_base_dir, prepare_runtime, strip_windows_verbatim_prefix};
use std::{
    ffi::OsString,
    process::{Command, ExitCode, Stdio},
};

#[cfg(windows)]
fn harden_dll_search_path() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetDefaultDllDirectories(flags: u32) -> i32;
    }
    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
    // SAFETY: constant Win32 flag restricts implicit DLL lookups to System32.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

#[cfg(windows)]
fn show_error_dialog(message: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            style: u32,
        ) -> i32;
    }
    const MB_OK_ICONERROR: u32 = 0x0000_0010;
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "FileKit 便携版启动失败"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: both UTF-16 slices are null-terminated and outlive the modal call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK_ICONERROR,
        );
    }
}

fn report_error(headless: bool, message: &str) {
    eprintln!("FileKit portable error: {message}");
    #[cfg(windows)]
    if !headless {
        show_error_dialog(message);
    }
}

fn run(args: &[OsString]) -> Result<i32, String> {
    let current_exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let clean_exe = strip_windows_verbatim_prefix(&current_exe.to_string_lossy());
    let clean_dir = std::path::Path::new(&clean_exe)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();

    let cache_base = default_cache_base_dir();
    let prepared = prepare_runtime(&current_exe, &cache_base)?;

    let mut cmd = Command::new(&prepared.entry_exe);
    cmd.args(args)
        .env("PORTABLE_EXECUTABLE_FILE", &clean_exe)
        .env("PORTABLE_EXECUTABLE_DIR", &clean_dir)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 FileKit 主程序失败: {e}"))?;
    let status = child
        .wait()
        .map_err(|e| format!("等待 FileKit 主程序结束失败: {e}"))?;
    Ok(status.code().unwrap_or(1))
}

fn main() -> ExitCode {
    #[cfg(windows)]
    harden_dll_search_path();

    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let headless = args.iter().any(|arg| arg == "--engine-worker");
    match run(&args) {
        Ok(code) => ExitCode::from((code & 0xFF) as u8),
        Err(message) => {
            report_error(headless, &message);
            ExitCode::from(1)
        }
    }
}
