use super::*;
use filekit_core::task_control::NoopCancel;
use filekit_pdf::InputGuard;
struct StopSecond(bool);
impl filekit_pdf::output::Events for StopSecond {
    fn progress(&self, _: &str, _: usize, _: usize) {}
    fn scan_resume(&self) -> Option<Value> {
        Some(json!({"legacy_complete":true, "markers":[0,2,4],"total":6,"next":6}))
    }
    fn cached(&self, _: &Path, unit: &str, _: &str) -> Result<Option<std::path::PathBuf>> {
        match (unit, self.0) {
            ("scan:1", true) => Err(filekit_core::DesktopError::cancelled()),
            ("scan:1", false) => Err(error("写入失败")),
            _ => Ok(None),
        }
    }
}
#[test]
fn invalid_trial_limits_never_expand_to_a_full_scan() {
    let job = Job {
        guard: &InputGuard::unguarded(),
        ctl: &NoopCancel,
        events: &(),
    };
    for limit in [json!(-1), json!(1.5), json!("2"), json!(10001)] {
        let params = json!({"pdf_path":sample_pdf(),"page_limit":limit});
        let error = run("scan_split.scan_only", &params, &job).unwrap_err();
        assert!(error.message.contains("page_limit"), "{error:?}");
    }
}

#[test]
fn external_reference_snapshot_covers_preview_scan_and_reuse() {
    let temp = tempfile::tempdir().unwrap();
    let job = Job {
        guard: &InputGuard::unguarded(),
        ctl: &NoopCancel,
        events: &(),
    };
    for name in ["03-scan-markers.pdf", "05-chinese-scan.png"] {
        let path = temp.path().join(name);
        let original = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/native")
            .join(name);
        std::fs::copy(original, &path).unwrap();
        let mut params = json!({
            "reference_image_path":path,"pdf_path":sample_pdf(),"page_index":0,"show_keypoints":false,
            "options":{"detection_mode":"stamp","dpi":96,"use_roi":true,"reference_roi":[0,0,120,150]}
        });
        let result = preview(&params, &job).unwrap();
        assert_eq!(result["reference_signature"].as_str().unwrap().len(), 64);
        params["reference_signature"] = result["reference_signature"].clone();
        params["verify_only"] = json!(true);
        let checked = preview(&params, &job).unwrap();
        assert_eq!(
            checked["reference_signature"],
            result["reference_signature"]
        );
        assert!(checked.get("data_url").is_none());
        assert!(run("scan_split.probe_page", &params, &job).is_ok());
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[20] ^= 1;
        std::fs::write(&path, bytes).unwrap();
        assert!(preview(&params, &job).unwrap_err().message.contains("变化"));
        assert!(run("scan_split.scan_only", &params, &job)
            .unwrap_err()
            .message
            .contains("变化"));
    }
}

#[test]
fn reference_page_is_shared_by_preview_and_scan() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/03-scan-markers.pdf");
    let job = Job {
        guard: &InputGuard::unguarded(),
        ctl: &NoopCancel,
        events: &(),
    };
    let mut params = json!({
        "pdf_path": path, "reference_image_path": path, "page_index": 2,
        "nfeatures": 150, "options": { "detection_mode":"stamp", "dpi": 96,
            "use_roi":true, "reference_roi":[680,100,250,250], "reference_page_index": 2 }
    });
    let first = preview(&params, &job).unwrap();
    params["reference_page_index"] = json!(1);
    let second = preview(&params, &job).unwrap();
    assert_ne!(first["data_url"], second["data_url"]);
    let result = run("scan_split.probe_page", &params, &job).unwrap();
    assert_eq!(result["marked"], true);
    for index in [json!(-1), json!(6), json!("0")] {
        params["reference_page_index"] = index.clone();
        params["options"]["reference_page_index"] = index;
        assert!(preview(&params, &job).is_err());
        assert!(run("scan_split.probe_page", &params, &job).is_err());
    }
}

#[test]
fn partial_scan_preserves_outputs_and_separates_failures_from_cancelled_segments() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/03-scan-markers.pdf");
    for cancelled in [true, false] {
        let output = tempfile::tempdir().unwrap();
        let job = Job {
            guard: &InputGuard::unguarded(),
            ctl: &NoopCancel,
            events: &StopSecond(cancelled),
        };
        let p = json!({"pdf_path":path,"output_dir":output.path(),"options":{"detection_mode":"stamp"}});
        let r = run("scan_split.execute_async", &p, &job).unwrap();
        assert_eq!(r["cancelled"], cancelled);
        assert_eq!(r["output_files"].as_array().unwrap().len(), 1);
        assert_eq!(std::fs::read_dir(output.path()).unwrap().count(), 1);
        assert_eq!(r["marker_pages"], json!([0, 2, 4]));
        assert_eq!(r["error"].is_null(), cancelled);
        assert_eq!(
            r["failed_segments"].as_array().unwrap().len(),
            usize::from(!cancelled)
        );
        assert_eq!(
            r["pending_segments"].as_array().unwrap().len(),
            1 + usize::from(cancelled)
        );
        if !cancelled {
            assert_eq!(r["failed_segments"][0]["start_page"], 3);
            assert_eq!(r["pending_segments"][0]["end_page"], 6);
        }
    }
}
#[test]
fn head_tail_exclusion_and_neighbor_markers() {
    assert_eq!(
        segments(6, &[0, 2, 4], true, false),
        [[1, 2], [3, 4], [5, 6]]
    );
    assert_eq!(
        segments(6, &[0, 2, 4], false, false),
        [[1, 1], [2, 3], [4, 5], [6, 6]]
    );
    assert_eq!(segments(6, &[0, 1, 4], true, true), [[3, 4], [6, 6]]);
    assert_eq!(segments(6, &[1, 4], false, true), [[1, 1], [3, 4], [6, 6]]);
}
#[test]
fn scan_and_split_serialized_marker_pdf() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/native/03-scan-markers.pdf");
    let output = tempfile::tempdir().unwrap();
    let guard = InputGuard::unguarded();
    let job = Job {
        guard: &guard,
        ctl: &NoopCancel,
        events: &(),
    };
    let p = json!({"pdf_path":path,"output_dir":output.path(),"options":{"dpi":96,"detection_mode":"stamp","max_segment_pages":1}});
    let review = run("scan_split.scan_only", &p, &job).unwrap();
    let expected = Source::open(path.to_str().unwrap(), None, &guard, &NoopCancel).unwrap();
    assert_eq!(review["file_signature"], expected.signature);
    assert_eq!(review["output_files"], json!([]));
    let r = run("scan_split.execute_async", &p, &job).unwrap();
    assert_eq!(r["marker_pages"], json!([0, 2, 4]), "{r}");
    assert_eq!(r["suspect_segments"].as_array().unwrap().len(), 3);
    let files = r["output_files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    for f in files {
        let part = Source::open(f.as_str().unwrap(), None, &guard, &NoopCancel).unwrap();
        assert_eq!(part.count, 2);
    }
}

fn sample_pdf() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native/03-scan-markers.pdf")
}

fn request(
    method: &str,
    params: &Value,
    events: &dyn filekit_pdf::output::Events,
) -> Result<Value> {
    run(
        method,
        params,
        &Job {
            guard: &InputGuard::unguarded(),
            ctl: &NoopCancel,
            events,
        },
    )
}

#[test]
fn performance_modes_keep_the_same_order_and_explicit_skip_is_serial() {
    let mut p = json!({
        "pdf_path":sample_pdf(),
        "options":{"detection_mode":"stamp","dpi":96,"performance_mode":"eco",
                   "enable_multithread":true,"enable_gpu":true}
    });
    let scan = |p: &Value| request("scan_split.scan_only", p, &()).unwrap();
    let serial = scan(&p);
    assert_eq!(serial["marker_pages"], json!([0, 2, 4]));
    assert_eq!(serial["performance_stats"]["threads"], 1);
    assert_eq!(serial["performance_stats"]["peak_in_flight"], 1);
    assert_eq!(serial["performance_stats"]["gpu_requested"], false);
    for mode in ["smart", "performance", "custom"] {
        p["options"]["performance_mode"] = json!(mode);
        p["options"]["enable_gpu"] = json!(false);
        let full = scan(&p);
        assert_eq!(serial["marker_evidence"], full["marker_evidence"]);
        assert_eq!(serial["marker_pages"], full["marker_pages"]);
        let stats = &full["performance_stats"];
        assert_eq!(stats["performance_mode"], mode);
        assert_eq!(stats["pages_scanned"], 6);
        assert_eq!(stats["pages_skipped"], 0);
        assert_eq!(stats["peak_in_flight"], stats["pipeline_depth"]);
        assert!((1..=4).contains(&stats["peak_in_flight"].as_u64().unwrap()));
        p["options"]["qrcode_skip_pages"] = json!(1);
        let skipped = scan(&p);
        assert_eq!(skipped["marker_pages"], serial["marker_pages"]);
        assert_eq!(skipped["performance_stats"]["peak_in_flight"], 1);
        assert_eq!(skipped["performance_stats"]["pages_scanned"], 3);
        p["options"]["qrcode_skip_pages"] = json!(0);
    }
    p["options"]["performance_mode"] = json!("unknown");
    assert!(request("scan_split.scan_only", &p, &()).is_err());
}

#[test]
fn deep_qr_and_features_overlap_without_reordering_retries_or_checkpoint_hints() {
    let tmp = tempfile::tempdir().unwrap();
    let pdf = tmp.path().join("page-workers.pdf");
    let good = crate::qr::tests::render_qr_rgb("BATCH-PRIVATE-0001", 232);
    let mut damaged = good.clone();
    for (x, y, pixel) in damaged.enumerate_pixels_mut() {
        if x >= 102 && y >= 102 {
            *pixel = image::Rgb([255; 3]);
        }
    }
    let other = crate::qr::tests::render_qr_rgb("UNRELATED-PRIVATE", 232);
    let pages = [good.clone(), damaged, other, good];
    let mut builder = filekit_pdf::assemble::Assembler::new(pages.len()).unwrap();
    for (index, img) in pages.into_iter().enumerate() {
        builder.put_image(index, img, 232., 232., 98).unwrap();
    }
    builder.finish("test").unwrap().save(&pdf).unwrap();
    let mut p = json!({
        "pdf_path":pdf,"reference_image_path":pdf,
        "options":{"detection_mode":"qrcode","dpi":72,"performance_mode":"performance",
            "qrcode_text_contains":"BATCH-","qrcode_max_attempts":12,"qrcode_dpi_retries":1,
            "qrcode_precheck":false,"nfeatures":350,"min_matches":12,"reference_page_index":0}
    });
    let scan = |p: &Value| {
        let result = request("scan_split.scan_only", p, &()).unwrap();
        let stats = &result["performance_stats"];
        assert_eq!(stats["pages_scanned"], 4);
        assert_eq!(stats["peak_in_flight"], stats["pipeline_depth"]);
        if stats["threads"].as_u64().unwrap() > 1 {
            assert!(stats["peak_in_flight"].as_u64().unwrap() > 1);
        }
        assert!(!result.to_string().contains("PRIVATE"));
        result
    };
    let deep = scan(&p);
    assert_eq!(deep["marker_pages"], json!([0, 3]));
    assert_eq!(
        deep["suspect_pages"],
        json!([{"page_index":1,"reason":"qr_undecoded"}])
    );
    assert_eq!(deep["performance_stats"]["dpi_fallback_attempts"], 2);
    p["options"]["qrcode_precheck"] = json!(true);
    let fast = scan(&p);
    assert_eq!(fast["marker_pages"], deep["marker_pages"]);
    assert_eq!(fast["suspect_pages"], deep["suspect_pages"]);
    p["options"]["detection_mode"] = json!("feature");
    let features = scan(&p);
    assert!(features["marker_pages"]
        .as_array()
        .unwrap()
        .contains(&json!(0)));
    assert!(features["marker_pages"]
        .as_array()
        .unwrap()
        .contains(&json!(3)));
}

#[test]
fn stamp_acceleration_preserves_marker_order_and_full_page_evidence() {
    crate::accelerator::configure_loader();
    let mut p = json!({
        "pdf_path":sample_pdf(), "reference_image_path": sample_pdf(),
        "options":{"detection_mode":"stamp", "dpi":96, "use_roi":true,
                   "reference_roi":[530, 20, 420, 630], "qrcode_skip_pages":1}
    });
    let scan = |params: &Value| request("scan_split.scan_only", params, &()).unwrap();
    let base = scan(&p);
    assert_eq!(base["marker_pages"], json!([0, 2, 4]));
    for (threads, gpu) in [(true, false), (false, true), (true, true)] {
        p["options"]["enable_multithread"] = json!(threads);
        p["options"]["enable_gpu"] = json!(gpu);
        let result = scan(&p);
        assert_eq!(result["marker_pages"], base["marker_pages"]);
        assert_eq!(result["marker_evidence"], base["marker_evidence"]);
        let stats = &result["performance_stats"];
        assert_eq!(stats["pages_skipped"], 3);
        if gpu && stats["gpu_fallback"] != true {
            assert!(stats["gpu_passes"].as_u64().unwrap() > 0);
        }
    }
}

#[test]
fn strict_and_tolerant_roi_match_the_selected_geometry_on_a_real_pdf() {
    let path = sample_pdf();
    // At 180 DPI the red stamp begins beyond x=696. A rectangle touching
    // x=0 may gain only 216 px on the right, never the clipped left margin.
    let mut params = json!({
        "pdf_path":path,"reference_image_path":path,
        "options":{"detection_mode":"stamp","dpi":220,"use_roi":true,
                   "reference_roi":[100,50,580,350]}
    });
    let scan = |p: &Value| request("scan_split.scan_only", p, &()).unwrap();
    let strict = scan(&params);
    assert_eq!(strict["marker_pages"], json!([]));
    params["options"]["roi_strict"] = json!(false);
    let tolerant = scan(&params);
    assert_eq!(tolerant["marker_pages"], json!([0, 2, 4]));
    let row = &tolerant["marker_evidence"][0];
    assert_eq!(row["page_index"], 0);
    let hit = &row["hits"][0];
    assert_eq!(hit["kind"], "stamp");
    let [x, y, w, h]: [f64; 4] = serde_json::from_value(hit["bbox"].clone()).unwrap();
    assert!((x + w / 2. - 315. / 420.).abs() < 0.01);
    assert!((y + h / 2. - 85. / 595.).abs() < 0.01);
    params["options"]["reference_roi"] = json!([0, 50, 480, 350]);
    assert_eq!(scan(&params)["marker_pages"], json!([]));
    params["options"]["roi_strict"] = json!(true);
    params["options"]["reference_roi"] = json!([680, 100, 250, 250]);
    assert_eq!(scan(&params)["marker_pages"], json!([0, 2, 4]));
    params["options"]["reference_roi"] = json!([1030, 0, 50, 50]);
    assert!(request("scan_split.scan_only", &params, &())
        .unwrap_err()
        .message
        .contains("超出"));
    params["options"]["reference_roi"] = Value::Null;
    assert!(request("scan_split.scan_only", &params, &()).is_err());
}

fn mixed_page(dir: &Path) -> Value {
    use image::Rgb;
    let mut page = RgbImage::from_pixel(520, 360, Rgb([255; 3]));
    let qr = crate::qr::tests::render_qr_rgb("FileKit-BATCH-742", 190);
    image::imageops::overlay(&mut page, &qr, 290, 70);
    for radius in 26..=30 {
        imageproc::drawing::draw_hollow_circle_mut(
            &mut page,
            (88, 104),
            radius,
            Rgb([220, 20, 20]),
        );
    }
    let reference = dir.join("样张.png");
    page.save(&reference).unwrap();
    let pdf = dir.join("混合标记.pdf");
    std::fs::write(
        &pdf,
        filekit_pdf::images::make_pdf(&std::fs::read(&reference).unwrap(), &NoopCancel).unwrap(),
    )
    .unwrap();
    json!({
        "pdf_path":pdf,"reference_image_path":reference,"page_index":0,
        "options":{"detection_mode":"auto","dpi":72,"auto_detect_feature":false,
            "qrcode_max_attempts":12,"qrcode_dpi_retries":0,"qrcode_text_contains":"Batch-742"}
    })
}

#[test]
fn any_and_all_distinguish_the_same_stamp_with_matching_or_unrelated_qr() {
    let tmp = tempfile::tempdir().unwrap();
    let mut params = mixed_page(tmp.path());
    params["options"]["qrcode_precheck"] = json!(true);
    params["options"]["performance_mode"] = json!("smart");
    let probe = |p: &Value| request("scan_split.probe_page", p, &()).unwrap();
    let any = probe(&params);
    assert_eq!(any["marked"], true);
    assert_eq!(any["qrcode"]["executed"], false);
    assert_eq!(any["hits"].as_array().unwrap().len(), 1);
    params["options"]["auto_match"] = json!("all");
    let all = probe(&params);
    assert_eq!(all["marked"], true, "{all}");
    assert_eq!(all["hits"].as_array().unwrap().len(), 2);
    assert_eq!(all["hits"][0]["kind"], "stamp");
    assert_eq!(all["hits"][1]["kind"], "qrcode");
    assert!(all["hits"][1]["bbox"][0].as_f64().unwrap() > 0.5);
    let review = request("scan_split.scan_only", &params, &()).unwrap();
    assert_eq!(review["marker_evidence"][0]["hits"], all["hits"]);
    assert!(!review.to_string().contains("BATCH-742"));
    params["options"]["qrcode_text_contains"] = json!("other-code");
    let miss = probe(&params);
    assert_eq!(miss["marked"], false);
    assert_eq!(miss["hits"].as_array().unwrap().len(), 1);
    assert_eq!(miss["qrcode"]["decoded"], true);
    assert!(miss["reason"].as_str().unwrap().contains("关键字"));
    let review = request("scan_split.scan_only", &params, &()).unwrap();
    assert_eq!(review["marker_pages"], json!([]));
    assert_eq!(review["marker_evidence"], json!([]));

    params["options"]["qrcode_no_decode"] = json!(true);
    assert!(request("scan_split.scan_only", &params, &()).is_err());
    params["options"]["qrcode_text_contains"] = json!("");
    params["options"]["auto_detect_stamp"] = json!(false);
    params["options"]["use_roi"] = json!(true);
    params["options"]["reference_roi"] = json!([260, 40, 250, 250]);
    let single = probe(&params);
    assert_eq!(single["marked"], true);
    assert_eq!(single["qrcode"]["decoded"], false);
    assert_eq!(single["qrcode"]["infos"], json!([]));
    assert_eq!(single["hits"][0]["kind"], "qrcode");
    assert!(single["hits"][0]["bbox"][0].as_f64().unwrap() > 0.5);
    assert!(!single.to_string().contains("BATCH-742"));
}

#[test]
fn all_requires_usable_reference_and_tracks_matched_feature_points() {
    let tmp = tempfile::tempdir().unwrap();
    let mut params = mixed_page(tmp.path());
    params["options"]["auto_match"] = json!("all");
    params["options"]["auto_detect_feature"] = json!(true);
    let result = request("scan_split.probe_page", &params, &()).unwrap();
    assert_eq!(result["marked"], true, "{result}");
    assert_eq!(result["hits"][2]["kind"], "feature");
    assert!(result["hits"][2]["bbox"].is_array());
    let blank = tmp.path().join("空白.png");
    RgbImage::from_pixel(320, 240, image::Rgb([255; 3]))
        .save(&blank)
        .unwrap();
    params["reference_image_path"] = json!(blank);
    let denied = request("scan_split.scan_only", &params, &()).unwrap_err();
    assert!(denied.message.contains("特征点不足"));
    params["reference_image_path"] = Value::Null;
    let denied = request("scan_split.scan_only", &params, &()).unwrap_err();
    assert!(denied.message.contains("参考文件"));
    params["options"]["auto_match"] = json!("any");
    let bypass = request("scan_split.scan_only", &params, &()).unwrap();
    assert_eq!(bypass["marker_pages"], json!([0]));
}

#[test]
fn scan_length_warnings_do_not_change_the_markers_or_drop_pages() {
    let mut params = json!({
        "pdf_path":sample_pdf(),
        "options":{"detection_mode":"stamp","dpi":96,"min_segment_pages":3}
    });
    let short = request("scan_split.scan_only", &params, &()).unwrap();
    assert_eq!(short["marker_pages"], json!([0, 2, 4]));
    assert_eq!(short["performance_stats"]["pages_skipped"], 0);
    assert_eq!(short["suspect_segments"].as_array().unwrap().len(), 3);
    assert_eq!(short["suspect_segments"][0]["reason"], "short");
    params["options"]["max_segment_pages"] = json!(3);
    params["options"]["qrcode_skip_pages"] = json!(2);
    let both = request("scan_split.scan_only", &params, &()).unwrap();
    assert_eq!(both["marker_pages"], json!([0, 4]));
    assert_eq!(both["suspect_segments"][0]["reason"], "long");
    assert_eq!(both["suspect_segments"][1]["reason"], "short");
    assert_eq!(both["warnings"].as_array().unwrap().len(), 2);
    params["options"]["max_segment_pages"] = json!(2);
    assert!(request("scan_split.scan_only", &params, &()).is_err());
    params["options"]["max_segment_pages"] = json!(3);
    params["file_signature"] = json!("0".repeat(64));
    assert!(request("scan_split.scan_only", &params, &())
        .unwrap_err()
        .message
        .contains("变化"));
}

#[test]
fn resumed_scan_returns_previous_evidence_and_writes_only_new_markers() {
    struct Checkpoint(Value);
    impl filekit_pdf::output::Events for Checkpoint {
        fn progress(&self, _: &str, _: usize, _: usize) {}
        fn scan_resume(&self) -> Option<Value> {
            Some(self.0.clone())
        }
        fn scan_progress(&self, page: usize, total: usize, data: &Value) -> Result<()> {
            assert_eq!((page, total), (6, 6));
            assert_eq!(data["markers_delta"], json!([2, 4]));
            assert_eq!(data["suspect_pages_delta"], json!([]));
            assert_eq!(data["marker_evidence_delta"][0]["page_index"], 2);
            assert_eq!(data["marker_evidence_delta"].as_array().unwrap().len(), 2);
            assert!(!data.to_string().contains("infos"));
            Ok(())
        }
    }
    let path = sample_pdf();
    let src = Source::open(
        path.to_str().unwrap(),
        None,
        &InputGuard::unguarded(),
        &NoopCancel,
    )
    .unwrap();
    let params = json!({"pdf_path":path,"file_signature":src.signature,"options":{"detection_mode":"stamp","dpi":96}});
    let mut params = params;
    params["options"]["performance_mode"] = json!("smart");
    let prior = json!({"page_index":0,"hits":[{"kind":"stamp","bbox":[0.67,0.08,0.16,0.12]}]});
    let hint = json!({"page_index":1,"reason":"stamp_borderline"});
    let checkpoint = Checkpoint(
        json!({"next":2,"total":6,"signature":src.signature,"markers":[0],"marker_evidence":[prior],"suspect_pages":[hint]}),
    );
    let result = request("scan_split.scan_only", &params, &checkpoint).unwrap();
    assert_eq!(result["suspect_pages"], json!([hint]));
    assert_eq!(result["marker_pages"], json!([0, 2, 4]));
    assert_eq!(result["marker_evidence"][0], prior);
    assert_eq!(result["marker_evidence"].as_array().unwrap().len(), 3);
    assert_eq!(result["performance_stats"]["pages_scanned"], 4);
}
