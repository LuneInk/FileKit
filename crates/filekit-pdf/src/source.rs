use super::*;
use filekit_core::{
    assets::asset,
    budget::{check_memory, MIB},
};
use filekit_security::{
    MAX_INPUT_PDF_FILE_SIZE, MAX_REFERENCE_IMAGE_FILE_SIZE, MAX_SCAN_PDF_FILE_SIZE,
};
use image::RgbImage;
use pdfium_render::prelude::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::OnceLock};

pub fn pdfium() -> Result<&'static Pdfium> {
    static LIB: OnceLock<Result<Pdfium>> = OnceLock::new();
    LIB.get_or_init(|| {
        let bindings = Pdfium::bind_to_library(asset("native/pdfium.dll")?).map_err(error)?;
        Ok(Pdfium::new(bindings))
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub struct Source {
    pub data: Vec<u8>,
    pub size: u64,
    pub signature: String,
    pub image: bool,
    pub count: usize,
}

pub fn first_page_text(bytes: &[u8]) -> Option<String> {
    let doc = pdfium().ok()?.load_pdf_from_byte_slice(bytes, None).ok()?;
    let page = doc.pages().get(0).ok()?;
    let text = page.text().ok()?.all();
    Some(text)
}

pub fn document_title(bytes: &[u8]) -> Option<String> {
    let doc = pdfium().ok()?.load_pdf_from_byte_slice(bytes, None).ok()?;
    let tag = doc.metadata().get(PdfDocumentMetadataTagType::Title)?;
    let trimmed = tag.value().trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Load one authorized input and verify the exact bytes that the decoder
/// will consume. Reference previews use the same identity as PDF tools.
pub fn read_snapshot(
    path: &str,
    expected: Option<&str>,
    guard: &InputGuard,
    ctl: &dyn CancelCheck,
) -> Result<(Vec<u8>, String)> {
    snapshot_with_limit(path, expected, guard, ctl, MAX_INPUT_PDF_FILE_SIZE)
}

/// Verify a selected reference before reusing a reviewed plan. The size
/// ceiling must match acquisition and verification of a scan source.
pub fn verify_reference(
    path: &str,
    expected: &str,
    guard: &InputGuard,
    ctl: &dyn CancelCheck,
) -> Result<()> {
    let mut hash = Sha256::new();
    let limit = if is_pdf(path) {
        MAX_SCAN_PDF_FILE_SIZE
    } else {
        MAX_REFERENCE_IMAGE_FILE_SIZE
    };
    ctl.check()?;
    guard.visit_input_chunks(path, limit, |chunk| {
        ctl.check()?;
        hash.update(chunk);
        Ok(())
    })?;
    check_signature(hash, Some(expected))?;
    ctl.check()
}

fn snapshot_with_limit(
    path: &str,
    expected: Option<&str>,
    guard: &InputGuard,
    ctl: &dyn CancelCheck,
    pdf_limit: u64,
) -> Result<(Vec<u8>, String)> {
    ctl.check()?;
    let limit = if is_pdf(path) {
        pdf_limit
    } else {
        MAX_REFERENCE_IMAGE_FILE_SIZE
    };
    let mut hash = Sha256::new();
    let data = guard.read_input_chunks(path, limit, |chunk| {
        ctl.check()?;
        hash.update(chunk);
        Ok(())
    })?;
    let signature = check_signature(hash, expected)?;
    ctl.check()?;
    Ok((data, signature))
}

fn check_signature(hash: Sha256, expected: Option<&str>) -> Result<String> {
    let signature = hex::encode(hash.finalize());
    if expected.is_some_and(|s| s != signature) {
        return Err(error("输入文件已发生变化，请重新载入后复核"));
    }
    Ok(signature)
}

fn is_pdf(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

impl Source {
    pub fn open(
        path: &str,
        expected: Option<&str>,
        guard: &InputGuard,
        ctl: &dyn CancelCheck,
    ) -> Result<Self> {
        Self::open_with_limit(path, expected, guard, ctl, MAX_INPUT_PDF_FILE_SIZE)
    }

    pub fn open_scan(
        path: &str,
        expected: Option<&str>,
        guard: &InputGuard,
        ctl: &dyn CancelCheck,
    ) -> Result<Self> {
        Self::open_with_limit(path, expected, guard, ctl, MAX_SCAN_PDF_FILE_SIZE)
    }

    fn open_with_limit(
        path: &str,
        expected: Option<&str>,
        guard: &InputGuard,
        ctl: &dyn CancelCheck,
        pdf_limit: u64,
    ) -> Result<Self> {
        let image = !is_pdf(path);
        let (data, signature) = snapshot_with_limit(path, expected, guard, ctl, pdf_limit)?;
        let size = data.len() as u64;
        let data = if image {
            images::make_pdf(&data, ctl)?
        } else {
            data
        };
        let mut src = Self {
            data,
            size,
            signature,
            image,
            count: 0,
        };
        let count = src.document()?.pages().len() as usize;
        src.count = count;
        if !(1..=MAX_SOURCE_PAGES).contains(&src.count) {
            return Err(error("文件页数须在 1–10000 之间"));
        }
        Ok(src)
    }

    pub fn document(&self) -> Result<PdfDocument<'_>> {
        pdfium()?
            .load_pdf_from_byte_slice(&self.data, None)
            .map_err(|e| error(format!("PDF 无法读取，请检查文件是否损坏或已加密 ({e})")))
    }

    pub fn structure(&self) -> Result<lopdf::Document> {
        if self.size > MAX_INPUT_PDF_FILE_SIZE {
            check_memory(self.size + 128 * MIB, None)?;
        }
        let mut doc = lopdf::Document::load_mem(&self.data).map_err(error)?;
        if doc.is_encrypted() && doc.decrypt("").is_err() {
            return Err(error("PDF 已加密，请先解密"));
        }
        if doc.get_pages().len() != self.count {
            return Err(error("PDF 页面结构不一致，已停止输出"));
        }
        Ok(doc)
    }

    pub fn describe(&self, path: &str, compact: bool, ctl: &dyn CancelCheck) -> Result<Value> {
        let mut pages = vec![];
        if !compact {
            let doc = self.document()?;
            for idx in 0..self.count {
                ctl.check()?;
                let page = doc.pages().get(idx as i32).map_err(error)?;
                let (w, h) = dimensions(&page)?;
                pages.push(json!({"index":idx,"width":w,"height":h,"rotation":rotation(&page)}));
            }
        }
        Ok(
            json!({"path":path,"name":Path::new(path).file_name().unwrap_or_default().to_string_lossy(),
            "size":self.size,"kind":if self.image {"image"}else{"pdf"},"page_count":self.count,"signature":self.signature,"pages":pages}),
        )
    }
}

pub fn dimensions(page: &PdfPage<'_>) -> Result<(f32, f32)> {
    let (w, h) = (page.width().value, page.height().value);
    if w <= 0. || h <= 0. || !(w * h).is_finite() {
        return Err(error("页面尺寸无效"));
    }
    Ok((w, h))
}

pub fn rotation(page: &PdfPage<'_>) -> i64 {
    page.rotation()
        .map(|r| r.as_degrees() as i64)
        .unwrap_or_default()
        .rem_euclid(360)
}

pub fn render_size(page: &PdfPage<'_>, dpi: usize, max_edge: Option<u32>) -> Result<(i32, i32)> {
    let (w, h) = dimensions(page)?;
    let mut scale = (dpi as f32 / 72.).min((MAX_PIXELS as f32 / (w * h)).sqrt());
    scale = scale.min((max_edge.unwrap_or(32_768) as f32) / w.max(h));
    let (x, y) = (
        (scale * w).floor().max(1.) as i32,
        (scale * h).floor().max(1.) as i32,
    );
    if x as u64 * y as u64 > MAX_PIXELS {
        return Err(error("页面渲染尺寸过大"));
    }
    Ok((x, y))
}

/// Scans consume RGB pixels, never a PNG or alpha channel. Let PDFium write
/// directly into the worker-owned allocation. PDFium aligns rows to 4 bytes,
/// so only unaligned widths require in-place compaction before handoff.
pub fn render_scan(page: &PdfPage<'_>, dpi: usize) -> Result<RgbImage> {
    let (width, height) = render_size(page, dpi, None)?;
    check_memory(width as u64 * height as u64 * 16 + 16 * MIB, None)?;
    let format = PdfBitmapFormat::BGR;
    let size = PdfBitmap::bytes_required_for_size_and_format(width, height, format);
    let mut bytes = vec![0; size];
    {
        let mut bitmap = PdfBitmap::from_bytes(width, height, format, &mut bytes).map_err(error)?;
        let config = PdfRenderConfig::new()
            .set_fixed_size(width, height)
            .set_format(format)
            .set_reverse_byte_order(true)
            .limit_render_image_cache_size(true);
        page.render_into_bitmap_with_config(&mut bitmap, &config)
            .map_err(error)?;
    }
    let stride = size / height as usize;
    let row = width as usize * 3;
    if stride != row {
        for y in 1..height as usize {
            bytes.copy_within(y * stride..y * stride + row, y * row);
        }
        bytes.truncate(row * height as usize);
    }
    RgbImage::from_raw(width as u32, height as u32, bytes).ok_or_else(|| error("扫描图像尺寸无效"))
}

pub fn render(page: &PdfPage<'_>, dpi: usize, max_edge: Option<u32>) -> Result<RgbImage> {
    let (x, y) = render_size(page, dpi, max_edge)?;
    check_memory(x as u64 * y as u64 * 16 + 16 * MIB, None)?;
    let bitmap = page
        .render_with_config(
            &PdfRenderConfig::new()
                .set_target_width(x)
                .set_target_height(y),
        )
        .map_err(error)?;
    Ok(bitmap.as_image().map_err(error)?.into_rgb8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use filekit_core::task_control::NoopCancel;
    #[test]
    fn opens_and_renders_generated_pdf() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let path = dir.join("原始图.png");
        RgbImage::from_pixel(240, 125, image::Rgb([32, 128, 210]))
            .save(&path)
            .unwrap();
        let a = Source::open(
            path.to_str().unwrap(),
            None,
            &InputGuard::unguarded(),
            &NoopCancel,
        )
        .unwrap();
        assert!(Source::open(
            path.to_str().unwrap(),
            Some("stale"),
            &InputGuard::unguarded(),
            &NoopCancel
        )
        .is_err());
        assert_eq!(a.structure().unwrap().get_pages().len(), 1);
        let doc = a.document().unwrap();
        let p = doc.pages().get(0).unwrap();
        let img = render(&p, 72, None).unwrap();
        assert_eq!(img.dimensions(), (240, 125));
        assert_eq!(img.get_pixel(24, 24).0, [32, 128, 210]);
        for dpi in [72, 91, 101, 110, 220] {
            let scan = render_scan(&p, dpi).unwrap();
            let baseline = render(&p, dpi, None).unwrap();
            assert_eq!(scan.dimensions(), baseline.dimensions());
            assert!(
                scan.as_raw() == baseline.as_raw(),
                "RGB or stride mismatch at {dpi} DPI"
            );
        }
    }
}
