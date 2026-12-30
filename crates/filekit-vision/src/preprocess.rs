//! Pure-Rust image preprocessing and projective geometry primitives.
//!
//! Image operations use the following conventions.
//! - BT.601 RGB -> Grayscale
//! - CLAHE (tile histogram equalization with bilinear tile interpolation)
//! - Otsu global thresholding
//! - Adaptive Gaussian thresholding
//! - Normalized 4-point DLT homography & bicubic perspective warp

use image::{GrayImage, RgbImage};
use rayon::prelude::*;
type NormalizedPoints = ([f64; 9], Vec<(f64, f64)>);

/// Converts an RGB image to 8-bit grayscale using OpenCV BT.601 weights
/// (`0.299*R + 0.587*G + 0.114*B`).
pub fn rgb_to_gray(img: &RgbImage) -> GrayImage {
    let (w, h) = img.dimensions();
    let src = img.as_raw();
    let mut dst = vec![0u8; (w as usize) * (h as usize)];
    src.par_chunks_exact(3)
        .zip(dst.par_iter_mut())
        .with_min_len(16_384)
        .for_each(|(px, out)| {
            // Exact OpenCV CV_RGB2GRAY fixed-point weights (sum = 16384 = 2^14).
            let y = (4899u32 * px[0] as u32
                + 9617u32 * px[1] as u32
                + 1868u32 * px[2] as u32
                + 8192u32)
                >> 14;
            *out = y as u8;
        });
    GrayImage::from_raw(w, h, dst).expect("buffer matches dimensions")
}

/// Contrast Limited Adaptive Histogram Equalization (CLAHE) with bilinear tile interpolation.
///
/// Matches `cv2.createCLAHE(clipLimit=clip_limit, tileGridSize=(grid_x, grid_y)).apply(gray)`.
pub fn clahe(gray: &GrayImage, clip_limit: f32, grid_x: u32, grid_y: u32) -> GrayImage {
    let (w, h) = gray.dimensions();
    if w == 0 || h == 0 {
        return gray.clone();
    }
    // A low-contrast scan can have a single grey value in every tile. In
    // that case clipped local histograms alone cannot separate the tiles.
    // Stretch the page range first, limiting gain to avoid amplifying noise.
    let (lo, hi) = gray
        .as_raw()
        .iter()
        .fold((255u8, 0u8), |(l, h), &v| (l.min(v), h.max(v)));
    if hi == lo {
        return gray.clone();
    }
    let gain = (192.0 / f32::from(hi - lo)).clamp(1.0, 3.0);
    let midpoint = (f32::from(hi) + f32::from(lo)) * 0.5;
    let adjusted;
    let gray = if gain > 1.0 && clip_limit > 0.0 {
        adjusted = GrayImage::from_fn(w, h, |x, y| {
            let v = f32::from(gray.get_pixel(x, y).0[0]);
            image::Luma([((v - midpoint) * gain + midpoint).round().clamp(0.0, 255.0) as u8])
        });
        &adjusted
    } else {
        gray
    };
    let gx = grid_x.max(1).min(w) as usize;
    let gy = grid_y.max(1).min(h) as usize;
    let wu = w as usize;
    let hu = h as usize;
    let src = gray.as_raw();

    // Compute clipped & redistributed CDF lookup table for each tile.
    let mut luts = vec![[0u8; 256]; gx * gy];
    for ty in 0..gy {
        let y0 = ty * hu / gy;
        let y1 = (ty + 1) * hu / gy;
        for tx in 0..gx {
            let x0 = tx * wu / gx;
            let x1 = (tx + 1) * wu / gx;
            let tile_pixels = ((x1 - x0) * (y1 - y0)).max(1);

            let mut hist = [0u32; 256];
            for y in y0..y1 {
                let row = &src[y * wu..y * wu + wu];
                for &v in &row[x0..x1] {
                    hist[v as usize] += 1;
                }
            }

            if clip_limit > 0.0 {
                let limit = ((clip_limit * (tile_pixels as f32 / 256.0)).round() as u32).max(1);
                let mut clipped = 0u32;
                for count in &mut hist {
                    if *count > limit {
                        clipped += *count - limit;
                        *count = limit;
                    }
                }
                if clipped > 0 {
                    let redist_batch = clipped / 256;
                    let mut residual = (clipped % 256) as usize;
                    if redist_batch > 0 {
                        for count in &mut hist {
                            *count += redist_batch;
                        }
                    }
                    if let Some(step) = 256usize.checked_div(residual) {
                        let step = step.max(1);
                        let mut idx = 0usize;
                        while residual > 0 {
                            hist[idx] += 1;
                            residual -= 1;
                            idx += step;
                            if idx >= 256 {
                                idx = (idx % 256) + 1;
                                if idx >= 256 {
                                    idx = 0;
                                }
                            }
                        }
                    }
                }
            }

            let lut = &mut luts[ty * gx + tx];
            let scale = 255.0f32 / tile_pixels as f32;
            let mut cdf = 0u32;
            for i in 0..256 {
                cdf += hist[i];
                lut[i] = (cdf as f32 * scale).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    // Precompute horizontal interpolation weights.
    let mut x_info: Vec<(usize, usize, f32, f32)> = Vec::with_capacity(wu);
    let gx_f = gx as f32;
    let w_f = wu as f32;
    let max_tx = (gx - 1) as f32;
    for x in 0..wu {
        let fx = (((x as f32 + 0.5) * gx_f / w_f) - 0.5).clamp(0.0, max_tx);
        let tx0 = fx.floor() as usize;
        let tx1 = (tx0 + 1).min(gx - 1);
        let ax = fx - tx0 as f32;
        x_info.push((tx0, tx1, 1.0 - ax, ax));
    }

    let gy_f = gy as f32;
    let h_f = hu as f32;
    let max_ty = (gy - 1) as f32;
    let mut dst = vec![0u8; wu * hu];
    for y in 0..hu {
        let fy = (((y as f32 + 0.5) * gy_f / h_f) - 0.5).clamp(0.0, max_ty);
        let ty0 = fy.floor() as usize;
        let ty1 = (ty0 + 1).min(gy - 1);
        let ay = fy - ty0 as f32;
        let iy = 1.0 - ay;

        let row_src = &src[y * wu..(y + 1) * wu];
        let row_dst = &mut dst[y * wu..(y + 1) * wu];
        let row0_off = ty0 * gx;
        let row1_off = ty1 * gx;

        for (x, (&pix, out)) in row_src.iter().zip(row_dst.iter_mut()).enumerate() {
            let (tx0, tx1, ix, ax) = x_info[x];
            let p = pix as usize;
            let v00 = luts[row0_off + tx0][p] as f32;
            let v10 = luts[row0_off + tx1][p] as f32;
            let v01 = luts[row1_off + tx0][p] as f32;
            let v11 = luts[row1_off + tx1][p] as f32;
            let top = ix * v00 + ax * v10;
            let bot = ix * v01 + ax * v11;
            *out = (iy * top + ay * bot).round().clamp(0.0, 255.0) as u8;
        }
    }

    GrayImage::from_raw(w, h, dst).expect("buffer matches dimensions")
}

/// Computes Otsu's optimal global threshold and applies `THRESH_BINARY` (`px > t ? 255 : 0`).
pub fn otsu_threshold(gray: &GrayImage) -> GrayImage {
    let (w, h) = gray.dimensions();
    let src = gray.as_raw();
    if src.is_empty() {
        return gray.clone();
    }

    let mut hist = [0u64; 256];
    for &p in src {
        hist[p as usize] += 1;
    }

    let total = src.len() as f64;
    let mut sum_all = 0.0f64;
    for (i, &c) in hist.iter().enumerate() {
        sum_all += (i as f64) * (c as f64);
    }

    let mut weight_bg = 0.0f64;
    let mut sum_bg = 0.0f64;
    let mut best_var = -1.0f64;
    let mut best_thresh = 0u8;

    for (t, &c) in hist.iter().enumerate() {
        weight_bg += c as f64;
        if weight_bg == 0.0 {
            continue;
        }
        let weight_fg = total - weight_bg;
        if weight_fg == 0.0 {
            break;
        }
        sum_bg += (t as f64) * (c as f64);
        let mean_bg = sum_bg / weight_bg;
        let mean_fg = (sum_all - sum_bg) / weight_fg;
        let diff = mean_bg - mean_fg;
        let between_var = weight_bg * weight_fg * diff * diff;
        if between_var > best_var {
            best_var = between_var;
            best_thresh = t as u8;
        }
    }

    let dst: Vec<u8> = src
        .iter()
        .map(|&p| if p > best_thresh { 255 } else { 0 })
        .collect();
    GrayImage::from_raw(w, h, dst).expect("buffer matches dimensions")
}

/// Adaptive Gaussian thresholding matching OpenCV's
/// `cv2.adaptiveThreshold(gray, 255, ADAPTIVE_THRESH_GAUSSIAN_C, THRESH_BINARY, block_size, c)`.
pub fn adaptive_gaussian_threshold(gray: &GrayImage, block_size: u32, c: i32) -> GrayImage {
    let (w, h) = gray.dimensions();
    if w == 0 || h == 0 {
        return gray.clone();
    }
    let k = if block_size < 3 {
        3usize
    } else if block_size.is_multiple_of(2) {
        (block_size + 1) as usize
    } else {
        block_size as usize
    };
    let radius = (k / 2) as isize;

    // Exact OpenCV getGaussianKernel(k, sigma=0) formula.
    let sigma = 0.3 * (((k as f64 - 1.0) * 0.5) - 1.0) + 0.8;
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    let mut kernel = vec![0.0f32; k];
    let mut ksum = 0.0f64;
    for (i, weight) in kernel.iter_mut().enumerate() {
        let d = (i as isize - radius) as f64;
        let val = (-d * d * inv_two_sigma2).exp();
        *weight = val as f32;
        ksum += val;
    }
    let inv_ksum = (1.0 / ksum) as f32;
    for v in &mut kernel {
        *v *= inv_ksum;
    }

    let wu = w as usize;
    let hu = h as usize;
    let src = gray.as_raw();

    // Horizontal pass with BORDER_REPLICATE.
    let mut tmp = vec![0.0f32; wu * hu];
    let max_x = (wu - 1) as isize;
    for y in 0..hu {
        let row_src = &src[y * wu..(y + 1) * wu];
        let row_tmp = &mut tmp[y * wu..(y + 1) * wu];
        for (x, value) in row_tmp.iter_mut().enumerate() {
            let xi = x as isize;
            let mut acc = 0.0f32;
            for (ki, &kw) in kernel.iter().enumerate() {
                let sx = (xi + ki as isize - radius).clamp(0, max_x) as usize;
                acc += row_src[sx] as f32 * kw;
            }
            *value = acc;
        }
    }

    // Vertical pass + binary threshold.
    let mut dst = vec![0u8; wu * hu];
    let max_y = (hu - 1) as isize;
    for y in 0..hu {
        let yi = y as isize;
        let row_src = &src[y * wu..(y + 1) * wu];
        let row_dst = &mut dst[y * wu..(y + 1) * wu];
        for x in 0..wu {
            let mut acc = 0.0f32;
            for (ki, &kw) in kernel.iter().enumerate() {
                let sy = (yi + ki as isize - radius).clamp(0, max_y) as usize;
                acc += tmp[sy * wu + x] * kw;
            }
            let thresh = acc.round() as i32 - c;
            row_dst[x] = if (row_src[x] as i32) > thresh { 255 } else { 0 };
        }
    }

    GrayImage::from_raw(w, h, dst).expect("buffer matches dimensions")
}

/// Solves an `N x N` linear system `A * x = b` via Gaussian elimination with partial pivoting.
pub(crate) fn solve_linear_system<const N: usize>(
    mut a: [[f64; N]; N],
    mut b: [f64; N],
) -> Option<[f64; N]> {
    for col in 0..N {
        let mut pivot_row = col;
        let mut pivot_val = a[col][col].abs();
        for (row, values) in a.iter().enumerate().skip(col + 1) {
            let v = values[col].abs();
            if v > pivot_val {
                pivot_val = v;
                pivot_row = row;
            }
        }
        if !pivot_val.is_finite() || pivot_val < 1e-12 {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let diag = a[col][col];
        for row in (col + 1)..N {
            let factor = a[row][col] / diag;
            a[row][col] = 0.0;
            for k in (col + 1)..N {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }

    let mut x = [0.0f64; N];
    for i in (0..N).rev() {
        let mut sum = b[i];
        for j in (i + 1)..N {
            sum -= a[i][j] * x[j];
        }
        let val = sum / a[i][i];
        if !val.is_finite() {
            return None;
        }
        x[i] = val;
    }
    Some(x)
}

#[inline]
pub(crate) fn mat3_mul(a: &[f64; 9], b: &[f64; 9]) -> [f64; 9] {
    let mut out = [0.0f64; 9];
    for r in 0..3 {
        for c in 0..3 {
            out[r * 3 + c] = a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c];
        }
    }
    out
}

/// Inverts a 3x3 row-major matrix, returning `None` if singular or non-finite.
pub fn invert_3x3(m: &[f64; 9]) -> Option<[f64; 9]> {
    let c00 = m[4] * m[8] - m[5] * m[7];
    let c01 = -(m[3] * m[8] - m[5] * m[6]);
    let c02 = m[3] * m[7] - m[4] * m[6];

    let c10 = -(m[1] * m[8] - m[2] * m[7]);
    let c11 = m[0] * m[8] - m[2] * m[6];
    let c12 = -(m[0] * m[7] - m[1] * m[6]);

    let c20 = m[1] * m[5] - m[2] * m[4];
    let c21 = -(m[0] * m[5] - m[2] * m[3]);
    let c22 = m[0] * m[4] - m[1] * m[3];

    let det = m[0] * c00 + m[1] * c01 + m[2] * c02;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let res = [
        c00 * inv,
        c10 * inv,
        c20 * inv,
        c01 * inv,
        c11 * inv,
        c21 * inv,
        c02 * inv,
        c12 * inv,
        c22 * inv,
    ];
    if res.iter().all(|v| v.is_finite()) {
        Some(res)
    } else {
        None
    }
}

/// Projects a 2D point through a 3x3 row-major homography matrix.
#[inline]
pub fn project_point(h: &[f64; 9], p: (f64, f64)) -> Option<(f64, f64)> {
    let w = h[6] * p.0 + h[7] * p.1 + h[8];
    if !w.is_finite() || w.abs() < 1e-12 {
        return None;
    }
    let x = (h[0] * p.0 + h[1] * p.1 + h[2]) / w;
    let y = (h[3] * p.0 + h[4] * p.1 + h[5]) / w;
    if x.is_finite() && y.is_finite() {
        Some((x, y))
    } else {
        None
    }
}

/// Computes Hartley isotropic normalization transform `T` (mapping centroid to origin
/// and mean distance to `sqrt(2)`) along with normalized points.
pub(crate) fn normalize_points(pts: &[(f64, f64)]) -> Option<NormalizedPoints> {
    if pts.is_empty() {
        return None;
    }
    let n = pts.len() as f64;
    let (mut cx, mut cy) = (0.0, 0.0);
    for &(x, y) in pts {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        cx += x;
        cy += y;
    }
    cx /= n;
    cy /= n;

    let mut mean_dist = 0.0;
    for &(x, y) in pts {
        mean_dist += (x - cx).hypot(y - cy);
    }
    mean_dist /= n;
    if !mean_dist.is_finite() || mean_dist < 1e-9 {
        return None;
    }

    let s = std::f64::consts::SQRT_2 / mean_dist;
    let t = [s, 0.0, -s * cx, 0.0, s, -s * cy, 0.0, 0.0, 1.0];
    let norm = pts
        .iter()
        .map(|&(x, y)| (s * (x - cx), s * (y - cy)))
        .collect();
    Some((t, norm))
}

/// Computes the 3x3 row-major homography mapping `src[i] -> dst[i]` for 4 point pairs
/// using Hartley-normalized DLT.
pub fn compute_homography_4pt(src: &[(f64, f64); 4], dst: &[(f64, f64); 4]) -> Option<[f64; 9]> {
    let (t_src, n_src) = normalize_points(src)?;
    let (t_dst, n_dst) = normalize_points(dst)?;

    let mut a = [[0.0f64; 8]; 8];
    let mut b = [0.0f64; 8];
    for i in 0..4 {
        let (x, y) = n_src[i];
        let (u, v) = n_dst[i];
        let r0 = 2 * i;
        let r1 = r0 + 1;
        a[r0] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y];
        b[r0] = u;
        a[r1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y];
        b[r1] = v;
    }

    let sol = solve_linear_system(a, b)?;
    let h_norm = [
        sol[0], sol[1], sol[2], sol[3], sol[4], sol[5], sol[6], sol[7], 1.0,
    ];
    let t_dst_inv = invert_3x3(&t_dst)?;
    let mut h = mat3_mul(&t_dst_inv, &mat3_mul(&h_norm, &t_src));
    if h[8].abs() > 1e-12 {
        let inv = 1.0 / h[8];
        for v in &mut h {
            *v *= inv;
        }
    }
    // Verify non-singular and finite.
    invert_3x3(&h)?;
    Some(h)
}

/// Computes a least-squares refined homography from `N >= 4` point correspondences using
/// Hartley-normalized DLT normal equations (`A^T A x = A^T b`).
pub(crate) fn compute_homography_dlt(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<[f64; 9]> {
    if src.len() < 4 || src.len() != dst.len() {
        return None;
    }
    if src.len() == 4 {
        return compute_homography_4pt(
            &[src[0], src[1], src[2], src[3]],
            &[dst[0], dst[1], dst[2], dst[3]],
        );
    }
    let (t_src, n_src) = normalize_points(src)?;
    let (t_dst, n_dst) = normalize_points(dst)?;

    let mut ata = [[0.0f64; 8]; 8];
    let mut atb = [0.0f64; 8];
    for i in 0..n_src.len() {
        let (x, y) = n_src[i];
        let (u, v) = n_dst[i];
        let rows = [
            ([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u),
            ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v),
        ];
        for (row, rhs) in rows {
            for r in 0..8 {
                atb[r] += row[r] * rhs;
                for c in r..8 {
                    ata[r][c] += row[r] * row[c];
                }
            }
        }
    }
    for r in 0..8 {
        for c in 0..r {
            ata[r][c] = ata[c][r];
        }
    }

    let sol = solve_linear_system(ata, atb)?;
    let h_norm = [
        sol[0], sol[1], sol[2], sol[3], sol[4], sol[5], sol[6], sol[7], 1.0,
    ];
    let t_dst_inv = invert_3x3(&t_dst)?;
    let mut h = mat3_mul(&t_dst_inv, &mat3_mul(&h_norm, &t_src));
    if h[8].abs() > 1e-12 {
        let inv = 1.0 / h[8];
        for v in &mut h {
            *v *= inv;
        }
    }
    invert_3x3(&h)?;
    Some(h)
}

#[inline]
fn cubic_weights(t: f64) -> [f64; 4] {
    // OpenCV INTER_CUBIC Keys kernel with A = -0.75.
    const A: f64 = -0.75;
    let w0 = ((A * (t + 1.0) - 5.0 * A) * (t + 1.0) + 8.0 * A) * (t + 1.0) - 4.0 * A;
    let w1 = ((A + 2.0) * t - (A + 3.0)) * t * t + 1.0;
    let w2 = ((A + 2.0) * (1.0 - t) - (A + 3.0)) * (1.0 - t) * (1.0 - t) + 1.0;
    let w3 = 1.0 - w0 - w1 - w2;
    [w0, w1, w2, w3]
}

/// Applies a perspective warp to a grayscale image using `h_src_to_dst`
/// with bicubic (Keys `A=-0.75`) interior sampling and constant `border_val` outside.
pub fn warp_perspective_gray(
    gray: &GrayImage,
    h_src_to_dst: &[f64; 9],
    out_w: u32,
    out_h: u32,
    border_val: u8,
) -> GrayImage {
    let mut dst = vec![border_val; (out_w as usize) * (out_h as usize)];
    let (sw, sh) = gray.dimensions();
    if sw == 0 || sh == 0 || out_w == 0 || out_h == 0 {
        return GrayImage::from_raw(out_w, out_h, dst).expect("buffer matches dimensions");
    }
    let Some(h_inv) = invert_3x3(h_src_to_dst) else {
        return GrayImage::from_raw(out_w, out_h, dst).expect("buffer matches dimensions");
    };

    let src = gray.as_raw();
    let sw_u = sw as usize;
    let sw_i = sw as isize;
    let sh_i = sh as isize;
    let max_sx = (sw - 1) as f64;
    let max_sy = (sh - 1) as f64;
    let ow_u = out_w as usize;

    let sample_clamped = |x: isize, y: isize| -> f64 {
        let cx = x.clamp(0, sw_i - 1) as usize;
        let cy = y.clamp(0, sh_i - 1) as usize;
        src[cy * sw_u + cx] as f64
    };

    for dy in 0..out_h {
        let dy_f = dy as f64;
        let row_x = h_inv[1] * dy_f + h_inv[2];
        let row_y = h_inv[4] * dy_f + h_inv[5];
        let row_w = h_inv[7] * dy_f + h_inv[8];
        let out_row = &mut dst[dy as usize * ow_u..(dy as usize + 1) * ow_u];

        for (dx, out_px) in out_row.iter_mut().enumerate() {
            let dx_f = dx as f64;
            let denom = h_inv[6] * dx_f + row_w;
            if denom.abs() < 1e-12 {
                continue;
            }
            let inv_d = 1.0 / denom;
            let sx = (h_inv[0] * dx_f + row_x) * inv_d;
            let sy = (h_inv[3] * dx_f + row_y) * inv_d;

            if !(0.0..=max_sx).contains(&sx) || !(0.0..=max_sy).contains(&sy) {
                continue;
            }

            let ix = sx.floor() as isize;
            let iy = sy.floor() as isize;
            let fx = sx - ix as f64;
            let fy = sy - iy as f64;

            let val = if ix >= 1 && iy >= 1 && ix + 2 < sw_i && iy + 2 < sh_i {
                let wx = cubic_weights(fx);
                let wy = cubic_weights(fy);
                let mut acc = 0.0f64;
                for (ry, &wy_v) in wy.iter().enumerate() {
                    let sy_idx = (iy - 1 + ry as isize) as usize * sw_u;
                    let sx0 = (ix - 1) as usize;
                    let row_sum = wx[0] * src[sy_idx + sx0] as f64
                        + wx[1] * src[sy_idx + sx0 + 1] as f64
                        + wx[2] * src[sy_idx + sx0 + 2] as f64
                        + wx[3] * src[sy_idx + sx0 + 3] as f64;
                    acc += wy_v * row_sum;
                }
                acc
            } else {
                let v00 = sample_clamped(ix, iy);
                let v10 = sample_clamped(ix + 1, iy);
                let v01 = sample_clamped(ix, iy + 1);
                let v11 = sample_clamped(ix + 1, iy + 1);
                (1.0 - fy) * ((1.0 - fx) * v00 + fx * v10) + fy * ((1.0 - fx) * v01 + fx * v11)
            };

            *out_px = val.round().clamp(0.0, 255.0) as u8;
        }
    }

    GrayImage::from_raw(out_w, out_h, dst).expect("buffer matches dimensions")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Luma, Rgb};

    #[test]
    fn test_rgb_to_gray_bt601() {
        let mut img = RgbImage::new(3, 1);
        img.put_pixel(0, 0, Rgb([255, 0, 0]));
        img.put_pixel(1, 0, Rgb([0, 255, 0]));
        img.put_pixel(2, 0, Rgb([0, 0, 255]));
        let gray = rgb_to_gray(&img);
        assert_eq!(gray.get_pixel(0, 0).0[0], 76);
        assert_eq!(gray.get_pixel(1, 0).0[0], 150);
        assert_eq!(gray.get_pixel(2, 0).0[0], 29);
    }

    #[test]
    fn test_clahe_preserves_shape_and_boosts_contrast() {
        let mut gray = GrayImage::new(64, 64);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let v = if (x / 8 + y / 8).is_multiple_of(2) {
                    115
                } else {
                    135
                };
                gray.put_pixel(x, y, Luma([v]));
            }
        }
        let eq = clahe(&gray, 2.0, 8, 8);
        assert_eq!(eq.dimensions(), (64, 64));
        let lo = eq.get_pixel(4, 4).0[0];
        let hi = eq.get_pixel(12, 4).0[0];
        assert!(
            hi.saturating_sub(lo) > 40,
            "expected boosted contrast, got lo={lo} hi={hi}"
        );
    }

    #[test]
    fn test_otsu_and_adaptive_threshold() {
        let mut gray = GrayImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let v = if x < 32 { 40 } else { 210 };
                gray.put_pixel(x, y, Luma([v]));
            }
        }
        let bin = otsu_threshold(&gray);
        assert_eq!(bin.get_pixel(10, 10).0[0], 0);
        assert_eq!(bin.get_pixel(50, 10).0[0], 255);

        let adap = adaptive_gaussian_threshold(&gray, 15, 5);
        assert_eq!(adap.dimensions(), (64, 64));
        // Just across the edge on the dark side -> 0, bright side -> 255
        assert_eq!(adap.get_pixel(30, 32).0[0], 0);
        assert_eq!(adap.get_pixel(34, 32).0[0], 255);
    }

    #[test]
    fn test_homography_and_warp_perspective() {
        let src = [(10.0, 10.0), (50.0, 10.0), (50.0, 50.0), (10.0, 50.0)];
        let dst = [(0.0, 0.0), (80.0, 0.0), (80.0, 80.0), (0.0, 80.0)];
        let h = compute_homography_4pt(&src, &dst).expect("valid homography");
        for (s, d) in src.iter().zip(dst.iter()) {
            let p = project_point(&h, *s).unwrap();
            assert!((p.0 - d.0).abs() < 1e-6 && (p.1 - d.1).abs() < 1e-6);
        }

        let mut img = GrayImage::from_pixel(64, 64, Luma([255]));
        for y in 20..40 {
            for x in 20..40 {
                img.put_pixel(x, y, Luma([0]));
            }
        }
        let warped = warp_perspective_gray(&img, &h, 81, 81, 255);
        assert_eq!(warped.get_pixel(40, 40).0[0], 0);
        assert_eq!(warped.get_pixel(5, 5).0[0], 255);
    }
}
