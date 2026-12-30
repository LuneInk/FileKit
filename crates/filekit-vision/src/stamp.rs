//! Red stamp / official seal detector.
//!
//! Combines HSV and CIE LAB red masking with 5x5 ellipse morphology,
//! contour geometry, and a hollow-seal fill ratio.

use std::collections::VecDeque;
use std::f64::consts::PI;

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
    if max_c < 35 {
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

fn dilate_ellipse5(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut dst = vec![0u8; w * h];
    let wi = w as isize;
    let hi = h as isize;
    for y in 0..h {
        let yi = y as isize;
        let out_row = &mut dst[y * w..(y + 1) * w];
        for (x, out_px) in out_row.iter_mut().enumerate() {
            let xi = x as isize;
            let mut hit = 0u8;
            for &(dx, dy) in &ELLIPSE_5X5_OFFSETS {
                let nx = xi + dx;
                let ny = yi + dy;
                if nx >= 0
                    && nx < wi
                    && ny >= 0
                    && ny < hi
                    && src[ny as usize * w + nx as usize] != 0
                {
                    hit = 255;
                    break;
                }
            }
            *out_px = hit;
        }
    }
    dst
}

fn erode_ellipse5(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut dst = vec![0u8; w * h];
    let wi = w as isize;
    let hi = h as isize;
    for y in 0..h {
        let yi = y as isize;
        let out_row = &mut dst[y * w..(y + 1) * w];
        for (x, out_px) in out_row.iter_mut().enumerate() {
            let xi = x as isize;
            let mut all_set = true;
            for &(dx, dy) in &ELLIPSE_5X5_OFFSETS {
                let nx = xi + dx;
                let ny = yi + dy;
                if nx >= 0
                    && nx < wi
                    && ny >= 0
                    && ny < hi
                    && src[ny as usize * w + nx as usize] == 0
                {
                    all_set = false;
                    break;
                }
            }
            *out_px = if all_set { 255 } else { 0 };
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
        mask = dilate_ellipse5(&mask, wu, hu);
    }
    for _ in 0..2 {
        mask = erode_ellipse5(&mask, wu, hu);
    }
    if open {
        mask = erode_ellipse5(&mask, wu, hu);
        mask = dilate_ellipse5(&mask, wu, hu);
    }
    mask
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
    let srgb_lut = srgb_to_linear_lut();

    // Combine OpenCV HSV red mask and CIE LAB a* > 155 red mask via bitwise OR.
    let mut mask = vec![0u8; wu * hu];
    img.as_raw()
        .par_chunks_exact(3)
        .zip(mask.par_iter_mut())
        .with_min_len(16_384)
        .for_each(|(px, out)| {
            let (r, g, b) = (px[0], px[1], px[2]);
            if is_hsv_red(r, g, b) || is_lab_red(r, g, b, &srgb_lut) {
                *out = 255;
            }
        });

    if !mask.contains(&255) {
        return StampDetectionResult::default();
    }

    // Release each scratch buffer as we go. An opening with a 5 px kernel
    // erases thin circular seals on low-resolution scans. Their speckles
    // are filtered by contour area and fill ratio below.
    let open = page_area.unwrap_or((wu * hu) as f64) >= 1_600_000.0;
    let mask = gpu
        .and_then(|g| g.morphology(&mask, w, h, open))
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

    let base_area = (wu as f64 * hu as f64).max(page_area.unwrap_or(0.0));
    let min_area = 140.0f64.max(0.00035 * base_area);

    let mut best: Option<StampDetectionResult> = None;
    let mut best_score = 0.0f64;
    let mut candidates = 0usize;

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
                bbox: Some([min_x, min_y, bw, bh]),
                fill_ratio,
                diagnostics: Vec::new(),
            });
        }
    }

    let Some(mut result) = best else {
        return StampDetectionResult {
            present: false,
            candidates,
            ..Default::default()
        };
    };

    let present = (result.area_ratio >= 0.0012
        && result.circularity >= 0.10
        && result.solidity >= 0.20
        && result.aspect <= 2.2)
        || (result.area_ratio >= 0.0025 && result.solidity >= 0.18 && result.aspect <= 2.2);

    result.present = present;
    result.candidates = candidates;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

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
        assert!(res.bbox.is_some());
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
