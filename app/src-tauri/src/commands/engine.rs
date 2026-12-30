use crate::commands::files::FileState;
use crate::commands::system::reveal_in_folder;
use crate::engine::{
    error::DesktopError,
    manager::{EngineConfig, EngineEventSink, EngineManager, EngineNotification, EngineStatus},
    preview::PreviewEngine,
};
use crate::security::{
    assert_path_string, contains_path, validate_input_file, verify_identity, FileIdentity,
    PathAuthorizer, PathKind, SavedIdentity, RESULT_DOCUMENT_EXTENSIONS,
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tauri::{AppHandle, Emitter, Runtime, State};
use uuid::Uuid;

pub const ENGINE_NOTIFICATION_EVENT: &str = "engine-notification";

pub struct AppState {
    pub engine: Arc<EngineManager>,
    pub preview: Arc<PreviewEngine>,
}

#[derive(Debug, serde::Serialize)]
pub struct EngineStatusResponse {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn is_allowed_method(method: &str) -> bool {
    matches!(
        method,
        "ping"
            | "rename.preview"
            | "rename.execute"
            | "rename.undo"
            | "pdf_split.validate"
            | "pdf_split.preview"
            | "pdf_split.preview_many"
            | "pdf_split.execute_async"
            | "scan_split.preview_reference"
            | "scan_split.probe_page"
            | "scan_split.scan_only"
            | "scan_split.execute_async"
            | "pdf_tools.run"
            | "pdf_tools.ocr_status"
            | "presets.list"
            | "presets.save"
            | "presets.delete"
            | "tasks.list"
            | "tasks.retry"
            | "tasks.reveal"
            | "task.pause"
            | "task.resume"
            | "task.cancel"
            | "history.get"
            | "history.clear"
    )
}

pub fn is_retryable_method(method: &str) -> bool {
    matches!(
        method,
        "pdf_tools.run"
            | "pdf_split.execute_async"
            | "scan_split.execute_async"
            | "scan_split.scan_only"
            | "scan_split.probe_page"
    )
}

pub fn is_preview_route(method: &str, params: &serde_json::Value) -> bool {
    if method == "scan_split.preview_reference" {
        return true;
    }
    if method == "pdf_tools.run" {
        return matches!(
            params.get("action").and_then(serde_json::Value::as_str),
            Some("inspect" | "thumbnails")
        );
    }
    false
}

pub fn method_timeout(method: &str) -> Duration {
    match method {
        "task.cancel" => Duration::from_secs(10),
        "rename.execute" => Duration::from_secs(300),
        _ => Duration::from_secs(120),
    }
}

pub fn engine_config(auth_token: String) -> Result<EngineConfig, DesktopError> {
    let program = std::env::current_exe()
        .map_err(|e| DesktopError::new("ENGINE_NOT_CONFIGURED", e.to_string()))?;
    let cwd = program
        .parent()
        .ok_or_else(|| DesktopError::new("ENGINE_NOT_CONFIGURED", "无法定位程序目录"))?
        .to_owned();
    Ok(EngineConfig {
        program,
        args: vec!["--engine-worker".into()],
        cwd,
        auth_token,
        debug_errors: false,
        extra_env: vec![("FILE_TOOLBOX_PREVIEW_ENGINE".into(), "0".into())],
    })
}

pub fn map_engine_status(status: &EngineStatus) -> EngineStatusResponse {
    match status {
        EngineStatus::Starting => EngineStatusResponse {
            status: "starting",
            error: None,
        },
        EngineStatus::Ready => EngineStatusResponse {
            status: "ready",
            error: None,
        },
        EngineStatus::Stopped => EngineStatusResponse {
            status: "error",
            error: Some("引擎已停止".into()),
        },
        EngineStatus::Stopping => EngineStatusResponse {
            status: "error",
            error: Some("引擎正在关闭".into()),
        },
        EngineStatus::Failed(error) => EngineStatusResponse {
            status: "error",
            error: Some(error.clone()),
        },
    }
}

pub struct TauriEventSink<R: Runtime> {
    app: AppHandle<R>,
}

impl<R: Runtime> TauriEventSink<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: Runtime> EngineEventSink for TauriEventSink<R> {
    fn emit(&self, notification: EngineNotification) {
        let _ = self.app.emit(ENGINE_NOTIFICATION_EVENT, notification);
    }
}

fn engine_status_notification<R: Runtime>(app: &AppHandle<R>, status: &EngineStatus) {
    let mapped = map_engine_status(status);
    let params = serde_json::to_value(&mapped)
        .unwrap_or_else(|_| serde_json::json!({"status": "error", "error": "无法编码引擎状态"}));
    let _ = app.emit(
        ENGINE_NOTIFICATION_EVENT,
        EngineNotification {
            method: "engine.status".into(),
            params,
        },
    );
}

pub async fn emit_status<R: Runtime>(app: &AppHandle<R>, engine: &EngineManager) {
    engine_status_notification(app, &engine.status().await);
}

fn validate_task_id(params: &serde_json::Value) -> Result<String, DesktopError> {
    let Some(id) = params.get("task_id").and_then(serde_json::Value::as_str) else {
        return Err(DesktopError::new("INVALID_TASK_ID", "任务标识无效"));
    };
    if id.is_empty()
        || id.len() > 80
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return Err(DesktopError::new("INVALID_TASK_ID", "任务标识无效"));
    }
    Ok(id.to_owned())
}

fn parse_saved_identities_map(
    value: Option<&serde_json::Value>,
    allow_missing: bool,
) -> Result<HashMap<String, SavedIdentity>, DesktopError> {
    let Some(value) = value else {
        if allow_missing {
            return Ok(HashMap::new());
        }
        return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "任务文件身份无效"));
    };
    let Some(object) = value.as_object() else {
        return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "任务文件身份无效"));
    };
    if object.len() > 5000 {
        return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "任务文件身份无效"));
    }
    let mut parsed = HashMap::with_capacity(object.len());
    for (path, raw_identity) in object {
        assert_path_string(path, false)?;
        let identity: SavedIdentity = serde_json::from_value(raw_identity.clone())
            .map_err(|_| DesktopError::new("PATH_NOT_AUTHORIZED", "任务文件身份无效"))?;
        parsed.insert(path.clone(), identity);
    }
    Ok(parsed)
}

pub async fn restore_task_access_core(
    engine: &EngineManager,
    authorizer: &PathAuthorizer,
    method: &str,
    params: &serde_json::Value,
    reveal_fn: impl FnOnce(&str) -> Result<(), DesktopError>,
) -> Result<serde_json::Value, DesktopError> {
    let id = validate_task_id(params)?;
    let initial_generation = engine.generation();

    if method == "tasks.reveal" {
        let spec = engine
            .call(
                "tasks.output_spec",
                serde_json::json!({ "task_id": id }),
                Duration::from_secs(30),
            )
            .await?;
        let output = spec
            .get("output_files")
            .and_then(serde_json::Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| DesktopError::new("PATH_NOT_FOUND", "没有可定位的输出文件"))?;
        assert_path_string(output, false)?;
        validate_input_file(output, RESULT_DOCUMENT_EXTENSIONS, None)
            .map_err(|error| DesktopError::new("PATH_NOT_AUTHORIZED", error.message))?;
        authorizer.authorize_path(output, false)?;
        let canonical = authorizer.validated_document_path(output, false)?;
        reveal_fn(&canonical)?;
        return Ok(serde_json::Value::Null);
    }

    let spec = engine
        .call(
            "tasks.retry_spec",
            serde_json::json!({ "task_id": id }),
            Duration::from_secs(30),
        )
        .await?;
    let retry_method = spec
        .get("method")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| DesktopError::new("METHOD_NOT_ALLOWED", "该任务不支持续做"))?;
    if !is_retryable_method(retry_method) {
        return Err(DesktopError::new("METHOD_NOT_ALLOWED", "该任务不支持续做"));
    }

    let input_identities = parse_saved_identities_map(spec.get("input_identities"), false)?;
    let output_identities = parse_saved_identities_map(spec.get("output_identities"), true)?;

    for (path, identity) in &input_identities {
        verify_identity(path, identity, PathKind::File)?;
        authorizer.grant_saved(path, identity, PathKind::File);
    }
    for (path, identity) in &output_identities {
        verify_identity(path, identity, PathKind::Directory)?;
        authorizer.grant_saved(path, identity, PathKind::Directory);
    }

    let spec_params = spec
        .get("params")
        .ok_or_else(|| DesktopError::new("INVALID_PARAMS", "任务参数缺失"))?;
    let mut checked = authorizer.validate_engine_param_paths(retry_method, spec_params)?;

    if let Some(checked_inputs) = checked
        .get("_input_identities")
        .and_then(serde_json::Value::as_object)
    {
        for path in checked_inputs.keys() {
            let Some(saved) = input_identities.get(path) else {
                return Err(DesktopError::new("PATH_NOT_AUTHORIZED", "任务来源身份缺失"));
            };
            verify_identity(path, saved, PathKind::File)?;
        }
    }

    // A formerly missing child directory may now exist. Keep the original verified
    // ancestor proof instead of changing the identity set used by the task journal.
    if let Some(checked_outputs) = checked
        .get("_output_identities")
        .and_then(serde_json::Value::as_object)
    {
        for value in checked_outputs.values() {
            let parsed: FileIdentity = serde_json::from_value(value.clone())
                .map_err(|_| DesktopError::new("PATH_NOT_AUTHORIZED", "任务输出目录身份无效"))?;
            let Some(ref canonical) = parsed.canonical else {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "任务输出目录与原授权范围不一致",
                ));
            };
            let within_saved = output_identities
                .values()
                .any(|saved| contains_path(&saved.canonical, canonical));
            if !within_saved {
                return Err(DesktopError::new(
                    "PATH_NOT_AUTHORIZED",
                    "任务输出目录与原授权范围不一致",
                ));
            }
        }
    }

    let saved_outputs_json = serde_json::to_value(&output_identities)
        .unwrap_or_else(|_| serde_json::Value::Object(serde_json::Map::new()));
    if let Some(map) = checked.as_object_mut() {
        map.insert("_output_identities".into(), saved_outputs_json);
        let suffix = &Uuid::new_v4().simple().to_string()[..24];
        map.insert(
            "task_id".into(),
            serde_json::json!(format!("retry_{suffix}")),
        );
        map.insert("_resume_task_id".into(), serde_json::json!(id));
    }

    if engine.generation() != initial_generation {
        return Err(DesktopError::new("ENGINE_RESTARTED", "引擎已重启，请重试"));
    }

    engine
        .call(retry_method, checked, method_timeout(retry_method))
        .await
}

#[tauri::command(rename = "engine_status")]
pub async fn engine_status_command(
    state: State<'_, AppState>,
    workspace: State<'_, crate::commands::workspace::WorkspaceStateManager>,
) -> Result<EngineStatusResponse, DesktopError> {
    workspace.close_flushes.mark_renderer_attached();
    Ok(map_engine_status(&state.engine.status().await))
}

#[tauri::command]
pub async fn engine_call(
    method: String,
    params: serde_json::Value,
    state: State<'_, AppState>,
    files: State<'_, FileState>,
) -> Result<serde_json::Value, DesktopError> {
    if !is_allowed_method(&method) {
        return Err(DesktopError::new("METHOD_NOT_ALLOWED", "引擎方法未获允许"));
    }
    let status = state.engine.status().await;
    if !matches!(status, EngineStatus::Ready) {
        let message = match status {
            EngineStatus::Starting => "文件处理引擎启动中，请稍候".to_owned(),
            EngineStatus::Failed(error) => format!("文件处理引擎启动失败：{error}"),
            _ => "文件处理引擎尚未就绪".to_owned(),
        };
        return Err(DesktopError::new("ENGINE_NOT_READY", message));
    }

    if method == "tasks.retry" || method == "tasks.reveal" {
        return restore_task_access_core(
            &state.engine,
            &files.paths,
            &method,
            &params,
            reveal_in_folder,
        )
        .await;
    }

    let checked = files.paths.validate_engine_param_paths(&method, &params)?;

    if method == "task.cancel" {
        if let Some(task_id) = checked.get("task_id").and_then(serde_json::Value::as_str) {
            if state.preview.owns(task_id) {
                return state.preview.cancel(task_id).await;
            }
        }
    }

    if is_preview_route(&method, &checked) {
        return state
            .preview
            .call(&method, checked, method_timeout(&method))
            .await;
    }

    let result = state
        .engine
        .call(&method, checked.clone(), method_timeout(&method))
        .await?;
    if method == "rename.execute" || method == "rename.undo" {
        files
            .paths
            .transfer_rename_grants(&method, &checked, &result);
    }
    Ok(result)
}

#[tauri::command]
pub async fn engine_restart(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), DesktopError> {
    state.preview.shutdown().await;
    let result = state.engine.restart().await;
    emit_status(&app, &state.engine).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::manager::tests::RecordingSink;
    use crate::security::{capture_identity, strip_windows_verbatim_prefix};
    use serde_json::json;

    #[test]
    fn allowlist_matches_271_public_methods_and_blocks_private_journal_methods() {
        for method in [
            "ping",
            "rename.preview",
            "rename.execute",
            "rename.undo",
            "pdf_split.validate",
            "pdf_split.preview",
            "pdf_split.preview_many",
            "pdf_split.execute_async",
            "scan_split.preview_reference",
            "scan_split.probe_page",
            "scan_split.scan_only",
            "scan_split.execute_async",
            "pdf_tools.run",
            "pdf_tools.ocr_status",
            "presets.list",
            "presets.save",
            "presets.delete",
            "tasks.list",
            "tasks.retry",
            "tasks.reveal",
            "task.pause",
            "task.resume",
            "task.cancel",
            "history.get",
            "history.clear",
        ] {
            assert!(is_allowed_method(method), "{method} should be allowed");
        }
        for method in [
            "pdf_split.execute",
            "tasks.retry_spec",
            "tasks.output_spec",
            "shutdown",
        ] {
            assert!(!is_allowed_method(method), "{method} must be blocked");
        }
    }

    #[test]
    fn preview_routes_only_inspect_thumbnails_and_reference_preview() {
        assert!(is_preview_route("scan_split.preview_reference", &json!({})));
        assert!(is_preview_route(
            "pdf_tools.run",
            &json!({"action": "inspect"})
        ));
        assert!(is_preview_route(
            "pdf_tools.run",
            &json!({"action": "thumbnails"})
        ));
        assert!(!is_preview_route(
            "pdf_tools.run",
            &json!({"action": "assemble"})
        ));
        assert!(!is_preview_route(
            "pdf_tools.run",
            &json!({"action": "ocr"})
        ));
        assert!(!is_preview_route("scan_split.execute_async", &json!({})));
    }

    #[tokio::test]
    async fn task_retry_verifies_identities_preserves_ancestor_and_rejects_changed_inputs() {
        let temp = tempfile::tempdir().unwrap();
        let input_pdf = temp.path().join("original.pdf");
        let out_dir = temp.path().join("new-output");
        std::fs::write(&input_pdf, b"%PDF original content").unwrap();
        let root_id =
            capture_identity(&temp.path().to_string_lossy(), PathKind::Directory).unwrap();
        let input_id = capture_identity(&input_pdf.to_string_lossy(), PathKind::File).unwrap();
        // Child output dir now exists after initial run.
        std::fs::create_dir(&out_dir).unwrap();

        let retry_spec = json!({
            "method": "pdf_split.execute_async",
            "params": {
                "pdf_paths": [input_pdf],
                "config": { "output_dir": out_dir }
            },
            "input_identities": {
                input_pdf.to_string_lossy().as_ref(): input_id
            },
            "output_identities": {
                temp.path().to_string_lossy().as_ref(): root_id
            }
        });

        let mut config = crate::engine::manager::tests::fixture_config();
        config.cwd = temp.path().to_path_buf();
        config
            .extra_env
            .push(("FILEKIT_MOCK_RETRY_SPEC".into(), retry_spec.to_string()));
        let manager = EngineManager::new(config, Arc::new(RecordingSink::default()));
        manager.start().await.unwrap();
        let authorizer = PathAuthorizer::default();

        // Retry succeeds without pre-existing session grants, retains original ancestor identity,
        // and sets _resume_task_id + retry_* task_id.
        let retried = restore_task_access_core(
            &manager,
            &authorizer,
            "tasks.retry",
            &json!({"task_id": "original_task", "pdf_paths": ["C:\\forged.pdf"]}),
            |_| Ok(()),
        )
        .await
        .unwrap();
        assert_eq!(retried["_resume_task_id"], json!("original_task"));
        assert!(retried["task_id"].as_str().unwrap().starts_with("retry_"));
        assert_eq!(
            retried["_output_identities"],
            retry_spec["output_identities"]
        );

        // Mutating the original input causes retry to fail closed before dispatch.
        std::fs::write(&input_pdf, b"%PDF tampered content").unwrap();
        let err = restore_task_access_core(
            &manager,
            &authorizer,
            "tasks.retry",
            &json!({"task_id": "original_task"}),
            |_| Ok(()),
        )
        .await
        .unwrap_err();
        assert!(
            err.message.contains("变化"),
            "unexpected error: {}",
            err.message
        );

        manager.shutdown().await.unwrap();
    }

    // Unit-test executables use the libtest entry point. Launch this single
    // test to exercise the very same worker used by the packaged application.
    #[test]
    fn native_worker_entry() {
        if std::env::var_os("FILE_TOOLBOX_ENGINE_TOKEN").is_some() {
            filekit_engine::run_worker().unwrap();
        }
    }

    #[tokio::test]
    async fn end_to_end_rust_bridge_with_native_engine_workspace_presets_and_grants() {
        let temp = tempfile::tempdir().unwrap();
        let appdata = temp.path().join("appdata");
        let work_dir = temp.path().join("work");
        let out_dir = temp.path().join("out");
        std::fs::create_dir_all(&appdata).unwrap();
        std::fs::create_dir_all(&work_dir).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();

        use lopdf::{dictionary, Document, Object};
        let pdf_path = work_dir.join("sample.pdf");
        let mut doc = Document::with_version("1.7");
        let root = doc.new_object_id();
        let pages: Vec<Object> = (0..2)
            .map(|_| {
                Object::Reference(doc.add_object(dictionary!{
            "Type"=>"Page","Parent"=>root,"MediaBox"=>vec![0.into(),0.into(),200.into(),200.into()]
        }))
            })
            .collect();
        doc.objects.insert(
            root,
            Object::Dictionary(dictionary! {"Type"=>"Pages","Kids"=>pages,"Count"=>2}),
        );
        let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>root});
        doc.trailer.set("Root", catalog);
        doc.save(&pdf_path).unwrap();

        let rename_file = work_dir.join("note.txt");
        std::fs::write(&rename_file, b"hello rename").unwrap();

        let mut config = engine_config("e2e-auth-token".into()).unwrap();
        config.args = vec![
            "--exact".into(),
            "commands::engine::tests::native_worker_entry".into(),
            "--nocapture".into(),
        ];
        config
            .extra_env
            .push(("APPDATA".into(), appdata.to_string_lossy().into_owned()));
        config.extra_env.push((
            "LOCALAPPDATA".into(),
            appdata.to_string_lossy().into_owned(),
        ));

        let sink = Arc::new(RecordingSink::default());
        let engine = EngineManager::new(config.clone(), sink.clone());
        let preview = PreviewEngine::new(config, sink.clone());
        engine.start().await.unwrap();

        let authorizer = Arc::new(PathAuthorizer::default());
        let pdf_canon = authorizer.authorize_file(&pdf_path).unwrap();
        let pdf_str = strip_windows_verbatim_prefix(&pdf_canon.to_string_lossy());
        let out_canon = authorizer.authorize_directory(&out_dir).unwrap();
        let out_str = strip_windows_verbatim_prefix(&out_canon.to_string_lossy());
        let rename_canon = authorizer.authorize_file(&rename_file).unwrap();
        let rename_str = strip_windows_verbatim_prefix(&rename_canon.to_string_lossy());

        // 1. Preview engine runs inspect with real Rust-captured Win32 FileIdentity
        let inspect_params = authorizer
            .validate_engine_param_paths(
                "pdf_tools.run",
                &json!({
                    "action": "inspect",
                    "files": [&pdf_str],
                    "options": { "compact_inspect": true },
                    "task_id": "e2e_inspect"
                }),
            )
            .unwrap();
        let inspect_ack = preview
            .call("pdf_tools.run", inspect_params, Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(inspect_ack["task_id"], json!("e2e_inspect"));

        let inspect_done = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(found) = sink.0.lock().unwrap().iter().find(|n| {
                    n.method == "task.complete"
                        && n.params.get("task_id") == Some(&json!("e2e_inspect"))
                }) {
                    return found.params.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed out waiting for inspect completion");
        assert_eq!(
            inspect_done["ok"],
            json!(true),
            "inspect failed: {inspect_done}"
        );
        assert_eq!(inspect_done["result"]["ocr"]["available"], json!(true));
        let pdf_sig = inspect_done["result"]["sources"][0]["signature"]
            .as_str()
            .unwrap()
            .to_owned();

        // 2. Round-trip presets through the actual worker.
        let saved_preset = engine
            .call(
                "presets.save",
                json!({ "scope": "workbench", "name": "RustE2E", "settings": { "dpi": 150 } }),
                Duration::from_secs(15),
            )
            .await
            .unwrap();
        let preset_id = saved_preset["id"].as_str().unwrap().to_owned();
        let listed = engine
            .call(
                "presets.list",
                json!({ "scope": "workbench" }),
                Duration::from_secs(15),
            )
            .await
            .unwrap();
        assert!(listed
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == json!(preset_id)));
        engine
            .call(
                "presets.delete",
                json!({ "scope": "workbench", "id": preset_id }),
                Duration::from_secs(15),
            )
            .await
            .unwrap();

        // 3. Real WorkspaceStore with ProductionWorkspaceHooks save + reload + relocate
        let ws_dir = appdata.join("FileToolbox").join("workspaces");
        let store = crate::workspace::WorkspaceStore::new(
            ws_dir,
            Arc::new(crate::workspace::ProductionWorkspaceHooks::new(Arc::clone(
                &authorizer,
            ))),
        );
        let ws_state = json!({
            "version": 1,
            "sources": [{
                "path": &pdf_str,
                "name": "sample.pdf",
                "kind": "pdf",
                "page_count": 2,
                "size": std::fs::metadata(&pdf_path).unwrap().len(),
                "signature": &pdf_sig
            }],
            "pages": [
                { "uid": "0:0", "source": 0, "index": 0, "rotation": 90 },
                { "uid": "0:1", "source": 0, "index": 1, "rotation": 0 }
            ],
            "settings": { "filename": "e2e", "outputDir": &out_str },
            "blankIds": []
        });
        store
            .save(crate::workspace::WorkspaceScope::Workbench, &ws_state)
            .await
            .unwrap();
        let loaded = store
            .load(crate::workspace::WorkspaceScope::Workbench)
            .await
            .unwrap();
        assert_eq!(loaded.sources[0].status, "ready");
        assert_eq!(loaded.state.unwrap().pages[0].rotation, 90);

        // 4. Real PDF split async + task journal verification
        let split_params = authorizer
            .validate_engine_param_paths(
                "pdf_split.execute_async",
                &json!({
                    "pdf_paths": [&pdf_str],
                    "config": { "mode": "by_page_count", "page_count": 1, "output_dir": &out_str },
                    "task_id": "e2e_split"
                }),
            )
            .unwrap();
        engine
            .call(
                "pdf_split.execute_async",
                split_params,
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        let split_done = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if let Some(found) = sink.0.lock().unwrap().iter().find(|n| {
                    n.method == "task.complete"
                        && n.params.get("task_id") == Some(&json!("e2e_split"))
                }) {
                    return found.params.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("timed out waiting for split completion");
        assert_eq!(split_done["ok"], json!(true), "split failed: {split_done}");
        assert_eq!(
            split_done["result"]["output_files"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let tasks = engine
            .call("tasks.list", json!({}), Duration::from_secs(15))
            .await
            .unwrap();
        assert!(tasks["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["task_id"] == json!("e2e_split") && t["state"] == json!("completed")));

        // 5. Real in-place rename + grant transfer + undo
        let rename_params = authorizer
            .validate_engine_param_paths(
                "rename.execute",
                &json!({
                    "files": [&rename_str],
                    "rules": [{ "type": "insert_text", "text": "ok_", "position": "前缀" }],
                    "save_method": "overwrite",
                    "output_dir": ""
                }),
            )
            .unwrap();
        let rename_res = engine
            .call(
                "rename.execute",
                rename_params.clone(),
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        assert_eq!(
            rename_res["successful"],
            json!(1),
            "rename failed: {rename_res}"
        );
        authorizer.transfer_rename_grants("rename.execute", &rename_params, &rename_res);
        let new_path = rename_res["operations"][0]["new_path"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(authorizer.is_authorized_path(&new_path));

        let undo_token = rename_res["undo_token"].as_str().unwrap().to_owned();
        let undo_res = engine
            .call(
                "rename.undo",
                json!({ "undo_token": undo_token }),
                Duration::from_secs(30),
            )
            .await
            .unwrap();
        assert!(
            undo_res["failed"].as_array().unwrap().is_empty(),
            "undo failed: {undo_res}"
        );
        authorizer.transfer_rename_grants("rename.undo", &json!({}), &undo_res);
        assert!(authorizer.is_authorized_path(&rename_str));

        // 6. History records persisted
        let history = engine
            .call(
                "history.get",
                json!({ "count": 50, "current_session": false }),
                Duration::from_secs(15),
            )
            .await
            .unwrap();
        assert!(!history["records"].as_array().unwrap().is_empty());

        preview.shutdown().await;
        engine.shutdown().await.unwrap();
    }
}
