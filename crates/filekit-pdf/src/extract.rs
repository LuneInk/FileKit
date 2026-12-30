//! Original embedded image extraction from PDF documents.
//!
//! Traverses page `/Resources /XObject` graphs recursively (including nested
//! `/Subtype /Form` XObjects) with cycle and depth protection, preserves native
//! encodings (JPEG, JPEG2000) and alpha masks (`/SMask` / `/Mask`) without
//! flattening onto white, and falls back cleanly for exotic filters or inline
//! images (`BI ... ID ... EI`).
use super::*;
use crate::workbench::{add_output, append, Export, PageRef, Sources};
use filekit_core::budget::{check_disk, check_memory, MIB};
use image::{
    DynamicImage, GenericImageView, GrayAlphaImage, GrayImage, ImageFormat, RgbImage, RgbaImage,
};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdfium_render::prelude::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;

const MAX_FORM_DEPTH: usize = 64;
const MAX_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone)]
struct FoundImage {
    id: ObjectId,
}

fn deref_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    doc.dereference(obj)
        .ok()
        .and_then(|(_, o)| o.as_dict().ok())
}

fn deref_int(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    dict.get_deref(key, doc).ok().and_then(|o| o.as_i64().ok())
}

fn deref_name<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a [u8]> {
    doc.dereference(obj)
        .ok()
        .and_then(|(_, o)| o.as_name().ok())
}

fn resolve_filters(doc: &Document, dict: &Dictionary) -> Vec<Vec<u8>> {
    let Ok(raw) = dict.get_deref(b"Filter", doc) else {
        return Vec::new();
    };
    if let Ok(name) = raw.as_name() {
        return vec![name.to_vec()];
    }
    if let Ok(arr) = raw.as_array() {
        return arr
            .iter()
            .filter_map(|item| deref_name(doc, item).map(|n| n.to_vec()))
            .collect();
    }
    Vec::new()
}

fn collect_xobject_images(
    doc: &Document,
    resources: &Dictionary,
    depth: usize,
    visiting: &mut HashSet<ObjectId>,
    visited_forms: &mut HashSet<ObjectId>,
    out: &mut Vec<FoundImage>,
    depth_exceeded: &mut bool,
) {
    let Ok(xobj_raw) = resources.get(b"XObject") else {
        return;
    };
    let Some(xobjs) = deref_dict(doc, xobj_raw) else {
        return;
    };
    // Sort keys for deterministic extraction order regardless of dictionary hash order.
    let mut ordered: BTreeMap<&[u8], &Object> = BTreeMap::new();
    for (k, v) in xobjs.iter() {
        ordered.insert(k.as_slice(), v);
    }
    for (_, val) in ordered {
        let Ok((maybe_id, obj)) = doc.dereference(val) else {
            continue;
        };
        let Some(id) = maybe_id else {
            continue;
        };
        let Ok(stream) = obj.as_stream() else {
            continue;
        };
        let subtype = stream
            .dict
            .get_deref(b"Subtype", doc)
            .ok()
            .and_then(|o| o.as_name().ok());
        match subtype {
            Some(b"Image") => {
                out.push(FoundImage { id });
            }
            Some(b"Form") => {
                if depth >= MAX_FORM_DEPTH {
                    *depth_exceeded = true;
                    continue;
                }
                if !visiting.insert(id) {
                    // Cycle in Form XObjects; skip safely.
                    continue;
                }
                if visited_forms.insert(id) {
                    if let Ok(form_res_obj) = stream.dict.get(b"Resources") {
                        if let Some(form_res) = deref_dict(doc, form_res_obj) {
                            collect_xobject_images(
                                doc,
                                form_res,
                                depth + 1,
                                visiting,
                                visited_forms,
                                out,
                                depth_exceeded,
                            );
                        }
                    }
                }
                visiting.remove(&id);
            }
            _ => {}
        }
    }
}

fn collect_page_images(doc: &Document, page_id: ObjectId) -> (Vec<FoundImage>, bool) {
    let mut out = Vec::new();
    let mut visiting = HashSet::new();
    let mut visited_forms = HashSet::new();
    let mut depth_exceeded = false;
    if let Ok((direct_res, res_ids)) = doc.get_page_resources(page_id) {
        if let Some(res) = direct_res {
            collect_xobject_images(
                doc,
                res,
                0,
                &mut visiting,
                &mut visited_forms,
                &mut out,
                &mut depth_exceeded,
            );
        }
        for res_id in res_ids {
            if let Ok(res) = doc.get_dictionary(res_id) {
                collect_xobject_images(
                    doc,
                    res,
                    0,
                    &mut visiting,
                    &mut visited_forms,
                    &mut out,
                    &mut depth_exceeded,
                );
            }
        }
    }
    (out, depth_exceeded)
}

#[derive(Debug, Clone)]
enum ColorSpaceInfo {
    Gray,
    Rgb,
    Cmyk,
    Indexed {
        base: Box<ColorSpaceInfo>,
        hival: usize,
        lookup: Vec<u8>,
    },
    Unsupported,
}

impl ColorSpaceInfo {
    fn components(&self) -> usize {
        match self {
            Self::Gray => 1,
            Self::Rgb => 3,
            Self::Cmyk => 4,
            Self::Indexed { .. } => 1,
            Self::Unsupported => 0,
        }
    }
}

fn resolve_colorspace(doc: &Document, obj: &Object, depth: usize) -> ColorSpaceInfo {
    if depth > 8 {
        return ColorSpaceInfo::Unsupported;
    }
    let Ok((_, resolved)) = doc.dereference(obj) else {
        return ColorSpaceInfo::Unsupported;
    };
    if let Ok(name) = resolved.as_name() {
        return match name {
            b"DeviceGray" | b"G" => ColorSpaceInfo::Gray,
            b"DeviceRGB" | b"RGB" => ColorSpaceInfo::Rgb,
            b"DeviceCMYK" | b"CMYK" => ColorSpaceInfo::Cmyk,
            _ => ColorSpaceInfo::Unsupported,
        };
    }
    if let Ok(arr) = resolved.as_array() {
        let Some(kind) = arr.first().and_then(|o| deref_name(doc, o)) else {
            return ColorSpaceInfo::Unsupported;
        };
        return match kind {
            b"DeviceGray" | b"CalGray" => ColorSpaceInfo::Gray,
            b"DeviceRGB" | b"CalRGB" => ColorSpaceInfo::Rgb,
            b"DeviceCMYK" => ColorSpaceInfo::Cmyk,
            b"ICCBased" => {
                let n = arr
                    .get(1)
                    .and_then(|o| doc.dereference(o).ok())
                    .and_then(|(_, o)| o.as_stream().ok())
                    .and_then(|s| deref_int(doc, &s.dict, b"N"));
                match n {
                    Some(1) => ColorSpaceInfo::Gray,
                    Some(3) => ColorSpaceInfo::Rgb,
                    Some(4) => ColorSpaceInfo::Cmyk,
                    _ => ColorSpaceInfo::Unsupported,
                }
            }
            b"Indexed" | b"I" if arr.len() >= 4 => {
                let base = resolve_colorspace(doc, &arr[1], depth + 1);
                if matches!(
                    base,
                    ColorSpaceInfo::Unsupported | ColorSpaceInfo::Indexed { .. }
                ) {
                    return ColorSpaceInfo::Unsupported;
                }
                let Some(hival) = doc
                    .dereference(&arr[2])
                    .ok()
                    .and_then(|(_, o)| o.as_i64().ok())
                    .filter(|&v| (0..=255).contains(&v))
                else {
                    return ColorSpaceInfo::Unsupported;
                };
                let lookup = match doc.dereference(&arr[3]).ok().map(|(_, o)| o) {
                    Some(Object::String(bytes, _)) => bytes.clone(),
                    Some(Object::Stream(stream)) => stream
                        .decompressed_content_with_limit(256 * 16)
                        .unwrap_or_default(),
                    _ => return ColorSpaceInfo::Unsupported,
                };
                ColorSpaceInfo::Indexed {
                    base: Box::new(base),
                    hival: hival as usize,
                    lookup,
                }
            }
            _ => ColorSpaceInfo::Unsupported,
        };
    }
    ColorSpaceInfo::Unsupported
}

fn read_decode_array(doc: &Document, dict: &Dictionary) -> Option<Vec<f32>> {
    let arr = dict.get_deref(b"Decode", doc).ok()?.as_array().ok()?;
    let mut vals = Vec::with_capacity(arr.len());
    for item in arr {
        let (_, obj) = doc.dereference(item).ok()?;
        let v = match obj {
            Object::Real(f) => *f as f32,
            Object::Integer(i) => *i as f32,
            _ => return None,
        };
        vals.push(v);
    }
    Some(vals)
}

fn has_inverted_decode(doc: &Document, dict: &Dictionary) -> bool {
    read_decode_array(doc, dict)
        .is_some_and(|vals| vals.as_chunks::<2>().0.iter().any(|pair| pair[0] > pair[1]))
}

fn unwrap_flate_prefix(stream: &Stream, filters: &[Vec<u8>], max_out: usize) -> Option<Vec<u8>> {
    if filters.len() == 1 {
        return Some(stream.content.clone());
    }
    if filters.len() == 2 && filters[0].as_slice() == b"FlateDecode" {
        let mut temp = stream.clone();
        temp.dict
            .set("Filter", Object::Name(b"FlateDecode".to_vec()));
        temp.dict.remove(b"DecodeParms");
        return temp.decompressed_content_with_limit(max_out).ok();
    }
    None
}

fn cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> [u8; 3] {
    let inv_k = 255 - k as u32;
    let conv = |v: u8| (((255 - v as u32) * inv_k + 127) / 255) as u8;
    [conv(c), conv(m), conv(y)]
}

fn unpack_row_samples(row: &[u8], width: usize, components: usize, bpc: u32) -> Vec<u16> {
    let total = width * components;
    let mut out = Vec::with_capacity(total);
    match bpc {
        8 => {
            for &b in row.iter().take(total) {
                out.push(b as u16);
            }
        }
        16 => {
            for pair in row.as_chunks::<2>().0.iter().take(total) {
                out.push(u16::from_be_bytes([pair[0], pair[1]]));
            }
        }
        1 | 2 | 4 => {
            let mask = ((1u32 << bpc) - 1) as u16;
            let per_byte = (8 / bpc) as usize;
            'outer: for &byte in row {
                for slot in 0..per_byte {
                    if out.len() >= total {
                        break 'outer;
                    }
                    let shift = 8 - bpc as usize * (slot + 1);
                    out.push(((byte as u16) >> shift) & mask);
                }
            }
        }
        _ => {}
    }
    out
}

fn map_sample_u8(sample: u16, bpc: u32, dmin: f32, dmax: f32) -> u8 {
    let max_val = ((1u32 << bpc) - 1) as f32;
    let norm = dmin + (sample as f32 / max_val) * (dmax - dmin);
    (norm.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn decode_raw_samples(
    raw: &[u8],
    w: u32,
    h: u32,
    cs: &ColorSpaceInfo,
    bpc: u32,
    decode: Option<&[f32]>,
    image_mask: bool,
) -> Option<DynamicImage> {
    let width = w as usize;
    let height = h as usize;
    if image_mask {
        let row_bytes = width.div_ceil(8);
        if raw.len() < row_bytes * height {
            return None;
        }
        let invert = decode.is_some_and(|d| d.len() >= 2 && d[0] > d[1]);
        let mut out = GrayImage::new(w, h);
        for y in 0..height {
            let samples = unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, 1, 1);
            if samples.len() < width {
                return None;
            }
            for (x, &sample) in samples.iter().enumerate().take(width) {
                let v = if (sample != 0) ^ invert { 255 } else { 0 };
                out.put_pixel(x as u32, y as u32, image::Luma([v]));
            }
        }
        return Some(DynamicImage::ImageLuma8(out));
    }

    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let comps = cs.components();
    if comps == 0 {
        return None;
    }
    let row_bits = width.checked_mul(comps)?.checked_mul(bpc as usize)?;
    let row_bytes = row_bits.div_ceil(8);
    if raw.len() < row_bytes.checked_mul(height)? {
        return None;
    }

    let range = |c: usize| -> (f32, f32) {
        decode
            .and_then(|d| {
                if d.len() >= (c + 1) * 2 {
                    Some((d[c * 2], d[c * 2 + 1]))
                } else {
                    None
                }
            })
            .unwrap_or((0.0, 1.0))
    };

    match cs {
        ColorSpaceInfo::Gray => {
            let (dmin, dmax) = range(0);
            let mut out = GrayImage::new(w, h);
            for y in 0..height {
                let samples =
                    unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, 1, bpc);
                if samples.len() < width {
                    return None;
                }
                for (x, &sample) in samples.iter().enumerate().take(width) {
                    out.put_pixel(
                        x as u32,
                        y as u32,
                        image::Luma([map_sample_u8(sample, bpc, dmin, dmax)]),
                    );
                }
            }
            Some(DynamicImage::ImageLuma8(out))
        }
        ColorSpaceInfo::Rgb => {
            let r0 = range(0);
            let r1 = range(1);
            let r2 = range(2);
            let mut out = RgbImage::new(w, h);
            for y in 0..height {
                let samples =
                    unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, 3, bpc);
                if samples.len() < width * 3 {
                    return None;
                }
                for x in 0..width {
                    out.put_pixel(
                        x as u32,
                        y as u32,
                        image::Rgb([
                            map_sample_u8(samples[x * 3], bpc, r0.0, r0.1),
                            map_sample_u8(samples[x * 3 + 1], bpc, r1.0, r1.1),
                            map_sample_u8(samples[x * 3 + 2], bpc, r2.0, r2.1),
                        ]),
                    );
                }
            }
            Some(DynamicImage::ImageRgb8(out))
        }
        ColorSpaceInfo::Cmyk => {
            let r0 = range(0);
            let r1 = range(1);
            let r2 = range(2);
            let r3 = range(3);
            let mut out = RgbImage::new(w, h);
            for y in 0..height {
                let samples =
                    unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, 4, bpc);
                if samples.len() < width * 4 {
                    return None;
                }
                for x in 0..width {
                    let rgb = cmyk_to_rgb(
                        map_sample_u8(samples[x * 4], bpc, r0.0, r0.1),
                        map_sample_u8(samples[x * 4 + 1], bpc, r1.0, r1.1),
                        map_sample_u8(samples[x * 4 + 2], bpc, r2.0, r2.1),
                        map_sample_u8(samples[x * 4 + 3], bpc, r3.0, r3.1),
                    );
                    out.put_pixel(x as u32, y as u32, image::Rgb(rgb));
                }
            }
            Some(DynamicImage::ImageRgb8(out))
        }
        ColorSpaceInfo::Indexed {
            base,
            hival,
            lookup,
        } => {
            let base_comps = base.components();
            if lookup.len() < (hival + 1) * base_comps {
                return None;
            }
            let max_sample = ((1u32 << bpc) - 1) as f32;
            let (dmin, dmax) = decode
                .and_then(|d| {
                    if d.len() >= 2 {
                        Some((d[0], d[1]))
                    } else {
                        None
                    }
                })
                .unwrap_or((0.0, max_sample));
            let mut out = RgbImage::new(w, h);
            for y in 0..height {
                let samples =
                    unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, 1, bpc);
                if samples.len() < width {
                    return None;
                }
                for (x, &sample) in samples.iter().enumerate().take(width) {
                    let idx_f = dmin + (sample as f32 / max_sample) * (dmax - dmin);
                    let idx = (idx_f.round().clamp(0.0, *hival as f32)) as usize;
                    let off = idx * base_comps;
                    let rgb = match base.as_ref() {
                        ColorSpaceInfo::Gray => [lookup[off]; 3],
                        ColorSpaceInfo::Rgb => [lookup[off], lookup[off + 1], lookup[off + 2]],
                        ColorSpaceInfo::Cmyk => cmyk_to_rgb(
                            lookup[off],
                            lookup[off + 1],
                            lookup[off + 2],
                            lookup[off + 3],
                        ),
                        _ => return None,
                    };
                    out.put_pixel(x as u32, y as u32, image::Rgb(rgb));
                }
            }
            Some(DynamicImage::ImageRgb8(out))
        }
        ColorSpaceInfo::Unsupported => None,
    }
}

fn decode_smask(
    doc: &Document,
    smask_obj: &Object,
    target_w: u32,
    target_h: u32,
) -> Option<GrayImage> {
    let (_, obj) = doc.dereference(smask_obj).ok()?;
    let stream = obj.as_stream().ok()?;
    let w = deref_int(doc, &stream.dict, b"Width").and_then(|v| u32::try_from(v).ok())?;
    let h = deref_int(doc, &stream.dict, b"Height").and_then(|v| u32::try_from(v).ok())?;
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let filters = resolve_filters(doc, &stream.dict);
    let mask_gray = if filters.last().map(Vec::as_slice) == Some(b"DCTDecode") {
        let jpeg = unwrap_flate_prefix(stream, &filters, MAX_DECOMPRESSED_BYTES)?;
        image::load_from_memory(&jpeg).ok()?.into_luma8()
    } else {
        let bpc = deref_int(doc, &stream.dict, b"BitsPerComponent").unwrap_or(8) as u32;
        let decode = read_decode_array(doc, &stream.dict);
        let max_bytes = (w as usize)
            .checked_mul(h as usize)?
            .checked_mul(2)?
            .min(MAX_DECOMPRESSED_BYTES);
        let raw = stream.decompressed_content_with_limit(max_bytes).ok()?;
        decode_raw_samples(
            &raw,
            w,
            h,
            &ColorSpaceInfo::Gray,
            bpc,
            decode.as_deref(),
            false,
        )?
        .into_luma8()
    };
    if mask_gray.dimensions() == (target_w, target_h) {
        Some(mask_gray)
    } else {
        Some(image::imageops::resize(
            &mask_gray,
            target_w,
            target_h,
            image::imageops::FilterType::Triangle,
        ))
    }
}

fn apply_alpha_mask(base: DynamicImage, mask: &GrayImage) -> DynamicImage {
    let (w, h) = base.dimensions();
    if matches!(base, DynamicImage::ImageLuma8(_)) {
        let gray = base.into_luma8();
        let mut out = GrayAlphaImage::new(w, h);
        for (x, y, px) in gray.enumerate_pixels() {
            out.put_pixel(x, y, image::LumaA([px.0[0], mask.get_pixel(x, y).0[0]]));
        }
        return DynamicImage::ImageLumaA8(out);
    }
    let rgb = base.into_rgb8();
    let mut out = RgbaImage::new(w, h);
    for (x, y, px) in rgb.enumerate_pixels() {
        out.put_pixel(
            x,
            y,
            image::Rgba([px.0[0], px.0[1], px.0[2], mask.get_pixel(x, y).0[0]]),
        );
    }
    DynamicImage::ImageRgba8(out)
}

fn apply_color_key_mask(
    doc: &Document,
    base: DynamicImage,
    raw: &[u8],
    cs: &ColorSpaceInfo,
    bpc: u32,
    mask_arr: &[Object],
) -> Option<DynamicImage> {
    let comps = cs.components();
    if comps == 0 || mask_arr.len() != comps * 2 || !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        return None;
    }
    let mut bounds = Vec::with_capacity(comps);
    for pair in mask_arr.as_chunks::<2>().0 {
        let lo = doc.dereference(&pair[0]).ok()?.1.as_i64().ok()?;
        let hi = doc.dereference(&pair[1]).ok()?.1.as_i64().ok()?;
        bounds.push((lo, hi));
    }
    let (w, h) = base.dimensions();
    let width = w as usize;
    let height = h as usize;
    let row_bytes = width
        .checked_mul(comps)?
        .checked_mul(bpc as usize)?
        .div_ceil(8);
    if raw.len() < row_bytes.checked_mul(height)? {
        return None;
    }
    let rgb = base.into_rgb8();
    let mut out = RgbaImage::new(w, h);
    for y in 0..height {
        let samples =
            unpack_row_samples(&raw[y * row_bytes..(y + 1) * row_bytes], width, comps, bpc);
        if samples.len() < width * comps {
            return None;
        }
        for x in 0..width {
            let masked = (0..comps).all(|c| {
                let s = samples[x * comps + c] as i64;
                s >= bounds[c].0 && s <= bounds[c].1
            });
            let px = rgb.get_pixel(x as u32, y as u32).0;
            out.put_pixel(
                x as u32,
                y as u32,
                image::Rgba([px[0], px[1], px[2], if masked { 0 } else { 255 }]),
            );
        }
    }
    Some(DynamicImage::ImageRgba8(out))
}

fn apply_masks(
    doc: &Document,
    stream: &Stream,
    base: DynamicImage,
    raw_samples: Option<&[u8]>,
    cs: &ColorSpaceInfo,
    bpc: u32,
) -> DynamicImage {
    let (w, h) = base.dimensions();
    if let Ok(smask) = stream.dict.get(b"SMask") {
        if let Some(mask) = decode_smask(doc, smask, w, h) {
            return apply_alpha_mask(base, &mask);
        }
    }
    if let Ok(mask_obj) = stream.dict.get(b"Mask") {
        if let Ok((_, resolved)) = doc.dereference(mask_obj) {
            match resolved {
                Object::Array(arr) => {
                    if let Some(raw) = raw_samples {
                        if let Some(masked) =
                            apply_color_key_mask(doc, base.clone(), raw, cs, bpc, arr)
                        {
                            return masked;
                        }
                    }
                }
                Object::Stream(mask_stream) => {
                    let mw = deref_int(doc, &mask_stream.dict, b"Width")
                        .and_then(|v| u32::try_from(v).ok());
                    let mh = deref_int(doc, &mask_stream.dict, b"Height")
                        .and_then(|v| u32::try_from(v).ok());
                    if let (Some(mw), Some(mh)) = (mw, mh) {
                        if mw > 0 && mh > 0 && mw as u64 * mh as u64 <= MAX_PIXELS {
                            let max_bytes = (mw as usize).div_ceil(8) * mh as usize;
                            if let Ok(mraw) =
                                mask_stream.decompressed_content_with_limit(max_bytes.max(16))
                            {
                                // In PDF /Mask image masks, sample 1 is masked (transparent) unless /Decode [1 0].
                                let invert_mask = read_decode_array(doc, &mask_stream.dict)
                                    .is_some_and(|d| d.len() >= 2 && d[0] > d[1]);
                                let row_bytes = (mw as usize).div_ceil(8);
                                if mraw.len() >= row_bytes * mh as usize {
                                    let mut alpha = GrayImage::new(mw, mh);
                                    for y in 0..mh as usize {
                                        let bits = unpack_row_samples(
                                            &mraw[y * row_bytes..(y + 1) * row_bytes],
                                            mw as usize,
                                            1,
                                            1,
                                        );
                                        for (x, &bit) in bits.iter().enumerate().take(mw as usize) {
                                            let is_transparent = (bit != 0) ^ invert_mask;
                                            alpha.put_pixel(
                                                x as u32,
                                                y as u32,
                                                image::Luma([if is_transparent { 0 } else { 255 }]),
                                            );
                                        }
                                    }
                                    let resized = if (mw, mh) == (w, h) {
                                        alpha
                                    } else {
                                        image::imageops::resize(
                                            &alpha,
                                            w,
                                            h,
                                            image::imageops::FilterType::Nearest,
                                        )
                                    };
                                    return apply_alpha_mask(base, &resized);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    base
}

fn encode_png(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .map_err(error)?;
    Ok(bytes)
}

fn decode_lopdf_stream_to_image(
    doc: &Document,
    stream: &Stream,
    w: u32,
    h: u32,
    filters: &[Vec<u8>],
) -> Option<DynamicImage> {
    let image_mask = stream
        .dict
        .get_deref(b"ImageMask", doc)
        .ok()
        .and_then(|o| o.as_bool().ok())
        .unwrap_or(false);
    let cs = if image_mask {
        ColorSpaceInfo::Gray
    } else {
        stream
            .dict
            .get(b"ColorSpace")
            .ok()
            .map(|o| resolve_colorspace(doc, o, 0))
            .unwrap_or(ColorSpaceInfo::Unsupported)
    };
    let bpc = if image_mask {
        1
    } else {
        deref_int(doc, &stream.dict, b"BitsPerComponent").unwrap_or(8) as u32
    };
    let decode = read_decode_array(doc, &stream.dict);

    // JPEG stream that needs transcoding (e.g. has SMask or inverted CMYK /Decode).
    if filters.last().map(Vec::as_slice) == Some(b"DCTDecode") {
        let jpeg_bytes = unwrap_flate_prefix(stream, filters, MAX_DECOMPRESSED_BYTES)?;
        let mut img = image::load_from_memory(&jpeg_bytes).ok()?;
        // If PDF specifies inverted /Decode (e.g. Adobe CMYK [1 0 1 0 1 0 1 0] when
        // JPEG lacks Adobe APP14 marker or standard inverted gray/RGB), invert channels
        // when non-CMYK; for CMYK JPEG, zune-jpeg handles Adobe APP14 automatically,
        // and we only invert if explicitly inverted on RGB/Gray.
        if !matches!(cs, ColorSpaceInfo::Cmyk) && has_inverted_decode(doc, &stream.dict) {
            img.invert();
        }
        return Some(apply_masks(doc, stream, img, None, &cs, bpc));
    }

    // Supported decompression filters in lopdf: uncompressed, Flate, LZW, ASCIIHex, ASCII85, RunLength.
    let all_supported = filters.iter().all(|f| {
        matches!(
            f.as_slice(),
            b"FlateDecode"
                | b"Fl"
                | b"LZWDecode"
                | b"LZW"
                | b"ASCIIHexDecode"
                | b"AHx"
                | b"ASCII85Decode"
                | b"A85"
                | b"RunLengthDecode"
                | b"RL"
        )
    });
    if !all_supported {
        return None;
    }

    let comps = cs.components().max(1);
    let expected = (w as usize)
        .checked_mul(h as usize)?
        .checked_mul(comps)?
        .checked_mul(2)?
        .clamp(4096, MAX_DECOMPRESSED_BYTES);
    let raw = stream.decompressed_content_with_limit(expected).ok()?;
    let base = decode_raw_samples(&raw, w, h, &cs, bpc, decode.as_deref(), image_mask)?;
    Some(apply_masks(doc, stream, base, Some(&raw), &cs, bpc))
}

fn trim_trailing_pdf_eol(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'\r' | b'\n') {
        end -= 1;
    }
    &bytes[..end]
}

fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn register_xobj_raw_fingerprints(
    stream: &Stream,
    w: u32,
    h: u32,
    filters: &[Vec<u8>],
    out: &mut HashSet<(u32, u32, [u8; 32])>,
) {
    out.insert((w, h, hash_bytes(&stream.content)));
    let trimmed = trim_trailing_pdf_eol(&stream.content);
    if trimmed.len() != stream.content.len() {
        out.insert((w, h, hash_bytes(trimmed)));
    }
    if matches!(
        filters.last().map(Vec::as_slice),
        Some(b"DCTDecode" | b"JPXDecode")
    ) {
        if let Some(unwrapped) = unwrap_flate_prefix(stream, filters, MAX_DECOMPRESSED_BYTES) {
            out.insert((w, h, hash_bytes(&unwrapped)));
            let utrim = trim_trailing_pdf_eol(&unwrapped);
            if utrim.len() != unwrapped.len() {
                out.insert((w, h, hash_bytes(utrim)));
            }
        }
    }
}

struct PdfiumImageCandidate {
    width: u32,
    height: u32,
    raw_len: usize,
    raw_hash: [u8; 32],
    trimmed_raw_hash: [u8; 32],
    is_cmyk: bool,
    image: Option<DynamicImage>,
    raw_bytes: Option<Vec<u8>>,
}

fn collect_pdfium_images_from_iter<'a>(
    pdfium_doc: &PdfDocument<'_>,
    iter: impl Iterator<Item = PdfPageObject<'a>>,
    depth: usize,
    ctl: &dyn CancelCheck,
    skip_raw_fingerprints: Option<&HashSet<(u32, u32, [u8; 32])>>,
    depth_exceeded: &mut bool,
    out: &mut Vec<PdfiumImageCandidate>,
) -> Result<()> {
    if depth > MAX_FORM_DEPTH {
        *depth_exceeded = true;
        return Ok(());
    }
    for obj in iter {
        ctl.check()?;
        if let Some(form) = obj.as_x_object_form_object() {
            collect_pdfium_images_from_iter(
                pdfium_doc,
                form.iter(),
                depth + 1,
                ctl,
                skip_raw_fingerprints,
                depth_exceeded,
                out,
            )?;
            continue;
        }
        let Some(img) = obj.as_image_object() else {
            continue;
        };
        let width = u32::try_from(img.width().unwrap_or(0)).unwrap_or(0);
        let height = u32::try_from(img.height().unwrap_or(0)).unwrap_or(0);
        if width == 0 || height == 0 {
            continue;
        }
        let raw = img.get_raw_image_data().unwrap_or_default();
        let raw_hash = hash_bytes(&raw);
        let trimmed_raw_hash = hash_bytes(trim_trailing_pdf_eol(&raw));
        if let Some(skip) = skip_raw_fingerprints {
            if !raw.is_empty()
                && (skip.contains(&(width, height, raw_hash))
                    || skip.contains(&(width, height, trimmed_raw_hash)))
            {
                continue;
            }
        }
        let is_cmyk = matches!(img.color_space(), Ok(PdfColorSpace::DeviceCMYK));
        let image = if width as u64 * height as u64 <= MAX_PIXELS {
            img.get_raw_image()
                .ok()
                .or_else(|| img.get_processed_image(pdfium_doc).ok())
        } else {
            None
        };
        out.push(PdfiumImageCandidate {
            width,
            height,
            raw_len: raw.len(),
            raw_hash,
            trimmed_raw_hash,
            is_cmyk,
            image,
            raw_bytes: (!raw.is_empty()).then_some(raw),
        });
    }
    Ok(())
}

fn decode_via_pdfium_fallback(
    doc: &Document,
    stream: &Stream,
    w: u32,
    h: u32,
    pdfium_candidates: &[PdfiumImageCandidate],
) -> Option<DynamicImage> {
    let stream_hash = hash_bytes(&stream.content);
    let trimmed_hash = hash_bytes(trim_trailing_pdf_eol(&stream.content));
    let matched = pdfium_candidates
        .iter()
        .find(|c| {
            (c.raw_len == stream.content.len() && c.raw_hash == stream_hash)
                || c.trimmed_raw_hash == trimmed_hash
        })
        .or_else(|| {
            pdfium_candidates
                .iter()
                .find(|c| c.width == w && c.height == h)
        })?;
    let base = matched.image.clone()?;
    let cs = stream
        .dict
        .get(b"ColorSpace")
        .ok()
        .map(|o| resolve_colorspace(doc, o, 0))
        .unwrap_or(ColorSpaceInfo::Unsupported);
    let bpc = deref_int(doc, &stream.dict, b"BitsPerComponent").unwrap_or(8) as u32;
    Some(apply_masks(doc, stream, base, None, &cs, bpc))
}

fn extract_with_pdfium_only(
    r: PageRef,
    pdfium: (&PdfDocument<'_>, &PdfPage<'_>),
    working_size: u64,
    seen_fallback: &mut HashSet<(usize, String)>,
    res: &mut Value,
    cfg: &Export<'_>,
    job: &Job<'_>,
) -> Result<()> {
    let (pdfium_doc, page) = pdfium;
    let mut candidates = Vec::new();
    let mut depth_exceeded = false;
    collect_pdfium_images_from_iter(
        pdfium_doc,
        page.objects().iter(),
        0,
        job.ctl,
        None,
        &mut depth_exceeded,
        &mut candidates,
    )?;
    if depth_exceeded {
        append(
            res,
            "warnings",
            json!(format!(
                "第 {} 页存在过深嵌套的表单对象，部分深层图片已跳过。",
                r.index + 1
            )),
        );
    }
    for cand in candidates {
        job.ctl.check()?;
        let (ext, serial, data) = if let Some(raw) = cand
            .raw_bytes
            .filter(|b| !cand.is_cmyk && b.starts_with(&[0xFF, 0xD8, 0xFF]))
        {
            let serial = format!(
                "{}x{}:{}",
                cand.width,
                cand.height,
                hex::encode(&cand.raw_hash[..10])
            );
            if !seen_fallback.insert((r.source, serial.clone())) {
                continue;
            }
            let unit = format!("image:{}:{serial}", r.source);
            if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
                add_output(res, &path)?;
                continue;
            }
            check_memory(raw.len() as u64 * 2 + working_size + 16 * MIB, None)?;
            check_disk(cfg.dir, raw.len() as u64)?;
            ("jpg", serial, raw)
        } else {
            let pixels = cand.width as u64 * cand.height as u64;
            if pixels > MAX_PIXELS {
                append(
                    res,
                    "warnings",
                    json!(format!(
                        "第 {} 页存在超过 3200 万像素的内嵌图片，已跳过。",
                        r.index + 1
                    )),
                );
                continue;
            }
            let Some(img) = cand.image else {
                append(
                    res,
                    "warnings",
                    json!(format!(
                        "第 {} 页存在无法解码的内嵌图片，已跳过。",
                        r.index + 1
                    )),
                );
                continue;
            };
            let rgba = img.to_rgba8();
            let digest = Sha256::digest(rgba.as_raw());
            let serial = format!(
                "{}x{}:{}",
                cand.width,
                cand.height,
                hex::encode(&digest[..10])
            );
            if !seen_fallback.insert((r.source, serial.clone())) {
                continue;
            }
            let unit = format!("image:{}:{serial}", r.source);
            if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
                add_output(res, &path)?;
                continue;
            }
            check_memory(pixels * 8 + working_size * 2 + 16 * MIB, None)?;
            check_disk(cfg.dir, pixels * 4)?;
            ("png", serial, encode_png(&img)?)
        };
        let unit = format!("image:{}:{serial}", r.source);
        let name = format!(
            "{}_s{}_p{}_{}.{}",
            cfg.name,
            r.source + 1,
            r.index + 1,
            seen_fallback.len(),
            ext
        );
        let path = job.bytes(cfg.dir, &name, &unit, &data)?;
        add_output(res, &path)?;
    }
    Ok(())
}

pub(crate) fn extract_images(
    refs: &[PageRef],
    docs: &mut Sources<'_>,
    res: &mut Value,
    cfg: &Export<'_>,
) -> Result<()> {
    let job = *docs.job;
    let mut seen_xobj: HashSet<(usize, ObjectId)> = HashSet::new();
    let mut seen_inline: HashSet<(usize, String)> = HashSet::new();
    let mut pos = 0;
    while pos < refs.len() {
        let source_id = refs[pos].source;
        let src = docs.read(source_id)?;
        let working_size = src.size.max(src.data.len() as u64);
        let structure = src.structure().ok();
        let page_ids: Vec<ObjectId> = structure
            .as_ref()
            .map(|doc| doc.get_pages().into_values().collect())
            .unwrap_or_default();
        let pdfium_doc = src.document()?;
        let mut source_xobj_raw_hashes: HashSet<(u32, u32, [u8; 32])> = HashSet::new();
        let mut source_xobj_pixel_hashes: HashSet<(u32, u32, [u8; 32])> = HashSet::new();

        while pos < refs.len() && refs[pos].source == source_id {
            job.ctl.check()?;
            let r = refs[pos];
            let pdfium_page = pdfium_doc.pages().get(r.index as i32).map_err(error)?;

            if let (Some(doc), Some(&page_id)) = (structure.as_ref(), page_ids.get(r.index)) {
                let (found, depth_exceeded) = collect_page_images(doc, page_id);
                if depth_exceeded {
                    append(
                        res,
                        "warnings",
                        json!(format!(
                            "第 {} 页存在过深嵌套的表单对象，部分深层图片已跳过。",
                            r.index + 1
                        )),
                    );
                }
                let mut pdfium_cache: Option<Vec<PdfiumImageCandidate>> = None;
                let mut page_xobj_for_lazy_pixel_check: Vec<(u32, u32, ObjectId)> = Vec::new();

                for item in found {
                    job.ctl.check()?;
                    let Ok(stream) = doc.get_object(item.id).and_then(Object::as_stream) else {
                        continue;
                    };
                    let w = deref_int(doc, &stream.dict, b"Width")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    let h = deref_int(doc, &stream.dict, b"Height")
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0);
                    if w == 0 || h == 0 {
                        continue;
                    }
                    let filters = resolve_filters(doc, &stream.dict);
                    // Register raw fingerprints even if deduplicated or resumed from cache
                    // so Step 2 never re-extracts an already-handled XObject as an inline image.
                    register_xobj_raw_fingerprints(
                        stream,
                        w,
                        h,
                        &filters,
                        &mut source_xobj_raw_hashes,
                    );
                    page_xobj_for_lazy_pixel_check.push((w, h, item.id));

                    if !seen_xobj.insert((r.source, item.id)) {
                        continue;
                    }
                    // Preserve 2.7.1 v1 checkpoint unit key format `image:{source}:{xref}`.
                    let unit = format!("image:{}:{}", r.source, item.id.0);
                    if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
                        add_output(res, &path)?;
                        continue;
                    }
                    let has_mask = stream.dict.has(b"SMask") || stream.dict.has(b"Mask");
                    let cs = stream
                        .dict
                        .get(b"ColorSpace")
                        .ok()
                        .map(|o| resolve_colorspace(doc, o, 0))
                        .unwrap_or(ColorSpaceInfo::Unsupported);
                    let inverted = has_inverted_decode(doc, &stream.dict);
                    let last_filter = filters.last().map(Vec::as_slice);

                    let mut extracted: Option<(&'static str, Vec<u8>)> = None;

                    // 1. Native JPEG passthrough (lossless, zero re-encode, safe for >32MP).
                    if last_filter == Some(b"DCTDecode")
                        && !has_mask
                        && !inverted
                        && !matches!(cs, ColorSpaceInfo::Cmyk)
                    {
                        if let Some(raw_jpg) =
                            unwrap_flate_prefix(stream, &filters, MAX_DECOMPRESSED_BYTES)
                        {
                            if raw_jpg.starts_with(&[0xFF, 0xD8, 0xFF]) {
                                check_memory(
                                    raw_jpg.len() as u64 * 2 + working_size + 16 * MIB,
                                    None,
                                )?;
                                check_disk(cfg.dir, raw_jpg.len() as u64)?;
                                extracted = Some(("jpg", raw_jpg));
                            }
                        }
                    }

                    // 2. Native JPEG2000 passthrough.
                    if extracted.is_none() && last_filter == Some(b"JPXDecode") && !has_mask {
                        if let Some(raw_jpx) =
                            unwrap_flate_prefix(stream, &filters, MAX_DECOMPRESSED_BYTES)
                        {
                            if !raw_jpx.is_empty() {
                                check_memory(
                                    raw_jpx.len() as u64 * 2 + working_size + 16 * MIB,
                                    None,
                                )?;
                                check_disk(cfg.dir, raw_jpx.len() as u64)?;
                                let ext = if raw_jpx
                                    .starts_with(&[0x00, 0x00, 0x00, 0x0C, 0x6A, 0x50, 0x20, 0x20])
                                {
                                    "jp2"
                                } else {
                                    "jpx"
                                };
                                extracted = Some((ext, raw_jpx));
                            }
                        }
                    }

                    // 3. Pixel-decoded PNG (Flate/LZW/raw, SMask/Mask alpha, CMYK/Indexed/Gray, CCITT/JBIG2 fallback).
                    if extracted.is_none() {
                        let pixels = w as u64 * h as u64;
                        if pixels > MAX_PIXELS {
                            append(
                                res,
                                "warnings",
                                json!(format!(
                                    "第 {} 页内嵌图片（{}×{}）超过 3200 万像素，已跳过。",
                                    r.index + 1,
                                    w,
                                    h
                                )),
                            );
                            continue;
                        }
                        check_memory(pixels * 8 + working_size * 2 + 16 * MIB, None)?;
                        check_disk(cfg.dir, pixels * 4)?;
                        let decoded = decode_lopdf_stream_to_image(doc, stream, w, h, &filters)
                            .or_else(|| {
                                let list = pdfium_cache.get_or_insert_with(|| {
                                    let mut found_pdfium = Vec::new();
                                    let mut pdfium_deep = false;
                                    let _ = collect_pdfium_images_from_iter(
                                        &pdfium_doc,
                                        pdfium_page.objects().iter(),
                                        0,
                                        job.ctl,
                                        None,
                                        &mut pdfium_deep,
                                        &mut found_pdfium,
                                    );
                                    found_pdfium
                                });
                                decode_via_pdfium_fallback(doc, stream, w, h, list)
                            });
                        if let Some(img) = decoded {
                            let pixel_hash = hash_bytes(img.to_rgba8().as_raw());
                            source_xobj_pixel_hashes.insert((w, h, pixel_hash));
                            extracted = Some(("png", encode_png(&img)?));
                        } else {
                            append(
                                res,
                                "warnings",
                                json!(format!(
                                    "第 {} 页存在暂不支持解码的嵌入图片（对象 {}），已跳过。",
                                    r.index + 1,
                                    item.id.0
                                )),
                            );
                            continue;
                        }
                    }

                    if let Some((ext, data)) = extracted {
                        let name = format!(
                            "{}_s{}_p{}_{}.{}",
                            cfg.name,
                            r.source + 1,
                            r.index + 1,
                            item.id.0,
                            ext
                        );
                        let path = job.bytes(cfg.dir, &name, &unit, &data)?;
                        add_output(res, &path)?;
                    }
                }

                // Extract inline images (`BI ... ID ... EI`) from both page content streams
                // and nested Form XObject streams via PDFium, skipping any image object whose
                // raw stream or decoded pixels match an XObject already handled in Step 1.
                let mut pdfium_depth_exceeded = false;
                let extra_candidates = match pdfium_cache {
                    Some(cached) => cached
                        .into_iter()
                        .filter(|c| {
                            c.raw_bytes.is_none()
                                || (!source_xobj_raw_hashes
                                    .contains(&(c.width, c.height, c.raw_hash))
                                    && !source_xobj_raw_hashes.contains(&(
                                        c.width,
                                        c.height,
                                        c.trimmed_raw_hash,
                                    )))
                        })
                        .collect(),
                    None => {
                        let mut found_extra = Vec::new();
                        collect_pdfium_images_from_iter(
                            &pdfium_doc,
                            pdfium_page.objects().iter(),
                            0,
                            job.ctl,
                            Some(&source_xobj_raw_hashes),
                            &mut pdfium_depth_exceeded,
                            &mut found_extra,
                        )?;
                        found_extra
                    }
                };
                if pdfium_depth_exceeded && !depth_exceeded {
                    append(
                        res,
                        "warnings",
                        json!(format!(
                            "第 {} 页存在过深嵌套的表单对象，部分深层图片已跳过。",
                            r.index + 1
                        )),
                    );
                }

                let mut lazy_pixels_computed = false;
                for cand in extra_candidates {
                    job.ctl.check()?;
                    let pixels = cand.width as u64 * cand.height as u64;

                    // Preserve native inline JPEG / JP2 passthrough when unmasked & non-CMYK.
                    if let Some(raw) = cand
                        .raw_bytes
                        .as_ref()
                        .filter(|b| !cand.is_cmyk && b.starts_with(&[0xFF, 0xD8, 0xFF]))
                    {
                        let serial = format!(
                            "{}x{}:{}",
                            cand.width,
                            cand.height,
                            hex::encode(&cand.raw_hash[..10])
                        );
                        if !seen_inline.insert((r.source, serial.clone())) {
                            continue;
                        }
                        let unit = format!("image:{}:inline:{serial}", r.source);
                        if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
                            add_output(res, &path)?;
                            continue;
                        }
                        check_memory(raw.len() as u64 * 2 + working_size + 16 * MIB, None)?;
                        check_disk(cfg.dir, raw.len() as u64)?;
                        let name = format!(
                            "{}_s{}_p{}_inline_{}.jpg",
                            cfg.name,
                            r.source + 1,
                            r.index + 1,
                            seen_inline.len()
                        );
                        let path = job.bytes(cfg.dir, &name, &unit, raw)?;
                        add_output(res, &path)?;
                        continue;
                    }

                    if pixels > MAX_PIXELS {
                        append(
                            res,
                            "warnings",
                            json!(format!(
                                "第 {} 页内联图片（{}×{}）超过 3200 万像素，已跳过。",
                                r.index + 1,
                                cand.width,
                                cand.height
                            )),
                        );
                        continue;
                    }
                    let Some(img) = cand.image else {
                        append(
                            res,
                            "warnings",
                            json!(format!(
                                "第 {} 页存在无法解码的内联图片（{}×{}），已跳过。",
                                r.index + 1,
                                cand.width,
                                cand.height
                            )),
                        );
                        continue;
                    };
                    let rgba = img.to_rgba8();
                    let pixel_hash = hash_bytes(rgba.as_raw());
                    if source_xobj_pixel_hashes.contains(&(cand.width, cand.height, pixel_hash)) {
                        continue;
                    }
                    // If an XObject on this page shares identical dimensions and wasn't pixel-hashed
                    // yet (e.g. passthrough JPEG or checkpoint-reused stream whose PDFium raw bytes
                    // differed), lazily compute its decoded pixel hash once to avoid false duplicates.
                    if !lazy_pixels_computed
                        && page_xobj_for_lazy_pixel_check
                            .iter()
                            .any(|(xw, xh, _)| *xw == cand.width && *xh == cand.height)
                    {
                        lazy_pixels_computed = true;
                        for &(xw, xh, xid) in &page_xobj_for_lazy_pixel_check {
                            if xw as u64 * xh as u64 > MAX_PIXELS {
                                continue;
                            }
                            if let Ok(xstream) = doc.get_object(xid).and_then(Object::as_stream) {
                                let xfilters = resolve_filters(doc, &xstream.dict);
                                if let Some(ximg) =
                                    decode_lopdf_stream_to_image(doc, xstream, xw, xh, &xfilters)
                                {
                                    source_xobj_pixel_hashes.insert((
                                        xw,
                                        xh,
                                        hash_bytes(ximg.to_rgba8().as_raw()),
                                    ));
                                }
                            }
                        }
                        if source_xobj_pixel_hashes.contains(&(cand.width, cand.height, pixel_hash))
                        {
                            continue;
                        }
                    }

                    // Include image shape (width x height) in both dedup and checkpoint keys
                    // so distinct shapes sharing identical flat pixel bytes never collide.
                    let serial = format!(
                        "{}x{}:{}",
                        cand.width,
                        cand.height,
                        hex::encode(&pixel_hash[..10])
                    );
                    if !seen_inline.insert((r.source, serial.clone())) {
                        continue;
                    }
                    let unit = format!("image:{}:inline:{serial}", r.source);
                    if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
                        add_output(res, &path)?;
                        continue;
                    }
                    check_memory(pixels * 8 + working_size * 2 + 16 * MIB, None)?;
                    check_disk(cfg.dir, pixels * 4)?;
                    let data = encode_png(&img)?;
                    let name = format!(
                        "{}_s{}_p{}_inline_{}.png",
                        cfg.name,
                        r.source + 1,
                        r.index + 1,
                        seen_inline.len()
                    );
                    let path = job.bytes(cfg.dir, &name, &unit, &data)?;
                    add_output(res, &path)?;
                }
            } else {
                extract_with_pdfium_only(
                    r,
                    (&pdfium_doc, &pdfium_page),
                    working_size,
                    &mut seen_inline,
                    res,
                    cfg,
                    &job,
                )?;
            }

            job.step("提取原始图片", pos + 1, refs.len())?;
            pos += 1;
        }
    }

    if res["output_files"].as_array().is_none_or(|a| a.is_empty())
        && res["warnings"].as_array().is_none_or(|a| a.is_empty())
    {
        res["warnings"] = json!(["所选页面没有嵌入图片；矢量内容请使用“导出页面图片”。"]);
    }
    Ok(())
}
