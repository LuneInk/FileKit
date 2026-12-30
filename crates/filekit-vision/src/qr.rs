//! Pure-Rust QR code detection, decoding, perspective rescue, and scan caching.
//!
//! Combines `rqrr` (fast finder-grid detection + decoding + candidate quad extraction)
//! with `rxing` (QR-only `QRCodeMultiReader` + `QRCodeReader` with TRY_HARDER,
//! inverted, and rotated fallbacks). Strictly rejects non-QR barcodes such as Code128.

use std::collections::HashSet;

use filekit_core::CancelCheck;
use image::imageops::{crop_imm, rotate180, rotate270, rotate90};
use image::{GrayImage, RgbImage};
use rqrr::BitGrid;
use rxing::common::{DetectorRXingResult, GlobalHistogramBinarizer, HybridBinarizer};
use rxing::multi::qrcode::QRCodeMultiReader;
use rxing::multi::MultipleBarcodeReader;
use rxing::qrcode::{
    detector::{Detector, FinderPatternFinder},
    QRCodeReader,
};
use rxing::{BarcodeFormat, BinaryBitmap, DecodeHints, Luma8Source, Point, Reader};
use serde::{Deserialize, Serialize};

use crate::preprocess::{
    adaptive_gaussian_threshold, clahe, compute_homography_4pt, otsu_threshold, rgb_to_gray,
    warp_perspective_gray,
};
use crate::roi::{bounding_rect_f64, polygon_area};

pub type NormalizedBox = (f64, f64, f64, f64);
pub type DecodedQr = (String, Option<NormalizedBox>);
type Quad = [(f64, f64); 4];

/// Cross-page hints for repeated QR positions and successful preprocessing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrScanCache {
    /// Normalized bounding box `(x, y, w, h)` in `[0.0, 1.0]` of the last matched QR code.
    pub bbox: Option<NormalizedBox>,
    /// Name of the preprocessing variant that succeeded last (`"original"`, `"contrast"`, etc.).
    pub variant: String,
    pub hits: usize,
    pub misses: usize,
}

impl Default for QrScanCache {
    fn default() -> Self {
        Self {
            bbox: None,
            variant: "original".to_string(),
            hits: 0,
            misses: 0,
        }
    }
}

impl QrScanCache {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Detailed QR detection result mirroring `_detect_qrcodes(..., details=...)`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QrDetectDetails {
    pub candidate_present: bool,
    pub candidate_confident: bool,
    pub variant: String,
    pub bbox: Option<NormalizedBox>,
    pub infos: Vec<String>,
    pub diagnostics: Vec<String>,
}

/// Normalizes QR text for robust keyword matching (percent-decoding, fullwidth ASCII
/// folding, whitespace stripping, and Unicode case folding), mirroring `_normalize_qr_text`.
pub fn normalize_qr_text(text: &str) -> String {
    let trimmed = text.trim();
    let decoded = percent_decode_utf8(trimmed);
    let mut out = String::with_capacity(decoded.len());
    for ch in decoded.chars() {
        let mapped = match ch {
            '\u{3000}' => ' ',
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            _ => ch,
        };
        if !mapped.is_whitespace() {
            for lc in mapped.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            // Collect consecutive %XX bytes and decode valid UTF-8 runs; keep
            // invalid %XX sequences verbatim instead of aborting the whole string.
            let run_start = i;
            let mut decoded = Vec::new();
            while i + 2 < bytes.len() && bytes[i] == b'%' {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    decoded.push((hi << 4) | lo);
                    i += 3;
                } else {
                    break;
                }
            }
            if !decoded.is_empty() {
                if let Ok(text) = std::str::from_utf8(&decoded) {
                    out.push_str(text);
                } else {
                    out.push_str(&input[run_start..i]);
                }
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Filters `infos` to entries containing `needle` after normalization.
///
/// Filtering compares normalized text but returns the original strings.
pub fn match_qr_texts(infos: &[String], needle: &str) -> Vec<String> {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return infos.to_vec();
    }
    let norm_needle = normalize_qr_text(trimmed);
    if norm_needle.is_empty() {
        return infos.to_vec();
    }
    infos
        .iter()
        .filter(|s| normalize_qr_text(s).contains(&norm_needle))
        .cloned()
        .collect()
}

/// Orders 4 quadrilateral vertices clockwise starting from top-left:
/// `[top-left, top-right, bottom-right, bottom-left]`.
///
/// Used when a perspective warp requires stable corner order.
pub fn order_qr_quad(quad: &Quad) -> Quad {
    let mut tl_idx = 0usize;
    let mut br_idx = 0usize;
    let mut tr_idx = 0usize;
    let mut bl_idx = 0usize;

    let mut min_sum = f64::INFINITY;
    let mut max_sum = f64::NEG_INFINITY;
    let mut max_diff = f64::NEG_INFINITY;
    let mut min_diff = f64::INFINITY;

    for (i, &(x, y)) in quad.iter().enumerate() {
        let sum = x + y;
        let diff = x - y;
        if sum < min_sum {
            min_sum = sum;
            tl_idx = i;
        }
        if sum > max_sum {
            max_sum = sum;
            br_idx = i;
        }
        if diff > max_diff {
            max_diff = diff;
            tr_idx = i;
        }
        if diff < min_diff {
            min_diff = diff;
            bl_idx = i;
        }
    }

    [quad[tl_idx], quad[tr_idx], quad[br_idx], quad[bl_idx]]
}

#[inline]
fn invert_gray(gray: &GrayImage) -> GrayImage {
    let (w, h) = gray.dimensions();
    let inv: Vec<u8> = gray.as_raw().iter().map(|&p| 255 - p).collect();
    GrayImage::from_raw(w, h, inv).expect("buffer matches dimensions")
}

fn qr_hints() -> DecodeHints {
    let mut formats = HashSet::new();
    formats.insert(BarcodeFormat::QR_CODE);
    DecodeHints {
        PossibleFormats: Some(formats),
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        ..DecodeHints::default()
    }
}

pub(crate) enum Screen {
    Clear,
    Uncertain,
    Decoded(QrDetectDetails),
}

/// A small, faded code can vanish when each local block is thresholded
/// independently. Reuse the scratch matrix from the inverted pass to try
/// a light paper background. Require a complete finder triple before decoding.
fn faint_finders(
    gray: &GrayImage,
    matrix: &mut rxing::common::BitMatrix,
    hints: &DecodeHints,
) -> bool {
    const PAPER_THRESHOLD: u8 = 192;
    matrix.clear();
    for (y, row) in gray
        .as_raw()
        .chunks_exact(gray.width() as usize)
        .enumerate()
    {
        for (x, &luma) in row.iter().enumerate() {
            if luma < PAPER_THRESHOLD {
                matrix.set(x as u32, y as u32);
            }
        }
    }
    FinderPatternFinder::new(matrix).find(hints).is_ok()
}

/// Cheap rejection of ordinary document pages before the expensive multi-reader,
/// rotation, contrast and DPI passes. Never count a finder as a decoded marker.
/// Look for two centres or one confirmed on multiple rows. A lone crossing
/// on a single row is common in printed text and tables. Check both polarities
/// at the requested resolution. Deep search bypasses this heuristic.
pub(crate) fn screen(gray: &GrayImage, decode: Option<&str>) -> Screen {
    let (w, h) = gray.dimensions();
    if uniform(gray) {
        return Screen::Clear;
    }
    if w.min(h) < 64 {
        return Screen::Uncertain;
    }
    let Ok(source) = Luma8Source::new_with_slice(gray.as_raw(), w, h) else {
        return Screen::Uncertain;
    };
    let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
    let hints = qr_hints();
    let plausible = |image: &BinaryBitmap<_>| {
        let mut finder = FinderPatternFinder::new(image.get_black_matrix());
        if finder.find(&hints).is_ok() {
            return true;
        }
        let centers = finder.getPossibleCenters();
        centers.len() >= 2 || centers.iter().any(|p| p.getCount() >= 2)
    };
    let mut variant = "original";
    if !plausible(&bitmap) {
        bitmap.invert();
        if !plausible(&bitmap) {
            if !faint_finders(gray, bitmap.get_black_matrix_mut(), &hints) {
                return Screen::Clear;
            }
            variant = "paper";
        }
    }
    // The full-resolution binary image is already available. Reuse
    // it on the worker. A mismatch must still try the full multi-variant
    // search, including other codes and both polarities, in document order.
    if let Some(required) = decode {
        let items = read_multiple(&mut bitmap, w, h, Rotation::Deg0, &hints);
        if let Some(bbox) = select_matching_bbox(&items, required) {
            return Screen::Decoded(QrDetectDetails {
                candidate_present: true,
                candidate_confident: true,
                variant: variant.into(),
                bbox: Some(bbox),
                infos: items.into_iter().map(|(text, _)| text).collect(),
                diagnostics: vec![],
            });
        }
    }
    Screen::Uncertain
}

fn read_multiple(
    bitmap: &mut BinaryBitmap<HybridBinarizer<Luma8Source<'_>>>,
    orig_w: u32,
    orig_h: u32,
    rot: Rotation,
    hints: &DecodeHints,
) -> Vec<DecodedQr> {
    let mut found = Vec::new();
    let mut multi = QRCodeMultiReader::default();
    if let Ok(results) = multi.decode_multiple_with_hints(bitmap, hints) {
        for r in results {
            if *r.getBarcodeFormat() != BarcodeFormat::QR_CODE {
                continue;
            }
            let text = r.getText().trim();
            if !text.is_empty() {
                let bbox = rxing_points_bbox(r.getPoints(), orig_w, orig_h, rot);
                found.push((text.to_owned(), bbox));
            }
        }
    }
    found
}

fn quad_to_norm_bbox(quad: &Quad, w: u32, h: u32) -> Option<NormalizedBox> {
    if w == 0 || h == 0 {
        return None;
    }
    let (min_x, min_y, bw, bh) = bounding_rect_f64(quad)?;
    let wf = w as f64;
    let hf = h as f64;
    let left = min_x.clamp(0.0, wf) / wf;
    let top = min_y.clamp(0.0, hf) / hf;
    let right = (min_x + bw).clamp(0.0, wf) / wf;
    let bottom = (min_y + bh).clamp(0.0, hf) / hf;
    if right > left && bottom > top {
        Some((left, top, right - left, bottom - top))
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum Rotation {
    Deg0,
    Deg90Cw,
    Deg180,
    Deg270Cw,
}

fn map_point_back(px: f64, py: f64, orig_w: u32, orig_h: u32, rot: Rotation) -> (f64, f64) {
    let ow = orig_w as f64;
    let oh = orig_h as f64;
    match rot {
        Rotation::Deg0 => (px, py),
        Rotation::Deg90Cw => (py, (oh - 1.0 - px).max(0.0)),
        Rotation::Deg180 => ((ow - 1.0 - px).max(0.0), (oh - 1.0 - py).max(0.0)),
        Rotation::Deg270Cw => ((ow - 1.0 - py).max(0.0), px),
    }
}

fn rxing_points_bbox(
    pts: &[Point],
    orig_w: u32,
    orig_h: u32,
    rot: Rotation,
) -> Option<NormalizedBox> {
    if orig_w == 0 || orig_h == 0 {
        return None;
    }
    if pts.is_empty() {
        return None;
    }
    let mapped: Vec<(f64, f64)> = pts
        .iter()
        .map(|p| map_point_back(p.x as f64, p.y as f64, orig_w, orig_h, rot))
        .collect();
    let (min_x, min_y, bw, bh) = bounding_rect_f64(&mapped)?;
    // ZXing QR result points sit on the centers of the 3 finder patterns (inset by ~3.5 modules),
    // so expand slightly (~20% of span) to encompass the full QR code bounds.
    let pad_x = (bw * 0.22).max(4.0);
    let pad_y = (bh * 0.22).max(4.0);
    let wf = orig_w as f64;
    let hf = orig_h as f64;
    let left = (min_x - pad_x).clamp(0.0, wf) / wf;
    let top = (min_y - pad_y).clamp(0.0, hf) / hf;
    let right = (min_x + bw + pad_x).clamp(0.0, wf) / wf;
    let bottom = (min_y + bh + pad_y).clamp(0.0, hf) / hf;
    if right > left && bottom > top {
        Some((left, top, right - left, bottom - top))
    } else {
        None
    }
}

fn run_rxing_qr_pass(
    gray: &GrayImage,
    orig_w: u32,
    orig_h: u32,
    rot: Rotation,
    hints: &DecodeHints,
) -> Vec<DecodedQr> {
    let (w, h) = gray.dimensions();
    if w < 10 || h < 10 {
        return Vec::new();
    }
    let raw = gray.as_raw();
    let mut found: Vec<DecodedQr> = Vec::new();

    // 1) Multi-QR detector using HybridBinarizer
    if let Ok(source) = Luma8Source::new_with_slice(raw, w, h) {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
        found = read_multiple(&mut bitmap, orig_w, orig_h, rot, hints);
    }

    if !found.is_empty() {
        return found;
    }

    // 2) Single-QR reader with HybridBinarizer
    if let Ok(source) = Luma8Source::new_with_slice(raw, w, h) {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
        let mut reader = QRCodeReader::new();
        if let Ok(r) = reader.decode_with_hints(&mut bitmap, hints) {
            if *r.getBarcodeFormat() == BarcodeFormat::QR_CODE {
                let text = r.getText().trim().to_string();
                if !text.is_empty() {
                    let bbox = rxing_points_bbox(r.getPoints(), orig_w, orig_h, rot);
                    found.push((text, bbox));
                    return found;
                }
            }
        }
    }

    // 3) Single-QR reader with GlobalHistogramBinarizer (handles uniform/clean/low-contrast images)
    if let Ok(source) = Luma8Source::new_with_slice(raw, w, h) {
        let mut bitmap = BinaryBitmap::new(GlobalHistogramBinarizer::new(source));
        let mut reader = QRCodeReader::new();
        if let Ok(r) = reader.decode_with_hints(&mut bitmap, hints) {
            if *r.getBarcodeFormat() == BarcodeFormat::QR_CODE {
                let text = r.getText().trim().to_string();
                if !text.is_empty() {
                    let bbox = rxing_points_bbox(r.getPoints(), orig_w, orig_h, rot);
                    found.push((text, bbox));
                }
            }
        }
    }

    found
}

fn merge_decoded(target: &mut Vec<DecodedQr>, incoming: Vec<DecodedQr>) {
    for (text, bbox) in incoming {
        if let Some(existing) = target.iter_mut().find(|(t, _)| *t == text) {
            if existing.1.is_none() && bbox.is_some() {
                existing.1 = bbox;
            }
        } else {
            target.push((text, bbox));
        }
    }
}

/// Finder-shaped artwork can fool a geometry-only detector. Verify the three
/// 7x7 finder patterns, timing tracks, and contrast across the remaining
/// modules without decoding any payload. Allow localized damage or a logo.
fn has_qr_structure(size: usize, dark: impl Fn(usize, usize) -> bool) -> bool {
    if !(21..=177).contains(&size) || !(size - 21).is_multiple_of(4) {
        return false;
    }
    for (x0, y0) in [(0, 0), (size - 7, 0), (0, size - 7)] {
        let mut correct = 0;
        for y in 0..7usize {
            for x in 0..7usize {
                let expected = x.abs_diff(3).max(y.abs_diff(3)) != 2;
                correct += usize::from(dark(x0 + x, y0 + y) == expected);
            }
        }
        if correct < 35 {
            return false;
        }
    }
    let mut timing = 0;
    for i in 8..size - 8 {
        let expected = i.is_multiple_of(2);
        timing += usize::from(dark(i, 6) == expected);
        timing += usize::from(dark(6, i) == expected);
    }
    if timing * 10 < 7 * 2 * (size - 16) {
        return false;
    }
    let mut dark_count = 0;
    for y in 9..size {
        for x in 9..size {
            dark_count += usize::from(dark(x, y));
        }
    }
    let total = (size - 9).pow(2);
    dark_count * 10 >= total && dark_count * 10 <= total * 9
}

/// Runs `rqrr` grid detection and, only when requested, payload decoding.
fn run_rqrr(gray: &GrayImage, decode: bool) -> (Vec<DecodedQr>, Vec<Quad>) {
    let (w, h) = gray.dimensions();
    if w < 10 || h < 10 {
        return (Vec::new(), Vec::new());
    }
    let mut prepared = rqrr::PreparedImage::prepare(gray.clone());
    let grids = prepared.detect_grids();
    let mut decoded = Vec::new();
    let mut quads = Vec::with_capacity(grids.len());

    for grid in grids {
        if !decode && !has_qr_structure(grid.grid.size(), |x, y| grid.grid.bit(y, x)) {
            continue;
        }
        let quad = [
            (grid.bounds[0].x as f64, grid.bounds[0].y as f64),
            (grid.bounds[1].x as f64, grid.bounds[1].y as f64),
            (grid.bounds[2].x as f64, grid.bounds[2].y as f64),
            (grid.bounds[3].x as f64, grid.bounds[3].y as f64),
        ];
        quads.push(quad);
        if !decode {
            continue;
        }
        let bbox = quad_to_norm_bbox(&quad, w, h);
        if let Ok((_meta, content)) = grid.decode() {
            let text = content.trim().to_string();
            if !text.is_empty() {
                decoded.push((text, bbox));
            }
        }
    }
    (decoded, quads)
}

fn decode_qr_image_with_quads(
    gray: &GrayImage,
    required_text: &str,
) -> (Vec<DecodedQr>, Vec<Quad>) {
    let (w, h) = gray.dimensions();
    if w < 10 || h < 10 {
        return (Vec::new(), Vec::new());
    }

    let (mut items, mut quads) = run_rqrr(gray, true);
    let hints = qr_hints();

    // Always also run rxing QR-only reader so multiple QR codes or dense/skewed QR codes
    // missed by rqrr are still decoded cleanly.
    let rxing_normal = run_rxing_qr_pass(gray, w, h, Rotation::Deg0, &hints);
    merge_decoded(&mut items, rxing_normal);

    let has_match = |list: &[DecodedQr]| -> bool {
        if list.is_empty() {
            return false;
        }
        if required_text.is_empty() {
            return true;
        }
        let texts: Vec<String> = list.iter().map(|(t, _)| t.clone()).collect();
        !match_qr_texts(&texts, required_text).is_empty()
    };

    if has_match(&items) {
        return (items, quads);
    }

    // Inverted grayscale pass (white-on-black QR codes).
    let inv = invert_gray(gray);
    let (rqrr_inv, inv_quads) = run_rqrr(&inv, true);
    quads.extend(inv_quads);
    merge_decoded(&mut items, rqrr_inv);
    if !has_match(&items) {
        let rxing_inv = run_rxing_qr_pass(&inv, w, h, Rotation::Deg0, &hints);
        merge_decoded(&mut items, rxing_inv);
    }
    if has_match(&items) {
        return (items, quads);
    }

    // 90° / 180° / 270° rotation fallback passes when standard orientation didn't match.
    for rot in [Rotation::Deg90Cw, Rotation::Deg180, Rotation::Deg270Cw] {
        let rotated = match rot {
            Rotation::Deg0 => unreachable!(),
            Rotation::Deg90Cw => rotate90(gray),
            Rotation::Deg180 => rotate180(gray),
            Rotation::Deg270Cw => rotate270(gray),
        };
        let rxing_rot = run_rxing_qr_pass(&rotated, w, h, rot, &hints);
        merge_decoded(&mut items, rxing_rot);
        if has_match(&items) {
            return (items, quads);
        }
    }

    (items, quads)
}

/// Decodes all QR codes visible in `gray`, returning `(text, Option<normalized_bbox>)`.
///
/// Uses `rqrr` + `rxing` (strictly `BarcodeFormat::QR_CODE`, rejecting 1D barcodes
/// like Code128), with inverted and 90°/180°/270° rotation fallbacks.
pub fn decode_qr_image(gray: &GrayImage) -> Vec<DecodedQr> {
    decode_qr_image_with_quads(gray, "").0
}

fn quad_stats(quad: &Quad) -> (f64, f64, f64, (f64, f64, f64, f64)) {
    let ordered = order_qr_quad(quad);
    let area = polygon_area(&ordered);
    let Some((x, y, bw, bh)) = bounding_rect_f64(&ordered) else {
        return (0.0, 0.0, 0.0, (0.0, 0.0, 0.0, 0.0));
    };
    if bw <= 0.0 || bh <= 0.0 {
        return (area, 0.0, 0.0, (x, y, bw, bh));
    }
    let aspect = bw.max(bh) / bw.min(bh);
    let solidity = area / (bw * bh);
    (area, aspect, solidity, (x, y, bw, bh))
}

/// Checks whether `img` contains a high-confidence QR code candidate (for `qrcode_no_decode`
/// mode and diagnostic logging), returning `(confident, area, aspect, solidity)`.
///
/// Checks QR structure without decoding text.
pub fn qr_detect_confident(img: &RgbImage) -> (bool, f64, f64, f64) {
    let c = confidence(&rgb_to_gray(img));
    (c.present, c.area, c.aspect, c.solidity)
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct Candidate {
    pub present: bool,
    pub area: f64,
    pub aspect: f64,
    pub solidity: f64,
    pub bbox: Option<NormalizedBox>,
}

fn uniform(gray: &GrayImage) -> bool {
    let bytes = gray.as_raw();
    bytes
        .first()
        .is_none_or(|first| bytes.iter().all(|p| p == first))
}

/// Presence-only mode never requests the QR payload, including during fallback.
/// Both libraries expose finder geometry independently from text decoding.
pub(crate) fn confidence(gray: &GrayImage) -> Candidate {
    let (w, h) = gray.dimensions();
    if w < 10 || h < 10 || uniform(gray) {
        return Candidate::default();
    }
    let area_threshold = 55.0f64.max(0.00006 * (w as f64 * h as f64));
    let mut best = Candidate::default();
    let mut inspect = |image: &GrayImage| {
        let (_, quads) = run_rqrr(image, false);
        for quad in &quads {
            let (area, aspect, solidity, _) = quad_stats(quad);
            let present =
                area >= area_threshold && aspect > 0.0 && aspect <= 2.0 && solidity >= 0.18;
            if (present && !best.present) || (present == best.present && area > best.area) {
                best = Candidate {
                    present,
                    area,
                    aspect,
                    solidity,
                    bbox: quad_to_norm_bbox(quad, w, h),
                };
            }
        }
        best.present
    };
    if inspect(gray) || inspect(&invert_gray(gray)) {
        return best;
    }
    let Ok(source) = Luma8Source::new_with_slice(gray.as_raw(), w, h) else {
        return best;
    };
    let bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
    let mut detector = Detector::new(bitmap.get_black_matrix());
    if let Ok(result) = detector.detect_with_hints(&qr_hints()) {
        let bits = result.getBits();
        if !has_qr_structure(bits.getWidth() as usize, |x, y| {
            bits.get(x as u32, y as u32)
        }) {
            return best;
        }
        if let Some(bbox) = rxing_points_bbox(result.getPoints(), w, h, Rotation::Deg0) {
            let width = bbox.2 * w as f64;
            let height = bbox.3 * h as f64;
            let area = width * height;
            let aspect = width.max(height) / width.min(height);
            if area >= area_threshold && aspect <= 2.0 {
                return Candidate {
                    present: true,
                    area,
                    aspect,
                    solidity: 1.,
                    bbox: Some(bbox),
                };
            }
        }
    }
    best
}

fn select_matching_bbox(items: &[DecodedQr], required_text: &str) -> Option<NormalizedBox> {
    for (text, bbox) in items {
        if (required_text.is_empty()
            || !match_qr_texts(std::slice::from_ref(text), required_text).is_empty())
            && bbox.is_some()
        {
            return *bbox;
        }
    }
    None
}

pub(crate) fn update_cache_on_hit(cache: &mut Option<&mut QrScanCache>, details: &QrDetectDetails) {
    if let Some(c) = cache.as_deref_mut() {
        if let Some(bbox) = details.bbox {
            c.bbox = Some(bbox);
        }
        if !details.variant.is_empty() && details.variant != "cache" {
            c.variant = details.variant.clone();
        }
        c.hits += 1;
        c.misses = 0;
    }
}

pub(crate) fn update_cache_on_miss(cache: &mut Option<&mut QrScanCache>) {
    if let Some(c) = cache.as_deref_mut() {
        c.misses += 1;
        if c.misses >= 3 {
            c.bbox = None;
            c.variant = "original".to_string();
        }
    }
}

fn is_cancelled(cancel: Option<&dyn CancelCheck>) -> bool {
    match cancel {
        Some(c) => c.check().is_err() || c.is_cancelled(),
        None => false,
    }
}

/// Full multi-stage QR detection and decoding pipeline.
///
/// Stages are attempted in this order.
/// 1. Cached ROI crop (`pad = 0.75`) when `cache` has a previous `bbox`.
/// 2. `"original"` grayscale pass.
/// 3. Lazy preprocessing variants gated by `effort` (`>=24` CLAHE `"contrast"`,
///    `>=72` `"otsu"`, `>=144` `"adaptive"`), prioritized by `cache.variant`.
/// 4. Perspective rectification of confident undecoded `rqrr` finder quads onto a
///    padded white quiet-zone canvas (`code_size = clamp(side*2.5, 240, 900)`).
pub fn detect_qrcodes(
    img: &RgbImage,
    effort: u32,
    text_contains: &str,
    cache: Option<&mut QrScanCache>,
    cancel: Option<&dyn CancelCheck>,
) -> QrDetectDetails {
    detect_gray(&rgb_to_gray(img), effort, text_contains, cache, cancel)
}
pub(crate) fn detect_gray(
    gray: &GrayImage,
    effort: u32,
    text_contains: &str,
    mut cache: Option<&mut QrScanCache>,
    cancel: Option<&dyn CancelCheck>,
) -> QrDetectDetails {
    let mut details = QrDetectDetails::default();
    let (w, h) = gray.dimensions();
    if w <= 2 || h <= 2 {
        return details;
    }

    let effort = effort.max(12);
    let required_text = text_contains.trim();

    if is_cancelled(cancel) {
        return details;
    }

    // 1. Try cached ROI crop first (padded by 0.75 * bbox size).
    let cached_bbox = cache.as_deref().and_then(|c| c.bbox);
    if let Some((nx, ny, nw, nh)) = cached_bbox {
        let pad_x = nw * 0.75;
        let pad_y = nh * 0.75;
        let x1 = ((nx - pad_x) * w as f64).round().clamp(0.0, w as f64) as u32;
        let y1 = ((ny - pad_y) * h as f64).round().clamp(0.0, h as f64) as u32;
        let x2 = ((nx + nw + pad_x) * w as f64).round().clamp(0.0, w as f64) as u32;
        let y2 = ((ny + nh + pad_y) * h as f64).round().clamp(0.0, h as f64) as u32;

        if x2.saturating_sub(x1) >= 16 && y2.saturating_sub(y1) >= 16 {
            let cw = x2 - x1;
            let ch = y2 - y1;
            let crop_gray = crop_imm(gray, x1, y1, cw, ch).to_image();
            let (raw_items, _) = decode_qr_image_with_quads(&crop_gray, required_text);

            // Remap crop-normalized bboxes back to full-image normalized coordinates.
            let items: Vec<DecodedQr> = raw_items
                .into_iter()
                .map(|(text, bbox)| {
                    let full_bbox = bbox.map(|(bx, by, bw, bh)| {
                        let left = (x1 as f64 + bx * cw as f64) / w as f64;
                        let top = (y1 as f64 + by * ch as f64) / h as f64;
                        let width = (bw * cw as f64) / w as f64;
                        let height = (bh * ch as f64) / h as f64;
                        (left, top, width, height)
                    });
                    (text, full_bbox)
                })
                .collect();

            let infos: Vec<String> = items.iter().map(|(t, _)| t.clone()).collect();
            if !infos.is_empty()
                && (required_text.is_empty() || !match_qr_texts(&infos, required_text).is_empty())
            {
                details.candidate_present = true;
                details.candidate_confident = true;
                details.variant = "cache".to_string();
                details.bbox = select_matching_bbox(&items, required_text);
                details.infos = infos;
                update_cache_on_hit(&mut cache, &details);
                return details;
            }
        }
    }

    if is_cancelled(cancel) {
        return details;
    }

    // 2. Full-image "original" pass.
    if uniform(gray) {
        update_cache_on_miss(&mut cache);
        return details;
    }
    let (orig_items, mut candidate_quads) = decode_qr_image_with_quads(gray, required_text);
    let orig_infos: Vec<String> = orig_items.iter().map(|(t, _)| t.clone()).collect();
    if !orig_infos.is_empty() {
        details.candidate_present = true;
        details.candidate_confident = true;
        if required_text.is_empty() || !match_qr_texts(&orig_infos, required_text).is_empty() {
            details.variant = "original".to_string();
            details.bbox = select_matching_bbox(&orig_items, required_text);
            details.infos = orig_infos;
            update_cache_on_hit(&mut cache, &details);
            return details;
        }
    }
    let mut nonmatching_infos = orig_infos;

    // 3. Lazy preprocessing variants gated by effort and prioritized by cached variant.
    let mut variants: Vec<&'static str> = Vec::with_capacity(3);
    if effort >= 24 {
        variants.push("contrast");
    }
    if effort >= 72 {
        variants.push("otsu");
    }
    if effort >= 144 {
        variants.push("adaptive");
    }
    if let Some(pref) = cache.as_deref().map(|c| c.variant.as_str()) {
        if let Some(pos) = variants.iter().position(|&v| v == pref) {
            let preferred = variants.remove(pos);
            variants.insert(0, preferred);
        }
    }

    for variant_name in variants {
        if is_cancelled(cancel) {
            return details;
        }
        let processed = match variant_name {
            "contrast" => clahe(gray, 2.0, 8, 8),
            "otsu" => otsu_threshold(gray),
            "adaptive" => {
                let block = ((w.min(h) / 40) | 1).clamp(15, 51);
                adaptive_gaussian_threshold(gray, block, 5)
            }
            _ => continue,
        };
        let (var_items, var_quads) = decode_qr_image_with_quads(&processed, required_text);
        for q in var_quads {
            if candidate_quads.len() < 16 {
                candidate_quads.push(q);
            }
        }
        let var_infos: Vec<String> = var_items.iter().map(|(t, _)| t.clone()).collect();
        if !var_infos.is_empty() {
            details.candidate_present = true;
            details.candidate_confident = true;
            if required_text.is_empty() || !match_qr_texts(&var_infos, required_text).is_empty() {
                details.variant = variant_name.to_string();
                details.bbox = select_matching_bbox(&var_items, required_text);
                details.infos = var_infos;
                update_cache_on_hit(&mut cache, &details);
                return details;
            }
            if nonmatching_infos.is_empty() {
                nonmatching_infos = var_infos;
            }
        }
    }

    // 4. Perspective rectification of detected rqrr finder quads.
    let area_threshold = 55.0f64.max(0.00006 * (w as f64 * h as f64));
    let mut first_warped_nonmatching: Vec<String> = Vec::new();
    let mut first_warped_bbox: Option<NormalizedBox> = None;

    for quad in &candidate_quads {
        if is_cancelled(cancel) {
            return details;
        }
        let (area, aspect, solidity, (qx, qy, bw, bh)) = quad_stats(quad);
        if area < area_threshold || bw <= 0.0 || bh <= 0.0 {
            continue;
        }
        let confident = aspect <= 2.0 && solidity >= 0.18;
        details.candidate_present = true;
        details.candidate_confident |= confident;
        if !confident {
            continue;
        }

        let ordered = order_qr_quad(quad);
        let side = [
            (ordered[0].0 - ordered[1].0).hypot(ordered[0].1 - ordered[1].1),
            (ordered[1].0 - ordered[2].0).hypot(ordered[1].1 - ordered[2].1),
            (ordered[2].0 - ordered[3].0).hypot(ordered[2].1 - ordered[3].1),
            (ordered[3].0 - ordered[0].0).hypot(ordered[3].1 - ordered[0].1),
        ]
        .into_iter()
        .fold(0.0f64, f64::max);

        if side <= 8.0 {
            continue;
        }

        let code_size = (side * 2.5).clamp(240.0, 900.0) as u32;
        let quiet = ((code_size as f64 * 0.12).round() as u32).max(20);
        let canvas_size = code_size + quiet * 2;
        let qf = quiet as f64;
        let cf = (code_size - 1) as f64;
        let dst = [(qf, qf), (qf + cf, qf), (qf + cf, qf + cf), (qf, qf + cf)];

        let Some(h_mat) = compute_homography_4pt(&ordered, &dst) else {
            continue;
        };
        let warped = warp_perspective_gray(gray, &h_mat, canvas_size, canvas_size, 255);
        let (warped_items, _) = decode_qr_image_with_quads(&warped, required_text);
        let warped_infos: Vec<String> = warped_items.iter().map(|(t, _)| t.clone()).collect();
        if !warped_infos.is_empty() {
            let norm_bbox = (qx / w as f64, qy / h as f64, bw / w as f64, bh / h as f64);
            if required_text.is_empty() || !match_qr_texts(&warped_infos, required_text).is_empty()
            {
                details.variant = "perspective".to_string();
                details.bbox = Some(norm_bbox);
                details.infos = warped_infos;
                update_cache_on_hit(&mut cache, &details);
                return details;
            }
            if first_warped_nonmatching.is_empty() {
                first_warped_nonmatching = warped_infos;
                first_warped_bbox = Some(norm_bbox);
            }
        }
    }

    if !first_warped_nonmatching.is_empty() {
        details.bbox = first_warped_bbox;
        details.infos = first_warped_nonmatching;
    } else if !nonmatching_infos.is_empty() {
        details.infos = nonmatching_infos;
    }
    update_cache_on_miss(&mut cache);
    details
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::Rgb;
    use rxing::qrcode::QRCodeWriter;
    use rxing::Writer;

    pub(crate) fn render_qr_rgb(text: &str, size: i32) -> RgbImage {
        let writer = QRCodeWriter;
        let matrix = writer
            .encode(text, &BarcodeFormat::QR_CODE, size, size)
            .expect("encode qr");
        let w = matrix.getWidth();
        let h = matrix.getHeight();
        let mut img = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));
        for y in 0..h {
            for x in 0..w {
                if matrix.get(x, y) {
                    img.put_pixel(x, y, Rgb([0, 0, 0]));
                }
            }
        }
        img
    }

    /// Generates an ISO/IEC 15417 Code128B barcode image without requiring `rxing/oned`.
    fn render_code128b_rgb(text: &str, module_px: u32, height: u32) -> RgbImage {
        // Code128 bar/space width patterns for codes 0..=106 (only symbols we need + Start B + Stop).
        const PATTERNS: [&str; 107] = [
            "212222", "222122", "222221", "121223", "121322", "131222", "122213", "122312",
            "132212", "221213", "221312", "231212", "112232", "122132", "122231", "113222",
            "123122", "123221", "223211", "221132", "221231", "213212", "223112", "312131",
            "311222", "321122", "321221", "312212", "322112", "322211", "212123", "212321",
            "232121", "111323", "131123", "131321", "112313", "132113", "132311", "211313",
            "231113", "231311", "112133", "112331", "132131", "113123", "113321", "133121",
            "313121", "211331", "231131", "213113", "213311", "213131", "311123", "311321",
            "331121", "312113", "312311", "332111", "314111", "221411", "431111", "111224",
            "111422", "121124", "121421", "141122", "141221", "112214", "112412", "122114",
            "122411", "142112", "142211", "241211", "221114", "413111", "241112", "134111",
            "111242", "121142", "121241", "114212", "124112", "124211", "411212", "421112",
            "421211", "212141", "214121", "412121", "111143", "111341", "131141", "114113",
            "114311", "411113", "411311", "113141", "114131", "311141", "411131", "211412",
            "211214", "211232", "2331112",
        ];

        let mut codes: Vec<usize> = vec![104]; // Start Code B
        let mut checksum: usize = 104;
        for (idx, b) in text.bytes().enumerate() {
            let val = (b - 32) as usize;
            codes.push(val);
            checksum += (idx + 1) * val;
        }
        codes.push(checksum % 103);
        codes.push(106); // Stop

        let mut modules: Vec<bool> = vec![false; 12]; // quiet zone
        for code in codes {
            let mut is_bar = true;
            for ch in PATTERNS[code].bytes() {
                let width = (ch - b'0') as usize;
                for _ in 0..width {
                    modules.push(is_bar);
                }
                is_bar = !is_bar;
            }
        }
        modules.extend(std::iter::repeat_n(false, 12));

        let img_w = modules.len() as u32 * module_px;
        let mut img = RgbImage::from_pixel(img_w, height, Rgb([255, 255, 255]));
        for (mi, &bar) in modules.iter().enumerate() {
            if bar {
                for dx in 0..module_px {
                    let x = mi as u32 * module_px + dx;
                    for y in 20..(height - 20) {
                        img.put_pixel(x, y, Rgb([0, 0, 0]));
                    }
                }
            }
        }
        img
    }

    #[test]
    fn test_order_qr_quad_clockwise_from_top_left() {
        let quad = [(90.0, 80.0), (10.0, 10.0), (15.0, 90.0), (100.0, 20.0)];
        let ordered = order_qr_quad(&quad);
        assert_eq!(
            ordered,
            [(10.0, 10.0), (100.0, 20.0), (90.0, 80.0), (15.0, 90.0)]
        );
    }

    #[test]
    fn faint_code_survives_precheck_but_still_needs_a_matching_payload() {
        let mut gray = rgb_to_gray(&render_qr_rgb("faint-archive", 132));
        for pixel in gray.as_mut() {
            *pixel = if *pixel == 0 { 181 } else { 203 };
        }
        // The local contrast is below the adaptive binarizer's cutoff.
        let Screen::Decoded(hit) = screen(&gray, Some("archive")) else {
            panic!("faint QR was not decoded");
        };
        assert_eq!(hit.variant, "paper");
        assert!(hit.bbox.is_some());
        assert_eq!(hit.infos, vec!["faint-archive"]);
        assert!(matches!(screen(&gray, Some("other")), Screen::Uncertain));
        assert!(matches!(screen(&gray, None), Screen::Uncertain));
    }

    #[test]
    fn test_qr_decode_normal_inverted_rotated_and_reject_code128() {
        let qr = render_qr_rgb("scan-marker-2026", 300);

        // Normal
        assert!(matches!(
            screen(&rgb_to_gray(&qr), Some("marker")),
            Screen::Decoded(_)
        ));
        assert!(matches!(
            screen(&rgb_to_gray(&qr), Some("other")),
            Screen::Uncertain
        ));
        assert!(matches!(screen(&rgb_to_gray(&qr), None), Screen::Uncertain));
        let d_norm = detect_qrcodes(&qr, 144, "", None, None);
        assert_eq!(d_norm.infos, vec!["scan-marker-2026"]);
        assert_eq!(d_norm.variant, "original");
        assert!(d_norm.bbox.is_some());

        // Inverted (white-on-black)
        let mut qr_inv = qr.clone();
        for p in qr_inv.pixels_mut() {
            p.0 = [255 - p.0[0], 255 - p.0[1], 255 - p.0[2]];
        }
        let d_inv = detect_qrcodes(&qr_inv, 144, "", None, None);
        assert!(!matches!(
            screen(&rgb_to_gray(&qr_inv), Some("")),
            Screen::Clear
        ));
        assert_eq!(d_inv.infos, vec!["scan-marker-2026"]);

        // Rotated 90° clockwise
        let qr_rot90 = rotate90(&qr);
        assert!(!matches!(
            screen(&rgb_to_gray(&qr_rot90), Some("")),
            Screen::Clear
        ));
        let d_rot = detect_qrcodes(&qr_rot90, 144, "", None, None);
        assert_eq!(d_rot.infos, vec!["scan-marker-2026"]);

        // Code128 MUST be rejected
        let code128 = render_code128b_rgb("scan-marker", 3, 180);
        assert!(matches!(
            screen(&rgb_to_gray(&code128), Some("")),
            Screen::Clear
        ));
        assert!(matches!(
            screen(&GrayImage::new(512, 256), Some("")),
            Screen::Clear
        ));
        let d_c128 = detect_qrcodes(&code128, 144, "", None, None);
        assert!(
            d_c128.infos.is_empty(),
            "Code128 barcode must be rejected by QR-only pipeline, got: {:?}",
            d_c128.infos
        );
    }

    #[test]
    fn test_keyword_filtering_and_cache_tracking() {
        let other = render_qr_rgb("other-code", 240);
        let target = render_qr_rgb("target-code", 240);
        let mut canvas = RgbImage::from_pixel(1200, 600, Rgb([255, 255, 255]));
        image::imageops::overlay(&mut canvas, &other, 80, 100);
        image::imageops::overlay(&mut canvas, &target, 820, 100);

        let mut cache = QrScanCache::new();
        let first = detect_qrcodes(&canvas, 144, "target-code", Some(&mut cache), None);
        assert!(first.infos.iter().any(|s| s == "target-code"));
        assert!(cache.bbox.is_some());
        assert!(
            cache.bbox.unwrap().0 > 0.5,
            "cache bbox should track right-side target QR: {:?}",
            cache.bbox
        );

        // Second call hits cached position directly
        let second = detect_qrcodes(&canvas, 144, "target-code", Some(&mut cache), None);
        assert_eq!(second.variant, "cache");
        assert_eq!(second.infos, vec!["target-code"]);
        assert_eq!(cache.hits, 2);

        // Non-matching keyword check
        let unmatched = detect_qrcodes(&canvas, 24, "missing-keyword", None, None);
        assert!(match_qr_texts(&unmatched.infos, "missing-keyword").is_empty());
    }

    #[test]
    fn test_qr_detect_confident_on_qr_vs_blank() {
        let qr = render_qr_rgb("confidence-check", 260);
        let (confident, area, aspect, solidity) = qr_detect_confident(&qr);
        assert!(confident, "expected confident QR detection");
        assert!(area > 55.0 && aspect <= 2.0 && solidity >= 0.18);

        let blank = RgbImage::from_pixel(400, 400, Rgb([255, 255, 255]));
        let (blank_conf, _, _, _) = qr_detect_confident(&blank);
        assert!(!blank_conf);
    }

    #[test]
    fn presence_only_rejects_finder_lookalikes_and_non_qr_barcodes() {
        let barcode = render_code128b_rgb("no-qr-code", 3, 180);
        assert!(!qr_detect_confident(&barcode).0);
        // A common false positive is three identical square logos at the
        // corners of a form. Even real finder patterns alone are not a QR.
        let mut imitation = RgbImage::from_pixel(290, 290, Rgb([255; 3]));
        for (x0, y0) in [(40, 40), (180, 40), (40, 180)] {
            for y in 0..70u32 {
                for x in 0..70u32 {
                    let distance = (x / 10).abs_diff(3).max((y / 10).abs_diff(3));
                    if distance != 2 {
                        imitation.put_pixel(x0 + x, y0 + y, Rgb([0; 3]));
                    }
                }
            }
        }
        assert!(!qr_detect_confident(&imitation).0);
    }

    #[test]
    fn percent_decode_preserves_valid_utf8_alongside_invalid_escapes() {
        // Valid UTF-8 %E5%8F%91%E7%A5%A8 ("发票") should still decode even if a later
        // invalid byte %FF appears in the same QR string.
        let norm = normalize_qr_text("id=%E5%8F%91%E7%A5%A8&raw=%FFok");
        assert!(norm.contains("发票"), "got: {norm}");
        assert!(norm.contains("%ffok"), "got: {norm}");
    }

    #[test]
    fn presence_only_accepts_rotated_inverted_and_partially_covered_qr() {
        let mut qr = render_qr_rgb("form-marker", 290);
        for y in 112..175 {
            for x in 112..175 {
                qr.put_pixel(x, y, Rgb([255; 3]));
            }
        }
        for image in [&qr, &rotate90(&qr), &rotate180(&qr), &rotate270(&qr)] {
            let gray = rgb_to_gray(image);
            let candidate = confidence(&gray);
            assert!(candidate.present && candidate.bbox.is_some());
            assert!(confidence(&invert_gray(&gray)).present);
        }
    }
}
