// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod engine;
mod security;
mod updater;
mod workspace;

use commands::engine::{
    engine_call, engine_config, engine_restart, engine_status_command, AppState, TauriEventSink,
};
use commands::files::{
    document_open, document_reveal, document_save_text_copy, get_file_preview_url,
    mime_type_for_image, open_directory, open_files, read_dir_files, save_file, stat_paths_command,
    FileState,
};
use commands::system::{
    acquire_single_instance_lock, app_data_dir, clipboard_write_text, open_data_dir, open_external,
    set_window_theme,
};
use commands::updater::{
    update_check, update_download, update_get_status, update_install, TauriUpdateSink, UpdateState,
};
use commands::workspace::{
    workspace_clear, workspace_flush, workspace_flushed, workspace_load, workspace_relocate,
    workspace_save, CloseFlushCoordinator, WorkspaceStateManager,
};
use engine::manager::EngineManager;
use engine::preview::PreviewEngine;
use security::{strip_windows_verbatim_prefix, PathAuthorizer};
use std::sync::{
    atomic::{AtomicBool, AtomicU8, Ordering},
    Arc,
};
use tauri::{async_runtime, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use updater::{current_package_type, UpdateManager};
use url::Url;
use uuid::Uuid;
use workspace::{ProductionWorkspaceHooks, WorkspaceStore};

// No WebView or Tauri dialog plugin exists yet when the browser runtime is
// missing. Keep this path independent from the renderer and the file workers.
#[cfg(windows)]
fn missing_webview() {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            style: u32,
        ) -> i32;
    }
    const YES_NO_WARNING_DEFAULT_NO: u32 = 0x04 | 0x30 | 0x100;
    const YES: i32 = 6;
    let text:Vec<u16> = "未检测到可用的 Microsoft Edge WebView2 运行时，FileKit 无法显示窗口。\n\n请安装或修复 WebView2 运行时后重新打开 FileKit。离线电脑可使用 x64 独立安装包。\n\n要打开微软官方下载页吗？\0".encode_utf16().collect();
    let title: Vec<u16> = "FileKit 需要 WebView2\0".encode_utf16().collect();
    // SAFETY: the null-terminated UTF-16 buffers outlive the modal call.
    if unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            YES_NO_WARNING_DEFAULT_NO,
        )
    } == YES
    {
        let _ = commands::system::open_with_os(
            "https://developer.microsoft.com/microsoft-edge/webview2/#download-section",
        );
    }
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--engine-worker")
    {
        if let Err(error) = filekit_engine::run_worker() {
            eprintln!("文件处理进程已停止 {error}");
            std::process::exit(1);
        }
        return;
    }
    let _single_instance = match acquire_single_instance_lock() {
        Some(guard) => guard,
        None => return,
    };
    #[cfg(windows)]
    if !tauri::webview_version().is_ok_and(|version| !version.trim().is_empty()) {
        missing_webview();
        return;
    }

    const SHUTDOWN_IDLE: u8 = 0;
    const SHUTDOWN_IN_PROGRESS: u8 = 1;
    const SHUTDOWN_COMPLETE: u8 = 2;

    let shutdown_state = Arc::new(AtomicU8::new(SHUTDOWN_IDLE));
    let allow_window_close = Arc::new(AtomicBool::new(false));
    let close_pending = Arc::new(AtomicBool::new(false));

    let allow_close_for_run = Arc::clone(&allow_window_close);
    let close_pending_for_run = Arc::clone(&close_pending);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("file-toolbox-preview", |ctx, request| {
            let not_found = || {
                tauri::http::Response::builder()
                    .status(404)
                    .body(Vec::new())
                    .unwrap_or_default()
            };
            let uri_string = request.uri().to_string();
            let Ok(parsed) = Url::parse(&uri_string) else {
                return not_found();
            };
            let Some((_, raw_path)) = parsed.query_pairs().find(|(key, _)| key == "path") else {
                return not_found();
            };
            let files = ctx.app_handle().state::<FileState>();
            let Ok(canonical) = files.paths.validated_reference_image_path(&raw_path) else {
                return not_found();
            };
            let Ok(bytes) = std::fs::read(&canonical) else {
                return not_found();
            };
            tauri::http::Response::builder()
                .status(200)
                .header("Content-Type", mime_type_for_image(&canonical))
                .header("Cache-Control", "no-store")
                .body(bytes)
                .unwrap_or_else(|_| not_found())
        })
        .setup(|app| {
            let auth_token = Uuid::new_v4().simple().to_string();
            let config = engine_config(auth_token).map_err(|error| error.to_string())?;
            let event_sink = Arc::new(TauriEventSink::new(app.handle().clone()));
            let manager = Arc::new(EngineManager::new(config.clone(), event_sink.clone()));
            let preview = Arc::new(PreviewEngine::new(config, event_sink));
            app.manage(AppState {
                engine: Arc::clone(&manager),
                preview: Arc::clone(&preview),
            });

            let authorizer = Arc::new(PathAuthorizer::default());
            app.manage(FileState {
                paths: Arc::clone(&authorizer),
            });

            let workspaces_dir = app_data_dir().join("workspaces");
            let hooks = Arc::new(ProductionWorkspaceHooks::new(Arc::clone(&authorizer)));
            let workspace_store = Arc::new(WorkspaceStore::new(workspaces_dir, hooks));
            app.manage(WorkspaceStateManager {
                store: workspace_store,
                close_flushes: Arc::new(CloseFlushCoordinator::default()),
            });

            let current_version = app.package_info().version.to_string();
            let update_sink = Arc::new(TauriUpdateSink::new(app.handle().clone()));
            let update_manager = Arc::new(UpdateManager::new(
                current_version,
                current_package_type(),
                update_sink,
            ));
            app.manage(UpdateState {
                manager: update_manager,
            });

            let startup_manager = Arc::clone(&manager);
            let startup_app = app.handle().clone();
            async_runtime::spawn(async move {
                let _ = startup_manager.start().await;
                commands::engine::emit_status(&startup_app, &startup_manager).await;
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            engine_status_command,
            engine_call,
            engine_restart,
            open_files,
            open_directory,
            stat_paths_command,
            read_dir_files,
            get_file_preview_url,
            save_file,
            document_open,
            document_reveal,
            document_save_text_copy,
            clipboard_write_text,
            set_window_theme,
            open_external,
            open_data_dir,
            workspace_load,
            workspace_save,
            workspace_clear,
            workspace_flush,
            workspace_flushed,
            workspace_relocate,
            update_get_status,
            update_check,
            update_download,
            update_install,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(move |app_handle, event| match event {
            RunEvent::WindowEvent {
                event: WindowEvent::DragDrop(tauri::DragDropEvent::Enter { .. }),
                ..
            } => {
                let _ = app_handle.emit("desktop-file-drag-enter", true);
            }
            RunEvent::WindowEvent {
                event: WindowEvent::DragDrop(tauri::DragDropEvent::Leave),
                ..
            } => {
                let _ = app_handle.emit("desktop-file-drag-leave", false);
            }
            RunEvent::WindowEvent {
                event: WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }),
                ..
            } => {
                let _ = app_handle.emit("desktop-file-drag-leave", false);
                let files = app_handle.state::<FileState>();
                let authorized = paths
                    .iter()
                    .filter_map(|path| {
                        let raw = path.to_string_lossy();
                        files
                            .paths
                            .authorize_path(&raw, true)
                            .ok()
                            .map(|canonical| strip_windows_verbatim_prefix(&canonical))
                    })
                    .collect::<Vec<_>>();
                if !authorized.is_empty() {
                    let _ = app_handle.emit("desktop-file-drop", authorized);
                }
            }
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::CloseRequested { api, .. },
                ..
            } => {
                if allow_close_for_run.load(Ordering::Acquire) {
                    return;
                }
                api.prevent_close();
                if close_pending_for_run
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return;
                }
                let app = app_handle.clone();
                let allow_close = Arc::clone(&allow_close_for_run);
                let pending = Arc::clone(&close_pending_for_run);
                let workspace = app_handle.state::<WorkspaceStateManager>();
                let store = Arc::clone(&workspace.store);
                let flushes = Arc::clone(&workspace.close_flushes);
                async_runtime::spawn(async move {
                    let result = flushes.flush_before_close(&app, &store).await;
                    pending.store(false, Ordering::Release);
                    match result {
                        Ok(()) => {
                            allow_close.store(true, Ordering::Release);
                            if let Some(window) = app.get_webview_window(&label) {
                                let _ = window.close();
                            } else {
                                app.exit(0);
                            }
                        }
                        Err(error) => {
                            let detail = error.message;
                            let app_for_dialog = app.clone();
                            let _ = async_runtime::spawn_blocking(move || {
                                app_for_dialog
                                    .dialog()
                                    .message(format!(
                                        "关闭已取消，请检查保存状态后重试。\n\n{detail}"
                                    ))
                                    .title("工作区未保存")
                                    .kind(MessageDialogKind::Error)
                                    .blocking_show();
                            })
                            .await;
                        }
                    }
                });
            }
            RunEvent::WindowEvent {
                event: WindowEvent::Destroyed,
                ..
            } => {
                app_handle.state::<FileState>().paths.clear();
                app_handle
                    .state::<WorkspaceStateManager>()
                    .close_flushes
                    .cancel_all();
            }
            RunEvent::ExitRequested { api, code, .. } => {
                if shutdown_state.load(Ordering::Acquire) == SHUTDOWN_COMPLETE {
                    return;
                }
                api.prevent_exit();
                if shutdown_state
                    .compare_exchange(
                        SHUTDOWN_IDLE,
                        SHUTDOWN_IN_PROGRESS,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    return;
                }
                let state = app_handle.state::<AppState>();
                let engine = Arc::clone(&state.engine);
                let preview = Arc::clone(&state.preview);
                let app = app_handle.clone();
                let shutdown_state = Arc::clone(&shutdown_state);
                async_runtime::spawn(async move {
                    preview.shutdown().await;
                    let _ = engine.shutdown().await;
                    shutdown_state.store(SHUTDOWN_COMPLETE, Ordering::Release);
                    app.exit(code.unwrap_or(0));
                });
            }
            _ => {}
        })
}
