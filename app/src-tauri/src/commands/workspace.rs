use crate::commands::files::FileState;
use crate::engine::error::DesktopError;
use crate::security::{strip_windows_verbatim_prefix, REFERENCE_IMAGE_EXTENSIONS};
use crate::workspace::{WorkspaceLoadResult, WorkspaceSaveResult, WorkspaceScope, WorkspaceStore};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter, Runtime, State};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;
use uuid::Uuid;

pub const WORKSPACE_FLUSH_REQUESTED_EVENT: &str = "workspace-flush-requested";

#[derive(Default)]
pub struct CloseFlushCoordinator {
    pending: Mutex<HashMap<String, oneshot::Sender<Result<(), String>>>>,
    renderer_attached: AtomicBool,
}

impl CloseFlushCoordinator {
    pub fn mark_renderer_attached(&self) {
        self.renderer_attached.store(true, Ordering::Release);
    }

    pub fn complete(&self, token: &str, error: Option<String>) {
        let sender = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(token);
        if let Some(sender) = sender {
            let outcome = match error {
                Some(message) if !message.is_empty() => Err(message),
                _ => Ok(()),
            };
            let _ = sender.send(outcome);
        }
    }

    pub fn cancel_all(&self) {
        self.renderer_attached.store(false, Ordering::Release);
        let drained: Vec<_> = {
            let mut guard = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain().collect()
        };
        for (_, sender) in drained {
            let _ = sender.send(Ok(()));
        }
    }

    pub async fn flush_before_close<R: Runtime>(
        &self,
        app: &AppHandle<R>,
        store: &WorkspaceStore,
    ) -> Result<(), DesktopError> {
        if self.renderer_attached.load(Ordering::Acquire) {
            let token = Uuid::new_v4().simple().to_string();
            let (sender, receiver) = oneshot::channel();
            self.pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(token.clone(), sender);

            if let Err(error) = app.emit(WORKSPACE_FLUSH_REQUESTED_EVENT, token.clone()) {
                self.pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&token);
                return Err(DesktopError::new(
                    "WORKSPACE_FLUSH_FAILED",
                    format!("无法通知界面保存工作区: {error}"),
                ));
            }

            match tokio::time::timeout(Duration::from_secs(30), receiver).await {
                Ok(Ok(Ok(()))) => {}
                Ok(Ok(Err(message))) => {
                    return Err(DesktopError::new("WORKSPACE_FLUSH_FAILED", message));
                }
                Ok(Err(_)) => {}
                Err(_) => {
                    self.pending
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(&token);
                    return Err(DesktopError::new(
                        "WORKSPACE_FLUSH_TIMEOUT",
                        "等待工作区保存超时，请稍后再试",
                    ));
                }
            }
        }
        store.flush().await
    }
}

pub struct WorkspaceStateManager {
    pub store: Arc<WorkspaceStore>,
    pub close_flushes: Arc<CloseFlushCoordinator>,
}

#[tauri::command]
pub async fn workspace_load(
    scope: String,
    state: State<'_, WorkspaceStateManager>,
) -> Result<WorkspaceLoadResult, DesktopError> {
    state.close_flushes.mark_renderer_attached();
    let scope = WorkspaceScope::parse(&scope)?;
    state.store.load(scope).await
}

#[tauri::command]
pub async fn workspace_save(
    scope: String,
    state_payload: serde_json::Value,
    state: State<'_, WorkspaceStateManager>,
) -> Result<WorkspaceSaveResult, DesktopError> {
    let scope = WorkspaceScope::parse(&scope)?;
    state.store.save(scope, &state_payload).await
}

#[tauri::command]
pub async fn workspace_clear(
    scope: String,
    state: State<'_, WorkspaceStateManager>,
) -> Result<(), DesktopError> {
    let scope = WorkspaceScope::parse(&scope)?;
    state.store.clear(scope).await
}

#[tauri::command]
pub async fn workspace_flush(state: State<'_, WorkspaceStateManager>) -> Result<(), DesktopError> {
    state.store.flush().await
}

#[tauri::command]
pub async fn workspace_flushed(
    token: String,
    error: Option<String>,
    state: State<'_, WorkspaceStateManager>,
) -> Result<(), DesktopError> {
    state.close_flushes.complete(&token, error);
    Ok(())
}

#[tauri::command]
pub async fn workspace_relocate(
    app: AppHandle,
    scope: String,
    source_index: usize,
    workspace: State<'_, WorkspaceStateManager>,
    files: State<'_, FileState>,
) -> Result<Option<WorkspaceLoadResult>, DesktopError> {
    let parsed_scope = WorkspaceScope::parse(&scope)?;
    let loaded = workspace.store.load(parsed_scope).await?;
    let Some(source) = loaded
        .state
        .as_ref()
        .and_then(|s| s.sources.get(source_index))
        .cloned()
    else {
        return Err(DesktopError::new(
            "INVALID_WORKSPACE",
            "请选择有效的来源文件",
        ));
    };

    let title = format!("重新定位 {}", source.name);
    let is_pdf = source.kind == "pdf";
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_title(title);
        if is_pdf {
            dialog = dialog.add_filter("原始文档", &["pdf"]);
        } else {
            dialog = dialog.add_filter("原始文档", REFERENCE_IMAGE_EXTENSIONS);
        }
        dialog.blocking_pick_file()
    })
    .await
    .map_err(|error| {
        DesktopError::new("PATH_NOT_AUTHORIZED", format!("文件选择器失败: {error}"))
    })?;

    let Some(picked) = picked else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|error| {
        DesktopError::new("PATH_NOT_FOUND", format!("无法转换选择的路径: {error}"))
    })?;
    let canonical = files.paths.authorize_file(path)?;
    let canonical_str = strip_windows_verbatim_prefix(&canonical.to_string_lossy());
    let updated = workspace
        .store
        .relocate(parsed_scope, source_index, &canonical_str)
        .await?;
    Ok(Some(updated))
}
