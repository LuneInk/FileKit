use super::{flag, region::Selection};
use crate::Roi;
use filekit_pdf::{error, integer, Result, MAX_SOURCE_PAGES};
use serde_json::Value;

fn opt_u64(o: &Value, key: &str, default: u64) -> u64 {
    o.get(key)
        .and_then(|v| {
            v.as_u64().or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0 && f.fract() == 0.0)
                    .map(|f| f as u64)
            })
        })
        .unwrap_or(default)
}

#[derive(Clone, Copy)]
pub(super) struct Plan<'a> {
    pub mode: &'a str,
    pub stamp: bool,
    pub qr: bool,
    pub feature: bool,
    pub require_all: bool,
    pub roi: Option<Roi>,
    pub strict_roi: bool,
    pub nfeatures: usize,
    pub min_matches: usize,
    pub dpi: usize,
    pub qr_text: &'a str,
    pub no_decode: bool,
    pub qr_precheck: bool,
    pub qr_attempts: u32,
    pub retries: usize,
    pub skip_pages: usize,
    pub min_pages: usize,
    pub max_pages: usize,
}

impl<'a> Plan<'a> {
    pub(super) fn retry_dpis(self) -> impl Iterator<Item = usize> {
        let retries = if self.qr && !self.no_decode {
            self.retries
        } else {
            0
        };
        match self.dpi {
            0..200 => [200, 220],
            200 => [220, 180],
            _ => [200, 180],
        }
        .into_iter()
        .take(retries)
    }

    pub(super) fn new(o: &'a Value) -> Result<Self> {
        // Invalid settings must not silently broaden a scan (e.g. malformed
        // "all" becoming "any", or a missing region flag becoming full-page).
        if !o.is_null() && !o.is_object() {
            return Err(error("扫描参数格式无效，请检查识别方案"));
        }
        for key in [
            "enable_gpu",
            "enable_multithread",
            "use_roi",
            "qrcode_use_roi",
            "roi_strict",
            "qrcode_no_decode",
            "qrcode_precheck",
            "auto_detect_qrcode",
            "auto_detect_stamp",
            "auto_detect_feature",
            "feature_strict",
            "marker_as_first_page",
            "exclude_marker_page",
        ] {
            if !o[key].is_null() && !o[key].is_boolean() {
                return Err(error(format!(
                    "扫描参数 {key} 必须为开关值，请检查识别方案"
                )));
            }
        }
        for key in [
            "detection_mode",
            "auto_match",
            "qrcode_text_contains",
            "performance_mode",
        ] {
            if !o[key].is_null() && !o[key].is_string() {
                return Err(error(format!("扫描参数 {key} 必须为文本，请检查识别方案")));
            }
        }
        let mode = o["detection_mode"].as_str().unwrap_or("qrcode");
        let enabled = |name: &str| {
            mode == name || (mode == "auto" && flag(o, &format!("auto_detect_{name}"), true))
        };
        let (stamp, qr, feature) = (enabled("stamp"), enabled("qrcode"), enabled("feature"));
        if !(stamp || qr || feature) {
            return Err(error("请至少启用一种识别方式"));
        }
        let require_all = mode == "auto"
            && match o.get("auto_match").and_then(Value::as_str) {
                None | Some("any") => false,
                Some("all") => true,
                Some(_) => return Err(error("自动识别条件无效，请选择任一命中或全部命中")),
            };
        let roi = if o["use_roi"] == true || o["qrcode_use_roi"] == true {
            Some(Selection::parse(&o["reference_roi"])?)
        } else {
            None
        };
        let no_decode = qr && o["qrcode_no_decode"] == true;
        let qr_text = o["qrcode_text_contains"].as_str().unwrap_or("").trim();
        if no_decode && !qr_text.is_empty() {
            return Err(error(
                "仅检测二维码位置时无法筛选内容，请清空关键词或开启解码",
            ));
        }
        let min_pages = integer(o, "min_segment_pages", 0, 0, MAX_SOURCE_PAGES)?;
        let max_pages = integer(o, "max_segment_pages", 0, 0, MAX_SOURCE_PAGES)?;
        let skip_pages = integer(o, "qrcode_skip_pages", 0, 0, 50)?;
        if max_pages > 0 && min_pages > max_pages {
            return Err(error("分段页数下限不能大于上限"));
        }
        Ok(Self {
            mode,
            stamp,
            qr,
            feature,
            require_all,
            roi,
            strict_roi: flag(o, "roi_strict", true),
            nfeatures: opt_u64(o, "nfeatures", 1200).clamp(100, 10_000) as usize,
            min_matches: opt_u64(o, "min_matches", 25).clamp(1, 1000) as usize,
            dpi: opt_u64(o, "dpi", 180).clamp(72, 600) as usize,
            qr_text,
            no_decode,
            qr_precheck: o["qrcode_precheck"] == true,
            qr_attempts: opt_u64(o, "qrcode_max_attempts", 144).clamp(12, 144) as u32,
            retries: opt_u64(o, "qrcode_dpi_retries", 2).min(if mode == "auto" { 1 } else { 2 })
                as usize,
            skip_pages,
            min_pages,
            max_pages,
        })
    }

    pub(super) fn needs_reference(&self) -> bool {
        self.roi.is_some() || (self.feature && (self.require_all || (!self.stamp && !self.qr)))
    }

    pub(super) fn marked(&self, hit_count: usize) -> bool {
        if self.require_all {
            hit_count == self.stamp as usize + self.qr as usize + self.feature as usize
        } else {
            hit_count > 0
        }
    }

    pub(super) fn proceed(&self, hits: usize, previous: usize, detailed: bool) -> bool {
        if self.require_all {
            detailed || hits == previous
        } else {
            hits == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn corrupt_options_cannot_silently_disable_a_constraint() {
        for invalid in [
            json!([]),
            json!({"use_roi":"true"}),
            json!({"qrcode_skip_pages":-1}),
            json!({"qrcode_skip_pages":51}),
            json!({"min_segment_pages":0.25}),
            json!({"max_segment_pages":"nine"}),
            json!({"enable_multithread":1}),
            json!({"performance_mode":true}),
            json!({"qrcode_precheck":"yes"}),
            json!({"roi_strict":0}),
            json!({"qrcode_text_contains":42}),
            json!({"detection_mode":"auto", "auto_match":true}),
            json!({"detection_mode":"auto", "auto_match":"unsupported"}),
            json!({"detection_mode":"auto", "auto_detect_stamp":false,"auto_detect_qrcode":false,"auto_detect_feature":false}),
        ] {
            assert!(Plan::new(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn accepts_json_float_integers_and_explicit_null_defaults() {
        let opts = json!({
            "detection_mode": "qrcode",
            "dpi": 220.0,
            "nfeatures": 1500.0,
            "min_matches": 30.0,
            "qrcode_max_attempts": 72.0,
            "qrcode_dpi_retries": 1.0,
            "qrcode_skip_pages": null,
            "min_segment_pages": null,
            "max_segment_pages": null
        });
        let p = Plan::new(&opts).unwrap();
        assert_eq!(p.dpi, 220);
        assert_eq!(p.nfeatures, 1500);
        assert_eq!(p.min_matches, 30);
        assert_eq!(p.qr_attempts, 72);
        assert_eq!(p.retries, 1);
        assert_eq!(p.skip_pages, 0);
        assert_eq!(p.min_pages, 0);
        assert_eq!(p.max_pages, 0);
    }
}
