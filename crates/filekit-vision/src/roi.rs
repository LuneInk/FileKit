//! Region-of-interest (ROI) helpers and 2D polygon geometry utilities.

use image::{imageops, RgbImage};
use serde::{Deserialize, Serialize};

/// Axis-aligned integer rectangle in pixel coordinates `(x, y, w, h)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Roi {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Roi {
    #[inline]
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn from_tuple(t: (i32, i32, i32, i32)) -> Self {
        Self {
            x: t.0,
            y: t.1,
            w: t.2,
            h: t.3,
        }
    }

    #[inline]
    pub const fn as_array(self) -> [i32; 4] {
        [self.x, self.y, self.w, self.h]
    }

    pub(crate) fn fits(self, (width, height): (u32, u32)) -> bool {
        self.x >= 0
            && self.y >= 0
            && self.w > 0
            && self.h > 0
            && self.x as u32 + self.w as u32 <= width
            && self.y as u32 + self.h as u32 <= height
    }
}

/// Crops `img` to `roi` (clamped safely to image bounds).
///
/// A missing or empty rectangle returns a clone. The scan pipeline first
/// validates user selections so an invalid rectangle cannot reach this path.
pub fn apply_roi(img: &RgbImage, roi: Option<Roi>) -> RgbImage {
    let Some(r) = roi else {
        return img.clone();
    };
    if r.w <= 0 || r.h <= 0 {
        return img.clone();
    }
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return img.clone();
    }
    let max_x = (width as i32).saturating_sub(1);
    let max_y = (height as i32).saturating_sub(1);
    let x = r.x.clamp(0, max_x);
    let y = r.y.clamp(0, max_y);
    let w = r.w.clamp(1, width as i32 - x);
    let h = r.h.clamp(1, height as i32 - y);
    imageops::crop_imm(img, x as u32, y as u32, w as u32, h as u32).to_image()
}

/// Scales `roi` proportionally from `src` dimensions to `dst` dimensions.
pub fn scale_roi(roi: Roi, src: (u32, u32), dst: (u32, u32)) -> Option<Roi> {
    let (src_w, src_h) = src;
    let (dst_w, dst_h) = dst;
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let sx = dst_w as f64 / src_w as f64;
    let sy = dst_h as f64 / src_h as f64;
    // Map the edges independently. Rounding the origin and the size can add
    // a pixel outside the selection at a fractional scale.
    let x = (roi.x as f64 * sx).round() as i32;
    let y = (roi.y as f64 * sy).round() as i32;
    let right = ((roi.x as f64 + roi.w as f64) * sx).round() as i32;
    let bottom = ((roi.y as f64 + roi.h as f64) * sy).round() as i32;
    Some(Roi::new(
        x,
        y,
        right.saturating_sub(x),
        bottom.saturating_sub(y),
    ))
}

/// Expands `roi` symmetrically by `pad_ratio` of its width/height, clamped to `dst`.
pub fn expand_roi(roi: Roi, dst: (u32, u32), pad_ratio: f64) -> Roi {
    let (dst_w, dst_h) = dst;
    if dst_w == 0
        || dst_h == 0
        || roi.w <= 0
        || roi.h <= 0
        || !pad_ratio.is_finite()
        || pad_ratio <= 0.0
    {
        return roi;
    }
    let pad_w = (roi.w as f64 * pad_ratio).round() as i32;
    let pad_h = (roi.h as f64 * pad_ratio).round() as i32;
    // Clip each side independently. Padding lost against the left/top edge
    // must not move the opposite edge further outside the selected area.
    let x2 = roi.x.saturating_sub(pad_w).max(0);
    let y2 = roi.y.saturating_sub(pad_h).max(0);
    let right = roi.x.saturating_add(roi.w).saturating_add(pad_w);
    let bottom = roi.y.saturating_add(roi.h).saturating_add(pad_h);
    let w2 = right.min(dst_w as i32).saturating_sub(x2);
    let h2 = bottom.min(dst_h as i32).saturating_sub(y2);
    if w2 <= 0 || h2 <= 0 {
        return roi;
    }
    Roi {
        x: x2,
        y: y2,
        w: w2,
        h: h2,
    }
}

#[inline]
fn cross(o: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// Computes the 2D convex hull of `points` using Andrew's monotone chain algorithm.
///
/// Returned vertices are in counter-clockwise order without duplicating the start vertex.
pub fn convex_hull(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut pts: Vec<(f64, f64)> = points
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    if pts.len() <= 1 {
        return pts;
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    pts.dedup_by(|a, b| (a.0 - b.0).abs() <= 1e-12 && (a.1 - b.1).abs() <= 1e-12);
    if pts.len() <= 2 {
        return pts;
    }

    let mut lower: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }

    let mut upper: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }

    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Computes the unsigned area of a simple polygon using the shoelace formula.
pub fn polygon_area(points: &[(f64, f64)]) -> f64 {
    let n = points.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for i in 0..n {
        let (x1, y1) = points[i];
        let (x2, y2) = points[(i + 1) % n];
        sum += x1 * y2 - x2 * y1;
    }
    0.5 * sum.abs()
}

/// Computes the closed perimeter of a polygon.
pub fn polygon_perimeter(points: &[(f64, f64)]) -> f64 {
    let n = points.len();
    if n < 2 {
        return 0.0;
    }
    let mut total = 0.0f64;
    for i in 0..n {
        let (x1, y1) = points[i];
        let (x2, y2) = points[(i + 1) % n];
        total += (x2 - x1).hypot(y2 - y1);
    }
    total
}

/// Returns `true` iff the 4 ordered vertices form a strictly convex, non-degenerate quadrilateral.
pub fn is_convex_quad(pts: &[(f64, f64); 4]) -> bool {
    if pts.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
        return false;
    }
    let mut sign = 0.0f64;
    for i in 0..4 {
        let a = pts[i];
        let b = pts[(i + 1) % 4];
        let c = pts[(i + 2) % 4];
        let z = cross(a, b, c);
        if z.abs() <= 1e-9 {
            return false;
        }
        if sign == 0.0 {
            sign = z;
        } else if (z > 0.0) != (sign > 0.0) {
            return false;
        }
    }
    true
}

/// Computes the axis-aligned bounding box `(min_x, min_y, width, height)` of finite points.
pub fn bounding_rect_f64(points: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut found = false;
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            continue;
        }
        found = true;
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
    if !found {
        return None;
    }
    Some((min_x, min_y, max_x - min_x, max_y - min_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn test_roi_apply_scale_expand() {
        let mut img = RgbImage::from_pixel(100, 80, Rgb([10, 20, 30]));
        img.put_pixel(15, 25, Rgb([200, 100, 50]));

        let cropped = apply_roi(&img, Some(Roi::new(10, 20, 30, 40)));
        assert_eq!(cropped.dimensions(), (30, 40));
        assert_eq!(*cropped.get_pixel(5, 5), Rgb([200, 100, 50]));

        // Clamped out-of-bounds ROI
        let clamped = apply_roi(&img, Some(Roi::new(-5, 70, 200, 50)));
        assert_eq!(clamped.dimensions(), (100, 10));

        // Invalid / None ROI returns original size
        assert_eq!(apply_roi(&img, None).dimensions(), (100, 80));
        assert_eq!(
            apply_roi(&img, Some(Roi::new(0, 0, 0, 10))).dimensions(),
            (100, 80)
        );

        let scaled = scale_roi(Roi::new(10, 20, 40, 30), (100, 200), (200, 400)).unwrap();
        assert_eq!(scaled, Roi::new(20, 40, 80, 60));
        assert!(scale_roi(Roi::new(0, 0, 10, 10), (0, 100), (100, 100)).is_none());

        let expanded = expand_roi(Roi::new(10, 10, 20, 20), (100, 100), 0.5);
        assert_eq!(expanded, Roi::new(0, 0, 40, 40));
    }

    #[test]
    fn clipping_at_one_edge_does_not_add_pixels_to_the_other() {
        assert_eq!(
            expand_roi(Roi::new(0, 5, 40, 20), (100, 100), 0.45),
            Roi::new(0, 0, 58, 34)
        );
        assert_eq!(
            expand_roi(Roi::new(60, 75, 40, 20), (100, 100), 0.45),
            Roi::new(42, 66, 58, 34)
        );
        assert_eq!(
            scale_roi(Roi::new(1, 1, 1, 1), (2, 2), (3, 3)),
            Some(Roi::new(2, 2, 1, 1))
        );
        assert!(!Roi::new(1, 1, 0, 1).fits((3, 3)));
        assert!(!Roi::new(i32::MAX, 0, i32::MAX, 1).fits((100, 100)));
    }

    #[test]
    fn test_convex_hull_area_perimeter_and_quad() {
        let pts = vec![
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (5.0, 5.0),
            (5.0, 0.0),
        ];
        let hull = convex_hull(&pts);
        assert_eq!(hull.len(), 4);
        assert!((polygon_area(&hull) - 100.0).abs() < 1e-9);
        assert!((polygon_perimeter(&hull) - 40.0).abs() < 1e-9);

        assert!(is_convex_quad(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0)
        ]));
        // Bowtie (self-intersecting) is NOT convex
        assert!(!is_convex_quad(&[
            (0.0, 0.0),
            (10.0, 10.0),
            (10.0, 0.0),
            (0.0, 10.0)
        ]));
        // Concave dart is NOT convex
        assert!(!is_convex_quad(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (2.0, 2.0),
            (0.0, 10.0)
        ]));
    }
}
