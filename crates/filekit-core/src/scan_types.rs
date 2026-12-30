//! Scan review metadata shared by the worker and persisted workspaces.
//! Only page numbers, bounded reason codes and geometry belong in these records.
use serde::{Deserialize, Serialize};

/// Advisory only. Neither the checkpoint nor an editable review contains the
/// decoded content of the barcode. A hint never creates a split by itself.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SuspectReason {
    QrUndecoded,
    StampBorderline,
    StampWeak,
    StampFrame,
    FeatureBorderline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SuspectPage {
    pub page_index: usize,
    pub reason: SuspectReason,
}

/// Older checkpoints have no hints. New records must be monotonic, with
/// at most one hint per scanned page, including across incremental writes.
pub fn read_suspects<'de>(
    raw: impl serde::Deserializer<'de>,
    range: std::ops::Range<usize>,
) -> Option<Vec<SuspectPage>> {
    let pages = Option::<Vec<SuspectPage>>::deserialize(raw)
        .ok()?
        .unwrap_or_default();
    (pages.len() <= range.len()
        && pages.iter().all(|p| range.contains(&p.page_index))
        && pages
            .windows(2)
            .all(|pair| pair[0].page_index < pair[1].page_index))
    .then_some(pages)
}

/// Pages in a reviewed export must cover the source exactly once and in
/// order, except for the explicitly excluded markers. Validate in one pass
/// without allocating a second page list for large scans.
pub fn review_pages(total: usize, excluded: &[usize]) -> Option<impl Iterator<Item = usize> + '_> {
    if excluded.last().is_some_and(|&p| p >= total)
        || excluded.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return None;
    }
    let mut skipped = excluded.iter().copied().peekable();
    Some((0..total).filter(move |page| skipped.next_if_eq(page).is_none()))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum DetectorKind {
    Stamp,
    Qrcode,
    Feature,
}

impl DetectorKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stamp => "印章",
            Self::Qrcode => "二维码",
            Self::Feature => "特征点",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MarkerHit {
    pub kind: DetectorKind,
    /// [left, top, width, height] as fractions of the full page, even for a cropped scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bbox: Option<[f64; 4]>,
}

impl MarkerHit {
    pub fn is_valid(&self) -> bool {
        let Some([x, y, w, h]) = self.bbox else {
            return true;
        };
        // Tolerate small rounding errors in coordinates saved by the renderer.
        let in_bounds = |start: f64, length: f64| {
            (0.0..1.0).contains(&start) && length > 0. && length <= 1. && start + length <= 1.000001
        };
        in_bounds(x, w) && in_bounds(y, h)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MarkerEvidence {
    pub page_index: usize,
    pub hits: Vec<MarkerHit>,
}

impl MarkerEvidence {
    /// A manual correction can remove a marker without deleting its evidence.
    /// Only automatic scan checkpoints require membership in the marker list.
    pub fn is_valid(&self, total: usize) -> bool {
        self.page_index < total
            && (1..=3).contains(&self.hits.len())
            && self.hits.iter().enumerate().all(|(index, hit)| {
                hit.is_valid()
                    && !self.hits[..index]
                        .iter()
                        .any(|prior| prior.kind == hit.kind)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_keeps_every_nonexcluded_page_in_order() {
        assert_eq!(
            review_pages(6, &[0, 2, 4, 5]).unwrap().collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(review_pages(3, &[]).unwrap().count(), 3);
        assert_eq!(review_pages(2, &[0, 1]).unwrap().count(), 0);
        for invalid in [&[2, 2][..], &[3, 1], &[0, 6]] {
            assert!(review_pages(6, invalid).is_none());
        }
    }

    #[test]
    fn evidence_requires_real_pages_and_distinct_valid_hits() {
        let hit = MarkerHit {
            kind: DetectorKind::Stamp,
            bbox: Some([0., 0., 1., 1.]),
        };
        let mut item = MarkerEvidence {
            page_index: 4,
            hits: vec![hit.clone()],
        };
        assert!(item.is_valid(5));
        assert!(!item.is_valid(4));
        item.hits.push(hit);
        assert!(!item.is_valid(5));
        item.hits[1].kind = DetectorKind::Qrcode;
        assert!(item.is_valid(5));
        for invalid in [
            [0., 0., f64::NAN, 1.],
            [1., 0., 0.1, 0.2],
            [0., 0., 0., 1.],
            [0., 0.9, 0.2, 0.11],
            [0., -0.1, 0.5, 0.4],
        ] {
            item.hits[1].bbox = Some(invalid);
            assert!(!item.is_valid(5));
        }
        item.hits[1].bbox = None;
        assert!(item.is_valid(5));
        item.hits.clear();
        assert!(!item.is_valid(5));
    }
}
