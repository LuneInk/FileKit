//! Red stamp / official seal detector.
//!
//! Combines HSV and CIE LAB red masking with 5x5 ellipse morphology,
//! contour geometry, and a hollow-seal fill ratio.

mod hints;

use filekit_core::scan_types::SuspectReason;
use hints::InkBounds;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::OnceLock;

use image::{GrayImage, RgbImage};
use imageproc::contours::{find_contours, BorderType};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::roi::{convex_hull, polygon_area, polygon_perimeter};

/// Detection metrics for the single-page probe. The box is in crop pixels.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StampDetectionResult {
    pub present: bool,
    pub candidates: usize,
    pub score: f64,
    pub area: f64,
    pub area_ratio: f64,
    pub aspect: f64,
    pub circularity: f64,
    pub solidity: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[i32; 4]>,
    pub fill_ratio: f64,
    #[serde(skip)]
    pub review: Option<SuspectReason>,
    pub diagnostics: Vec<String>,
}

/// Exact OpenCV `cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (5, 5))` offsets `(dx, dy)`.
const ELLIPSE_5X5_OFFSETS: [(isize, isize); 17] = [
    (0, -2),
    (-2, -1),
    (-1, -1),
    (0, -1),
    (1, -1),
    (2, -1),
    (-2, 0),
    (-1, 0),
    (0, 0),
    (1, 0),
    (2, 0),
    (-2, 1),
    (-1, 1),
    (0, 1),
    (1, 1),
    (2, 1),
    (0, 2),
];

/// Builds a 256-entry sRGB-to-linear lookup table (IEC 61966-2-1).
fn srgb_to_linear_lut() -> [f32; 256] {
    let mut lut = [0.0f32; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        *slot = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
    }
    lut
}

/// Checks if RGB pixel matches OpenCV HSV red mask:
/// `(H <= 10 || H >= 160) && S >= 45 && V >= 35` where H in `0..=180`, S/V in `0..=255`.
#[inline]
fn is_hsv_red(r: u8, g: u8, b: u8) -> bool {
    let max_c = r.max(g).max(b);
    if max_c < 35 || max_c != r {
        return false;
    }
    let min_c = r.min(g).min(b);
    let diff = max_c - min_c;
    if diff == 0 {
        return false;
    }
    let s = ((255.0 * diff as f32) / max_c as f32).round() as u8;
    if s < 45 {
        return false;
    }
    let diff_f = diff as f32;
    let mut h_deg = if max_c == r {
        60.0 * (g as f32 - b as f32) / diff_f
    } else if max_c == g {
        120.0 + 60.0 * (b as f32 - r as f32) / diff_f
    } else {
        240.0 + 60.0 * (r as f32 - g as f32) / diff_f
    };
    if h_deg < 0.0 {
        h_deg += 360.0;
    }
    let h_cv = (h_deg * 0.5).round() as u8;
    h_cv <= 10 || h_cv >= 160
}

/// Checks if RGB pixel matches OpenCV 8-bit CIE LAB `a* + 128 > 155`.
#[inline]
fn is_lab_red(r: u8, g: u8, b: u8, srgb_lut: &[f32; 256]) -> bool {
    if r == g && g == b {
        return false;
    }
    let rl = srgb_lut[r as usize];
    let gl = srgb_lut[g as usize];
    let bl = srgb_lut[b as usize];

    // OpenCV D65 sRGB -> XYZ (only X and Y are required for a*).
    let x = (0.412453 * rl + 0.357580 * gl + 0.180423 * bl) / 0.950456;
    let y = 0.212671 * rl + 0.715160 * gl + 0.072169 * bl;
    // The maximum slope of the Lab transfer function is 7.787. A difference
    // this small cannot reach 27.5 in a*, even allowing for f32 rounding.
    if x - y < 0.007 {
        return false;
    }

    let f = |t: f32| -> f32 {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let a_star = 500.0 * (f(x) - f(y));
    let a8 = (a_star + 128.0).round().clamp(0.0, 255.0) as u8;
    a8 > 155
}

fn ellipse5<const DILATE: bool>(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    // A mask contains only 0 and 255. Combine contiguous row slices so the
    // compiler can use vector instructions instead of testing 17 neighbours
    // with bounds checks per pixel. Missing border pixels are neutral.
    let mut dst = vec![if DILATE { 0 } else { 255 }; w * h];
    for (y, row) in dst.chunks_exact_mut(w).enumerate() {
        for (dx, dy) in ELLIPSE_5X5_OFFSETS {
            let sy = y.wrapping_add_signed(dy);
            if sy >= h || dx.unsigned_abs() >= w {
                continue;
            }
            let len = w - dx.unsigned_abs();
            let src_start = sy * w + dx.max(0) as usize;
            let left = (-dx).max(0) as usize;
            for (out, &input) in row[left..left + len]
                .iter_mut()
                .zip(&src[src_start..src_start + len])
            {
                if DILATE {
                    *out |= input;
                } else {
                    *out &= input;
                }
            }
        }
    }
    dst
}

/// Computes the ratio of mask foreground pixels inside the filled contour polygon.
///
/// Uses digital Jordan-curve exterior 4-connected flood-fill from a 1px zero-padded
/// border around the contour's 8-connected pixel boundary. Every pixel not reached
/// from the exterior lies on or inside the contour polygon, matching OpenCV's
/// `cv2.drawContours(contour_mask, [shifted], -1, 255, -1)`.
fn compute_contour_fill_ratio(
    mask: &[u8],
    img_w: usize,
    pts: &[(i32, i32)],
    bbox_x: i32,
    bbox_y: i32,
    bw: usize,
    bh: usize,
) -> f64 {
    let pw = bw + 2;
    let ph = bh + 2;
    // 0 = unvisited/interior, 1 = contour boundary, 2 = exterior
    let mut grid = vec![0u8; pw * ph];

    // Rasterize every contour segment (Bresenham ensures continuity even if consecutive
    // vertices are more than 1 pixel apart).
    let n = pts.len();
    for i in 0..n {
        let (mut x0, mut y0) = (pts[i].0 - bbox_x + 1, pts[i].1 - bbox_y + 1);
        let (x1, y1) = (
            pts[(i + 1) % n].0 - bbox_x + 1,
            pts[(i + 1) % n].1 - bbox_y + 1,
        );
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            if x0 >= 0 && (x0 as usize) < pw && y0 >= 0 && (y0 as usize) < ph {
                grid[y0 as usize * pw + x0 as usize] = 1;
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    // 4-connected BFS from padded outer corner (0, 0) marks exterior as 2.
    let mut queue = VecDeque::with_capacity(pw * 2 + ph * 2);
    grid[0] = 2;
    queue.push_back((0usize, 0usize));
    while let Some((cx, cy)) = queue.pop_front() {
        let neighbors = [
            (cx.wrapping_sub(1), cy),
            (cx + 1, cy),
            (cx, cy.wrapping_sub(1)),
            (cx, cy + 1),
        ];
        for (nx, ny) in neighbors {
            if nx < pw && ny < ph {
                let idx = ny * pw + nx;
                if grid[idx] == 0 {
                    grid[idx] = 2;
                    queue.push_back((nx, ny));
                }
            }
        }
    }

    let mut total_inside = 0usize;
    let mut mask_inside = 0usize;
    for ly in 0..bh {
        let mask_row = (bbox_y as usize + ly) * img_w + bbox_x as usize;
        let grid_row = (ly + 1) * pw + 1;
        for lx in 0..bw {
            if grid[grid_row + lx] != 2 {
                total_inside += 1;
                if mask[mask_row + lx] != 0 {
                    mask_inside += 1;
                }
            }
        }
    }

    mask_inside as f64 / total_inside.max(1) as f64
}

/// Detects red official seals / stamps in `img`.
///
/// Pass `page_area` (full rendered page pixel area) when `img` is an ROI crop so that
/// tiny red outlines do not appear artificially large relative to the cropped box.
pub fn detect_red_stamp(img: &RgbImage, page_area: Option<f64>) -> StampDetectionResult {
    detect_accelerated(img, page_area, None)
}

pub(crate) fn cpu_morphology(mut mask: Vec<u8>, wu: usize, hu: usize, open: bool) -> Vec<u8> {
    for _ in 0..2 {
        mask = ellipse5::<true>(&mask, wu, hu);
    }
    for _ in 0..2 {
        mask = ellipse5::<false>(&mask, wu, hu);
    }
    if open {
        mask = ellipse5::<false>(&mask, wu, hu);
        mask = ellipse5::<true>(&mask, wu, hu);
    }
    mask
}

/// Find the union of all red pixels during the existing parallel mask pass.
/// Bounds are half-open and local to the user's selection, if any.
fn red_bounds(img: &RgbImage, mask: &mut [u8]) -> InkBounds {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    let lut = LUT.get_or_init(srgb_to_linear_lut);
    let width = img.width() as usize;
    let rows = img
        .as_raw()
        .par_chunks_exact(width * 3)
        .zip(mask.par_chunks_exact_mut(width))
        .with_min_len(16_384_usize.div_ceil(width))
        .enumerate()
        .filter_map(|(y, (src, dst))| {
            let mut left = width;
            let mut right = 0;
            let (mut pale_left, mut pale_right) = (width, 0);
            for (x, (&[r, g, b], out)) in src.as_chunks::<3>().0.iter().zip(dst).enumerate() {
                // JPEG paper and gray text often have a few levels of chroma
                // noise. Neither color test can accept these near-neutral pixels.
                if r.max(g).max(b) - r.min(g).min(b) < 7 {
                    continue;
                }
                if is_hsv_red(r, g, b) || is_lab_red(r, g, b, lut) {
                    *out = 255;
                    left = left.min(x);
                    right = x + 1;
                } else if hints::reddish(r, g, b) {
                    pale_left = pale_left.min(x);
                    pale_right = x + 1;
                }
            }
            let red = (left < right).then_some([left, y, right, y + 1]);
            let (start, end) = (left.min(pale_left), right.max(pale_right));
            (start < end).then_some((red, [start, y, end, y + 1]))
        })
        .collect();
    InkBounds::from_rows(rows, img.height() as usize)
}

/// Each of the at most six ellipse passes has radius two. Keep a halo wider
/// than their combined reach, clipped only at a real edge of the input.
fn compact_mask(mask: &mut Vec<u8>, stride: usize, bounds: [usize; 4]) -> [usize; 4] {
    const HALO: usize = 6 * 2 + 1;
    let [x0, y0, x1, y1] = bounds;
    let x = x0.saturating_sub(HALO);
    let y = y0.saturating_sub(HALO);
    let w = (x1 + HALO).min(stride) - x;
    let h = (y1 + HALO).min(mask.len() / stride) - y;
    if w < stride || y != 0 {
        for row in 0..h {
            let start = (y + row) * stride + x;
            mask.copy_within(start..start + w, row * w);
        }
    }
    mask.truncate(w * h);
    [x, y, w, h]
}

// The score ranks contours, it is not a calibrated probability. Check
// proximity to the actual geometry gates without relaxing the split rules.
fn passes_shape(area: f64, aspect: f64, circularity: f64, solidity: f64, scale: f64) -> bool {
    aspect <= 2.2 / scale
        && ((area >= 0.0012 * scale && circularity >= 0.10 * scale && solidity >= 0.20 * scale)
            || (area >= 0.0025 * scale && solidity >= 0.18 * scale))
}

pub(crate) fn detect_accelerated(
    img: &RgbImage,
    page_area: Option<f64>,
    gpu: Option<&crate::accelerator::Gpu>,
) -> StampDetectionResult {
    let (w, h) = img.dimensions();
    if h <= 2 || w <= 2 {
        return StampDetectionResult {
            present: false,
            diagnostics: vec!["图像尺寸无效".to_string()],
            ..Default::default()
        };
    }

    let wu = w as usize;
    let hu = h as usize;
    let mut mask = vec![0u8; wu * hu];
    let base_area = page_area.unwrap_or((wu * hu) as f64).max(1.0);
    let ink = red_bounds(img, &mut mask);
    let Some(bounds) = ink.red else {
        return StampDetectionResult {
            review: ink.weak_hint(img, base_area),
            ..Default::default()
        };
    };
    let [origin_x, origin_y, wu, hu] = compact_mask(&mut mask, wu, bounds);

    // Release each scratch buffer as we go. An opening with a 5 px kernel
    // erases thin circular seals on low-resolution scans. Their speckles
    // are filtered by contour area and fill ratio below.
    let open = base_area >= 1_600_000.0;
    let mask = gpu
        .and_then(|g| g.morphology(&mask, wu as u32, hu as u32, open))
        .unwrap_or_else(|| cpu_morphology(mask, wu, hu, open));

    // Pad with 1-pixel zero border so contours touching image edges are always found
    // by `imageproc::contours::find_contours`.
    let pw = wu + 2;
    let ph = hu + 2;
    let mut padded = vec![0u8; pw * ph];
    for y in 0..hu {
        let dst_off = (y + 1) * pw + 1;
        let src_off = y * wu;
        padded[dst_off..dst_off + wu].copy_from_slice(&mask[src_off..src_off + wu]);
    }
    let padded_img = GrayImage::from_raw(pw as u32, ph as u32, padded)
        .expect("padded buffer matches dimensions");
    let contours = find_contours::<i32>(&padded_img);

    let base_area = (w as f64 * h as f64).max(base_area);
    let min_area = 140.0f64.max(0.00035 * base_area);

    let mut best: Option<StampDetectionResult> = None;
    let mut best_score = 0.0f64;
    let mut candidates = 0usize;
    let mut near_miss = false;

    for contour in contours {
        // Equivalent to OpenCV RETR_EXTERNAL.
        if contour.border_type != BorderType::Outer || contour.parent.is_some() {
            continue;
        }
        if contour.points.len() < 3 {
            continue;
        }

        let mut pts_i32 = Vec::with_capacity(contour.points.len());
        let mut pts_f64 = Vec::with_capacity(contour.points.len());
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;

        for p in &contour.points {
            let x = (p.x - 1).clamp(0, wu as i32 - 1);
            let y = (p.y - 1).clamp(0, hu as i32 - 1);
            pts_i32.push((x, y));
            pts_f64.push((x as f64, y as f64));
            if x < min_x {
                min_x = x;
            }
            if y < min_y {
                min_y = y;
            }
            if x > max_x {
                max_x = x;
            }
            if y > max_y {
                max_y = y;
            }
        }

        let area = polygon_area(&pts_f64);
        if area < min_area {
            continue;
        }
        let bw = max_x - min_x + 1;
        let bh = max_y - min_y + 1;
        if bw <= 0 || bh <= 0 {
            continue;
        }
        let aspect = bw.max(bh) as f64 / bw.min(bh) as f64;
        if aspect > 2.4 {
            continue;
        }
        let peri = polygon_perimeter(&pts_f64);
        if peri <= 1e-6 {
            continue;
        }
        let circularity = 4.0 * PI * area / (peri * peri);
        let hull = convex_hull(&pts_f64);
        let hull_area = polygon_area(&hull);
        let solidity = if hull_area > 1e-6 {
            area / hull_area
        } else {
            0.0
        };

        let fill_ratio =
            compute_contour_fill_ratio(&mask, wu, &pts_i32, min_x, min_y, bw as usize, bh as usize);
        let area_ratio = area / base_area;
        if (0.07..=0.85).contains(&fill_ratio)
            && area_ratio <= 0.12
            && passes_shape(area_ratio, aspect, circularity, solidity, 0.95)
        {
            near_miss = true;
        }
        if !(0.0012..=0.12).contains(&area_ratio) || !(0.07..=0.85).contains(&fill_ratio) {
            continue;
        }

        let score =
            area_ratio * circularity.clamp(0.0, 1.0) * (0.6 + 0.4 * solidity.clamp(0.0, 1.0));
        candidates += 1;
        if score > best_score {
            best_score = score;
            best = Some(StampDetectionResult {
                present: false,
                candidates: 0,
                score,
                area,
                area_ratio,
                aspect,
                circularity,
                solidity,
                bbox: Some([min_x + origin_x as i32, min_y + origin_y as i32, bw, bh]),
                fill_ratio,
                review: hints::rectangular(area, &hull).then_some(SuspectReason::StampFrame),
                diagnostics: Vec::new(),
            });
        }
    }

    let miss_hint = || {
        near_miss
            .then_some(SuspectReason::StampBorderline)
            .or_else(|| ink.weak_hint(img, base_area))
    };
    let Some(mut result) = best else {
        return StampDetectionResult {
            review: miss_hint(),
            candidates,
            ..Default::default()
        };
    };

    let passes = |scale| {
        passes_shape(
            result.area_ratio,
            result.aspect,
            result.circularity,
            result.solidity,
            scale,
        )
    };
    result.present = passes(1.);
    result.review = if !result.present {
        miss_hint()
    } else if !passes(1.05) {
        Some(SuspectReason::StampBorderline)
    } else {
        result.review
    };
    result.candidates = candidates;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn review_hints_find_pale_rings_below_red_headers_without_creating_splits() {
        let mut page = RgbImage::from_pixel(600, 800, Rgb([252; 3]));
        for x in 30..490 {
            for y in 35..40 {
                page.put_pixel(x, y, Rgb([201, 25, 34]));
            }
        }
        assert!(detect_red_stamp(&page, None).review.is_none());
        let pale = Rgb([241, 210, 211]);
        imageproc::drawing::draw_hollow_circle_mut(&mut page, (357, 605), 43, pale);
        imageproc::drawing::draw_hollow_circle_mut(&mut page, (357, 605), 42, pale);
        let hint = detect_red_stamp(&page, None);
        assert!(!hint.present);
        assert_eq!(hint.review, Some(SuspectReason::StampWeak));
        imageproc::drawing::draw_filled_circle_mut(&mut page, (357, 605), 43, pale);
        let solid = detect_red_stamp(&page, None);
        assert!(!solid.present && solid.review.is_none());
    }

    #[test]
    fn frame_review_uses_the_orientation_of_the_mark() {
        let rotated = [(0., 0.), (100., 5.), (98., 45.), (-2., 40.)];
        assert!(hints::rectangular(4010., &rotated));
        assert!(!hints::rectangular(3130., &rotated));
    }

    #[test]
    fn compact_morphology_matches_full_masks_including_image_edges() {
        let (w, h) = (117, 93);
        for (cx, cy) in [
            (0i32, 0i32),
            (116, 92),
            (63, 24),
            (0, 60),
            (93, 92),
            (50, 45),
        ] {
            let img = RgbImage::from_fn(w, h, |x, y| {
                let r2 = (x as i32 - cx).pow(2) + (y as i32 - cy).pow(2);
                if (16..=169).contains(&r2) && (3 * x + y) % 13 != 0 {
                    Rgb([218, 23, 24])
                } else {
                    Rgb([224; 3])
                }
            });
            let mut full = vec![0u8; (w * h) as usize];
            let bounds = red_bounds(&img, &mut full).red.unwrap();
            let mut compact = full.clone();
            let [x, y, width, height] = compact_mask(&mut compact, w as usize, bounds);
            for open in [false, true] {
                let expected = cpu_morphology(full.clone(), w as usize, h as usize, open);
                let output = cpu_morphology(compact.clone(), width, height, open);
                let mut restored = vec![0; full.len()];
                for (row, pixels) in output.chunks_exact(width).enumerate() {
                    let offset = (y + row) * w as usize + x;
                    restored[offset..offset + width].copy_from_slice(pixels);
                }
                assert_eq!(restored, expected, "center={cx},{cy} open={open}");
            }
        }
    }

    #[test]
    fn jpeg_neutral_shortcut_never_hides_a_red_pixel() {
        let lut = srgb_to_linear_lut();
        for r in 0u8..=255 {
            for g in r.saturating_sub(6)..=r.saturating_add(6) {
                for b in r.max(g).saturating_sub(6)..=r.min(g).saturating_add(6) {
                    assert!(!is_hsv_red(r, g, b) && !is_lab_red(r, g, b, &lut));
                }
            }
        }
    }

    #[test]
    fn mask_retains_disconnected_marks_and_matches_scalar_color_rules() {
        let img = RgbImage::from_fn(509, 263, |x, y| {
            if (x < 32 && y < 20) || (x > 470 && y > 240) {
                Rgb([233, 0, 12])
            } else {
                Rgb([(x * y) as u8, x as u8, y as u8])
            }
        });
        let lut = srgb_to_linear_lut();
        let mut mask = vec![0; img.as_raw().len() / 3];
        assert_eq!(red_bounds(&img, &mut mask).red, Some([0, 0, 509, 263]));
        for (pixel, value) in img.pixels().zip(mask) {
            let [r, g, b] = pixel.0;
            assert_eq!(
                value == 255,
                is_hsv_red(r, g, b) || is_lab_red(r, g, b, &lut)
            );
        }
    }

    fn draw_hollow_red_circle(img: &mut RgbImage, cx: f64, cy: f64, r: f64, thickness: f64) {
        let (w, h) = img.dimensions();
        let r_in = (r - thickness * 0.5).max(0.0);
        let r_out = r + thickness * 0.5;
        for y in 0..h {
            for x in 0..w {
                let d = (x as f64 - cx).hypot(y as f64 - cy);
                if d >= r_in && d <= r_out {
                    img.put_pixel(x, y, Rgb([220, 20, 20]));
                }
            }
        }
    }

    #[test]
    fn test_hollow_red_seal_is_detected() {
        // A4 page (595x842) with hollow red circle r=25, width=3.
        let mut img = RgbImage::from_pixel(595, 842, Rgb([255, 255, 255]));
        draw_hollow_red_circle(&mut img, 130.0, 130.0, 25.0, 3.0);

        let res = detect_red_stamp(&img, None);
        assert!(
            res.present,
            "expected hollow red seal to be detected: {res:?}"
        );
        assert!(res.candidates >= 1);
        assert!(res.fill_ratio >= 0.07 && res.fill_ratio <= 0.85);
        let [x, y, w, h] = res.bbox.unwrap();
        assert_eq!((x + w / 2, y + h / 2), (130, 130));
    }

    #[test]
    fn test_solid_red_square_and_circle_logos_are_rejected() {
        // Solid red square (from test_auto_does_not_split_on_a_solid_red_logo)
        let mut sq = RgbImage::from_pixel(595, 842, Rgb([255, 255, 255]));
        for y in 80..140 {
            for x in 80..140 {
                sq.put_pixel(x, y, Rgb([255, 0, 0]));
            }
        }
        let sq_res = detect_red_stamp(&sq, None);
        assert!(
            !sq_res.present,
            "solid red square must be rejected: {sq_res:?}"
        );

        // Solid red circle logo
        let mut circ = RgbImage::from_pixel(595, 842, Rgb([255, 255, 255]));
        for y in 0..842 {
            for x in 0..595 {
                if (x as f64 - 200.0).hypot(y as f64 - 200.0) <= 30.0 {
                    circ.put_pixel(x, y, Rgb([240, 15, 15]));
                }
            }
        }
        let circ_res = detect_red_stamp(&circ, None);
        assert!(
            !circ_res.present,
            "solid red circle must be rejected: {circ_res:?}"
        );
    }

    #[test]
    fn test_tiny_red_outline_with_page_area_is_rejected() {
        // Matches test_tiny_red_outline_does_not_become_a_stamp_after_roi_crop
        let mut crop = RgbImage::from_pixel(150, 150, Rgb([255, 255, 255]));
        draw_hollow_red_circle(&mut crop, 75.0, 75.0, 20.0, 5.0);
        let full_page_area = (595.0 * 180.0 / 72.0) * (842.0 * 180.0 / 72.0);
        let res = detect_red_stamp(&crop, Some(full_page_area));
        assert!(
            !res.present,
            "tiny outline vs full page area must be rejected: {res:?}"
        );
    }
}
