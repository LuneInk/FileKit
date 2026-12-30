//! Page-level detection. The caller chooses full diagnostics for a single
//! page or short-circuit evaluation for a document scan.
use super::{
    flag, gray,
    plan::Plan,
    reference,
    region::{PageView, Selection},
    PageResult, Stats,
};
use crate::{
    accelerator::Gpu, extract_orb, is_feature_match, match_orb_ransac, match_qr_texts, qr, stamp,
    OrbKeypoint, QrScanCache,
};
use filekit_core::{
    budget::{check_memory, MIB},
    scan_types::{DetectorKind as Kind, MarkerHit as Hit},
};
use filekit_pdf::{error, Job, Result};
use image::RgbImage;
use serde_json::{json, Value};
use std::time::Instant;

pub(super) struct Detector<'a> {
    pub plan: Plan<'a>,
    opts: &'a Value,
    ref_features: Vec<OrbKeypoint>,
    region: Option<Selection>,
    cache: QrScanCache,
    pub stats: Stats,
    pool: rayon::ThreadPool,
    gpu: Option<Gpu>,
}
impl<'a> Detector<'a> {
    pub(super) fn new(p: &'a Value, source: &filekit_pdf::Source, job: &Job<'_>) -> Result<Self> {
        let o = &p["options"];
        let plan = Plan::new(o)?;
        let path = p["reference_image_path"].as_str().unwrap_or_default();
        if plan.needs_reference() && path.is_empty() {
            return Err(error(if plan.roi.is_some() {
                "区域识别需要参考文件，请重新选择或关闭区域限制"
            } else {
                "特征匹配需要参考文件，请选择参考文件或关闭特征匹配"
            }));
        }
        let gpu = if o["enable_gpu"] == true {
            Gpu::new()
        } else {
            None
        };
        let gpu_fallback = o["enable_gpu"] == true && gpu.is_none();
        if gpu_fallback {
            job.events.log("OpenCL 不可用，已切换至 CPU 处理");
        }
        if gpu.is_some() {
            job.events
                .log("OpenCL 已启用，使用 GPU 处理灰度转换和印章形态学运算");
        }
        let threads = if o["enable_multithread"] == true {
            std::thread::available_parallelism().map_or(2, |n| n.get().min(8))
        } else {
            1
        };
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(error)?;
        let mut ref_features = vec![];
        let mut region = None;
        if !path.is_empty() && (plan.feature || plan.roi.is_some()) {
            let current = (p["pdf_path"].as_str() == Some(path)).then_some(source);
            let expected = super::expected_signature(&p["reference_signature"])?;
            let (img, _) = reference(path, &o["reference_page_index"], current, expected, job)?;
            region = plan
                .roi
                .map(|r| Selection::new(r, img.dimensions(), plan.strict_roi))
                .transpose()?;
            if plan.feature {
                let selected = PageView::new(&img, region, false)?;
                ref_features = pool
                    .install(|| extract_orb(&gray(&selected.image, gpu.as_ref()), plan.nfeatures));
            }
        }
        if plan.feature && ref_features.len() < plan.min_matches.max(4) {
            if plan.require_all || (!plan.qr && !plan.stamp) {
                return Err(error(format!(
                    "参考文件特征点不足，检测到 {} 个，至少需要 {} 个。请更换参考文件、扩大选区或降低匹配要求",
                    ref_features.len(), plan.min_matches.max(4)
                )));
            }
            job.events
                .log("未提供参考文件或参考特征不足，已跳过特征匹配");
            ref_features.clear();
        }
        Ok(Self {
            plan,
            opts: o,
            region,
            ref_features,
            cache: QrScanCache::new(),
            stats: Stats {
                threads,
                gpu_fallback,
                ..Stats::default()
            },
            pool,
            gpu,
        })
    }

    fn qr_match(
        &mut self,
        target: &PageView<'_>,
        draw: &mut impl FnMut(usize) -> Result<RgbImage>,
        job: &Job<'_>,
    ) -> Result<(Value, Option<Hit>)> {
        if self.plan.no_decode {
            let candidate = self
                .pool
                .install(|| qr::confidence(gray(&target.image, self.gpu.as_ref())));
            let hit = candidate.present.then(|| Hit {
                kind: Kind::Qrcode,
                bbox: candidate.bbox.and_then(|bbox| target.normalized_box(bbox)),
            });
            return Ok((
                json!({
                    "present":candidate.present, "infos":[], "decoded":false, "variant":"candidate",
                    "stats":candidate
                }),
                hit,
            ));
        }
        let retry_dpis = match self.plan.dpi {
            0..200 => [200, 220],
            200 => [220, 180],
            _ => [200, 180],
        };
        let mut diagnostic = Value::Null;
        let prior_misses = self.cache.misses;
        let prior_bbox = self.cache.bbox;
        let prior_variant = self.cache.variant.clone();
        for (attempt, dpi) in std::iter::once(self.plan.dpi)
            .chain(retry_dpis.into_iter().take(self.plan.retries))
            .enumerate()
        {
            job.ctl.check()?;
            let fallback_start = Instant::now();
            let fresh;
            let fallback;
            let page = if attempt == 0 {
                target
            } else {
                // Keep the cached hint intact across DPI retries of the same page.
                self.cache.misses = prior_misses;
                self.cache.bbox = prior_bbox;
                self.cache.variant = prior_variant.clone();
                self.stats.dpi_fallback_attempts += 1;
                fresh = draw(dpi)?;
                fallback = PageView::new(&fresh, self.region, true)?;
                &fallback
            };
            let detected = self.pool.install(|| {
                qr::detect_with_gray(
                    &page.image,
                    self.plan.qr_attempts,
                    self.plan.qr_text,
                    Some(&mut self.cache),
                    Some(job.ctl),
                    |img| gray(img, self.gpu.as_ref()),
                )
            });
            let decoded = !detected.infos.is_empty();
            let matched = decoded
                && (self.plan.qr_text.is_empty()
                    || !match_qr_texts(&detected.infos, self.plan.qr_text).is_empty());
            let found = detected.candidate_present || detected.candidate_confident || decoded;
            // If retrying loses the candidate, retain the more useful earlier
            // diagnostics (e.g. a readable QR that did not match the keyword).
            if matched || diagnostic.is_null() || (decoded && diagnostic["decoded"] != true) {
                diagnostic = json!(detected);
                diagnostic["present"] = json!(found);
                diagnostic["decoded"] = json!(decoded);
                diagnostic["dpi"] = json!(dpi);
            }
            if attempt > 0 {
                self.stats.dpi_fallback_seconds += fallback_start.elapsed().as_secs_f64();
                self.stats.dpi_fallback_hits += usize::from(matched);
            }
            if matched {
                let hit = Hit {
                    kind: Kind::Qrcode,
                    bbox: detected.bbox.and_then(|bbox| page.normalized_box(bbox)),
                };
                return Ok((diagnostic, Some(hit)));
            }
            if !found {
                break;
            }
        }
        // Count at most one cache miss per page regardless of DPI retries.
        self.cache.misses = prior_misses + 1;
        if self.cache.misses >= 3 {
            self.cache.bbox = None;
            self.cache.variant = "original".to_string();
        } else {
            self.cache.bbox = prior_bbox;
            self.cache.variant = prior_variant;
        }
        Ok((diagnostic, None))
    }

    pub(super) fn probe(
        &mut self,
        mut draw: impl FnMut(usize) -> Result<RgbImage>,
        job: &Job<'_>,
        detailed: bool,
    ) -> Result<PageResult> {
        let start = Instant::now();
        let img = draw(self.plan.dpi)?;
        self.stats.render_seconds += start.elapsed().as_secs_f64();
        let page_area = img.width() as f64 * img.height() as f64;
        check_memory(page_area as u64 * 32 + 32 * MIB, None)?;
        let allow_margin = self.plan.stamp || self.plan.qr;
        let view = PageView::new(&img, self.region, allow_margin)?;
        self.stats.roi_clip_pages += usize::from(self.region.is_some());
        let all = self.plan.require_all;
        let skipped = |active: bool| {
            let reason = if !active {
                "当前模式未启用"
            } else if all {
                "前序检测未命中"
            } else {
                "前序检测已命中"
            };
            json!({"executed":false,"present":false,"skipped_reason":reason})
        };
        let mut stamp = skipped(self.plan.stamp);
        let mut qr = skipped(self.plan.qr);
        let mut feature = skipped(self.plan.feature);
        let mut hits = Vec::new();
        if self.plan.stamp {
            let stamp_start = Instant::now();
            let stats = self.pool.install(|| {
                stamp::detect_accelerated(&view.image, Some(page_area), self.gpu.as_ref())
            });
            self.stats.stamp_seconds += stamp_start.elapsed().as_secs_f64();
            if stats.present {
                self.stats.stamp_hits += 1;
                hits.push(Hit {
                    kind: Kind::Stamp,
                    bbox: stats
                        .bbox
                        .and_then(|rect| view.pixel_box(rect.map(f64::from))),
                });
            }
            stamp = json!(stats);
            stamp["executed"] = json!(true);
        }

        // In "any" mode stop at the first hit. In "all" mode stop at a miss,
        // except in the single-page probe where every selected test is useful.
        let proceed = |count: usize, previous: usize| {
            if all {
                detailed || count == previous
            } else {
                count == 0
            }
        };
        let previous = usize::from(self.plan.stamp);
        if self.plan.qr && proceed(hits.len(), previous) {
            job.ctl.check()?;
            let qr_start = Instant::now();
            let (result, hit) = self.qr_match(&view, &mut draw, job)?;
            self.stats.qr_seconds += qr_start.elapsed().as_secs_f64();
            qr = result;
            qr["executed"] = json!(true);
            if let Some(hit) = hit {
                self.stats.qr_hits += 1;
                hits.push(hit);
            }
        }
        job.ctl.check()?;
        if self.plan.feature && proceed(hits.len(), previous + usize::from(self.plan.qr)) {
            if self.ref_features.is_empty() {
                feature["skipped_reason"] = json!("未提供参考文件或参考特征不足");
            } else {
                let start = Instant::now();
                let strict;
                let target = if allow_margin && !self.plan.strict_roi && self.region.is_some() {
                    strict = PageView::new(&img, self.region, false)?;
                    &strict
                } else {
                    &view
                };
                let ratio = self.opts["ratio"].as_f64().unwrap_or(0.75).clamp(0.1, 1.);
                let threshold = self.opts["ransac_reproj_threshold"]
                    .as_f64()
                    .unwrap_or(5.)
                    .clamp(0.1, 50.);
                let matched = self.pool.install(|| {
                    let features =
                        extract_orb(&gray(&target.image, self.gpu.as_ref()), self.plan.nfeatures);
                    match_orb_ransac(&self.ref_features, &features, ratio, threshold)
                });
                let hit = is_feature_match(
                    &matched,
                    self.plan.min_matches,
                    self.opts["min_inlier_ratio"]
                        .as_f64()
                        .unwrap_or(0.45)
                        .clamp(0.01, 1.),
                    flag(self.opts, "feature_strict", true),
                );
                self.stats.feature_seconds += start.elapsed().as_secs_f64();
                feature = json!(matched);
                feature["executed"] = json!(true);
                feature["present"] = json!(hit);
                if hit {
                    self.stats.feature_hits += 1;
                    hits.push(Hit {
                        kind: Kind::Feature,
                        bbox: matched
                            .inlier_bounds
                            .and_then(|rect| target.pixel_box(rect)),
                    });
                }
            }
        }
        job.ctl.check()?;
        if let Some(g) = &self.gpu {
            self.stats.gpu_passes = g.passes();
            if !self.stats.gpu_fallback && g.failed() {
                self.stats.gpu_fallback = true;
                job.events
                    .log("OpenCL 运算失败，当前页及后续页面改用 CPU 处理");
            }
        }
        self.stats.pages_scanned += 1;
        self.stats.page_scan_seconds += start.elapsed().as_secs_f64();
        let marked = self.plan.marked(hits.len());
        let reason = if marked {
            hits.iter()
                .map(|hit| hit.kind.label())
                .collect::<Vec<_>>()
                .join("、")
        } else if qr["decoded"] == true && !hits.iter().any(|hit| hit.kind == Kind::Qrcode) {
            "二维码未命中关键字".to_owned()
        } else if qr["present"] == true && !hits.iter().any(|hit| hit.kind == Kind::Qrcode) {
            "检测到候选但未解码，未视为标记页".to_owned()
        } else if all {
            let missing = [
                (self.plan.stamp, Kind::Stamp),
                (self.plan.qr, Kind::Qrcode),
                (self.plan.feature, Kind::Feature),
            ]
            .into_iter()
            .filter(|(enabled, kind)| *enabled && !hits.iter().any(|hit| hit.kind == *kind))
            .map(|(_, kind)| kind.label())
            .collect::<Vec<_>>();
            format!("未全部命中，缺少{}", missing.join("、"))
        } else {
            "未命中".to_owned()
        };
        Ok(PageResult {
            marked,
            reason,
            hits,
            qr,
            stamp,
            feature,
        })
    }
}
