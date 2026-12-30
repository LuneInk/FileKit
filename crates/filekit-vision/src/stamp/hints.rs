//! Advisory geometry only. These checks never promote a contour to a marker.
use filekit_core::scan_types::SuspectReason;
use image::RgbImage;
use std::f64::consts::TAU;

type Bounds = [usize; 4];

#[derive(Default)]
pub(super) struct InkBounds {
    pub red: Option<Bounds>,
    bands: Vec<Bounds>,
}

fn extend(a: &mut Bounds, b: Bounds) {
    a[0] = a[0].min(b[0]);
    a[1] = a[1].min(b[1]);
    a[2] = a[2].max(b[2]);
    a[3] = a[3].max(b[3]);
}

impl InkBounds {
    /// Preserve the original red mask's global bounds. Group the advisory
    /// ink by scan lines so a distant red header cannot swallow a faint seal.
    pub fn from_rows(rows: Vec<(Option<Bounds>, Bounds)>, height: usize) -> Self {
        let mut result = Self::default();
        let gap = (height / 400).clamp(1, 8);
        for (red, row) in rows {
            if let Some(ink) = red {
                extend(result.red.get_or_insert(ink), ink);
            }
            match result.bands.last_mut() {
                Some(band) if row[1] <= band[3] + gap => extend(band, row),
                _ => result.bands.push(row),
            }
        }
        result
    }

    /// Inspect original ink before the opening filter can erase thin strokes.
    pub fn weak_hint(&self, img: &RgbImage, area: f64) -> Option<SuspectReason> {
        self.bands
            .iter()
            .any(|&band| hollow_ring(img, band, area))
            .then_some(SuspectReason::StampWeak)
    }
}

#[inline]
pub(super) fn reddish(r: u8, g: u8, b: u8) -> bool {
    r >= 100 && r.saturating_sub(g.max(b)) >= 26 && g.abs_diff(b) <= 36
}

/// Test radial coverage on a bounded grid. A red word, check mark or
/// solid dot should not generate an alert just because it is light red.
fn hollow_ring(img: &RgbImage, [x0, y0, x1, y1]: Bounds, area: f64) -> bool {
    let (w, h) = (x1 - x0, y1 - y0);
    if w.min(h) < 14
        || w.max(h) as f64 > w.min(h) as f64 * 1.7
        || !(0.00030..=0.12).contains(&((w * h) as f64 / area))
    {
        return false;
    }
    let step = w.max(h).div_ceil(256);
    let mut sectors: u16 = 0;
    let mut ink = 0;
    let mut outside = 0;
    for y in (y0..y1).step_by(step) {
        let dy = (2 * (y - y0) + 1) as f64 / h as f64 - 1.;
        for x in (x0..x1).step_by(step) {
            let [r, g, b] = img.get_pixel(x as u32, y as u32).0;
            if !reddish(r, g, b) {
                continue;
            }
            let dx = (2 * (x - x0) + 1) as f64 / w as f64 - 1.;
            let radius2 = dx * dx + dy * dy;
            ink += 1;
            if radius2 > 1.18 {
                outside += 1;
            } else if radius2 >= 0.62 {
                let angle = dy.atan2(dx).rem_euclid(TAU);
                sectors |= 1 << ((angle * 16. / TAU) as u32).min(15);
            }
        }
    }
    let fill = ink as f64 / (w.div_ceil(step) * h.div_ceil(step)) as f64;
    sectors.count_ones() >= 13 && outside * 10 < ink && (0.035..=0.60).contains(&fill)
}

/// A red frame can pass the seal tests. Use the longest hull edge as
/// an axis so a few degrees of scan skew do not hide the rectangle.
pub(super) fn rectangular(area: f64, hull: &[(f64, f64)]) -> bool {
    let mut axis = (0., 0.);
    let mut squared_length = 0.;
    for (&(x, y), &(u, v)) in hull.iter().zip(hull.iter().cycle().skip(1)) {
        let (dx, dy) = (u - x, v - y);
        let length = dx * dx + dy * dy;
        if length > squared_length {
            squared_length = length;
            axis = (dx, dy);
        }
    }
    if squared_length == 0. {
        return false;
    }
    let mut lo = (f64::INFINITY, f64::INFINITY);
    let mut hi = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(x, y) in hull {
        let (a, b) = (axis.0 * x + axis.1 * y, axis.0 * y - axis.1 * x);
        lo = (lo.0.min(a), lo.1.min(b));
        hi = (hi.0.max(a), hi.1.max(b));
    }
    let box_area = (hi.0 - lo.0) * (hi.1 - lo.1) / squared_length;
    box_area > 0. && area >= 0.94 * box_area
}
