//! Offline PP-OCRv4. ONNX sessions are created only for OCR jobs.
use filekit_core::{assets::asset, CancelCheck, DesktopError};
use image::{
    imageops::{crop_imm, resize, rotate270, FilterType},
    GrayImage, Luma, RgbImage,
};
use imageproc::contours::{find_contours, BorderType};
use ort::{session::Session, value::Tensor};
use parking_lot::Mutex;
use serde::Serialize;
use std::sync::OnceLock;
type Result<T> = std::result::Result<T, DesktopError>;

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub text: String,
    pub confidence: f32,
    /// Top-left pixel coordinates in the supplied page image.
    pub bounds: [u32; 4],
}
struct Models {
    det: Session,
    rec: Session,
    keys: Vec<String>,
}
fn failure(e: impl std::fmt::Display) -> DesktopError {
    DesktopError::new("OCR_ERROR", format!("离线文字识别失败：{e}"))
}

fn resource_keys() -> Result<Vec<String>> {
    let dict = std::fs::read_to_string(asset("ocr/ppocr_keys_v1.txt")?)?;
    let mut keys = vec![String::new()];
    keys.extend(dict.lines().map(str::to_owned));
    keys.push(" ".to_owned());
    Ok(keys)
}

/// Validate the runtime without starting inference or allocating model sessions.
/// A missing component must not prevent other workbench actions.
pub fn check_support() -> Result<()> {
    static STATUS: OnceLock<Result<()>> = OnceLock::new();
    STATUS.get_or_init(|| {
        let runtime = asset("native/onnxruntime.dll")?;
        #[cfg(windows)]
        {
            let exe = std::env::current_exe()?;
            if let Some(folder) = exe.parent().filter(|p|p.join("assets/native/onnxruntime.dll").is_file()) {
                for name in ["msvcp140.dll","msvcp140_1.dll","vcruntime140.dll","vcruntime140_1.dll"] {
                    if !folder.join(name).is_file() {
                        return Err(DesktopError::new("OCR_RUNTIME_MISSING",
                            format!("程序目录缺少 {name}，请完整解压或重新安装 FileKit 后重启。")));
                    }
                }
            }
        }
        for name in [
            "ocr/ppocr_keys_v1.txt",
            "ocr/ch_PP-OCRv4_det_mobile.onnx",
            "ocr/ch_PP-OCRv4_rec_mobile.onnx",
        ] {
            asset(name)?;
        }
        // init_from loads the library and checks its API version. The actual
        // environment and model sessions remain lazy until the first OCR job.
        let _ = ort::init_from(runtime).map_err(|_| DesktopError::new("OCR_RUNTIME_LOAD",
            "无法加载离线识别组件，请完整解压或重新安装 FileKit，并检查 Microsoft Visual C++ x64 运行库。"))?;
        Ok(())
    }).clone()
}

fn infer(
    model: &mut Session,
    width: usize,
    height: usize,
    vals: Vec<f32>,
) -> Result<(Vec<usize>, Vec<f32>)> {
    let input = Tensor::from_array(([1usize, 3, height, width], vals)).map_err(failure)?;
    let result = model.run(ort::inputs![input]).map_err(failure)?;
    let (shape, data) = result[0].try_extract_tensor::<f32>().map_err(failure)?;
    Ok((shape.iter().map(|d| *d as usize).collect(), data.to_vec()))
}

impl Models {
    fn load() -> Result<Self> {
        check_support()?;
        let env = ort::init_from(asset("native/onnxruntime.dll")?)
            .map_err(failure)?
            .with_telemetry(false)
            .build()
            .map_err(failure)?;
        let threads = std::thread::available_parallelism().map_or(2, |v| v.get().min(4));
        let session = |file: &str| -> Result<Session> {
            Session::builder(&env)
                .map_err(failure)?
                .with_intra_threads(threads)
                .map_err(failure)?
                .commit_from_file(asset(file)?)
                .map_err(failure)
        };
        Ok(Self {
            det: session("ocr/ch_PP-OCRv4_det_mobile.onnx")?,
            rec: session("ocr/ch_PP-OCRv4_rec_mobile.onnx")?,
            keys: resource_keys()?,
        })
    }

    fn boxes(&mut self, img: &RgbImage) -> Result<Vec<[u32; 4]>> {
        let (w, h) = img.dimensions();
        let factor = (1440. / w.max(h) as f32).min(1.0);
        let dim = |n: u32| ((n as f32 * factor / 32.).round().max(1.) as u32) * 32;
        let (dw, dh) = (dim(w), dim(h));
        let thumb = resize(img, dw, dh, FilterType::Triangle);
        let size = (dw * dh) as usize;
        let mut input = vec![0.; size * 3];
        for (i, p) in thumb.pixels().enumerate() {
            for c in 0..3 {
                input[c * size + i] = (f32::from(p.0[2 - c]) / 255. - [0.485, 0.456, 0.406][c])
                    / [0.229, 0.224, 0.225][c];
            }
        }
        let (shape, scores) = infer(&mut self.det, dw as usize, dh as usize, input)?;
        if shape != [1, 1, dh as usize, dw as usize] || scores.len() != size {
            return Err(failure("检测模型输出尺寸异常"));
        }
        let binary = GrayImage::from_fn(dw + 2, dh + 2, |x, y| {
            Luma([
                if x > 0
                    && x <= dw
                    && y > 0
                    && y <= dh
                    && scores[((y - 1) * dw + x - 1) as usize] > 0.30
                {
                    255
                } else {
                    0
                },
            ])
        });
        let sx = w as f32 / dw as f32;
        let sy = h as f32 / dh as f32;
        let mut boxes = vec![];
        for contour in find_contours::<i32>(&binary) {
            if contour.border_type != BorderType::Outer
                || contour.parent.is_some()
                || contour.points.len() < 4
            {
                continue;
            }
            let (mut l, mut t, mut r, mut b) = (dw, dh, 0, 0);
            for p in contour.points {
                l = l.min((p.x - 1) as u32);
                t = t.min((p.y - 1) as u32);
                r = r.max(p.x as u32);
                b = b.max(p.y as u32);
            }
            if r <= l + 2 || b <= t + 2 {
                continue;
            }
            let mut n = 0usize;
            let mut sum = 0.;
            for y in t..b {
                for &s in &scores[(y * dw + l) as usize..(y * dw + r) as usize] {
                    if s > 0.3 {
                        n += 1;
                        sum += s;
                    }
                }
            }
            if n < 10 || sum / (n as f32) < 0.52 {
                continue;
            }
            let (bw, bh) = ((r - l) as f32, (b - t) as f32);
            let pad = 1.55 * bw * bh / (2. * (bw + bh));
            let x = ((l as f32 - pad) * sx).floor() as u32;
            let y = ((t as f32 - pad) * sy).floor() as u32;
            let x2 = (((r as f32 + pad) * sx).ceil() as u32).min(w);
            let y2 = (((b as f32 + pad) * sy).ceil() as u32).min(h);
            if x2 > x && y2 > y {
                boxes.push([x, y, x2 - x, y2 - y]);
            }
        }
        if boxes.len() > 2500 {
            return Err(failure("当前页的文字区域过多，请缩小扫描范围"));
        }
        // First establish rows, then sort each row left to right.
        boxes.sort_by_key(|v| v[1] + v[3] / 2);
        let mut rows = boxes.as_mut_slice();
        while let Some(first) = rows.first().copied() {
            let end = rows
                .iter()
                .position(|r| r[1] + r[3] / 2 > first[1] + first[3])
                .unwrap_or(rows.len());
            let (row, rest) = rows.split_at_mut(end);
            row.sort_by_key(|v| v[0]);
            rows = rest;
        }
        Ok(boxes)
    }

    fn recognize(&mut self, img: &RgbImage, lang: &str) -> Result<(String, f32)> {
        let w = (img.width() as f32 * 48. / img.height() as f32)
            .ceil()
            .clamp(4., 1920.) as u32;
        let width = w.max(320) as usize;
        let crop = resize(img, w, 48, FilterType::Triangle);
        let mut input = vec![0f32; 3 * 48 * width];
        for (x, y, px) in crop.enumerate_pixels() {
            for c in 0..3 {
                input[(c * 48 + y as usize) * width + x as usize] =
                    f32::from(px.0[2 - c]) / 127.5 - 1.;
            }
        }
        let (shape, data) = infer(&mut self.rec, width, 48, input)?;
        if shape.len() != 3 || shape[2] != self.keys.len() {
            return Err(failure(format!("文字字典与模型不符 {shape:?}")));
        }
        let mut last = 0;
        let mut text = String::new();
        let (mut sum, mut count) = (0., 0);
        for row in data.chunks_exact(shape[2]) {
            let (idx, &prob) = row
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .ok_or_else(|| failure("空识别结果"))?;
            if idx > 0 && idx != last {
                let symbol = &self.keys[idx];
                if lang != "eng" || symbol.is_ascii() {
                    text.push_str(symbol);
                    sum += prob;
                    count += 1;
                }
            }
            last = idx;
        }
        Ok((text.trim().to_string(), sum / (count.max(1) as f32)))
    }
}

pub fn recognize_page(
    img: &RgbImage,
    language: &str,
    control: &dyn CancelCheck,
) -> Result<Vec<Line>> {
    if !matches!(language, "chi_sim" | "eng" | "chi_sim+eng") {
        return Err(failure("请选择简体中文、英文或中英混合"));
    }
    if img.width() == 0 || img.height() == 0 {
        return Err(failure("图像尺寸无效"));
    }
    control.check()?;
    static MODELS: OnceLock<Mutex<Option<Models>>> = OnceLock::new();
    let mut loaded = MODELS.get_or_init(Default::default).lock();
    if loaded.is_none() {
        *loaded = Some(Models::load()?);
    }
    let models = loaded.as_mut().ok_or_else(|| failure("初始化模型失败"))?;
    let regions = models.boxes(img)?;
    let mut lines = vec![];
    for bounds in regions {
        control.check()?;
        let [x, y, w, h] = bounds;
        let mut crop = crop_imm(img, x, y, w, h).to_image();
        if h > 2 * w {
            crop = rotate270(&crop);
        }
        let (text, confidence) = models.recognize(&crop, language)?;
        if !text.is_empty() && confidence >= 0.50 {
            lines.push(Line {
                text,
                confidence,
                bounds,
            });
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use filekit_core::task_control::NoopCancel;
    #[test]
    fn rejects_invalid_language_before_model_load() {
        assert!(recognize_page(&RgbImage::new(5, 5), "fr", &NoopCancel).is_err());
    }
    #[test]
    fn real_chinese_english_invoice() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/native/05-chinese-scan.png");
        let image = image::open(path).unwrap().to_rgb8();
        let lines = recognize_page(&image, "chi_sim+eng", &NoopCancel).unwrap();
        let text = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<String>()
            .replace(' ', "");
        eprintln!("{lines:?}");
        assert!(
            text.contains("工具箱") && text.contains("发票") && text.contains("12345678"),
            "{text}"
        );
        assert!(text.to_lowercase().contains("invoice"), "{text}");
    }
}
