use super::*;
use crate::{
    assemble::{Assembler, IndexedDocument, Selection},
    overlay::{effective_ocr_dpi, page_needs_ocr, recognize_rotated, TextLayer},
    source::{dimensions, render, rotation},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use filekit_core::{
    budget::{check_disk, check_memory, MIB},
    path_utils::safe_output_name,
};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    rc::Rc,
};

#[derive(Clone, Copy, Serialize, Deserialize, Debug)]
pub(crate) struct PageRef {
    pub(crate) source: usize,
    pub(crate) index: usize,
    #[serde(default)]
    pub(crate) rotation: i64,
}
#[derive(Clone)]
pub(crate) struct Info {
    pub(crate) count: usize,
    pub(crate) signature: String,
    pub(crate) size: u64,
    pub(crate) working_size: u64,
}
pub(crate) struct Sources<'a> {
    pub(crate) paths: Vec<String>,
    pub(crate) specs: Vec<Option<Info>>,
    pub(crate) expected: Option<&'a Vec<Value>>,
    pub(crate) job: &'a Job<'a>,
    single_scan: bool,
    snapshot: Option<Rc<Source>>,
}
impl Sources<'_> {
    pub(crate) fn read(&mut self, i: usize) -> Result<Rc<Source>> {
        let path = self.paths.get(i).ok_or_else(|| error("来源编号超出范围"))?;
        if let Some(src) = &self.snapshot {
            self.job.ctl.check()?;
            return Ok(src.clone());
        }
        let expected = if let Some(values) = self.expected {
            Some(
                values
                    .get(i)
                    .and_then(Value::as_str)
                    .ok_or_else(|| error("文件快照无效，请重新载入"))?,
            )
        } else {
            self.specs[i].as_ref().map(|info| info.signature.as_str())
        };
        let src = if self.single_scan {
            let src = Rc::new(Source::open_scan(
                path,
                expected,
                self.job.guard,
                self.job.ctl,
            )?);
            self.snapshot = Some(src.clone());
            src
        } else {
            Rc::new(Source::open(path, expected, self.job.guard, self.job.ctl)?)
        };
        self.specs[i] = Some(Info {
            count: src.count,
            signature: src.signature.clone(),
            size: src.size,
            working_size: src.size.max(src.data.len() as u64),
        });
        Ok(src)
    }
    fn info(&mut self, i: usize) -> Result<&Info> {
        if self.specs.get(i).is_none_or(Option::is_none) {
            self.read(i)?;
        }
        self.specs[i].as_ref().ok_or_else(|| error("文件不可读"))
    }
    fn refs(&mut self, opts: &Value) -> Result<Vec<PageRef>> {
        let mut refs = vec![];
        if let Some(arr) = opts.get("pages").filter(|v| !v.is_null()) {
            let vec = arr
                .as_array()
                .filter(|v| !v.is_empty() && v.len() <= MAX_PAGES)
                .ok_or_else(|| error("请保留 1–100000 页"))?;
            for v in vec {
                let r: PageRef =
                    serde_json::from_value(v.clone()).map_err(|_| error("页面引用无效"))?;
                if r.index >= self.info(r.source)?.count
                    || !matches!(r.rotation, 0 | 90 | 180 | 270)
                {
                    return Err(error("页码或旋转角度无效"));
                }
                refs.push(r);
            }
        } else {
            for i in 0..self.paths.len() {
                let count = self.info(i)?.count;
                if refs.len() + count > MAX_PAGES {
                    return Err(error("输入总页数超过 100000，请分批处理"));
                }
                refs.extend((0..count).map(|index| PageRef {
                    source: i,
                    index,
                    rotation: 0,
                }));
            }
        }
        Ok(refs)
    }
    fn each(
        &mut self,
        refs: &[PageRef],
        mut work: impl FnMut(usize, PageRef, &PdfPage<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut pos = 0;
        while pos < refs.len() {
            let id = refs[pos].source;
            let src = self.read(id)?;
            let doc = src.document()?;
            while pos < refs.len() && refs[pos].source == id {
                self.job.ctl.check()?;
                let page = doc.pages().get(refs[pos].index as i32).map_err(error)?;
                work(pos, refs[pos], &page)?;
                pos += 1;
            }
        }
        Ok(())
    }
}

fn grouped(refs: &[PageRef]) -> Vec<(usize, Vec<Selection>)> {
    let mut map = HashMap::new();
    let mut by_source: Vec<(usize, Vec<Selection>)> = Vec::new();
    for (position, r) in refs.iter().enumerate() {
        let group = *map.entry(r.source).or_insert_with(|| {
            by_source.push((r.source, Vec::new()));
            by_source.len() - 1
        });
        by_source[group].1.push(Selection {
            position,
            index: r.index,
            rotation: r.rotation,
        });
    }
    by_source
}

fn groups(
    action: &str,
    mut refs: Vec<PageRef>,
    docs: &mut Sources<'_>,
    opts: &Value,
    res: &mut Value,
) -> Result<Vec<Vec<PageRef>>> {
    if action == "interleave" {
        if docs.paths.len() != 2 {
            return Err(error("正反面交错合并需要恰好两个文件"));
        }
        let (front, mut back): (Vec<_>, Vec<_>) = refs.into_iter().partition(|p| p.source == 0);
        if opts["reverse_back"] == true {
            back.reverse();
        }
        if front.len() != back.len() {
            res["warnings"] = json!(["正反面页数不同，多出的页面已保留在末尾。"]);
        }
        refs = vec![];
        for i in 0..front.len().max(back.len()) {
            refs.extend(front.get(i));
            refs.extend(back.get(i));
        }
    }
    if action == "segments" {
        let list = opts["segments"]
            .as_array()
            .filter(|a| docs.paths.len() == 1 && !a.is_empty() && a.len() <= MAX_PAGES)
            .ok_or_else(|| error("复核分段无效"))?;
        let n = docs.info(0)?.count;
        // A scan review declares its excluded markers, even when the list is
        // empty. General workbench groups may intentionally reorder pages.
        let excluded: Option<Vec<usize>> = opts
            .get("excluded_pages")
            .map(|raw| {
                let pages = raw
                    .as_array()
                    .filter(|a| a.len() <= n)
                    .ok_or_else(|| error("复核排除页无效"))?;
                pages
                    .iter()
                    .map(|p| number(p, 0, n - 1, "排除页码"))
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let mut expected = excluded
            .as_deref()
            .map(|pages| {
                filekit_core::scan_types::review_pages(n, pages)
                    .ok_or_else(|| error("复核排除页无效"))
            })
            .transpose()?;
        let mut seen = HashSet::new();
        let mut output_pages = 0;
        let mut groups = vec![];
        for segment in list {
            let indices = segment
                .as_array()
                .filter(|g| !g.is_empty())
                .ok_or_else(|| error("复核页码无效"))?;
            let mut part = vec![];
            for v in indices {
                let index = number(v, 0, n - 1, "分段页码")?;
                if let Some(pages) = expected.as_mut() {
                    if pages.next() != Some(index) {
                        return Err(error("复核页序或排除范围有误，请重新复核"));
                    }
                } else if !seen.insert(index) {
                    return Err(error("分段页码重复，请重新复核"));
                }
                output_pages += 1;
                part.push(PageRef {
                    source: 0,
                    index,
                    rotation: 0,
                });
            }
            groups.push(part);
        }
        if expected.is_some_and(|mut pages| pages.next().is_some()) {
            return Err(error("复核结果遗漏页面，请重新复核"));
        }
        res["output_pages"] = json!(output_pages);
        return Ok(groups);
    }
    match opts["output_mode"].as_str().unwrap_or("single") {
        "single" => Ok(vec![refs]),
        "chunks" => Ok(refs
            .chunks(integer(opts, "chunk_pages", 200, 1, 10_000)?)
            .map(|p| p.to_vec())
            .collect()),
        "source" => Ok(grouped(&refs)
            .into_iter()
            .map(|(_, items)| items.into_iter().map(|s| refs[s.position]).collect())
            .collect()),
        _ => Err(error("未知的输出分卷方式")),
    }
}

fn turned(img: image::RgbImage, angle: i64) -> image::RgbImage {
    match angle {
        90 => image::imageops::rotate90(&img),
        180 => image::imageops::rotate180(&img),
        270 => image::imageops::rotate270(&img),
        _ => img,
    }
}

struct Capture {
    spool: Option<std::fs::File>,
    ranges: Vec<(u64, u64)>,
    preview: Vec<Option<Value>>,
}

impl Capture {
    fn new(total: usize, remaining: usize, text: bool) -> Result<Self> {
        Ok(Self {
            spool: if text {
                Some(tempfile::tempfile()?)
            } else {
                None
            },
            ranges: vec![(0, 0); total],
            preview: vec![None; remaining.min(total)],
        })
    }
    fn push(&mut self, i: usize, text: &str) -> Result<()> {
        if let Some(p) = self.preview.get_mut(i) {
            *p = Some(
                json!({"page":i+1,"text":text.chars().take(4000).collect::<String>(),"truncated":text.chars().nth(4000).is_some()}),
            );
        }
        if let Some(f) = &mut self.spool {
            let start = f.stream_position()?;
            writeln!(f, "\n===== 第 {} 页 =====\n{text}", i + 1)?;
            self.ranges[i] = (start, f.stream_position()? - start);
        }
        Ok(())
    }
    fn save(&mut self, unit: &str, path: &Path, res: &mut Value, job: &Job<'_>) -> Result<()> {
        for mut p in self.preview.iter_mut().filter_map(Option::take) {
            p["output_file"] = json!(path);
            append(res, "recognized_text", p["text"].clone());
            append(res, "ocr_pages", p);
        }
        res["ocr_total_pages"] =
            json!(res["ocr_total_pages"].as_u64().unwrap_or(0) + self.ranges.len() as u64);
        res["ocr_preview_limit"] = json!(20);
        res["ocr_preview_chars"] = json!(4000);
        if let Some(f) = &mut self.spool {
            let name = format!(
                "{}_文字.txt",
                path.file_stem().unwrap_or_default().to_string_lossy()
            );
            let dir = path.parent().ok_or_else(|| error("输出路径无效"))?;
            let output = job.publish(dir, &name, unit, "text", f.metadata()?.len(), |out| {
                out.write_all(&[0xef, 0xbb, 0xbf])?;
                for (offset, len) in &self.ranges {
                    job.ctl.check()?;
                    f.seek(SeekFrom::Start(*offset))?;
                    std::io::copy(&mut (&mut *f).take(*len), out)?;
                }
                Ok(())
            })?;
            append(res, "text_files", json!(output));
        }
        Ok(())
    }
}

pub(crate) fn append(res: &mut Value, k: &str, item: Value) {
    if !res[k].is_array() {
        res[k] = json!([]);
    }
    if let Some(a) = res[k].as_array_mut() {
        a.push(item);
    }
}

pub(crate) fn add_output(res: &mut Value, path: &Path) -> Result<()> {
    let size = std::fs::metadata(path)?.len();
    res["bytes_after"] = json!(res["bytes_after"].as_u64().unwrap_or(0) + size);
    append(res, "output_files", json!(path));
    Ok(())
}

fn preview(
    action: &str,
    refs: &[PageRef],
    opts: &Value,
    docs: &mut Sources<'_>,
    res: &mut Value,
) -> Result<()> {
    let job = *docs.job;
    if action == "thumbnails" {
        let size = integer(opts, "thumbnail_size", 360, 120, 1400)?;
        if refs.len() > 24 || (size > 360 && refs.len() > 1) {
            return Err(error("每批缩略图最多 24 页，高清预览每次只处理一页"));
        }
        res["thumbnails"] = json!([]);
        docs.each(refs, |i, r, p| {
            let img = render(p, if size > 360 { 200 } else { 100 }, Some(size as u32))?;
            let data = STANDARD.encode(images::encode(&img, true, 72)?);
            let mut item = json!(r);
            item["data_url"] = json!(format!("data:image/jpeg;base64,{data}"));
            append(res, "thumbnails", item);
            job.step("生成缩略图", i + 1, refs.len())
        })
    } else {
        res["candidates"] = json!([]);
        res["checked"] = json!(refs.len());
        docs.each(refs, |i, r, p| {
            let gray = image::imageops::grayscale(&render(p, 100, Some(1200))?);
            let n = gray.len() as f64;
            let ink = gray.iter().filter(|&&v| v < 220).count() as f64 / n;
            let mean = gray.iter().map(|&v| v as u64).sum::<u64>() as f64 / n;
            if mean > 242.
                && ink < 0.0008
                && p.text().map_err(error)?.all().trim().is_empty()
                && p.annotations().is_empty()
            {
                let mut item = json!(r);
                item["ink_ratio"] = json!(ink);
                item["brightness"] = json!(mean);
                append(res, "candidates", item);
            }
            job.step("检查空白页", i + 1, refs.len())
        })
    }
}

pub(crate) struct Export<'a> {
    pub(crate) dir: &'a Path,
    pub(crate) name: String,
    pub(crate) dpi: usize,
    pub(crate) quality: u8,
    pub(crate) compression: &'a str,
    pub(crate) ocr: bool,
    pub(crate) text: bool,
    pub(crate) language: &'a str,
}

fn export_images(
    action: &str,
    refs: &[PageRef],
    opts: &Value,
    docs: &mut Sources<'_>,
    res: &mut Value,
    cfg: &Export<'_>,
) -> Result<()> {
    if action == "extract_images" {
        return crate::extract::extract_images(refs, docs, res, cfg);
    }
    let job = *docs.job;
    let jpeg = match opts["image_format"].as_str().unwrap_or("png") {
        "png" => false,
        "jpeg" => true,
        _ => return Err(error("图片格式须为 PNG 或 JPEG")),
    };
    docs.each(refs, |i, r, p| {
        let unit = format!("page:{i}");
        let path = if let Some(path) = job.events.cached(cfg.dir, &unit, "image")? {
            path
        } else {
            let img = turned(render(p, cfg.dpi, None)?, r.rotation);
            let name = format!(
                "{}_{:04}.{}",
                cfg.name,
                i + 1,
                if jpeg { "jpg" } else { "png" }
            );
            job.bytes(
                cfg.dir,
                &name,
                &unit,
                &images::encode(&img, jpeg, cfg.quality)?,
            )?
        };
        add_output(res, &path)?;
        job.step("导出图片", i + 1, refs.len())
    })
}

fn export_documents(
    action: &str,
    refs: Vec<PageRef>,
    opts: &Value,
    docs: &mut Sources<'_>,
    res: &mut Value,
    cfg: &Export<'_>,
) -> Result<()> {
    let job = *docs.job;
    let groups = groups(action, refs, docs, opts, res)?;
    let raster = cfg.compression == "raster";
    // Estimate rendered pixel budgets for raster/OCR exports before creating any files.
    let mut pixels_by_page: HashMap<(usize, usize), u64> = HashMap::new();
    if raster || cfg.ocr {
        let render_dpi = if cfg.ocr { cfg.dpi.max(150) } else { cfg.dpi } as f64;
        let mut by_src: HashMap<usize, HashSet<usize>> = HashMap::new();
        for group in &groups {
            for r in group {
                by_src.entry(r.source).or_default().insert(r.index);
            }
        }
        for (src_id, indices) in by_src {
            job.ctl.check()?;
            let src = docs.read(src_id)?;
            let doc = src.document()?;
            for idx in indices {
                job.ctl.check()?;
                if let Ok(page) = doc.pages().get(idx as i32) {
                    if let Ok((w, h)) = dimensions(&page) {
                        let px = ((w as f64) * (h as f64) * (render_dpi / 72.0).powi(2))
                            .min(MAX_PIXELS as f64)
                            .max(1.0) as u64;
                        pixels_by_page.insert((src_id, idx), px);
                    }
                }
            }
        }
    }
    let mut planned = 0u64;
    for (g, group) in groups.iter().enumerate() {
        let unit = format!("group:{g}");
        let reused_pdf = job.events.cached(cfg.dir, &unit, "pdf")?;
        let reused_text = if cfg.text {
            job.events.cached(cfg.dir, &unit, "text")?
        } else {
            None
        };
        if reused_pdf.is_some() && (!cfg.text || reused_text.is_some()) {
            continue;
        }
        let mut bytes = 0u64;
        let mut peak = 0u64;
        for (i, items) in grouped(group) {
            let info = docs.info(i)?;
            peak = peak.max(info.working_size);
            bytes += info.working_size * items.len() as u64 / info.count as u64;
        }
        let encoded_pixels: u64 = group
            .iter()
            .map(|r| {
                pixels_by_page
                    .get(&(r.source, r.index))
                    .copied()
                    .unwrap_or(0)
            })
            .sum();
        let peak_pixels: u64 = group
            .iter()
            .map(|r| {
                pixels_by_page
                    .get(&(r.source, r.index))
                    .copied()
                    .unwrap_or(0)
            })
            .max()
            .unwrap_or(0);
        let overhead = group.len() as u64 * 16384;
        let pixel_mem = (encoded_pixels * 3 / 4).saturating_add(peak_pixels.saturating_mul(12));
        check_memory(16 * MIB + peak * 2 + bytes + overhead + pixel_mem, None)?;
        let unit_disk = bytes.max(encoded_pixels * 3 / 4) + overhead;
        if reused_pdf.is_none() {
            planned = planned.saturating_add(unit_disk);
        } else {
            planned = planned.saturating_add(group.len() as u64 * 65536);
        }
    }
    if planned > 0 {
        check_disk(cfg.dir, planned)?;
    }
    let n = groups.len();
    // A reviewed split always has exactly one validated source. Pin its
    // verified snapshot across outputs. Avoid re-reading, hashing, parsing and
    // walking thousands of pages once for each short segment. Multi-source
    // exports keep their existing one-source-at-a-time memory bound.
    let parsed = (action == "segments" && !raster && n > 1 && planned > 0)
        .then(|| docs.read(0)?.structure())
        .transpose()?;
    let index = parsed.as_ref().map(IndexedDocument::new);
    for (g, group) in groups.into_iter().enumerate() {
        job.step("准备输出", g, n)?;
        let unit = format!("group:{g}");
        let filename = if action == "segments"
            || opts["output_mode"] == "chunks"
            || opts["output_mode"] == "source"
        {
            format!("{}_{:03}.pdf", cfg.name, g + 1)
        } else {
            format!("{}.pdf", cfg.name)
        };
        if let Some(p) = job.events.cached(cfg.dir, &unit, "pdf")? {
            let text = job.events.cached(cfg.dir, &unit, "text")?;
            if !cfg.text || text.is_some() {
                add_output(res, &p)?;
                if let Some(text) = text {
                    append(res, "text_files", json!(text));
                }
                if cfg.ocr {
                    res["ocr_total_pages"] =
                        json!(res["ocr_total_pages"].as_u64().unwrap_or(0) + group.len() as u64);
                }
                job.step("已复用输出", g + 1, n)?;
                continue;
            }
        }
        let mut builder = Assembler::new(group.len())?;
        let mut layer = TextLayer::default();
        let done = res["ocr_pages"].as_array().map_or(0, Vec::len);
        let mut capture = Capture::new(group.len(), 20usize.saturating_sub(done), cfg.text)?;
        let mut finished = 0;
        for (id, selection) in grouped(&group) {
            let src = docs.read(id)?;
            if let Some(index) = &index {
                builder.import_indexed(index, &selection, job.ctl)?;
            } else if !raster {
                builder.import(&src.structure()?, &selection, job.ctl)?;
            }
            if raster || cfg.ocr {
                let doc = src.document()?;
                for sel in &selection {
                    job.ctl.check()?;
                    let p = doc.pages().get(sel.index as i32).map_err(error)?;
                    if raster {
                        // Render raster JPEG at the user's chosen compression DPI.
                        let raster_img = turned(render(&p, cfg.dpi, None)?, sel.rotation);
                        let (mut w, mut h) = dimensions(&p)?;
                        if sel.rotation % 180 != 0 {
                            std::mem::swap(&mut w, &mut h);
                        }
                        builder.put_image(sel.position, raster_img.clone(), w, h, cfg.quality)?;
                        if cfg.ocr {
                            let ocr_img = if cfg.dpi >= 150 {
                                raster_img
                            } else {
                                turned(render(&p, 150, None)?, sel.rotation)
                            };
                            let (lines, text) = recognize_rotated(
                                &p,
                                &ocr_img,
                                sel.rotation,
                                cfg.language,
                                true,
                                job.ctl,
                            )?;
                            layer.add(
                                &mut builder.doc,
                                builder.pages[sel.position],
                                &ocr_img,
                                0,
                                &lines,
                            )?;
                            capture.push(sel.position, &text)?;
                        }
                    } else if cfg.ocr {
                        let (needs_ocr, original_text, large_images) = page_needs_ocr(&p, false)?;
                        if !needs_ocr {
                            capture.push(sel.position, original_text.trim())?;
                        } else {
                            let ocr_dpi = effective_ocr_dpi(cfg.dpi, &large_images);
                            let ocr_img = turned(render(&p, ocr_dpi, None)?, sel.rotation);
                            let total_rot = (rotation(&p) + sel.rotation).rem_euclid(360);
                            let (lines, text) = recognize_rotated(
                                &p,
                                &ocr_img,
                                sel.rotation,
                                cfg.language,
                                false,
                                job.ctl,
                            )?;
                            layer.add(
                                &mut builder.doc,
                                builder.pages[sel.position],
                                &ocr_img,
                                total_rot,
                                &lines,
                            )?;
                            capture.push(sel.position, &text)?;
                        }
                    }
                    finished += 1;
                    job.step(
                        if cfg.ocr {
                            "识别文字"
                        } else {
                            "压缩页面"
                        },
                        finished,
                        group.len(),
                    )?;
                }
            } else {
                finished += selection.len();
                job.step("整理页面", finished, group.len())?;
            }
        }
        layer.finish(&mut builder.doc)?;
        let mut doc = builder.finish(&cfg.name)?;
        let path = job.publish_pdf(
            cfg.dir,
            &filename,
            &unit,
            &mut doc,
            cfg.compression == "lossless",
        )?;
        add_output(res, &path)?;
        if cfg.ocr {
            capture.save(&unit, &path, res, &job)?;
        }
        job.step("已完成输出单元", g + 1, n)?;
    }
    Ok(())
}

pub fn valid_action(value: &Value) -> bool {
    matches!(
        value.as_str(),
        Some(
            "inspect"
                | "thumbnails"
                | "detect_blank"
                | "assemble"
                | "segments"
                | "compress"
                | "ocr"
                | "interleave"
                | "export_images"
                | "extract_images"
        )
    )
}
/// Shared by file inspection, newly scanned documents and restored reviews.
/// Machine capabilities must be queried locally, never restored from a saved workspace.
pub fn ocr_status() -> Value {
    match filekit_ocr::check_support() {
        Ok(()) => json!({"available":true,"languages":["chi_sim","eng"]}),
        Err(e) => json!({"available":false,"languages":[],"message":e.message}),
    }
}

pub fn run(p: &Value, job: &Job<'_>) -> Result<Value> {
    let files = strings(&p["files"])?;
    let opts = &p["options"];
    if !opts.is_object() && !opts.is_null() {
        return Err(error("选项必须是对象"));
    }
    let action = p["action"].as_str().unwrap_or_default();
    if !valid_action(&p["action"]) {
        return Err(error("未知 PDF 操作"));
    }
    let expected = opts["signatures"].as_array();
    if !opts["signatures"].is_null() && expected.is_none_or(|e| e.len() != files.len()) {
        return Err(error("文件快照无效，请重新载入"));
    }
    let mut docs = Sources {
        single_scan: filekit_security::is_scan_source(action, files.len()),
        snapshot: None,
        specs: vec![None; files.len()],
        paths: files,
        expected,
        job,
    };
    let mut res = json!({"action":action,"output_files":[],"errors":[],"cancelled":false,"bytes_before":0,"bytes_after":0});
    if action == "inspect" {
        res["ocr"] = ocr_status();
        res["sources"] = json!([]);
        let mut pages = 0;
        for i in 0..docs.paths.len() {
            job.step("读取文件", i, docs.paths.len())?;
            let result = docs.read(i).and_then(|src| {
                if pages + src.count > MAX_PAGES {
                    return Err(error("本次输入总页数超过 100000，请分批处理"));
                }
                let v = src.describe(&docs.paths[i], opts["compact_inspect"] == true, job.ctl)?;
                pages += src.count;
                Ok(v)
            });
            match result {
                Ok(v) => append(&mut res, "sources", v),
                Err(e) if opts["partial_inspect"] == true && !e.is_cancelled() => {
                    append(&mut res, "errors", json!(format!("{}：{e}", docs.paths[i])))
                }
                Err(e) => return Err(e),
            }
            job.step("已导入文件", i + 1, docs.paths.len())?;
        }
    } else {
        let refs = docs.refs(opts)?;
        let total = docs
            .specs
            .iter()
            .flatten()
            .map(|spec| spec.count)
            .sum::<usize>();
        let distinct = refs
            .iter()
            .map(|r| (r.source, r.index))
            .collect::<HashSet<_>>()
            .len();
        res["input_pages"] = json!(total);
        res["output_pages"] = json!(refs.len());
        res["comparison_eligible"] = json!(
            matches!(action, "assemble" | "compress" | "ocr" | "interleave")
                && refs.len() == total
                && distinct == total
        );
        if matches!(action, "thumbnails" | "detect_blank") {
            preview(action, &refs, opts, &mut docs, &mut res)?;
        } else {
            let dir = Path::new(opts["output_dir"].as_str().unwrap_or_default());
            job.prepare_output(dir)?;
            let mut name = safe_output_name(
                opts["filename"].as_str().unwrap_or("处理结果"),
                "处理结果",
                false,
            );
            if name.to_ascii_lowercase().ends_with(".pdf") {
                name.truncate(name.len() - 4);
            }
            let compression = opts["compression"]
                .as_str()
                .unwrap_or(if action == "compress" {
                    "lossless"
                } else {
                    "none"
                });
            if !matches!(compression, "none" | "raster" | "lossless") {
                return Err(error("未知压缩模式"));
            }
            let ocr = opts["ocr"] == true || action == "ocr";
            if ocr && !matches!(action, "export_images" | "extract_images") {
                filekit_ocr::check_support()?;
            }
            let cfg = Export {
                dir,
                name: name.chars().take(100).collect(),
                dpi: integer(opts, "dpi", 150, 72, 400)?,
                quality: integer(opts, "quality", 80, 30, 100)? as u8,
                compression,
                ocr,
                text: ocr && opts["ocr_text"] == true,
                language: opts["language"].as_str().unwrap_or("chi_sim+eng"),
            };
            let result = if matches!(action, "export_images" | "extract_images") {
                export_images(action, &refs, opts, &mut docs, &mut res, &cfg)
            } else {
                export_documents(action, refs, opts, &mut docs, &mut res, &cfg)
            };
            if let Err(e) = result {
                if e.is_cancelled() {
                    res["cancelled"] = json!(true);
                } else if res["output_files"]
                    .as_array()
                    .is_some_and(|v| !v.is_empty())
                {
                    append(&mut res, "errors", json!(e.message));
                } else {
                    return Err(e);
                }
            }
        }
    }
    res["bytes_before"] = json!(docs.specs.iter().flatten().map(|s| s.size).sum::<u64>());
    Ok(res)
}
