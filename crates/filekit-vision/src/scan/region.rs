//! ROI coordinates are expressed in reference pixels. Matching works on a
//! cropped view, but evidence always uses normalized full-page coordinates.
use crate::{apply_roi, expand_roi, scale_roi, Roi};
use filekit_pdf::{error, Result};
use image::{GrayImage, RgbImage};
use serde_json::Value;
use std::{borrow::Cow, sync::OnceLock};

#[derive(Clone, Copy)]
pub(super) struct Selection {
    rectangle: Roi,
    base: (u32, u32),
    strict: bool,
}

impl Selection {
    pub(super) fn new(rectangle: Roi, base: (u32, u32), strict: bool) -> Result<Self> {
        if !rectangle.fits(base) {
            return Err(error("框选区域超出了参考文件，请重新框选"));
        }
        Ok(Self {
            rectangle,
            base,
            strict,
        })
    }

    pub(super) fn parse(value: &Value) -> Result<Roi> {
        let [x, y, w, h]: [i32; 4] = serde_json::from_value(value.clone())
            .map_err(|_| error("请框选有效区域，或关闭区域限制"))?;
        let rect = Roi::new(x, y, w, h);
        if !rect.fits((1_000_000, 1_000_000)) {
            return Err(error("框选区域无效，请重新框选"));
        }
        Ok(rect)
    }

    fn scaled(self, dimensions: (u32, u32), allow_margin: bool) -> Result<Roi> {
        let rect = scale_roi(self.rectangle, self.base, dimensions)
            .filter(|rect| rect.fits(dimensions))
            .ok_or_else(|| error("框选区域过小，请扩大选区或提高扫描 DPI"))?;
        // Feature templates always use the exact selection in both images.
        Ok(if allow_margin && !self.strict {
            expand_roi(rect, dimensions, 0.45)
        } else {
            rect
        })
    }
}

pub(super) struct PageView<'a> {
    pub image: Cow<'a, RgbImage>,
    gray: OnceLock<GrayImage>,
    origin: (i32, i32),
    page: (u32, u32),
}

impl<'a> PageView<'a> {
    pub(super) fn new(
        page: &'a RgbImage,
        region: Option<Selection>,
        allow_margin: bool,
    ) -> Result<Self> {
        let dimensions = page.dimensions();
        let Some(selection) = region else {
            return Ok(Self {
                image: Cow::Borrowed(page),
                gray: OnceLock::new(),
                origin: (0, 0),
                page: dimensions,
            });
        };
        let rect = selection.scaled(dimensions, allow_margin)?;
        let image = if (rect.w as u32, rect.h as u32) == dimensions {
            Cow::Borrowed(page)
        } else {
            Cow::Owned(apply_roi(page, Some(rect)))
        };
        Ok(Self {
            image,
            gray: OnceLock::new(),
            origin: (rect.x, rect.y),
            page: dimensions,
        })
    }

    /// Only the region actually used by a detector can share its luminance.
    /// A stricter feature selection and each DPI retry get distinct views.
    pub(super) fn gray(&self, gpu: Option<&crate::accelerator::Gpu>) -> &GrayImage {
        self.gray.get_or_init(|| super::gray(&self.image, gpu))
    }

    pub(super) fn normalized_box(
        &self,
        (x, y, w, h): crate::qr::NormalizedBox,
    ) -> Option<[f64; 4]> {
        let width = self.image.width() as f64;
        let height = self.image.height() as f64;
        self.pixel_box([x * width, y * height, w * width, h * height])
    }

    pub(super) fn pixel_box(&self, [x, y, w, h]: [f64; 4]) -> Option<[f64; 4]> {
        if ![x, y, w, h].iter().all(|f| f.is_finite()) || self.page.0 == 0 || self.page.1 == 0 {
            return None;
        }
        let nx = |v: f64| {
            (self.origin.0 as f64 + v.clamp(0., self.image.width() as f64)) / self.page.0 as f64
        };
        let ny = |v: f64| {
            (self.origin.1 as f64 + v.clamp(0., self.image.height() as f64)) / self.page.1 as f64
        };
        let (left, top) = (nx(x), ny(y));
        let (width, height) = (nx(x + w) - left, ny(y + h) - top);
        (width > 0. && height > 0.).then_some([left, top, width, height])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invalid_or_zero_sized_selection_never_expands_to_a_full_page() {
        for v in [
            Value::Null,
            json!([]),
            json!([0, 0, 0, 12]),
            json!([1, -1, 12, 5]),
            json!([0, 1, 2, 3, 4]),
        ] {
            assert!(Selection::parse(&v).is_err());
        }
        let page = RgbImage::new(80, 100);
        assert!(Selection::new(Roi::new(78, 92, 4, 8), page.dimensions(), true).is_err());
        let tiny = Selection::new(Roi::new(0, 0, 1, 1), (1000, 1000), true).unwrap();
        assert!(PageView::new(&page, Some(tiny), false).is_err());
    }

    #[test]
    fn bounded_detection_boxes_map_from_crop_to_whole_page() {
        let page = RgbImage::new(200, 400);
        let selection = Selection::new(Roi::new(25, 50, 50, 100), (100, 200), true).unwrap();
        let region = PageView::new(&page, Some(selection), true).unwrap();
        assert_eq!(region.image.dimensions(), (100, 200));
        assert!(region.gray.get().is_none());
        assert!(std::ptr::eq(region.gray(None), region.gray(None)));
        assert_eq!(
            region.normalized_box((0.25, 0.5, 0.5, 0.25)),
            Some([0.375, 0.5, 0.25, 0.125])
        );
        assert_eq!(
            region.pixel_box([-2., 50., 52., 180.]),
            Some([0.25, 0.375, 0.25, 0.375])
        );
        assert_eq!(region.pixel_box([100., 140., 20., 20.]), None);
    }
}
