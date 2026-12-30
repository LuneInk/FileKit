use crate::commands::engine::{emit_status, AppState};
use crate::commands::workspace::WorkspaceStateManager;
use crate::engine::error::DesktopError;
use crate::updater::{AppUpdateStatus, UpdateInstallResponse, UpdateManager, UpdateStatusSink};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Runtime, State};

pub const APP_UPDATE_STATUS_EVENT: &str = "app-update-status";

pub struct UpdateState {
    pub manager: Arc<UpdateManager>,
}

pub struct TauriUpdateSink<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> TauriUpdateSink<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: Runtime> UpdateStatusSink for TauriUpdateSink<R> {
    fn emit(&self, status: AppUpdateStatus) {
        let _ = self.app.emit(APP_UPDATE_STATUS_EVENT, status);
    }
}

#[tauri::command]
pub async fn update_get_status(
    state: State<'_, UpdateState>,
) -> Result<AppUpdateStatus, DesktopError> {
    Ok(state.manager.get_status().await)
}

#[tauri::command]
pub async fn update_check(state: State<'_, UpdateState>) -> Result<AppUpdateStatus, DesktopError> {
    Ok(state.manager.check().await)
}

#[tauri::command]
pub async fn update_download(
    state: State<'_, UpdateState>,
) -> Result<AppUpdateStatus, DesktopError> {
    state.manager.download().await
}

#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    updater: State<'_, UpdateState>,
    engine_state: State<'_, AppState>,
    workspace_state: State<'_, WorkspaceStateManager>,
) -> Result<UpdateInstallResponse, DesktopError> {
    if !updater.manager.is_supported() {
        let status = updater.manager.unsupported_status().await;
        return Ok(UpdateInstallResponse {
            accepted: false,
            status,
        });
    }

    workspace_state
        .close_flushes
        .flush_before_close(&app, &workspace_state.store)
        .await?;
    let downloaded = updater.manager.prepare_install().await?;

    engine_state.preview.shutdown().await;
    if let Err(error) = engine_state.engine.shutdown().await {
        emit_status(&app, &engine_state.engine).await;
        let _ = updater
            .manager
            .mark_error("安装更新前无法安全关闭 文件处理引擎")
            .await;
        return Err(DesktopError::new(
            "UPDATE_INSTALL_FAILED",
            format!("安装更新前无法安全关闭 文件处理引擎: {error}"),
        ));
    }

    // The per-machine NSIS installer may require Windows' elevation prompt.
    let launch = downloaded
        .path
        .to_str()
        .ok_or_else(|| DesktopError::new("UPDATE_INSTALL_FAILED", "安装包路径无效"))
        .and_then(crate::commands::system::open_with_os);
    match launch {
        Ok(()) => {
            let status = updater.manager.get_status().await;
            let app_handle = app.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                app_handle.exit(0);
            });
            Ok(UpdateInstallResponse {
                accepted: true,
                status,
            })
        }
        Err(error) => {
            let status = updater
                .manager
                .restore_downloaded(format!("无法启动安装程序: {error}"))
                .await;
            // Restore engine so the app remains usable when installer launch fails
            // (for example when the user declines the Windows UAC prompt).
            let _ = engine_state.engine.start().await;
            emit_status(&app, &engine_state.engine).await;
            Ok(UpdateInstallResponse {
                accepted: false,
                status,
            })
        }
    }
}
