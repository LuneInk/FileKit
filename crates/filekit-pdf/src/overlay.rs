use super::*;
use crate::source::{dimensions, rotation};
use filekit_ocr::Line;
use image::RgbImage;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdfium_render::prelude::*;
use std::collections::BTreeSet;
use std::fmt::Write;

const MAX_FORM_DEPTH: usize = 64;

/// Invisible searchable text. The embedded ToUnicode map is built from actual
/// characters, including non-BMP codepoints which occupy two UTF-16 words.
#[derive(Default)]
pub struct TextLayer {
    font: Option<ObjectId>,
    codes: std::collections::BTreeMap<char, u16>,
}

fn wrap_and_append_contents(doc: &mut Document, page: ObjectId, overlay: Vec<u8>) -> Result<()> {
    let existing: Vec<Object> = match doc.get_dictionary(page).map_err(error)?.get(b"Contents") {
        Ok(Object::Reference(id)) => match doc.get_object(*id) {
            Ok(Object::Array(arr)) => arr.clone(),
            _ => vec![Object::Reference(*id)],
        },
        Ok(Object::Array(arr)) => arr.clone(),
        _ => vec![],
    };
    let mut list = Vec::with_capacity(existing.len() + 3);
    if !existing.is_empty() {
        // Isolate the original page's graphics state so a residual non-identity
        // CTM cannot shift or distort the invisible OCR text layer.
        let save = doc.add_object(Object::Stream(Stream::new(
            Dictionary::new(),
            b"q\n".to_vec(),
        )));
        let restore = doc.add_object(Object::Stream(Stream::new(
            Dictionary::new(),
            b"\nQ\n".to_vec(),
        )));
        list.push(Object::Reference(save));
        list.extend(existing);
        list.push(Object::Reference(restore));
    }
    let overlay_id = doc.add_object(Object::Stream(Stream::new(Dictionary::new(), overlay)));
    list.push(Object::Reference(overlay_id));
    doc.get_dictionary_mut(page)
        .map_err(error)?
        .set("Contents", list);
    Ok(())
}

impl TextLayer {
    pub fn finish(self, doc: &mut Document) -> Result<()> {
        let Some(font) = self.font else { return Ok(()) };
        let mut cm = String::from("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /FileKit-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n");
        let entries: Vec<_> = self.codes.into_iter().collect();
        for block in entries.chunks(100) {
            let _ = writeln!(cm, "{} beginbfchar", block.len());
            for (ch, id) in block {
                let _ = write!(cm, "<{id:04X}> <");
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    let _ = write!(cm, "{unit:04X}");
                }
                cm.push_str(">\n");
            }
            cm.push_str("endbfchar\n");
        }
        cm.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        let cmap = doc.add_object(Stream::new(dictionary! {}, cm.into_bytes()));
        let fd = doc.add_object(
            dictionary! {"Type"=>"FontDescriptor","FontName"=>"FileKitOCR",
            "Flags"=>4,"Ascent"=>880,"Descent"=>-120,"CapHeight"=>880,"StemV"=>80,"ItalicAngle"=>0,
            "FontBBox"=>vec![0.into(),(-120).into(),1000.into(),880.into()]},
        );
        let cid = doc.add_object(dictionary! {
            "Type"=>"Font","Subtype"=>"CIDFontType2","BaseFont"=>"FileKitOCR","DW"=>1000,"FontDescriptor"=>fd,
            "CIDSystemInfo"=>dictionary!{"Registry"=>Object::string_literal("Adobe"),"Ordering"=>Object::string_literal("Identity"),"Supplement"=>0},
            "CIDToGIDMap"=>"Identity"
        });
        doc.objects.insert(
            font,
            Object::Dictionary(dictionary! {
                "Type"=>"Font","Subtype"=>"Type0","BaseFont"=>"FileKitOCR","Encoding"=>"Identity-H",
                "DescendantFonts"=>vec![cid.into()],"ToUnicode"=>cmap
            }),
        );
        Ok(())
    }

    pub fn add(
        &mut self,
        doc: &mut Document,
        page: ObjectId,
        img: &RgbImage,
        rotation: i64,
        lines: &[Line],
    ) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let font = *self.font.get_or_insert_with(|| doc.new_object_id());
        let d = doc.get_dictionary(page).map_err(error)?;
        let bx = d
            .get_deref(b"CropBox", doc)
            .or_else(|_| d.get_deref(b"MediaBox", doc))
            .and_then(Object::as_array)
            .map_err(error)?;
        if bx.len() != 4 {
            return Err(error("页面边界异常"));
        }
        let xy = bx
            .iter()
            .map(|n| n.as_float().map_err(error))
            .collect::<Result<Vec<_>>>()?;
        let (x0, y0, w, h) = (xy[0], xy[1], xy[2] - xy[0], xy[3] - xy[1]);
        let mut resources = d
            .get_deref(b"Resources", doc)
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_default();
        let mut fonts = resources
            .get_deref(b"Font", doc)
            .and_then(Object::as_dict)
            .cloned()
            .unwrap_or_else(|_| Dictionary::new());
        let mut key = "FileKitOCR".to_owned();
        while fonts.has(key.as_bytes()) {
            key.push('X');
        }
        fonts.set(key.as_bytes(), font);
        resources.set("Font", fonts);
        doc.get_dictionary_mut(page)
            .map_err(error)?
            .set("Resources", resources);
        let rot = rotation.rem_euclid(360);
        let (rw, rh, matrix) = match rot {
            90 => (h, w, format!("0 1 -1 0 {} {}", x0 + w, y0)),
            180 => (w, h, format!("-1 0 0 -1 {} {}", x0 + w, y0 + h)),
            270 => (h, w, format!("0 -1 1 0 {} {}", x0, y0 + h)),
            _ => (w, h, format!("1 0 0 1 {x0} {y0}")),
        };
        let (sx, sy) = (rw / img.width() as f32, rh / img.height() as f32);
        let mut stream = format!("q {matrix} cm BT /{key} 1 Tf 3 Tr\n");
        for line in lines {
            let [x, y, bw, bh] = line.bounds;
            let char_count = line.text.chars().count().max(1);
            if bh > 2 * bw && char_count >= 2 {
                // Vertical column: filekit-ocr rotated this crop 270 deg to read top-to-bottom.
                let size = (bw as f32 * sx).max(1.);
                let advance = (bh as f32 * sy) / char_count as f32;
                let tx = x as f32 * sx + 0.12 * size;
                let ty = rh - y as f32 * sy;
                let _ = write!(stream, "0 {:.4} {size:.4} 0 {tx:.4} {ty:.4} Tm <", -advance);
            } else {
                let size = (bh as f32 * sy).max(1.);
                let advance = bw as f32 * sx / char_count as f32;
                let bottom = rh - (y + bh) as f32 * sy + 0.12 * size;
                let _ = write!(
                    stream,
                    "{advance:.4} 0 0 {size:.4} {:.4} {bottom:.4} Tm <",
                    x as f32 * sx
                );
            }
            for ch in line.text.chars() {
                let next = u16::try_from(self.codes.len() + 1)
                    .map_err(|_| error("文字字符种类超出范围"))?;
                let code = self.codes.entry(ch).or_insert(next);
                let _ = write!(stream, "{code:04X}");
            }
            stream.push_str("> Tj\n");
        }
        stream.push_str("ET Q\n");
        wrap_and_append_contents(doc, page, stream.into_bytes())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ImageRegion {
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub box_width: f32,
    pub box_height: f32,
    pub area_ratio: f32,
}

fn collect_image_regions<'a>(
    iter: impl Iterator<Item = PdfPageObject<'a>>,
    page_area: f32,
    depth: usize,
    out: &mut Vec<ImageRegion>,
) {
    if depth > MAX_FORM_DEPTH {
        return;
    }
    for obj in iter {
        if let Some(form) = obj.as_x_object_form_object() {
            collect_image_regions(form.iter(), page_area, depth + 1, out);
            continue;
        }
        let Some(img) = obj.as_image_object() else {
            continue;
        };
        let pw = u32::try_from(img.width().unwrap_or(0)).unwrap_or(0);
        let ph = u32::try_from(img.height().unwrap_or(0)).unwrap_or(0);
        if pw <= 1 || ph <= 1 {
            continue;
        }
        if let Ok(bounds) = obj.bounds() {
            let bw = bounds.width().value.abs();
            let bh = bounds.height().value.abs();
            if bw > 0.0 && bh > 0.0 {
                let area_ratio = (bw * bh) / page_area;
                out.push(ImageRegion {
                    pixel_width: pw,
                    pixel_height: ph,
                    box_width: bw,
                    box_height: bh,
                    area_ratio,
                });
            }
        }
    }
}

/// Inspect whether a page requires OCR before rendering a full RGB bitmap.
///
/// Mirrors 2.7.1 `pdf_ocr.py`: skip OCR on pure digital pages that already
/// have text and contain no large embedded image (`>= 10%` of page area), while
/// still recursing into Form XObjects so wrapped scans are never missed.
pub fn page_needs_ocr(
    page: &PdfPage<'_>,
    raster: bool,
) -> Result<(bool, String, Vec<ImageRegion>)> {
    if raster {
        return Ok((true, String::new(), Vec::new()));
    }
    let original = page.text().map_err(error)?.all();
    let (pw, ph) = dimensions(page)?;
    let page_area = (pw * ph).max(1.0);
    let mut regions = Vec::new();
    collect_image_regions(page.objects().iter(), page_area, 0, &mut regions);
    let large_images: Vec<ImageRegion> = regions
        .into_iter()
        .filter(|r| r.area_ratio >= 0.10)
        .collect();
    let needs = original.trim().is_empty() || !large_images.is_empty();
    Ok((needs, original, large_images))
}

/// Cap OCR rendering DPI by the native resolution of large scanned images so
/// low-DPI scans are not needlessly upscaled (matching 2.7.1 `pdf_ocr.py`).
pub fn effective_ocr_dpi(requested_dpi: usize, large_images: &[ImageRegion]) -> usize {
    let mut dpi = requested_dpi.max(150) as f32;
    for img in large_images {
        if img.box_width > 0.0 && img.box_height > 0.0 {
            let native = (img.pixel_width as f32 * 72.0 / img.box_width)
                .min(img.pixel_height as f32 * 72.0 / img.box_height);
            if native.is_finite() && native > 0.0 {
                dpi = dpi.min(native.max(72.0));
            }
        }
    }
    dpi.round().clamp(72.0, 400.0) as usize
}

fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Normalized `[x0, y0, x1, y1]` in `[0, 1]` top-left display coordinates.
type NormRect = [f32; 4];

fn user_point_to_display_norm(
    ux: f32,
    uy: f32,
    box_x0: f32,
    box_y0: f32,
    box_w: f32,
    box_h: f32,
    total_rot: i64,
) -> (f32, f32) {
    let rx = (ux - box_x0) / box_w;
    let ry = (uy - box_y0) / box_h;
    match total_rot.rem_euclid(360) {
        90 => (ry, rx),
        180 => (1.0 - rx, ry),
        270 => (1.0 - ry, 1.0 - rx),
        _ => (rx, 1.0 - ry),
    }
}

fn existing_text_boxes(page: &PdfPage<'_>, user_rotation: i64) -> Vec<(NormRect, String)> {
    let Ok(text) = page.text() else {
        return Vec::new();
    };
    let bounds = page
        .boundaries()
        .crop()
        .or_else(|_| page.boundaries().media())
        .ok()
        .map(|b| b.bounds);
    let (bx0, by0, bw, bh) = match bounds {
        Some(rect) => {
            let w = rect.width().value.abs();
            let h = rect.height().value.abs();
            if w > 0.0 && h > 0.0 {
                (rect.left().value, rect.bottom().value, w, h)
            } else {
                return Vec::new();
            }
        }
        None => return Vec::new(),
    };
    let total_rot = (rotation(page) + user_rotation).rem_euclid(360);
    let mut boxes = Vec::new();
    for seg in text.segments().iter() {
        let seg_text = compact(&seg.text());
        if seg_text.is_empty() {
            continue;
        }
        let r = seg.bounds();
        let corners = [
            user_point_to_display_norm(
                r.left().value,
                r.bottom().value,
                bx0,
                by0,
                bw,
                bh,
                total_rot,
            ),
            user_point_to_display_norm(r.right().value, r.top().value, bx0, by0, bw, bh, total_rot),
        ];
        let x0 = corners[0].0.min(corners[1].0).clamp(0.0, 1.0);
        let y0 = corners[0].1.min(corners[1].1).clamp(0.0, 1.0);
        let x1 = corners[0].0.max(corners[1].0).clamp(0.0, 1.0);
        let y1 = corners[0].1.max(corners[1].1).clamp(0.0, 1.0);
        if x1 > x0 && y1 > y0 {
            boxes.push(([x0, y0, x1, y1], seg_text));
        }
    }
    boxes
}

fn overlap_ratio(ocr: NormRect, existing: NormRect) -> f32 {
    let pad_x = 0.008;
    let pad_y = 0.008;
    let ix0 = ocr[0].max(existing[0] - pad_x);
    let iy0 = ocr[1].max(existing[1] - pad_y);
    let ix1 = ocr[2].min(existing[2] + pad_x);
    let iy1 = ocr[3].min(existing[3] + pad_y);
    if ix1 <= ix0 || iy1 <= iy0 {
        return 0.0;
    }
    let inter = (ix1 - ix0) * (iy1 - iy0);
    let area = ((ocr[2] - ocr[0]) * (ocr[3] - ocr[1])).max(1e-7);
    inter / area
}

pub fn recognize(
    page: &PdfPage<'_>,
    rendered: &RgbImage,
    lang: &str,
    raster: bool,
    ctl: &dyn CancelCheck,
) -> Result<(Vec<Line>, String)> {
    recognize_rotated(page, rendered, 0, lang, raster, ctl)
}

pub fn recognize_rotated(
    page: &PdfPage<'_>,
    rendered: &RgbImage,
    user_rotation: i64,
    lang: &str,
    raster: bool,
    ctl: &dyn CancelCheck,
) -> Result<(Vec<Line>, String)> {
    let (needs, original, _) = page_needs_ocr(page, raster)?;
    let mut captured = original.trim().to_owned();
    if !needs {
        return Ok((vec![], captured));
    }
    let mut lines = filekit_ocr::recognize_page(rendered, lang, ctl)?;
    let text_boxes = if original.trim().is_empty() {
        Vec::new()
    } else {
        existing_text_boxes(page, user_rotation)
    };
    let iw = rendered.width().max(1) as f32;
    let ih = rendered.height().max(1) as f32;
    let mut printed = BTreeSet::new();
    lines.retain(|line| {
        if !text_boxes.is_empty() {
            let [x, y, bw, bh] = line.bounds;
            let ocr_box = [
                x as f32 / iw,
                y as f32 / ih,
                (x + bw) as f32 / iw,
                (y + bh) as f32 / ih,
            ];
            let key = compact(&line.text);
            let duplicate = text_boxes.iter().any(|(seg_box, seg_text)| {
                let ratio = overlap_ratio(ocr_box, *seg_box);
                ratio >= 0.45
                    || (ratio >= 0.20
                        && !key.is_empty()
                        && (seg_text.contains(&key) || key.contains(seg_text.as_str())))
            });
            if duplicate {
                return false;
            }
        }
        if !printed.insert((line.bounds, line.text.clone())) {
            return false;
        }
        if !captured.is_empty() {
            captured.push('\n');
        }
        captured.push_str(&line.text);
        true
    });
    Ok((lines, captured))
}
