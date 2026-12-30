//! Scan requests, preview, checkpoints, and document output. Per-page
//! detector rules and coordinate handling are isolated in child modules.
mod detector;
mod evidence;
mod pipeline;
mod plan;
mod region;

use self::{detector::Detector, region::Selection};
use crate::{accelerator::Gpu, render_reference_preview_png, rgb_to_gray};
use filekit_core::{
    path_utils::safe_output_name,
    scan_types::{read_suspects, MarkerEvidence, MarkerHit, SuspectPage, SuspectReason},
};
use filekit_pdf::{
    error, integer, number,
    source::{read_snapshot, render_scan, render_size, verify_reference},
    split::save_range,
    Job, Result, Source, MAX_SOURCE_PAGES,
};
use image::RgbImage;
use serde::Serialize;
use serde_json::{json, Value};
use std::{path::Path, time::Instant};

pub(crate) fn gray(img: &RgbImage, gpu: Option<&Gpu>) -> image::GrayImage {
    gpu.and_then(|device| device.gray(img))
        .unwrap_or_else(|| rgb_to_gray(img))
}

fn flag(o: &Value, k: &str, default: bool) -> bool {
    o[k].as_bool().unwrap_or(default)
}

fn expected_signature(value: &Value) -> Result<Option<&str>> {
    match value {
        Value::Null => Ok(None),
        Value::String(value) if value.is_empty() => Ok(None),
        Value::String(value) => Ok(Some(value.as_str())),
        _ => Err(error("扫描文件快照格式无效，请重新选择原文件")),
    }
}

const PREVIEW_DPI: usize = 180;

struct Reference {
    image: RgbImage,
    signature: String,
    preview_size: (u32, u32),
}

fn reference(
    path: &str,
    index: &Value,
    current: Option<&Source>,
    expected: Option<&str>,
    dpi: usize,
    job: &Job<'_>,
) -> Result<Reference> {
    if path.is_empty() {
        return Err(error("请先选择参考文件"));
    }
    if path.to_ascii_lowercase().ends_with(".pdf") {
        // A region drawn on the source document uses the exact same file
        // snapshot as the scan, without reading a large PDF twice.
        let separate;
        let src = match current {
            Some(source) => {
                if expected.is_some_and(|value| value != source.signature) {
                    return Err(error("参考页与原文件不一致，请重新框选"));
                }
                source
            }
            None => {
                separate = Source::open_scan(path, expected, job.guard, job.ctl)?;
                &separate
            }
        };
        let index = if index.is_null() {
            0
        } else {
            number(index, 0, src.count - 1, "参考页码")?
        };
        let doc = src.document()?;
        let page = doc.pages().get(index as i32).map_err(error)?;
        // ROI coordinates use preview pixels. Compare PDF features at the
        // requested scan DPI so even the reference page can match itself.
        let (w, h) = render_size(&page, PREVIEW_DPI, None)?;
        return Ok(Reference {
            image: render_scan(&page, dpi)?,
            signature: src.signature.clone(),
            preview_size: (w as u32, h as u32),
        });
    }
    if !index.is_null() && index.as_u64() != Some(0) {
        return Err(error("图片参考仅支持首页，请重新选择参考文件"));
    }
    let (data, signature) = read_snapshot(path, expected, job.guard, job.ctl)?;
    let mut image = None;
    filekit_pdf::images::decode(&data, job.ctl, |frame| {
        if image.is_none() {
            image = Some(frame);
        }
        Ok(())
    })?;
    let image = image.ok_or_else(|| error("参考文件没有图像"))?;
    Ok(Reference {
        preview_size: image.dimensions(),
        image,
        signature,
    })
}

pub fn preview(p: &Value, job: &Job<'_>) -> Result<Value> {
    let path = p["reference_image_path"].as_str().unwrap_or("");
    let expected = expected_signature(&p["reference_signature"])?;
    if p["verify_only"] == true {
        let expected = expected.ok_or_else(|| error("缺少参考文件快照，请重新选择"))?;
        verify_reference(path, expected, job.guard, job.ctl)?;
        return Ok(json!({"ok":true,"reference_signature":expected}));
    }
    let Reference {
        image: img,
        signature,
        ..
    } = reference(
        path,
        &p["reference_page_index"],
        None,
        expected,
        PREVIEW_DPI,
        job,
    )?;
    let n = p
        .get("nfeatures")
        .and_then(|v| {
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0 && f.fract() == 0.0)
                    .map(|f| f as u64)
            })
        })
        .unwrap_or(1200)
        .clamp(100, 10000) as usize;
    let mut roi_out_of_bounds = false;
    let roi = if p["roi"].is_null() {
        None
    } else {
        let rect = Selection::parse(&p["roi"])?;
        if Selection::new(rect, img.dimensions(), true).is_ok() {
            Some(rect)
        } else {
            // Still render the reference image so the user can see it and redraw
            // or clear a stale out-of-bounds preset selection instead of deadlocking.
            roi_out_of_bounds = true;
            None
        }
    };
    let features = flag(p, "show_keypoints", true).then_some(n);
    let image =
        render_reference_preview_png(&img, features, roi).map_err(|_| error("无法编码参考预览"))?;
    let mut result = json!(image);
    result["reference_signature"] = json!(signature);
    result["ok"] = json!(true);
    if roi_out_of_bounds {
        result["roi_out_of_bounds"] = json!(true);
    }
    Ok(result)
}

#[derive(Default, Serialize)]
struct Stats {
    performance_mode: &'static str,
    pipeline_depth: usize,
    peak_in_flight: usize,
    gpu_requested: bool,
    gpu_passes: usize,
    gpu_fallback: bool,
    threads: usize,
    pages_scanned: usize,
    pages_skipped: usize,
    markers_found: usize,
    stamp_hits: usize,
    qr_hits: usize,
    qr_precheck_pages: usize,
    qr_precheck_hits: usize,
    qr_rejected_pages: usize,
    qr_precheck_seconds: f64,
    feature_hits: usize,
    scan_seconds: f64,
    page_scan_seconds: f64,
    render_seconds: f64,
    qr_seconds: f64,
    stamp_seconds: f64,
    feature_seconds: f64,
    dpi_fallback_seconds: f64,
    build_seconds: f64,
    write_seconds: f64,
    total_seconds: f64,
    other_seconds: f64,
    roi_clip_pages: usize,
    roi_clip_fallback_pages: usize,
    dpi_fallback_attempts: usize,
    dpi_fallback_hits: usize,
}

impl Stats {
    fn add_page(&mut self, page: Self) {
        self.pages_scanned += page.pages_scanned;
        self.stamp_hits += page.stamp_hits;
        self.qr_hits += page.qr_hits;
        self.qr_precheck_pages += page.qr_precheck_pages;
        self.qr_precheck_hits += page.qr_precheck_hits;
        self.qr_rejected_pages += page.qr_rejected_pages;
        self.qr_precheck_seconds += page.qr_precheck_seconds;
        self.feature_hits += page.feature_hits;
        self.page_scan_seconds += page.page_scan_seconds;
        self.qr_seconds += page.qr_seconds;
        self.stamp_seconds += page.stamp_seconds;
        self.feature_seconds += page.feature_seconds;
        self.dpi_fallback_seconds += page.dpi_fallback_seconds;
        self.roi_clip_pages += page.roi_clip_pages;
        self.roi_clip_fallback_pages += page.roi_clip_fallback_pages;
        self.dpi_fallback_attempts += page.dpi_fallback_attempts;
        self.dpi_fallback_hits += page.dpi_fallback_hits;
    }
}

struct PageResult {
    marked: bool,
    suspect: Option<SuspectReason>,
    reason: String,
    hits: Vec<MarkerHit>,
    qr: Value,
    stamp: Value,
    feature: Value,
}

pub fn segments(total: usize, markers: &[usize], first: bool, exclude: bool) -> Vec<[usize; 2]> {
    // Output is expressed as contiguous 1-based ranges, marker IDs are zero-based.
    let mut spans = vec![];
    let mut start = 0;
    for &index in markers {
        if index >= total || index < start {
            continue;
        }
        let end = if first || exclude { index } else { index + 1 };
        if start < end {
            spans.push([start + 1, end]);
        }
        start = if first && !exclude { index } else { index + 1 };
    }
    if start < total {
        spans.push([start + 1, total]);
    }
    spans
}

pub fn run(method: &str, p: &Value, job: &Job<'_>) -> Result<Value> {
    let started = Instant::now();
    let path = p["pdf_path"]
        .as_str()
        .ok_or_else(|| error("请选择扫描 PDF"))?;
    let expected = expected_signature(&p["file_signature"])?;
    let limit = if method == "scan_split.scan_only" {
        integer(p, "page_limit", 0, 0, MAX_SOURCE_PAGES)?
    } else {
        0
    };
    let src = Source::open_scan(path, expected, job.guard, job.ctl)?;
    let opts = &p["options"];
    let execute = method == "scan_split.execute_async";
    let total = if limit == 0 {
        src.count
    } else {
        src.count.min(limit)
    };
    let probing = method == "scan_split.probe_page";
    let mut detector = Detector::new(p, &src, job, if probing { 1 } else { total })?;
    if probing {
        let pdf = src.document()?;
        let i = number(&p["page_index"], 0, total - 1, "测试页索引")?;
        let page = pdf.pages().get(i as i32).map_err(error)?;
        let start = Instant::now();
        let img = render_scan(&page, detector.plan.dpi)?;
        detector.stats.render_seconds = start.elapsed().as_secs_f64();
        detector.stats.peak_in_flight = 1;
        let probe = detector.probe(img, |dpi| render_scan(&page, dpi), job, true)?;
        detector.gpu_status(job);
        detector.stats.page_scan_seconds += detector.stats.render_seconds;
        let t = started.elapsed().as_secs_f64();
        detector.stats.markers_found = usize::from(probe.marked);
        detector.stats.scan_seconds = t;
        detector.stats.total_seconds = t;
        return Ok(json!({
            "page_index":i, "page_number":i+1, "total_pages":total,
            "detection_mode":detector.plan.mode, "marked":probe.marked,
            "reason":probe.reason, "hits":probe.hits, "suspect_reason":probe.suspect,
            "qrcode":probe.qr, "stamp":probe.stamp, "feature":probe.feature,
            "params":opts, "performance_stats":detector.stats,
        }));
    }
    let mut i = 0;
    let mut markers: Vec<usize> = vec![];
    let mut evidence = Vec::new();
    let mut suspect_pages = Vec::new();
    if let Some(saved) = job.events.scan_resume() {
        // v1 persisted only complete scans. Journal::create verifies the original
        // input identities, method and parameters before promoting such a record.
        if (saved["legacy_complete"] != true && saved["signature"] != src.signature)
            || saved["total"] != total
        {
            return Err(error("扫描原文件与进度不符，请重新开始"));
        }
        i = number(&saved["next"], 0, total, "扫描进度")?;
        if saved["legacy_complete"] == true && i != total {
            return Err(error("旧版扫描记录不完整"));
        }
        markers = serde_json::from_value(saved["markers"].clone()).map_err(error)?;
        if markers.iter().any(|m| *m >= i) || markers.windows(2).any(|w| w[0] >= w[1]) {
            return Err(error("扫描记录损坏"));
        }
        evidence = evidence::restore(&saved["marker_evidence"], &markers, total)?;
        suspect_pages = read_suspects(&saved["suspect_pages"], 0..i)
            .ok_or_else(|| error("疑似页记录无效，请重新扫描"))?;
    }
    let mut checkpoint = (i, markers.len(), evidence.len(), suspect_pages.len());
    pipeline::scan(&mut detector, job, &src, i..total, |i, data, next| {
        if let Some(reason) = data.suspect {
            suspect_pages.push(SuspectPage {
                page_index: i,
                reason,
            });
        }
        if data.marked {
            markers.push(i);
            evidence.push(MarkerEvidence {
                page_index: i,
                hits: data.hits,
            });
            job.events
                .log(&format!("第 {} 页命中{}", i + 1, data.reason));
        }
        // Persist only the new markers. Rewriting the entire scan history on
        // every match grows quadratically on large batches of one-page forms.
        if next == total || next - checkpoint.0 >= 8 {
            job.events.scan_progress(
                next,
                total,
                &json!({
                    "next":next, "total":total, "signature":src.signature,
                    "markers_delta":&markers[checkpoint.1..],
                    "marker_evidence_delta":&evidence[checkpoint.2..],
                    "suspect_pages_delta":&suspect_pages[checkpoint.3..],
                }),
            )?;
            checkpoint = (next, markers.len(), evidence.len(), suspect_pages.len());
        }
        Ok(())
    })?;
    job.step("scanning", total, total)?;
    let stats = &mut detector.stats;
    stats.page_scan_seconds += stats.render_seconds;
    stats.markers_found = markers.len();
    stats.scan_seconds = started.elapsed().as_secs_f64();
    stats.other_seconds = (stats.scan_seconds
        - stats.render_seconds
        - stats.stamp_seconds
        - stats.qr_seconds
        - stats.feature_seconds)
        .max(0.);
    let build = Instant::now();
    let groups = segments(
        total,
        &markers,
        flag(opts, "marker_as_first_page", true),
        opts["exclude_marker_page"] == true,
    );
    let min = detector.plan.min_pages;
    let max = detector.plan.max_pages;
    let mut suspects = vec![];
    let mut short_count = 0;
    for (i, [a, b]) in groups.iter().copied().enumerate() {
        let count = b - a + 1;
        let reason = if min > 0 && count < min {
            short_count += 1;
            "short"
        } else if max > 0 && count > max {
            "long"
        } else {
            continue;
        };
        suspects.push(json!({
            "index":i+1, "start_page":a, "end_page":b, "page_count":count,
            "min_pages":min, "max_pages":max, "reason":reason,
        }));
    }
    stats.build_seconds = build.elapsed().as_secs_f64();
    let mut outputs = vec![];
    let mut warnings = vec![];
    let mut failed = Vec::new();
    let mut pending = Vec::new();
    let mut failure = None;
    let mut cancelled = false;
    if short_count > 0 {
        warnings.push(format!(
            "发现 {short_count} 个过短分段，请检查是否误识别标记页"
        ));
    }
    let long_count = suspects.len() - short_count;
    if long_count > 0 {
        warnings.push(format!(
            "发现 {long_count} 个超长分段，请检查是否漏掉标记页"
        ));
    }
    if execute {
        let t = Instant::now();
        if markers.is_empty() {
            warnings.push("未发现标记页，未发生拆分，请调整识别方式或参数后重试".to_owned());
        } else if groups.is_empty() {
            warnings.push("排除标记页后没有剩余页面".to_owned());
        } else {
            let input = Path::new(path);
            let dir = p["output_dir"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(Path::new)
                .or_else(|| input.parent())
                .ok_or_else(|| error("请选择输出目录"))?;
            let prefix = p["prefix"].as_str().unwrap_or_default();
            let stem = input.file_stem().unwrap_or_default().to_string_lossy();
            let result = (|| -> Result<()> {
                let doc = src.structure()?;
                let doc = filekit_pdf::assemble::IndexedDocument::new(&doc);
                for (idx, span) in groups.iter().enumerate() {
                    job.step("writing", idx, groups.len())?;
                    let name = safe_output_name(
                        &format!("{prefix}{stem}_scan{}.pdf", idx + 1),
                        "scan",
                        true,
                    );
                    let output = save_range(&doc, *span, dir, &name, &format!("scan:{idx}"), job)?;
                    outputs.push(output);
                }
                job.step("writing", groups.len(), groups.len())
            })();
            if let Err(e) = result {
                cancelled = e.is_cancelled();
                job.events.log(&format!(
                    "{}，已保留 {} 份，剩余 {} 份",
                    e.message,
                    outputs.len(),
                    groups.len() - outputs.len()
                ));
                if !cancelled {
                    failure = Some(e.message);
                }
                for (idx, [a, b]) in groups.iter().copied().enumerate().skip(outputs.len()) {
                    let entry =
                        json!({"index":idx+1,"start_page":a,"end_page":b,"page_count":b-a+1});
                    if !cancelled && idx == outputs.len() {
                        failed.push(entry);
                    } else {
                        pending.push(entry);
                    }
                }
            }
        }
        stats.write_seconds = t.elapsed().as_secs_f64();
    }
    stats.total_seconds = started.elapsed().as_secs_f64();
    Ok(
        json!({"total_pages":total,"file_signature":src.signature,"marker_pages":markers,"marker_evidence":evidence,"output_files":outputs,"warnings":warnings,
        "cancelled":cancelled,"error":failure,"failed_segments":failed,"pending_segments":pending,
        "suspect_segments":suspects,"suspect_pages":suspect_pages,"performance_stats":stats,"elapsed_ms":started.elapsed().as_millis()}),
    )
}

#[cfg(test)]
mod tests;
