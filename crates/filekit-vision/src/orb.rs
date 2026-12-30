//! Pure-Rust ORB (Oriented FAST and Rotated BRIEF) feature extraction,
//! parallel Hamming kNN + RANSAC homography matching, and reference preview PNG rendering.

use std::f64::consts::PI;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use image::codecs::png::PngEncoder;
use image::imageops::{resize, FilterType};
use image::{ExtendedColorType, GrayImage, ImageEncoder, Rgb, RgbImage};
use imageproc::corners::corners_fast9;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::preprocess::{
    compute_homography_4pt, compute_homography_dlt, project_point, rgb_to_gray,
};
use crate::roi::{bounding_rect_f64, convex_hull, is_convex_quad, polygon_area, Roi};

/// Extracted ORB keypoint with orientation and 256-bit rotated BRIEF descriptor.
#[derive(Debug, Clone)]
pub struct OrbKeypoint {
    pub x: f64,
    pub y: f64,
    pub response: f32,
    pub angle: f32,
    pub octave: u8,
    pub size: f32,
    pub descriptor: [u64; 4],
}

/// Geometry-validated feature match score from `match_orb_ransac`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FeatureMatchResult {
    pub good_matches: usize,
    pub inliers: usize,
    pub inlier_ratio: f64,
    pub valid: bool,
    pub coverage: f64,
    /// Pixel bounds of confirmed page inliers, in the supplied image/crop.
    #[serde(skip)]
    pub inlier_bounds: Option<[f64; 4]>,
}

/// Visualized reference preview payload matching `scan_split.preview_reference`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReferencePreview {
    pub width: u32,
    pub height: u32,
    pub keypoints_total: usize,
    pub keypoints_in_roi: usize,
    pub data_url: String,
}

const PYRAMID_LEVELS: usize = 6;
const SCALE_FACTOR: f64 = 1.2;
const PATCH_RADIUS: usize = 15;
const EDGE_BORDER: usize = 19; // ceil(13 * sqrt(2)) = 19, safe for all rotations
const HARRIS_BLOCK_RADIUS: isize = 3;
const HARRIS_K: f32 = 0.04;

/// Standard OpenCV ORB `bit_pattern_31_` (256 sampling pairs `(x1, y1, x2, y2)` in `[-13, 13]`).
const ORB_PATTERN: [[i8; 4]; 256] = [
    [8, -3, 9, 5],
    [4, 2, 7, -12],
    [-11, 9, -8, 2],
    [7, -12, 12, -13],
    [2, -13, 2, 12],
    [1, -7, 1, 6],
    [-2, -10, -2, -4],
    [-13, -13, -11, -8],
    [-13, -3, -12, -9],
    [10, 4, 11, 9],
    [-13, -8, -8, -9],
    [-11, 7, -9, 12],
    [7, 7, 12, 6],
    [-4, -5, -3, 0],
    [-13, 2, -12, -3],
    [-9, 0, -7, 5],
    [12, -6, 12, -1],
    [-3, 6, -2, 12],
    [-6, -13, -4, -8],
    [11, -13, 12, -8],
    [4, 7, 5, 1],
    [5, -3, 10, -3],
    [3, -7, 6, 12],
    [-8, -7, -6, -2],
    [-2, 11, -1, -10],
    [-13, 12, -8, 10],
    [-7, 3, -5, -3],
    [-4, 2, -3, 7],
    [-10, -12, -6, 11],
    [5, -12, 6, -7],
    [5, -6, 7, -1],
    [1, 0, 4, -5],
    [9, 11, 11, -13],
    [4, 7, 4, 12],
    [2, -1, 4, 4],
    [-4, -12, -2, 7],
    [-8, -5, -7, -10],
    [4, 11, 9, 12],
    [0, -8, 1, -13],
    [-13, -2, -8, 2],
    [-3, -2, -2, 3],
    [-6, 9, -4, -9],
    [8, 12, 10, 7],
    [0, 9, 1, 3],
    [7, -5, 11, -10],
    [-13, -6, -11, 0],
    [10, 7, 12, 1],
    [-6, -3, -6, 12],
    [10, -9, 12, -4],
    [-13, 8, -8, -12],
    [-13, 0, -8, -4],
    [3, 3, 7, 8],
    [5, 7, 10, -7],
    [-1, 7, 1, -12],
    [3, -10, 5, 6],
    [2, -4, 3, -10],
    [-13, 0, -13, 5],
    [-13, -7, -12, 12],
    [-13, 3, -11, 8],
    [-7, 12, -4, 7],
    [6, -10, 12, 8],
    [-9, -1, -7, -6],
    [-2, -5, 0, 12],
    [-12, 5, -7, 5],
    [3, -10, 8, -13],
    [-7, -7, -4, 5],
    [-3, -2, -1, -7],
    [2, 9, 5, -11],
    [-11, -13, -5, -13],
    [-1, 6, 0, -1],
    [5, -3, 5, 2],
    [-4, -13, -4, 12],
    [-9, -6, -9, 6],
    [-12, -10, -8, -4],
    [10, 2, 12, -3],
    [7, 12, 12, 12],
    [-7, -13, -6, 5],
    [-4, 9, -3, 4],
    [7, -1, 12, 2],
    [-7, 6, -5, 1],
    [-13, 11, -12, 5],
    [-3, 7, -2, -6],
    [7, -8, 12, -7],
    [-13, -7, -11, -12],
    [1, -3, 12, 12],
    [2, -6, 3, 0],
    [-4, 3, -2, -13],
    [-1, -13, 1, 9],
    [7, 1, 8, -6],
    [1, -1, 3, 12],
    [9, 1, 12, 6],
    [-1, -9, -1, 3],
    [-13, -13, -10, 5],
    [7, 7, 10, 12],
    [12, -5, 12, 9],
    [6, 3, 7, 11],
    [5, -13, 6, 10],
    [2, -12, 2, 3],
    [3, 8, 4, -6],
    [2, 6, 12, -13],
    [9, -12, 10, 3],
    [-8, 4, -7, 9],
    [-11, 12, -4, -6],
    [1, 12, 2, -8],
    [6, -9, 7, -4],
    [2, 3, 3, -2],
    [6, 3, 11, 0],
    [3, -3, 8, -8],
    [7, 8, 9, 3],
    [-11, -5, -6, -4],
    [-10, 11, -5, 10],
    [-5, -8, -3, 12],
    [-10, 5, -9, 0],
    [8, -1, 12, -6],
    [4, -6, 6, -11],
    [-10, 12, -8, 7],
    [4, -2, 6, 7],
    [-2, 0, -2, 12],
    [-5, -8, -5, 2],
    [7, -6, 10, 12],
    [-9, -13, -8, -8],
    [-5, -13, -5, -2],
    [8, -8, 9, -13],
    [-9, -11, -9, 0],
    [1, -8, 1, -2],
    [7, -4, 9, 1],
    [-2, 1, -1, -4],
    [11, -6, 12, -11],
    [-12, -9, -6, 4],
    [3, 7, 7, 12],
    [5, 5, 10, 8],
    [0, -4, 2, 8],
    [-9, 12, -5, -13],
    [0, 7, 2, 12],
    [-1, 2, 1, 7],
    [5, 11, 7, -9],
    [3, 5, 6, -8],
    [-13, -4, -8, 9],
    [-5, 9, -3, -3],
    [-4, -7, -3, -12],
    [6, 5, 8, 0],
    [-7, 6, -6, 12],
    [-13, 6, -5, -2],
    [1, -10, 3, 10],
    [4, 1, 8, -4],
    [-2, -2, 2, -13],
    [2, -12, 12, 12],
    [-2, -13, 0, -6],
    [4, 1, 9, 3],
    [-6, -10, -3, -5],
    [-3, -13, -1, 1],
    [7, 5, 12, -11],
    [4, -2, 5, -7],
    [-13, 9, -9, -5],
    [7, 1, 8, 6],
    [7, -8, 7, 6],
    [-7, -4, -7, 1],
    [-8, 11, -7, -8],
    [-13, 6, -12, -8],
    [2, 4, 3, 9],
    [10, -5, 12, 3],
    [-6, -5, -6, 7],
    [8, -3, 9, -8],
    [2, -12, 2, 8],
    [-11, -2, -10, 3],
    [-12, -13, -7, -9],
    [-11, 0, -10, -5],
    [5, -3, 11, 8],
    [-2, -13, -1, 12],
    [-1, -8, 0, 9],
    [-13, -11, -12, -5],
    [-10, -2, -10, 11],
    [-3, 9, -2, -13],
    [2, -3, 3, 2],
    [-9, -13, -4, 0],
    [-4, 6, -3, -10],
    [-4, 12, -2, -7],
    [-6, -11, -4, 9],
    [6, -3, 6, 11],
    [-13, 11, -5, 5],
    [11, 11, 12, 6],
    [7, -5, 12, -2],
    [-1, 12, 0, 7],
    [-4, -8, -3, -2],
    [-7, 1, -6, 7],
    [-13, -12, -8, -13],
    [-7, -2, -6, -8],
    [-8, 5, -6, -9],
    [-5, -1, -4, 5],
    [-13, 7, -8, 10],
    [1, 5, 5, -13],
    [1, 0, 10, -13],
    [9, 12, 10, -1],
    [5, -8, 10, -9],
    [-1, 11, 1, -13],
    [-9, -3, -6, 2],
    [-1, -10, 1, 12],
    [-13, 1, -8, -10],
    [8, -11, 10, -6],
    [2, -13, 3, -6],
    [7, -13, 12, -9],
    [-10, -10, -5, -7],
    [-10, -8, -8, -13],
    [4, -6, 8, 5],
    [3, 12, 8, -13],
    [-4, 2, -3, -3],
    [5, -13, 10, -12],
    [4, -13, 5, -1],
    [-9, 9, -4, 3],
    [0, 3, 3, -9],
    [-12, 1, -6, 1],
    [3, 2, 4, -8],
    [-10, -10, -10, 9],
    [8, -13, 12, 12],
    [-8, -12, -6, -5],
    [2, 2, 3, 7],
    [10, 6, 11, -8],
    [6, 8, 8, -12],
    [-7, 10, -6, 5],
    [-3, -9, -3, 9],
    [-1, -13, -1, 5],
    [-3, -7, -3, 4],
    [-8, -2, -8, 3],
    [4, 2, 12, 12],
    [2, -5, 3, 11],
    [6, -9, 11, -13],
    [3, -1, 7, 12],
    [11, -1, 12, 4],
    [-3, 0, -3, 6],
    [4, -11, 4, 12],
    [2, -4, 2, 1],
    [-10, -6, -8, 1],
    [-13, 7, -11, 1],
    [-13, 12, -11, -13],
    [6, 0, 11, -13],
    [0, -1, 1, 4],
    [-13, 3, -9, -2],
    [-9, 8, -6, -3],
    [-13, -6, -8, -2],
    [5, -9, 8, 10],
    [2, 7, 3, -9],
    [-1, -6, -1, -1],
    [9, 5, 11, -2],
    [11, -3, 12, -8],
    [3, 0, 3, 5],
    [-1, 4, 0, 10],
    [3, -6, 4, 5],
    [-13, 0, -10, 5],
    [5, 8, 12, 11],
    [8, 9, 9, -6],
    [7, -4, 8, -12],
    [-10, 4, -10, 9],
    [7, 3, 12, 4],
    [9, -7, 10, -2],
    [7, 0, 12, -2],
    [-1, -6, 0, -11],
];

/// Separable 7x7 Gaussian blur (`sigma ≈ 1.4`) used before BRIEF sampling.
fn gaussian_blur_7x7(gray: &GrayImage) -> GrayImage {
    const K: [u32; 7] = [1, 6, 15, 20, 15, 6, 1]; // sum = 64
    let (w, h) = gray.dimensions();
    let wu = w as usize;
    let hu = h as usize;
    if wu == 0 || hu == 0 {
        return gray.clone();
    }
    let src = gray.as_raw();
    let max_x = (wu - 1) as isize;
    let max_y = (hu - 1) as isize;

    let mut tmp = vec![0u16; wu * hu];
    for y in 0..hu {
        let row_src = &src[y * wu..(y + 1) * wu];
        let row_tmp = &mut tmp[y * wu..(y + 1) * wu];
        for (x, value) in row_tmp.iter_mut().enumerate() {
            let xi = x as isize;
            let mut sum = 0u32;
            for (ki, &kw) in K.iter().enumerate() {
                let sx = (xi + ki as isize - 3).clamp(0, max_x) as usize;
                sum += row_src[sx] as u32 * kw;
            }
            *value = sum as u16;
        }
    }

    let mut dst = vec![0u8; wu * hu];
    for y in 0..hu {
        let yi = y as isize;
        let row_dst = &mut dst[y * wu..(y + 1) * wu];
        for (x, out) in row_dst.iter_mut().enumerate() {
            let mut sum = 0u32;
            for (ki, &kw) in K.iter().enumerate() {
                let sy = (yi + ki as isize - 3).clamp(0, max_y) as usize;
                sum += tmp[sy * wu + x] as u32 * kw;
            }
            *out = ((sum + 2048) >> 12).min(255) as u8;
        }
    }
    GrayImage::from_raw(w, h, dst).expect("buffer matches dimensions")
}

/// Computes the 7x7 Harris corner response at `(cx, cy)`.
#[inline]
fn harris_response(src: &[u8], w: usize, cx: usize, cy: usize) -> f32 {
    let mut a = 0.0f32;
    let mut b = 0.0f32;
    let mut c = 0.0f32;
    let cxi = cx as isize;
    let cyi = cy as isize;
    for dy in -HARRIS_BLOCK_RADIUS..=HARRIS_BLOCK_RADIUS {
        let y = (cyi + dy) as usize;
        let row_prev = (y - 1) * w;
        let row_curr = y * w;
        let row_next = (y + 1) * w;
        for dx in -HARRIS_BLOCK_RADIUS..=HARRIS_BLOCK_RADIUS {
            let x = (cxi + dx) as usize;
            let ix = src[row_curr + x + 1] as f32 - src[row_curr + x - 1] as f32;
            let iy = src[row_next + x] as f32 - src[row_prev + x] as f32;
            a += ix * ix;
            b += iy * iy;
            c += ix * iy;
        }
    }
    let trace = a + b;
    (a * b - c * c) - HARRIS_K * trace * trace
}

/// Computes the intensity-centroid orientation in radians over a radius-15 disk.
fn ic_angle(src: &[u8], w: usize, cx: usize, cy: usize, u_max: &[usize; PATCH_RADIUS + 1]) -> f32 {
    let mut m01 = 0i64;
    let mut m10 = 0i64;

    // Central horizontal row (v = 0).
    let row0 = cy * w;
    let r = PATCH_RADIUS;
    for u in 1..=r {
        let diff = src[row0 + cx + u] as i64 - src[row0 + cx - u] as i64;
        m10 += u as i64 * diff;
    }

    // Symmetric rows +v and -v.
    for (v, &um) in u_max.iter().enumerate().take(r + 1).skip(1) {
        let row_pos = (cy + v) * w;
        let row_neg = (cy - v) * w;
        let mut v_sum = src[row_pos + cx] as i64 - src[row_neg + cx] as i64;
        for u in 1..=um {
            let p_pp = src[row_pos + cx + u] as i64;
            let p_pn = src[row_pos + cx - u] as i64;
            let p_np = src[row_neg + cx + u] as i64;
            let p_nn = src[row_neg + cx - u] as i64;
            v_sum += (p_pp - p_np) + (p_pn - p_nn);
            m10 += u as i64 * ((p_pp - p_pn) + (p_np - p_nn));
        }
        m01 += v as i64 * v_sum;
    }

    (m01 as f64).atan2(m10 as f64) as f32
}

/// Computes the rotated 256-bit BRIEF descriptor at `(cx, cy)` on a Gaussian-blurred image.
#[inline]
fn compute_brief_descriptor(
    blurred: &[u8],
    w: usize,
    cx: usize,
    cy: usize,
    angle: f32,
) -> [u64; 4] {
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let cxf = cx as f32;
    let cyf = cy as f32;
    let mut desc = [0u64; 4];

    for (i, &[x1, y1, x2, y2]) in ORB_PATTERN.iter().enumerate() {
        let x1f = x1 as f32;
        let y1f = y1 as f32;
        let x2f = x2 as f32;
        let y2f = y2 as f32;

        let sx1 = (cxf + x1f * cos_a - y1f * sin_a).round() as usize;
        let sy1 = (cyf + x1f * sin_a + y1f * cos_a).round() as usize;
        let sx2 = (cxf + x2f * cos_a - y2f * sin_a).round() as usize;
        let sy2 = (cyf + x2f * sin_a + y2f * cos_a).round() as usize;

        if blurred[sy1 * w + sx1] < blurred[sy2 * w + sx2] {
            desc[i >> 6] |= 1u64 << (i & 63);
        }
    }
    desc
}

/// Extracts up to `nfeatures` multi-scale ORB keypoints and 256-bit descriptors.
pub fn extract_orb(gray: &GrayImage, nfeatures: usize) -> Vec<OrbKeypoint> {
    if nfeatures == 0 {
        return Vec::new();
    }
    let (w0, h0) = gray.dimensions();
    if (w0 as usize) <= EDGE_BORDER * 2 + 2 || (h0 as usize) <= EDGE_BORDER * 2 + 2 {
        return Vec::new();
    }

    // Build image pyramid.
    let mut pyramid: Vec<(GrayImage, f64)> = Vec::with_capacity(PYRAMID_LEVELS);
    pyramid.push((gray.clone(), 1.0));
    for level in 1..PYRAMID_LEVELS {
        let scale = SCALE_FACTOR.powi(level as i32);
        let nw = (w0 as f64 / scale).round() as u32;
        let nh = (h0 as f64 / scale).round() as u32;
        if (nw as usize) <= EDGE_BORDER * 2 + 4 || (nh as usize) <= EDGE_BORDER * 2 + 4 {
            break;
        }
        let prev = &pyramid[level - 1].0;
        let resized = resize(prev, nw, nh, FilterType::Triangle);
        pyramid.push((resized, scale));
    }

    // Distribute feature budget geometrically across pyramid levels.
    let inv_scale2 = 1.0 / (SCALE_FACTOR * SCALE_FACTOR);
    let weights: Vec<f64> = (0..pyramid.len())
        .map(|lvl| inv_scale2.powi(lvl as i32))
        .collect();
    let total_weight: f64 = weights.iter().sum();
    let mut budgets: Vec<usize> = weights
        .iter()
        .map(|&wt| ((nfeatures as f64 * wt / total_weight).round() as usize).max(1))
        .collect();
    let sum_budgets: usize = budgets.iter().sum();
    if sum_budgets < nfeatures {
        budgets[0] += nfeatures - sum_budgets;
    }

    // Precompute circular disk half-widths for intensity centroid.
    let mut u_max = [0usize; PATCH_RADIUS + 1];
    let r2 = (PATCH_RADIUS * PATCH_RADIUS) as f64;
    for (v, slot) in u_max.iter_mut().enumerate() {
        *slot = (r2 - (v * v) as f64).max(0.0).sqrt().floor() as usize;
    }

    let mut all_kps: Vec<OrbKeypoint> = Vec::with_capacity(nfeatures);

    for (octave, ((lvl_img, scale), &budget)) in pyramid.iter().zip(budgets.iter()).enumerate() {
        let (lw, lh) = lvl_img.dimensions();
        let lwu = lw as usize;
        let lhu = lh as usize;
        let raw = lvl_img.as_raw();

        let mut fast_corners = corners_fast9(lvl_img, 20);
        if fast_corners.len() < budget {
            let extra = corners_fast9(lvl_img, 7);
            if extra.len() > fast_corners.len() {
                fast_corners = extra;
            }
        }
        if fast_corners.is_empty() {
            continue;
        }

        // Filter interior corners and score with 7x7 Harris response.
        let min_x = EDGE_BORDER as u32;
        let max_x = lw - EDGE_BORDER as u32;
        let min_y = EDGE_BORDER as u32;
        let max_y = lh - EDGE_BORDER as u32;

        let mut scored: Vec<(usize, usize, f32)> = fast_corners
            .into_iter()
            .filter(|c| c.x >= min_x && c.x < max_x && c.y >= min_y && c.y < max_y)
            .map(|c| {
                let cx = c.x as usize;
                let cy = c.y as usize;
                let resp = harris_response(raw, lwu, cx, cy);
                (cx, cy, resp)
            })
            .collect();

        if scored.is_empty() {
            continue;
        }

        scored.sort_by(|a, b| b.2.total_cmp(&a.2));

        // Grid-based spatial NMS (4px cells) to prevent keypoint clumping while
        // keeping the strongest Harris corners spread across the image.
        let cell_size = 4usize;
        let grid_w = lwu.div_ceil(cell_size);
        let grid_h = lhu.div_ceil(cell_size);
        let mut occupied = vec![false; grid_w * grid_h];
        let mut chosen: Vec<(usize, usize, f32)> = Vec::with_capacity(budget);
        let mut deferred: Vec<(usize, usize, f32)> = Vec::new();

        for cand in scored {
            if chosen.len() >= budget {
                break;
            }
            let gx = cand.0 / cell_size;
            let gy = cand.1 / cell_size;
            let idx = gy * grid_w + gx;
            if !occupied[idx] {
                occupied[idx] = true;
                chosen.push(cand);
            } else if deferred.len() < budget {
                deferred.push(cand);
            }
        }
        // Top up from deferred corners if spatial NMS left budget unused.
        for cand in deferred {
            if chosen.len() >= budget {
                break;
            }
            chosen.push(cand);
        }

        if chosen.is_empty() {
            continue;
        }

        let blurred = gaussian_blur_7x7(lvl_img);
        let blurred_raw = blurred.as_raw();

        for (cx, cy, response) in chosen {
            let angle = ic_angle(raw, lwu, cx, cy, &u_max);
            let descriptor = compute_brief_descriptor(blurred_raw, lwu, cx, cy, angle);
            all_kps.push(OrbKeypoint {
                x: cx as f64 * *scale,
                y: cy as f64 * *scale,
                response,
                angle,
                octave: octave as u8,
                size: (31.0 * *scale) as f32,
                descriptor,
            });
        }
    }

    if all_kps.len() > nfeatures {
        all_kps.sort_by(|a, b| b.response.total_cmp(&a.response));
        all_kps.truncate(nfeatures);
    }
    all_kps
}

#[inline]
fn hamming_distance(a: &[u64; 4], b: &[u64; 4]) -> u32 {
    (a[0] ^ b[0]).count_ones()
        + (a[1] ^ b[1]).count_ones()
        + (a[2] ^ b[2]).count_ones()
        + (a[3] ^ b[3]).count_ones()
}

/// Deterministic SplitMix64 PRNG for reproducible RANSAC sampling.
struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

#[inline]
fn any_three_collinear(pts: &[(f64, f64); 4]) -> bool {
    const TRIPLES: [(usize, usize, usize); 4] = [(0, 1, 2), (0, 1, 3), (0, 2, 3), (1, 2, 3)];
    for (i, j, k) in TRIPLES {
        let a = pts[i];
        let b = pts[j];
        let c = pts[k];
        let area2 = ((b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)).abs();
        if area2 < 1e-4 {
            return true;
        }
    }
    false
}

/// Matches ORB descriptors with Lowe's ratio test and validates geometric consistency
/// via RANSAC 4-point DLT homography + reference coverage & convexity checks.
///
/// Returns the bounds of the matched inliers in page-image coordinates.
pub fn match_orb_ransac(
    ref_kps: &[OrbKeypoint],
    page_kps: &[OrbKeypoint],
    ratio: f64,
    ransac_reproj_threshold: f64,
) -> FeatureMatchResult {
    if ref_kps.is_empty() || page_kps.len() < 2 {
        return FeatureMatchResult::default();
    }

    let ratio_f = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        0.75
    };

    let find_match = |ref_idx: usize| -> Option<(usize, usize)> {
        let rd = &ref_kps[ref_idx].descriptor;
        let mut best_d = u32::MAX;
        let mut second_d = u32::MAX;
        let mut best_idx = 0usize;
        for (j, pkp) in page_kps.iter().enumerate() {
            let d = hamming_distance(rd, &pkp.descriptor);
            if d < best_d {
                second_d = best_d;
                best_d = d;
                best_idx = j;
            } else if d < second_d {
                second_d = d;
            }
        }
        if (best_d as f64) < ratio_f * (second_d as f64) {
            Some((ref_idx, best_idx))
        } else {
            None
        }
    };

    let mut good: Vec<(usize, usize)> = if ref_kps.len() * page_kps.len() >= 100_000 {
        (0..ref_kps.len())
            .into_par_iter()
            .filter_map(find_match)
            .collect()
    } else {
        (0..ref_kps.len()).filter_map(find_match).collect()
    };

    if good.len() >= 12 {
        recover_repeated_features(ref_kps, page_kps, &mut good, ransac_reproj_threshold);
    }
    let good_matches = good.len();
    if good_matches < 4 {
        return FeatureMatchResult {
            good_matches,
            ..Default::default()
        };
    }

    let src_pts: Vec<(f64, f64)> = good
        .iter()
        .map(|&(ri, _)| (ref_kps[ri].x, ref_kps[ri].y))
        .collect();
    let dst_pts: Vec<(f64, f64)> = good
        .iter()
        .map(|&(_, pi)| (page_kps[pi].x, page_kps[pi].y))
        .collect();

    let thr = if ransac_reproj_threshold.is_finite() && ransac_reproj_threshold > 0.0 {
        ransac_reproj_threshold
    } else {
        5.0
    };
    let thr2 = thr * thr;

    let mut rng = SplitMix64::new(0x5EED_CAFE_1234_5678);
    let mut max_iters: usize = 2000;
    let mut best_inliers = 0usize;
    let mut best_h: Option<[f64; 9]> = None;
    let mut best_mask = vec![false; good_matches];
    let mut cur_mask = vec![false; good_matches];

    let log_one_minus_conf = (1.0f64 - 0.995).ln();

    let mut iter = 0usize;
    while iter < max_iters {
        iter += 1;

        // Sample 4 distinct correspondence indices.
        let mut idx = [0usize; 4];
        let mut picked = 0usize;
        let mut tries = 0usize;
        while picked < 4 && tries < 32 {
            tries += 1;
            let c = rng.next_usize(good_matches);
            if !idx[..picked].contains(&c) {
                idx[picked] = c;
                picked += 1;
            }
        }
        if picked < 4 {
            break;
        }

        let s4 = [
            src_pts[idx[0]],
            src_pts[idx[1]],
            src_pts[idx[2]],
            src_pts[idx[3]],
        ];
        let d4 = [
            dst_pts[idx[0]],
            dst_pts[idx[1]],
            dst_pts[idx[2]],
            dst_pts[idx[3]],
        ];
        if any_three_collinear(&s4) || any_three_collinear(&d4) {
            continue;
        }

        let Some(h) = compute_homography_4pt(&s4, &d4) else {
            continue;
        };

        let mut count = 0usize;
        for i in 0..good_matches {
            let is_inlier = if let Some((px, py)) = project_point(&h, src_pts[i]) {
                let dx = px - dst_pts[i].0;
                let dy = py - dst_pts[i].1;
                dx * dx + dy * dy <= thr2
            } else {
                false
            };
            cur_mask[i] = is_inlier;
            if is_inlier {
                count += 1;
            }
        }

        if count > best_inliers {
            best_inliers = count;
            best_h = Some(h);
            best_mask.copy_from_slice(&cur_mask);

            // Adaptive RANSAC early-exit iteration bound.
            let p = count as f64 / good_matches as f64;
            let p4 = p * p * p * p;
            if p4 >= 1.0 - 1e-12 {
                break;
            }
            if p4 > 1e-9 {
                let needed = (log_one_minus_conf / (1.0 - p4).ln()).ceil() as usize;
                max_iters = max_iters.min(needed.max(50));
            }
        }
    }

    // Refine homography on all RANSAC inliers via least-squares DLT if it preserves or improves inliers.
    if best_inliers > 4 {
        let inlier_src: Vec<(f64, f64)> = src_pts
            .iter()
            .zip(best_mask.iter())
            .filter_map(|(&p, &m)| m.then_some(p))
            .collect();
        let inlier_dst: Vec<(f64, f64)> = dst_pts
            .iter()
            .zip(best_mask.iter())
            .filter_map(|(&p, &m)| m.then_some(p))
            .collect();
        if let Some(h_ref) = compute_homography_dlt(&inlier_src, &inlier_dst) {
            let mut ref_count = 0usize;
            for i in 0..good_matches {
                let ok = if let Some((px, py)) = project_point(&h_ref, src_pts[i]) {
                    let dx = px - dst_pts[i].0;
                    let dy = py - dst_pts[i].1;
                    dx * dx + dy * dy <= thr2
                } else {
                    false
                };
                cur_mask[i] = ok;
                if ok {
                    ref_count += 1;
                }
            }
            if ref_count >= best_inliers {
                best_inliers = ref_count;
                best_h = Some(h_ref);
                best_mask.copy_from_slice(&cur_mask);
            }
        }
    }

    let inlier_ratio = best_inliers as f64 / good_matches as f64;
    let mut valid = false;
    let mut coverage = 0.0f64;

    if let Some(h) = best_h {
        if h.iter().all(|v| v.is_finite()) {
            let all_ref: Vec<(f64, f64)> = ref_kps.iter().map(|k| (k.x, k.y)).collect();
            let selected: Vec<(f64, f64)> = src_pts
                .iter()
                .zip(best_mask.iter())
                .filter_map(|(&p, &m)| m.then_some(p))
                .collect();
            if selected.len() >= 4 {
                if let Some((rx, ry, rw, rh)) = bounding_rect_f64(&all_ref) {
                    if rw > 0.0 && rh > 0.0 {
                        let ref_area = rw * rh;
                        let hull = convex_hull(&selected);
                        coverage = (polygon_area(&hull) / ref_area).clamp(0.0, 1.0);

                        let corners = [(rx, ry), (rx + rw, ry), (rx + rw, ry + rh), (rx, ry + rh)];
                        if let (Some(p0), Some(p1), Some(p2), Some(p3)) = (
                            project_point(&h, corners[0]),
                            project_point(&h, corners[1]),
                            project_point(&h, corners[2]),
                            project_point(&h, corners[3]),
                        ) {
                            let proj = [p0, p1, p2, p3];
                            let proj_area = polygon_area(&proj);
                            let scale = proj_area / ref_area;
                            valid = is_convex_quad(&proj) && (0.04..=25.0).contains(&scale);
                        }
                    }
                }
            }
        }
    }

    let inlier_points: Vec<_> = dst_pts
        .iter()
        .zip(best_mask)
        .filter_map(|(&p, keep)| keep.then_some(p))
        .collect();
    let inlier_bounds = bounding_rect_f64(&inlier_points).map(|(x, y, w, h)| [x, y, w, h]);

    FeatureMatchResult {
        good_matches,
        inliers: best_inliers,
        inlier_ratio,
        valid,
        coverage,
        inlier_bounds,
    }
}

// Forms often repeat the same boxes and borders. Estimate a coarse similarity
// from widely separated anchors, then disambiguate repeats with a local search.
// Keep original outliers in the denominator for the subsequent independent DLT.
fn recover_repeated_features(
    reference: &[OrbKeypoint],
    page: &[OrbKeypoint],
    good: &mut Vec<(usize, usize)>,
    threshold: f64,
) {
    let tol = if threshold.is_finite() {
        threshold.clamp(2., 8.)
    } else {
        5.
    };
    let mut rng = SplitMix64::new(13003);
    let mut best = (0usize, [0.; 4]);
    for _ in 0..1200 {
        let (i, j) = good[rng.next_usize(good.len())];
        let (k, l) = good[rng.next_usize(good.len())];
        let (a, b, c, d) = (&reference[i], &page[j], &reference[k], &page[l]);
        let (x, y, u, v) = (c.x - a.x, c.y - a.y, d.x - b.x, d.y - b.y);
        let len = x * x + y * y;
        if len < 1600. {
            continue;
        }
        let (s, r) = ((u * x + v * y) / len, (v * x - u * y) / len);
        if !(0.1..=10.).contains(&(s * s + r * r)) {
            continue;
        }
        let (tx, ty) = (b.x - s * a.x + r * a.y, b.y - r * a.x - s * a.y);
        let n = good
            .iter()
            .filter(|&&(i, j)| {
                let (a, b) = (&reference[i], &page[j]);
                let dx = s * a.x - r * a.y + tx - b.x;
                let dy = r * a.x + s * a.y + ty - b.y;
                dx * dx + dy * dy <= tol * tol
            })
            .count();
        if n > best.0 {
            best = (n, [s, r, tx, ty]);
        }
        if n * 2 >= good.len() {
            return;
        }
    }
    if best.0 < 8 {
        return;
    }
    let [s, r, tx, ty] = best.1;
    let mut recovered = Vec::new();
    for (i, a) in reference.iter().enumerate() {
        let (x, y) = (s * a.x - r * a.y + tx, r * a.x + s * a.y + ty);
        let candidate = page
            .iter()
            .enumerate()
            .filter_map(|(j, b)| {
                let dist = (x - b.x).powi(2) + (y - b.y).powi(2);
                if dist > tol * tol * 1.44 {
                    return None;
                }
                let h = hamming_distance(&a.descriptor, &b.descriptor);
                (h <= 48).then_some((h + (dist * 0.5) as u32, i, j))
            })
            .min();
        if let Some(p) = candidate {
            recovered.push(p);
        }
    }
    recovered.sort_unstable();
    let mut matched_ref = vec![false; reference.len()];
    let mut matched_page = vec![false; page.len()];
    let mut unique = Vec::new();
    for (_, i, j) in recovered {
        if !matched_page[j] {
            matched_ref[i] = true;
            matched_page[j] = true;
            unique.push((i, j));
        }
    }
    if unique.len() >= best.0 * 2 && unique.len() >= 24 {
        good.retain(|&(i, j)| !matched_ref[i] && !matched_page[j]);
        good.extend(unique);
    }
}

/// Evaluates whether a `FeatureMatchResult` passes the configured match criteria.
///
/// Strict matching requires valid geometry and at least 10% reference coverage.
pub fn is_feature_match(
    result: &FeatureMatchResult,
    min_matches: usize,
    min_inlier_ratio: f64,
    strict: bool,
) -> bool {
    let threshold = min_matches.max(1);
    if strict {
        if result.inliers < threshold || result.inlier_ratio < min_inlier_ratio {
            return false;
        }
        if !result.valid || result.coverage < 0.10 {
            return false;
        }
        return true;
    }
    if result.inliers >= threshold {
        return true;
    }
    let min_ratio = if (0.0..=1.0).contains(&min_inlier_ratio) {
        min_inlier_ratio
    } else {
        0.45
    };
    result.good_matches >= threshold
        && result.inliers >= (threshold / 3).max(8)
        && result.inlier_ratio >= min_ratio
}

fn draw_circle_outline(img: &mut RgbImage, cx: i32, cy: i32, radius: i32, color: Rgb<u8>) {
    let (w, h) = img.dimensions();
    let wi = w as i32;
    let hi = h as i32;
    let steps = (2.0 * PI * radius as f64).ceil().max(12.0) as usize;
    for s in 0..steps {
        let theta = 2.0 * PI * (s as f64) / (steps as f64);
        let px = cx + (radius as f64 * theta.cos()).round() as i32;
        let py = cy + (radius as f64 * theta.sin()).round() as i32;
        if px >= 0 && px < wi && py >= 0 && py < hi {
            img.put_pixel(px as u32, py as u32, color);
        }
    }
}

/// The frontend draws the editable selection in source coordinates. Only
/// feature matching needs ORB points. Other modes get a clean unmodified
/// image, without extracting descriptors or copying the pixel buffer.
pub fn render_reference_preview_png(
    img: &RgbImage,
    nfeatures: Option<usize>,
    roi: Option<Roi>,
) -> image::ImageResult<ReferencePreview> {
    let Some(nfeatures) = nfeatures else {
        return encode_preview(img, 0, 0);
    };
    let (width, height) = img.dimensions();
    let kps = extract_orb(&rgb_to_gray(img), nfeatures.clamp(1, 10_000));
    let mut vis = img.clone();
    let clamped_roi = roi.map(|r| {
        let rx = r.x.clamp(0, width as i32);
        let ry = r.y.clamp(0, height as i32);
        let rw = r.w.clamp(0, width as i32 - rx);
        let rh = r.h.clamp(0, height as i32 - ry);
        (rx, ry, rw, rh)
    });

    let mut keypoints_in_roi = 0usize;
    for kp in &kps {
        let cx = kp.x.round() as i32;
        let cy = kp.y.round() as i32;
        let inside = if let Some((rx, ry, rw, rh)) = clamped_roi {
            kp.x >= rx as f64
                && kp.x <= (rx + rw) as f64
                && kp.y >= ry as f64
                && kp.y <= (ry + rh) as f64
        } else {
            false
        };
        if inside {
            keypoints_in_roi += 1;
            // Highlight keypoints inside ROI with bright green outer + inner circle.
            draw_circle_outline(&mut vis, cx, cy, 4, Rgb([0, 255, 0]));
            draw_circle_outline(&mut vis, cx, cy, 2, Rgb([80, 255, 80]));
        } else {
            let color = if clamped_roi.is_some() {
                Rgb([0, 170, 0])
            } else {
                Rgb([0, 255, 0])
            };
            draw_circle_outline(&mut vis, cx, cy, 3, color);
        }
    }

    encode_preview(&vis, kps.len(), keypoints_in_roi)
}

fn encode_preview(
    vis: &RgbImage,
    keypoints_total: usize,
    keypoints_in_roi: usize,
) -> image::ImageResult<ReferencePreview> {
    let (width, height) = vis.dimensions();
    let mut png_bytes = Vec::new();
    let encoder = PngEncoder::new(&mut png_bytes);
    encoder.write_image(vis.as_raw(), width, height, ExtendedColorType::Rgb8)?;
    let data_url = format!(
        "data:image/png;base64,{}",
        BASE64_STANDARD.encode(&png_bytes)
    );

    Ok(ReferencePreview {
        width,
        height,
        keypoints_total,
        keypoints_in_roi,
        data_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    /// Generates a richly structured synthetic marker image with geometric shapes and corner patterns.
    fn make_structured_marker(w: u32, h: u32) -> GrayImage {
        let mut img = GrayImage::from_pixel(w, h, Luma([245]));
        // Draw structured high-contrast blocks, triangles, crosshairs, and checkerboards
        for gy in 0..5u32 {
            for gx in 0..4u32 {
                let bx = 28 + gx * 68;
                let by = 28 + gy * 72;
                let variant = (gx * 7 + gy * 13) % 4;
                for dy in 0..42u32 {
                    for dx in 0..42u32 {
                        let px = bx + dx;
                        let py = by + dy;
                        if px >= w || py >= h {
                            continue;
                        }
                        let dark = match variant {
                            0 => (dx / 7 + dy / 7).is_multiple_of(2),
                            1 => dx < 12 || dy < 12 || (dx > 24 && dy > 24),
                            2 => {
                                ((dx as i32 - 21).abs() + (dy as i32 - 21).abs()) < 16
                                    && ((dx as i32 - 21).abs() + (dy as i32 - 21).abs()) > 6
                            }
                            _ => (dx % 10 < 5) ^ (dy % 14 < 7),
                        };
                        if dark {
                            img.put_pixel(px, py, Luma([25]));
                        }
                    }
                }
            }
        }
        img
    }

    #[test]
    fn test_orb_ransac_matches_shifted_scaled_noisy_target_and_rejects_unrelated() {
        let ref_gray = make_structured_marker(320, 400);
        let ref_kps = extract_orb(&ref_gray, 1200);
        assert!(
            ref_kps.len() >= 100,
            "expected >=100 keypoints, got {}",
            ref_kps.len()
        );

        // Construct shifted + slightly scaled + mild noise target page
        let scaled = resize(&ref_gray, 336, 420, FilterType::Triangle);
        let mut target = GrayImage::from_pixel(400, 480, Luma([240]));
        let mut rng = SplitMix64::new(0x1234_5678);
        for y in 0..420u32 {
            for x in 0..336u32 {
                let base = scaled.get_pixel(x, y).0[0] as i32;
                let noise = (rng.next_u64() % 11) as i32 - 5;
                let v = (base + noise).clamp(0, 255) as u8;
                target.put_pixel(x + 24, y + 18, Luma([v]));
            }
        }
        let target_kps = extract_orb(&target, 1200);
        let res = match_orb_ransac(&ref_kps, &target_kps, 0.75, 5.0);
        assert!(res.valid, "expected valid homography: {res:?}");
        assert!(res.inliers >= 25, "expected >=25 inliers: {res:?}");
        assert!(
            is_feature_match(&res, 25, 0.45, true),
            "strict match failed: {res:?}"
        );

        // Blank page rejected
        let blank = GrayImage::from_pixel(400, 480, Luma([255]));
        let blank_kps = extract_orb(&blank, 1200);
        let blank_res = match_orb_ransac(&ref_kps, &blank_kps, 0.75, 5.0);
        assert!(blank_res.inliers < 10);
        assert!(!is_feature_match(&blank_res, 25, 0.45, true));

        // Unrelated random texture page rejected
        let mut unrelated = GrayImage::new(400, 480);
        for y in 0..480u32 {
            for x in 0..400u32 {
                unrelated.put_pixel(x, y, Luma([(rng.next_u64() & 0xFF) as u8]));
            }
        }
        let unrel_kps = extract_orb(&unrelated, 1200);
        let unrel_res = match_orb_ransac(&ref_kps, &unrel_kps, 0.75, 5.0);
        assert!(
            unrel_res.inliers < 10,
            "unrelated page had too many inliers: {unrel_res:?}"
        );
        assert!(!is_feature_match(&unrel_res, 25, 0.45, true));
    }

    #[test]
    fn test_strict_features_reject_small_header_coverage() {
        let mut rng = SplitMix64::new(42);
        let mut ref_kps = Vec::new();
        let mut page_kps = Vec::new();
        for i in 0..25 {
            let desc = [
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
            ];
            let x = 10.0 + (i % 5) as f64 * 2.0;
            let y = 10.0 + (i / 5) as f64 * 2.0;
            ref_kps.push(OrbKeypoint {
                x,
                y,
                response: 10.0,
                angle: 0.0,
                octave: 0,
                size: 31.0,
                descriptor: desc,
            });
            page_kps.push(OrbKeypoint {
                x,
                y,
                response: 10.0,
                angle: 0.0,
                octave: 0,
                size: 31.0,
                descriptor: desc,
            });
        }
        for i in 0..75 {
            let rd = [
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
            ];
            let pd = [
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
                rng.next_u64(),
            ];
            let x = 100.0 + (i % 10) as f64 * 40.0;
            let y = 100.0 + (i / 10) as f64 * 50.0;
            ref_kps.push(OrbKeypoint {
                x,
                y,
                response: 10.0,
                angle: 0.0,
                octave: 0,
                size: 31.0,
                descriptor: rd,
            });
            page_kps.push(OrbKeypoint {
                x,
                y,
                response: 10.0,
                angle: 0.0,
                octave: 0,
                size: 31.0,
                descriptor: pd,
            });
        }
        let res = match_orb_ransac(&ref_kps, &page_kps, 0.75, 5.0);
        assert!(res.inliers >= 25, "expected >=25 header inliers: {res:?}");
        assert!(res.coverage < 0.10, "expected low coverage: {res:?}");
        assert!(!is_feature_match(&res, 25, 0.45, true));
        assert!(is_feature_match(&res, 25, 0.45, false));
    }

    #[test]
    fn test_reference_preview_png_output() {
        let gray = make_structured_marker(320, 400);
        let mut rgb = RgbImage::new(320, 400);
        for y in 0..400 {
            for x in 0..320 {
                let v = gray.get_pixel(x, y).0[0];
                rgb.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        let roi = Some(Roi::new(20, 20, 150, 180));
        let clean = render_reference_preview_png(&rgb, None, roi).unwrap();
        let bytes = BASE64_STANDARD
            .decode(clean.data_url.split_once(',').unwrap().1)
            .unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgb8(), rgb);
        assert_eq!(clean.keypoints_total, 0);
        let preview = render_reference_preview_png(&rgb, Some(600), roi).unwrap();
        assert_ne!(preview.data_url, clean.data_url);
        assert_eq!(preview.width, 320);
        assert_eq!(preview.height, 400);
        assert!(preview.keypoints_total > 0);
        assert!(preview.keypoints_in_roi <= preview.keypoints_total);
        assert!(preview.keypoints_in_roi > 0);
        assert!(preview.data_url.starts_with("data:image/png;base64,"));
        let decoded = BASE64_STANDARD
            .decode(
                preview
                    .data_url
                    .strip_prefix("data:image/png;base64,")
                    .unwrap(),
            )
            .expect("valid base64");
        assert_eq!(&decoded[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }
}
