use filekit_security::{capture_document, PathAuthorizer, MAX_INPUT_PDF_FILE_SIZE};
use filekit_storage::{
    journal::Journal,
    records::Records,
    workspace::{ProductionWorkspaceHooks, WorkspaceScope, WorkspaceStore},
};
use serde_json::json;
use std::{fs, sync::Arc};
use tempfile::tempdir;

#[tokio::test]
async fn migrates_legacy_271_history_presets_tasks_and_workspaces_in_isolated_dir() {
    let dir = tempdir().unwrap();
    let app_data = dir.path().join("FileToolbox");
    let workspaces_dir = app_data.join("workspaces");
    let docs_dir = dir.path().join("docs");
    let out_dir = dir.path().join("out");
    fs::create_dir_all(&workspaces_dir).unwrap();
    fs::create_dir_all(&docs_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();

    // 1. Legacy 2.7.1 history.json (exact Python HistoryManager schema).
    let legacy_history = json!([
        {
            "id": "50d9feea",
            "operation_type": "pdf_split",
            "timestamp": "2026-12-30T10:47:10.497790",
            "description": "旧版测试",
            "details": {"count": 3, "output_files": ["C:\\legacy\\part1.pdf"]},
            "session_id": "93877d47",
            "success": true,
            "error_message": null,
            "level": "success",
            "source": "pdf_split",
            "message": "旧版测试"
        },
        {
            "id": "a1b2c3d4",
            "operation_type": "scan_split",
            "timestamp": "2026-12-30T09:12:00.000000",
            "description": "扫描拆分 合同.pdf",
            "details": {"total_pages": 6, "marker_pages": [0, 2, 4], "warnings": ["发现 1 个超长分段"]},
            "session_id": "93877d47",
            "success": true,
            "error_message": null,
            "level": "warning",
            "source": "scan_split",
            "message": "扫描拆分 合同.pdf"
        }
    ]);
    fs::write(
        app_data.join("history.json"),
        serde_json::to_vec(&legacy_history).unwrap(),
    )
    .unwrap();

    let mut records = Records::open(&app_data);
    let hist = records
        .history(
            "history.get",
            &json!({"count": 50, "current_session": false}),
        )
        .unwrap();
    assert!(hist["storage_error"].is_null());
    let rows = hist["records"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], "50d9feea");
    assert_eq!(rows[1]["operation_type"], "scan_split");
    // Adding a new Tauri record preserves existing legacy 2.7.1 records.
    records
        .add(
            "rename",
            "重命名测试",
            &json!({"successful": 1}),
            true,
            None,
        )
        .unwrap();
    assert_eq!(
        records
            .history(
                "history.get",
                &json!({"count": 50, "current_session": false})
            )
            .unwrap()["records"]
            .as_array()
            .unwrap()
            .len(),
        3
    );

    // 2. Legacy 2.7.1 presets.json (both workbench and scan scopes).
    let legacy_presets = json!({
        "version": 1,
        "presets": [
            {
                "id": "11b845a6a92745918476d3c338456858",
                "scope": "scan",
                "name": "旧扫描",
                "settings": {"options": {"detection_mode": "stamp", "dpi": 168}, "prefix": "旧卷"}
            },
            {
                "id": "54b87b75967640759cab6d65e105f712",
                "scope": "workbench",
                "name": "旧工作台",
                "settings": {"action": "assemble", "compression": "lossless", "filename": "合并"}
            }
        ]
    });
    fs::write(
        app_data.join("presets.json"),
        serde_json::to_vec(&legacy_presets).unwrap(),
    )
    .unwrap();

    let scan_presets = records
        .preset("presets.list", &json!({"scope": "scan"}))
        .unwrap();
    assert_eq!(scan_presets.as_array().unwrap().len(), 1);
    assert_eq!(scan_presets[0]["name"], "旧扫描");
    assert_eq!(scan_presets[0]["settings"]["options"]["dpi"], 168);

    let wb_presets = records
        .preset("presets.list", &json!({"scope": "workbench"}))
        .unwrap();
    assert_eq!(wb_presets.as_array().unwrap().len(), 1);
    assert_eq!(wb_presets[0]["name"], "旧工作台");

    // 3. Legacy 2.7.1 tasks.json + tasks.events.jsonl with v1 checkpoints.
    let pdf_path = docs_dir.join("合同.pdf");
    fs::write(&pdf_path, b"%PDF-1.4\n% legacy fixture content\n").unwrap();
    let pdf_id = capture_document(&pdf_path.to_string_lossy(), MAX_INPUT_PDF_FILE_SIZE).unwrap();
    let pdf_str = pdf_id.canonical.clone();
    let out_str = out_dir.to_string_lossy().into_owned();

    let legacy_tasks = json!({
        "version": 1,
        "sequence": 2,
        "tasks": [
            {
                "task_id": "legacy_done_1",
                "method": "pdf_split.execute_async",
                "state": "completed",
                "phase": "done",
                "current": 1,
                "total": 1,
                "file": "",
                "error": "",
                "params": {},
                "input_identities": {},
                "output_identities": {},
                "output_files": ["C:\\legacy\\done.pdf"],
                "checkpoint": null,
                "created_at": "2026-12-30T02:47:10.538+00:00",
                "updated_at": "2026-12-30T02:47:10.584+00:00"
            },
            {
                "task_id": "legacy_scan_v1",
                "method": "scan_split.execute_async",
                "state": "running",
                "phase": "writing",
                "current": 1,
                "total": 3,
                "file": pdf_str,
                "error": "",
                "params": {"pdf_path": pdf_str, "output_dir": out_str, "options": {"detection_mode": "stamp"}},
                "input_identities": {pdf_str.clone(): {"canonical": pdf_str, "dev": pdf_id.dev, "ino": pdf_id.ino, "size": pdf_id.size, "mtime_ns": pdf_id.mtime_ns}},
                "output_identities": {out_str.clone(): {"canonical": out_str, "dev": "1", "ino": "2"}},
                "output_files": [out_dir.join("part1.pdf").to_string_lossy()],
                "checkpoint": {
                    "version": 1,
                    "operation": "scan_execute",
                    "scan": {"total_pages": 6, "markers": [0, 2, 4]},
                    "units": {
                        "0": {
                            "complete": true,
                            "pages": [0, 1],
                            "files": {"pdf": {"path": out_dir.join("part1.pdf").to_string_lossy(), "size": 123, "sha256": "a".repeat(64)}}
                        }
                    }
                },
                "created_at": "2026-12-30T02:48:00.000+00:00",
                "updated_at": "2026-12-30T02:48:05.000+00:00"
            }
        ]
    });
    fs::write(
        app_data.join("tasks.json"),
        serde_json::to_vec(&legacy_tasks).unwrap(),
    )
    .unwrap();
    // Uncompacted legacy delta event at sequence 3.
    let legacy_event = json!({
        "sequence": 3,
        "task_id": "legacy_scan_v1",
        "changes": [["set", ["current"], 2]]
    });
    fs::write(
        app_data.join("tasks.events.jsonl"),
        format!("{}\n", serde_json::to_string(&legacy_event).unwrap()),
    )
    .unwrap();

    let mut journal = Journal::open(&app_data);
    let listed = journal.list(50);
    assert!(listed.get("storage_error").is_none());
    let tasks = listed["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    let interrupted = tasks
        .iter()
        .find(|t| t["task_id"] == "legacy_scan_v1")
        .unwrap();
    assert_eq!(interrupted["state"], "interrupted");
    assert_eq!(interrupted["current"], 2);
    assert_eq!(interrupted["can_retry"], true);

    // Retry promotes v1 scan checkpoint -> v2 with legacy_complete=true and translates scan:0 -> units["0"].
    journal
        .create(
            "resumed_scan_v2",
            "scan_split.execute_async",
            &json!({
                "_resume_task_id": "legacy_scan_v1",
                "pdf_path": pdf_str,
                "output_dir": out_str,
                "options": {"detection_mode": "stamp"},
                "_input_identities": {pdf_str.clone(): {"canonical": pdf_str, "dev": pdf_id.dev, "ino": pdf_id.ino, "size": pdf_id.size, "mtime_ns": pdf_id.mtime_ns}},
                "_output_identities": {out_str.clone(): {"canonical": out_str, "dev": "1", "ino": "2"}}
            }),
        )
        .unwrap();
    let promoted_scan = journal.saved_scan("resumed_scan_v2").unwrap();
    assert_eq!(promoted_scan["legacy_complete"], true);
    assert_eq!(promoted_scan["total"], 6);
    assert_eq!(promoted_scan["markers"], json!([0, 2, 4]));
    let reused_seg0 = journal.saved("resumed_scan_v2", "scan:0", "pdf").unwrap();
    assert_eq!(
        reused_seg0["path"],
        out_dir.join("part1.pdf").to_string_lossy().as_ref()
    );

    // 4. Legacy 2.7.1 workspaces/workbench.json and workspaces/scan.json (without markerEvidence / roi_strict).
    let identity_json = json!({
        "canonical": pdf_id.canonical,
        "dev": pdf_id.dev,
        "ino": pdf_id.ino,
        "size": pdf_id.size,
        "mtime_ns": pdf_id.mtime_ns,
        "signature": pdf_id.signature.clone().unwrap(),
        "sha256": pdf_id.sha256.clone().unwrap()
    });
    let legacy_workbench = json!({
        "version": 1,
        "savedAt": "2026-12-30T02:49:00.000Z",
        "state": {
            "version": 1,
            "sources": [{
                "path": pdf_str,
                "name": "合同.pdf",
                "kind": "pdf",
                "page_count": 4,
                "size": pdf_id.size.parse::<u64>().unwrap(),
                "signature": pdf_id.signature.clone().unwrap()
            }],
            "pages": [
                {"uid": "p0", "source": 0, "index": 0, "rotation": 0},
                {"uid": "p1", "source": 0, "index": 1, "rotation": 90}
            ],
            "blankIds": ["p1"],
            "settings": {
                "action": "assemble",
                "compression": "lossless",
                "filename": "整理结果",
                "output_mode": "single",
                "dpi": 150
            }
        },
        "identities": [identity_json]
    });
    fs::write(
        workspaces_dir.join("workbench.json"),
        serde_json::to_vec(&legacy_workbench).unwrap(),
    )
    .unwrap();

    let legacy_scan = json!({
        "version": 1,
        "savedAt": "2026-12-30T02:49:10.000Z",
        "state": {
            "version": 1,
            "sources": [{
                "path": pdf_str,
                "name": "合同.pdf",
                "kind": "pdf",
                "page_count": 6,
                "size": pdf_id.size.parse::<u64>().unwrap(),
                "signature": pdf_id.signature.clone().unwrap(),
                "role": "document"
            }],
            "pages": [],
            "settings": {
                "prefix": "旧扫描导出",
                "useMaxSegment": true,
                "probePageIndex": 2,
                "quickScanPageLimit": 6,
                "options": {
                    "detection_mode": "stamp",
                    "dpi": 150,
                    "marker_as_first_page": true,
                    "exclude_marker_page": false,
                    "max_segment_pages": 10
                }
            },
            "review": {
                "source": 0,
                "total": 6,
                "markers": [0, 2, 4],
                "segments": [[0, 1], [2, 3, 4, 5]],
                "options": {
                    "detection_mode": "stamp",
                    "marker_as_first_page": true,
                    "exclude_marker_page": false
                },
                "expanded": true
            }
        },
        "identities": [identity_json]
    });
    fs::write(
        workspaces_dir.join("scan.json"),
        serde_json::to_vec(&legacy_scan).unwrap(),
    )
    .unwrap();

    let authorizer = Arc::new(PathAuthorizer::default());
    let hooks = Arc::new(ProductionWorkspaceHooks::new(authorizer));
    let store = WorkspaceStore::new(workspaces_dir, hooks);

    let wb = store.load(WorkspaceScope::Workbench).await.unwrap();
    assert_eq!(wb.sources.len(), 1);
    assert_eq!(wb.sources[0].status, "ready");
    let wb_state = wb.state.unwrap();
    assert_eq!(wb_state.pages.len(), 2);
    assert_eq!(wb_state.pages[1].rotation, 90);
    assert_eq!(wb_state.blank_ids, Some(vec!["p1".to_owned()]));

    let scan = store.load(WorkspaceScope::Scan).await.unwrap();
    assert_eq!(scan.sources.len(), 1);
    assert_eq!(scan.sources[0].status, "ready");
    let scan_state = scan.state.unwrap();
    let review = scan_state.review.unwrap();
    assert_eq!(review.markers, vec![0, 2, 4]);
    assert_eq!(review.segments, vec![vec![0, 1], vec![2, 3, 4, 5]]);
    assert!(review.expanded);

    // Modifying the underlying file causes restored workspace verification to flag "changed".
    fs::write(&pdf_path, b"%PDF-1.4\n% modified bytes!\n").unwrap();
    let changed = store.load(WorkspaceScope::Scan).await.unwrap();
    assert_eq!(changed.sources[0].status, "changed");
}
