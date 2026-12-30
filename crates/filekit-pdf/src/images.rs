use super::*;
use filekit_core::budget::{check_memory, MIB};
use image::metadata::Orientation;
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use std::io::{Cursor, Write};
use tiff::decoder::{Decoder, DecodingResult};
use tiff::ColorType;

pub fn encode(img: &RgbImage, jpeg: bool, quality: u8) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if jpeg {
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode_image(img)
            .map_err(error)?;
    } else {
        img.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .map_err(error)?;
    }
    Ok(bytes)
}

pub fn add_bitmap(
    doc: &mut Document,
    img: RgbImage,
    width: f32,
    height: f32,
    jpeg: Option<u8>,
) -> Result<ObjectId> {
    let (w, h) = img.dimensions();
    let (filter, encoded) = if let Some(q) = jpeg {
        ("DCTDecode", encode(&img, true, q)?)
    } else {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(img.as_raw())?;
        ("FlateDecode", z.finish()?)
    };
    let bitmap = doc.add_object(Stream::new(
        dictionary! {
            "Type"=>"XObject","Subtype"=>"Image","Width"=>w,"Height"=>h,
            "ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8,"Filter"=>filter
        },
        encoded,
    ));
    let contents = doc.add_object(Stream::new(
        dictionary! {},
        format!("q {width:.4} 0 0 {height:.4} 0 0 cm /Img Do Q").into_bytes(),
    ));
    Ok(doc.add_object(dictionary! {
        "Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),width.into(),height.into()],
        "Resources"=>dictionary!{"XObject"=>dictionary!{"Img"=>bitmap}},"Contents"=>contents
    }))
}

pub fn white_background(img: DynamicImage) -> RgbImage {
    white_background_with_alpha(img, false)
}

fn white_background_with_alpha(img: DynamicImage, premultiplied: bool) -> RgbImage {
    if !img.color().has_alpha() {
        return img.into_rgb8();
    }
    let rgba = img.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let blend = |c: u8| {
            if premultiplied {
                c.saturating_add(255 - a)
            } else {
                (255 - ((255 - c) as u32 * a as u32 + 127) / 255) as u8
            }
        };
        image::Rgb([blend(r), blend(g), blend(b)])
    })
}

// APNG can carry a standalone cover before the first animation control block.
// The animation decoder skips it, whereas an imported document keeps that page.
fn separate_png_cover(data: &[u8]) -> bool {
    let Some(mut tail) = data.get(8..) else {
        return false;
    };
    while let Some(header) = tail.get(..8) {
        match &header[4..] {
            b"fcTL" => return false,
            b"IDAT" => return true,
            _ => {}
        }
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let Some(rest) = tail.get(len.saturating_add(12)..) else {
            return false;
        };
        tail = rest;
    }
    false
}

fn animation(data: &[u8], format: ImageFormat) -> Result<Option<Animation<'_>>> {
    let cursor = Cursor::new(data);
    let (size, orientation, frames, cover) = match format {
        ImageFormat::Gif => {
            let d = image::codecs::gif::GifDecoder::new(cursor).map_err(error)?;
            (
                d.dimensions(),
                Orientation::NoTransforms,
                d.into_frames(),
                false,
            )
        }
        ImageFormat::WebP => {
            let mut d = image::codecs::webp::WebPDecoder::new(cursor).map_err(error)?;
            if !d.has_animation() {
                return Ok(None);
            }
            (
                d.dimensions(),
                d.orientation().map_err(error)?,
                d.into_frames(),
                false,
            )
        }
        ImageFormat::Png => {
            let mut d = image::codecs::png::PngDecoder::new(cursor).map_err(error)?;
            if !d.is_apng().map_err(error)? {
                return Ok(None);
            }
            (
                d.dimensions(),
                d.orientation().map_err(error)?,
                d.apng().map_err(error)?.into_frames(),
                separate_png_cover(data),
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(Animation {
        size,
        orientation,
        frames,
        cover,
    }))
}

struct Animation<'a> {
    size: (u32, u32),
    orientation: Orientation,
    frames: image::Frames<'a>,
    cover: bool,
}

pub fn decode(
    data: &[u8],
    ctl: &dyn CancelCheck,
    mut append: impl FnMut(RgbImage) -> Result<()>,
) -> Result<()> {
    let mut count = 0usize;
    let mut decoded = 0u64;
    let mut check = |w: u32, h: u32| -> Result<()> {
        ctl.check()?;
        let pixels = w as u64 * h as u64;
        if !(1..=MAX_PIXELS).contains(&pixels) {
            return Err(error("图片超过 3200 万像素或尺寸无效，请先缩小"));
        }
        count += 1;
        if count > 1000 {
            return Err(error("图片超过 1000 帧，请分批处理"));
        }
        check_memory(
            16 * MIB + 2 * data.len() as u64 + decoded * 2 + pixels * 24,
            None,
        )?;
        decoded += pixels * 3;
        Ok(())
    };
    let c = Cursor::new(data);
    let format = image::guess_format(data).map_err(error)?;
    if let Some(anim) = animation(data, format)? {
        let (w, h) = anim.size;
        if anim.cover {
            check(w, h)?;
            let mut cover = image::load_from_memory_with_format(data, format).map_err(error)?;
            cover.apply_orientation(anim.orientation);
            append(white_background(cover))?;
        }
        check(w, h)?;
        for (i, frame) in anim.frames.enumerate() {
            if i > 0 {
                check(w, h)?;
            }
            let mut frame = DynamicImage::ImageRgba8(frame.map_err(error)?.into_buffer());
            frame.apply_orientation(anim.orientation);
            append(white_background(frame))?;
        }
        return Ok(());
    }
    match format {
        ImageFormat::Tiff => {
            let mut dec = Decoder::new(c).map_err(error)?;
            loop {
                let (w, h) = dec.dimensions().map_err(error)?;
                check(w, h)?;
                let color = match dec.colortype() {
                    Ok(color) => color,
                    Err(tiff::TiffError::UnsupportedError(
                        tiff::TiffUnsupportedError::InterpretationWithBits(
                            tiff::tags::PhotometricInterpretation::RGBPalette,
                            _,
                        ),
                    )) => {
                        return Err(error(
                            "暂不支持索引调色板 TIFF，请先转换为 PNG 或 RGB TIFF 后导入",
                        ));
                    }
                    Err(err) => return Err(error(err)),
                };
                let orientation = dec
                    .get_tag_unsigned::<u16>(tiff::tags::Tag::Orientation)
                    .ok()
                    .and_then(|v| image::metadata::Orientation::from_exif(v as u8));
                let extra_samples = dec
                    .get_tag_u16_vec(tiff::tags::Tag::ExtraSamples)
                    .unwrap_or_default();
                let premultiplied = matches!(extra_samples.first(), Some(1));
                let colormap = if matches!(color, ColorType::Palette(_)) {
                    dec.get_tag_u16_vec(tiff::tags::Tag::ColorMap).ok()
                } else {
                    None
                };
                let buf = match dec.read_image().map_err(error)? {
                    DecodingResult::U8(v) => v,
                    DecodingResult::U16(v) => v.into_iter().map(|n| (n >> 8) as u8).collect(),
                    _ => return Err(error("不支持的 TIFF 位深")),
                };
                let bad = || error("TIFF 图像格式错误");
                let mut frame = match color {
                    ColorType::Gray(8 | 16) => DynamicImage::ImageLuma8(
                        image::GrayImage::from_raw(w, h, buf).ok_or_else(bad)?,
                    ),
                    ColorType::RGB(8 | 16) => {
                        DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, buf).ok_or_else(bad)?)
                    }
                    ColorType::RGBA(8 | 16) => DynamicImage::ImageRgba8(
                        image::RgbaImage::from_raw(w, h, buf).ok_or_else(bad)?,
                    ),
                    ColorType::GrayA(8 | 16)
                    | ColorType::Multiband {
                        bit_depth: 8 | 16,
                        num_samples: 2,
                    } if matches!(extra_samples.first(), Some(1 | 2)) => DynamicImage::ImageLumaA8(
                        image::GrayAlphaImage::from_raw(w, h, buf).ok_or_else(bad)?,
                    ),
                    ColorType::CMYK(8 | 16) | ColorType::CMYKA(8 | 16) => {
                        let step = if matches!(color, ColorType::CMYKA(_)) {
                            5
                        } else {
                            4
                        };
                        if buf.len() != step * w as usize * h as usize {
                            return Err(bad());
                        }
                        let rgba = image::RgbaImage::from_fn(w, h, |x, y| {
                            let at = (y * w + x) as usize * step;
                            let ink = &buf[at..at + step];
                            let component = |c: u8| {
                                (((255 - c) as u32 * (255 - ink[3]) as u32 + 127) / 255) as u8
                            };
                            image::Rgba([
                                component(ink[0]),
                                component(ink[1]),
                                component(ink[2]),
                                ink.get(4).copied().unwrap_or(255),
                            ])
                        });
                        DynamicImage::ImageRgba8(rgba)
                    }
                    ColorType::YCbCr(8 | 16) => {
                        if buf.len() != 3 * w as usize * h as usize {
                            return Err(bad());
                        }
                        let rgb = RgbImage::from_fn(w, h, |x, y| {
                            let at = (y * w + x) as usize * 3;
                            let yy = buf[at] as f32;
                            let cb = buf[at + 1] as f32 - 128.0;
                            let cr = buf[at + 2] as f32 - 128.0;
                            let r = (yy + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
                            let g = (yy - 0.344136 * cb - 0.714136 * cr)
                                .round()
                                .clamp(0.0, 255.0) as u8;
                            let b = (yy + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
                            image::Rgb([r, g, b])
                        });
                        DynamicImage::ImageRgb8(rgb)
                    }
                    ColorType::Palette(bits @ (1 | 2 | 4 | 8 | 16)) => {
                        let table = colormap.ok_or_else(bad)?;
                        let entries = table.len() / 3;
                        if entries == 0 || table.len() != entries * 3 {
                            return Err(bad());
                        }
                        let lookup = |idx: usize| -> image::Rgb<u8> {
                            let i = idx.min(entries - 1);
                            image::Rgb([
                                (table[i] >> 8) as u8,
                                (table[entries + i] >> 8) as u8,
                                (table[entries * 2 + i] >> 8) as u8,
                            ])
                        };
                        let rgb = if matches!(bits, 8 | 16) {
                            if buf.len() < w as usize * h as usize {
                                return Err(bad());
                            }
                            RgbImage::from_fn(w, h, |x, y| {
                                lookup(buf[(y * w + x) as usize] as usize)
                            })
                        } else {
                            let row = (w * bits as u32).div_ceil(8) as usize;
                            if buf.len() < row * h as usize {
                                return Err(bad());
                            }
                            let mask = (1u8 << bits) - 1;
                            RgbImage::from_fn(w, h, |x, y| {
                                let bit = x as usize * bits as usize;
                                let byte = buf[y as usize * row + bit / 8];
                                let idx = ((byte >> (8 - bits as usize - bit % 8)) & mask) as usize;
                                lookup(idx)
                            })
                        };
                        DynamicImage::ImageRgb8(rgb)
                    }
                    ColorType::Gray(bits @ (1 | 2 | 4)) => {
                        let row = (w * bits as u32).div_ceil(8) as usize;
                        if buf.len() < row * h as usize {
                            return Err(bad());
                        }
                        let mask = (1u8 << bits) - 1;
                        DynamicImage::ImageLuma8(image::GrayImage::from_fn(w, h, |x, y| {
                            let bit = x as usize * bits as usize;
                            let byte = buf[y as usize * row + bit / 8];
                            image::Luma([
                                ((byte >> (8 - bits as usize - bit % 8)) & mask) * (255 / mask)
                            ])
                        }))
                    }
                    _ => return Err(error("不支持的 TIFF 颜色空间")),
                };
                if let Some(o) = orientation {
                    frame.apply_orientation(o);
                }
                append(white_background_with_alpha(frame, premultiplied))?;
                if !dec.more_images() {
                    break;
                }
                dec.next_image().map_err(error)?;
            }
        }
        _ => {
            let mut decoder = ImageReader::new(c)
                .with_guessed_format()?
                .into_decoder()
                .map_err(error)?;
            let (w, h) = decoder.dimensions();
            check(w, h)?;
            let orientation = decoder.orientation().map_err(error)?;
            let mut frame = DynamicImage::from_decoder(decoder).map_err(error)?;
            frame.apply_orientation(orientation);
            append(white_background(frame))?;
        }
    }
    Ok(())
}

pub fn make_pdf(data: &[u8], ctl: &dyn CancelCheck) -> Result<Vec<u8>> {
    let mut doc = Document::with_version("1.7");
    let mut kids = Vec::new();
    let root = doc.new_object_id();
    decode(data, ctl, |img| {
        let (w, h) = img.dimensions();
        let id = add_bitmap(&mut doc, img, w as f32, h as f32, None)?;
        doc.get_dictionary_mut(id)
            .map_err(error)?
            .set("Parent", root);
        kids.push(Object::Reference(id));
        Ok(())
    })?;
    if kids.is_empty() {
        return Err(error("图片没有可用帧"));
    }
    doc.objects.insert(
        root,
        Object::Dictionary(dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>root});
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use filekit_core::task_control::NoopCancel;

    #[test]
    fn premultiplied_alpha_blends_without_dark_fringes() {
        // 50% red premultiplied: [128, 0, 0, 128] on white should be [255, 127, 127],
        // whereas straight alpha treats [128, 0, 0, 128] as dark red -> [191, 127, 127].
        let img = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([128, 0, 0, 128]),
        ));
        let pre = white_background_with_alpha(img.clone(), true);
        let straight = white_background_with_alpha(img, false);
        assert_eq!(pre.get_pixel(0, 0).0, [255, 127, 127]);
        assert_eq!(straight.get_pixel(0, 0).0, [191, 127, 127]);
    }

    #[test]
    fn decodes_ycbcr_tiff() {
        // Build a minimal uncompressed 2x1 8-bit YCbCr TIFF (white + pure red-ish).
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        let entries: u16 = 9;
        buf.extend_from_slice(&entries.to_le_bytes());
        let bps_offset = 8 + 2 + (entries as u32) * 12 + 4;
        let pixels_offset = bps_offset + 8;
        let push_tag = |out: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32| {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&val.to_le_bytes());
        };
        push_tag(&mut buf, 256, 4, 1, 2); // ImageWidth = 2
        push_tag(&mut buf, 257, 4, 1, 1); // ImageLength = 1
        push_tag(&mut buf, 258, 3, 3, bps_offset); // BitsPerSample = [8, 8, 8]
        push_tag(&mut buf, 259, 3, 1, 1); // Compression = None
        push_tag(&mut buf, 262, 3, 1, 6); // PhotometricInterpretation = YCbCr
        push_tag(&mut buf, 273, 4, 1, pixels_offset); // StripOffsets
        push_tag(&mut buf, 277, 3, 1, 3); // SamplesPerPixel = 3
        push_tag(&mut buf, 279, 4, 1, 6); // StripByteCounts = 6
        push_tag(&mut buf, 530, 3, 2, 0x0001_0001); // YCbCrSubSampling = [1, 1]
        buf.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(buf.len() as u32, bps_offset);
        for v in [8u16, 8u16, 8u16, 0u16] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(buf.len() as u32, pixels_offset);
        // Pixel 0: Y=255, Cb=128, Cr=128 -> RGB(255, 255, 255)
        // Pixel 1: Y=76, Cb=85, Cr=255 -> ~RGB(254, 0, 0)
        buf.extend_from_slice(&[255, 128, 128, 76, 85, 255]);
        let mut frames = Vec::new();
        decode(&buf, &NoopCancel, |img| {
            frames.push(img);
            Ok(())
        })
        .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].get_pixel(0, 0).0, [255, 255, 255]);
        let [r, g, b] = frames[0].get_pixel(1, 0).0;
        assert!(r > 240 && g < 15 && b < 15, "got [{r}, {g}, {b}]");
    }
}
