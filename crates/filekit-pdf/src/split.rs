use super::*;
use crate::assemble::{bookmarks, Assembler, Selection};
use filekit_core::{
    atomic::plan_output_path,
    path_utils::{normalize_case_key, safe_output_name},
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

fn split_files(p: &Value) -> Result<Vec<String>> {
    let mut files = paths_with_limit(&p["pdf_paths"], 5000)?;
    let mut seen = HashSet::new();
    files.retain(|f| seen.insert(normalize_case_key(Path::new(f))));
    Ok(files)
}

#[derive(Serialize, Debug)]
struct Part {
    filename: String,
    page_range: [usize; 2],
}
#[derive(Serialize, Debug)]
struct Plan {
    valid: bool,
    message: String,
    page_count: Option<usize>,
    output_dir: PathBuf,
    outputs: Vec<Part>,
}
fn folder(path: &str, config: &Value) -> PathBuf {
    config["output_dir"]
        .as_str()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(path).parent().unwrap_or(Path::new("")).to_owned())
}
fn ranges(raw: &str, pages: usize) -> Result<(Vec<[usize; 2]>, bool)> {
    let mut out = Vec::new();
    let mut clipped = false;
    for (i, item) in raw.split([',', '，']).enumerate() {
        if i >= MAX_SOURCE_PAGES {
            return Err(error("拆分区间过多"));
        }
        let invalid = || {
            error(format!(
                "第 {} 个页码范围无效，请使用 1-3,5,7-9 等格式",
                i + 1
            ))
        };
        let parse = |s: &str| {
            s.trim()
                .parse::<usize>()
                .ok()
                .filter(|&page| page > 0)
                .ok_or_else(invalid)
        };
        let (a, b) = item.split_once('-').unwrap_or((item, item));
        let (a, b) = (parse(a)?, parse(b)?);
        if b < a {
            return Err(error(format!("第 {} 个范围的结束页不能小于起始页", i + 1)));
        }
        if a > pages {
            return Err(error(format!(
                "第 {} 个范围的起始页超出文档总页数 {pages}",
                i + 1
            )));
        }
        // A batch may share an open-ended upper bound. Only truncate a valid
        // interval, never turn an out-of-range start into an extra last page.
        clipped |= b > pages;
        out.push([a, b.min(pages)]);
    }
    Ok((out, clipped))
}

fn signatures(config: &Value, count: usize) -> Result<Vec<Option<&str>>> {
    let Some(raw) = config.get("signatures") else {
        return Ok(vec![None; count]);
    };
    let invalid = || error("来源快照无效，请重新选择 PDF");
    raw.as_array()
        .filter(|v| v.len() == count)
        .ok_or_else(invalid)?
        .iter()
        .map(|sig| {
            sig.as_str()
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(Some)
                .ok_or_else(invalid)
        })
        .collect()
}
fn plan(
    path: &str,
    config: &Value,
    src: &Source,
    structure: Option<&lopdf::Document>,
) -> Result<Plan> {
    if src.image {
        return Err(error("请选择 PDF 文档"));
    }
    let stem = Path::new(path)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy();
    let prefix = config["file_prefix"].as_str().unwrap_or("");
    let n = src.count;
    let mode = config["mode"].as_str().unwrap_or("by_page_count");
    let mut msg = "OK";
    let mut outputs = vec![];
    let mut part = |base: String, range: [usize; 2]| {
        outputs.push(Part {
            filename: safe_output_name(&format!("{prefix}{base}.pdf"), "拆分", true),
            page_range: range,
        })
    };
    match mode {
        "by_page_count" | "by_file_size" => {
            let per = if mode == "by_file_size" {
                let size = config
                    .get("max_size")
                    .map_or(Some(10.), Value::as_f64)
                    .filter(|v| *v > 0. && v.is_finite())
                    .ok_or_else(|| error("拆分大小必须为正数"))?;
                let max = if config["size_unit"] == "KB" {
                    size * 1024.
                } else {
                    size * 1048576.
                };
                if max < src.size as f64 {
                    msg = "按大小拆分基于平均页大小估算，图像密集页面可能导致输出大小存在偏差";
                }
                ((max * n as f64 / src.size as f64) as usize).clamp(1, n)
            } else {
                (config["page_count"].as_u64().unwrap_or(10) as usize).clamp(1, n)
            };
            for (i, start) in (1..=n).step_by(per).enumerate() {
                part(
                    if n == per {
                        stem.to_string()
                    } else {
                        format!("{stem}_part{}", i + 1)
                    },
                    [start, (start + per - 1).min(n)],
                );
            }
        }
        "by_page_range" => {
            let (ranges, clipped) = ranges(config["page_ranges"].as_str().unwrap_or(""), n)?;
            if clipped {
                msg = "部分结束页超过文档总页数，已截到文档末页";
            }
            if ranges.iter().map(|[a, b]| b - a + 1).sum::<usize>() > MAX_PAGES {
                return Err(error("拆分输出页数超过 100000"));
            }
            for (i, span) in ranges.into_iter().enumerate() {
                part(format!("{stem}_range{}", i + 1), span);
            }
        }
        "by_bookmark" => {
            let owned;
            let doc = if let Some(d) = structure {
                d
            } else {
                owned = src.structure()?;
                &owned
            };
            let level = config["bookmark_level"].as_u64().unwrap_or(1).max(1) as usize;
            let mut marks = bookmarks(doc);
            marks.retain(|(l, _, _)| *l == level);
            marks.sort_by_key(|m| m.2);
            marks.dedup_by_key(|m| m.2);
            if marks.is_empty() {
                msg = "没有匹配该级别的书签，将整份文档另存为一个文件";
                part(stem.to_string(), [1, n]);
            } else {
                if marks[0].2 > 1 {
                    marks.insert(0, (level, "前置页面".into(), 1));
                }
                for (i, (_, title, start)) in marks.iter().enumerate() {
                    let title: String = title
                        .chars()
                        .take(50)
                        .map(|c| {
                            if c.is_alphanumeric() || "-_. ".contains(c) {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect();
                    let title = if title.trim().is_empty() {
                        "未命名"
                    } else {
                        title.trim()
                    };
                    let end = marks.get(i + 1).map_or(n, |m| m.2 - 1);
                    part(format!("{title}_{}", i + 1), [*start, end]);
                }
            }
        }
        _ => return Err(error("不支持的拆分模式")),
    }
    Ok(Plan {
        valid: true,
        message: msg.to_owned(),
        page_count: Some(n),
        output_dir: folder(path, config),
        outputs,
    })
}

pub fn preview(method: &str, p: &Value, job: &Job<'_>) -> Result<Value> {
    if method == "pdf_split.validate" {
        let path = p["pdf_path"].as_str().unwrap_or_default();
        let open = if p["scan_source"] == true {
            Source::open_scan
        } else {
            Source::open
        };
        return Ok(match open(path, None, job.guard, job.ctl) {
            Ok(src) if !src.image => json!({
                "valid":true,"page_count":src.count,"signature":src.signature,"message":"OK"
            }),
            Ok(_) => json!({"valid":false,"page_count":null,"message":"请选择 PDF 文档"}),
            Err(e) => json!({"valid":false,"page_count":null,"message":e.message}),
        });
    }
    let cfg = &p["config"];
    let mut used = HashSet::new();
    let mut single = |path: &str, signature: Option<&str>| -> Plan {
        Source::open(path, signature, job.guard, job.ctl)
            .and_then(|src| plan(path, cfg, &src, None))
            .and_then(|mut preview| {
                for output in &mut preview.outputs {
                    let planned =
                        plan_output_path(&preview.output_dir, &output.filename, &mut used)?;
                    output.filename = planned
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                }
                Ok(preview)
            })
            .unwrap_or_else(|e| Plan {
                valid: false,
                message: e.message,
                page_count: None,
                output_dir: folder(path, cfg),
                outputs: vec![],
            })
    };
    if method != "pdf_split.preview_many" {
        let plan = single(
            p["pdf_path"].as_str().unwrap_or_default(),
            signatures(cfg, 1)?[0],
        );
        return Ok(json!(plan));
    }
    let mut lines = vec![];
    let mut plans = json!({});
    let files = split_files(p)?;
    let expected = signatures(cfg, files.len())?;
    for (path, signature) in files.iter().zip(expected) {
        let plan = single(path, signature);
        let base = Path::new(path)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        if !plan.valid {
            lines.push(format!("{base}  {}", plan.message));
        } else {
            lines.push(format!(
                "{base}  ({} 页)",
                plan.page_count.unwrap_or_default()
            ));
            lines.push(format!("  输出目录: {}", plan.output_dir.display()));
            if plan.message != "OK" {
                lines.push(format!("  {}", plan.message));
            }
            for part in &plan.outputs {
                let [a, b] = part.page_range;
                lines.push(format!("  - {}  ({a}-{b})", part.filename));
                if lines.len() > MAX_PAGES {
                    return Err(error("拆分结果过多，请分批处理"));
                }
            }
        }
        plans[path] = json!(plan);
    }
    Ok(json!({"plans":plans,"lines":lines}))
}

pub fn save_range(
    doc: &crate::assemble::IndexedDocument<'_>,
    range: [usize; 2],
    dir: &Path,
    name: &str,
    unit: &str,
    job: &Job<'_>,
) -> Result<PathBuf> {
    job.ctl.check()?;
    if let Some(p) = job.events.cached(dir, unit, "pdf")? {
        return Ok(p);
    }
    let [first, last] = range;
    if first < 1 || first > last || last > MAX_SOURCE_PAGES {
        return Err(error("拆分区间无效"));
    }
    let selected: Vec<_> = (first - 1..last)
        .enumerate()
        .map(|(position, index)| Selection {
            position,
            index,
            rotation: 0,
        })
        .collect();
    let mut builder = Assembler::new(selected.len())?;
    builder.import_indexed(doc, &selected, job.ctl)?;
    let mut result = builder.finish(name)?;
    job.publish_pdf(dir, name, unit, &mut result, false)
}

pub fn run(p: &Value, job: &Job<'_>) -> Result<Value> {
    let files = split_files(p)?;
    let cfg = &p["config"];
    let expected = signatures(cfg, files.len())?;
    let mut outputs = vec![];
    let mut errors = vec![];
    let mut operations = vec![];
    let mut successful = 0;
    let mut cancelled = false;
    for (idx, path) in files.iter().enumerate() {
        let before = outputs.len();
        let mut count = 0;
        let result = (|| -> Result<()> {
            job.step("拆分文档", idx, files.len())?;
            let src = Source::open(path, expected[idx], job.guard, job.ctl)?;
            count = src.count;
            let doc = src.structure()?;
            let plan = plan(path, cfg, &src, Some(&doc))?;
            let doc = crate::assemble::IndexedDocument::new(&doc);
            for (i, part) in plan.outputs.iter().enumerate() {
                job.step("输出分卷", i, plan.outputs.len())?;
                let unit = format!("split:{idx}:{i}");
                outputs.push(save_range(
                    &doc,
                    part.page_range,
                    &plan.output_dir,
                    &part.filename,
                    &unit,
                    job,
                )?);
            }
            Ok(())
        })();
        let err = match result {
            Ok(()) => {
                successful += 1;
                None
            }
            Err(e) if e.is_cancelled() => {
                cancelled = true;
                Some(e.message)
            }
            Err(e) => {
                errors.push(format!("处理文件失败 {path}：{e}"));
                Some(e.message)
            }
        };
        let added = &outputs[before..];
        operations.push(json!({"original_path":path,"operation_type":cfg["mode"],"success":err.is_none(),
            "error_message":err,"total_pages":count,"output_files":&added[..added.len().min(100)],"output_count":added.len(),
            "timestamp":chrono::Local::now().to_rfc3339()}));
        if cancelled {
            break;
        }
    }
    Ok(
        json!({"total":files.len(),"successful":successful,"failed":errors.len(),"cancelled":cancelled,"errors":errors,"output_files":outputs,"operations":operations}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_keeps_completed_split_files() {
        struct StopSecond;
        impl crate::output::Events for StopSecond {
            fn progress(&self, _: &str, _: usize, _: usize) {}
            fn cached(&self, _: &Path, unit: &str, _: &str) -> Result<Option<PathBuf>> {
                if unit == "split:0:1" {
                    Err(DesktopError::cancelled())
                } else {
                    Ok(None)
                }
            }
        }
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/native/01-front.pdf");
        let output = tempfile::tempdir().unwrap();
        let job = Job {
            guard: &InputGuard::unguarded(),
            ctl: &filekit_core::task_control::NoopCancel,
            events: &StopSecond,
        };
        let r = run(&json!({"pdf_paths":[path],"config":{"mode":"by_page_count","page_count":1,"output_dir":output.path()}}), &job).unwrap();
        assert_eq!(r["cancelled"], true, "{r}");
        assert_eq!(r["output_files"].as_array().unwrap().len(), 1);
        assert_eq!(r["operations"][0]["output_count"], 1);
        assert!(Path::new(r["output_files"][0].as_str().unwrap()).is_file());
    }
    #[test]
    fn preview_and_run_share_the_host_limit_and_deduplicate_inputs() {
        let paths = json!({"pdf_paths":vec!["one.pdf";5000]});
        assert_eq!(split_files(&paths).unwrap(), ["one.pdf"]);
        assert!(strings(&paths["pdf_paths"]).is_err());
        assert!(split_files(&json!({"pdf_paths":vec!["one.pdf";5001]})).is_err());
    }
    #[test]
    fn ranges_clamp_without_silently_exporting_invalid_input() {
        assert_eq!(
            ranges("1-3,5,7-21", 8).unwrap(),
            (vec![[1, 3], [5, 5], [7, 8]], true)
        );
        assert_eq!(
            ranges("1-3， 5 , 6-6", 6).unwrap(),
            (vec![[1, 3], [5, 5], [6, 6]], false)
        );
        for range in [
            "",
            "1-3-5,abc",
            "1,bad,4",
            "2-1",
            "1-5,9",
            "0",
            "1,,2",
            "1,",
            "9-12",
            "-1",
            "1-0",
        ] {
            assert!(ranges(range, 8).is_err(), "{range}");
        }
    }
    #[test]
    fn preview_and_output_agree_on_conflicts_and_changed_content() {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().join("示例.pdf");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/native/03-scan-markers.pdf"),
            &name,
        )
        .unwrap();
        let job = Job {
            guard: &InputGuard::unguarded(),
            ctl: &filekit_core::task_control::NoopCancel,
            events: &(),
        };
        let valid = preview("pdf_split.validate", &json!({"pdf_path":name}), &job).unwrap();
        assert_eq!(valid["signature"].as_str().unwrap().len(), 64);
        let mut p = json!({"pdf_paths":[name],"pdf_path":name,
          "config":{"mode":"by_page_count","page_count":10,"signatures":[valid["signature"]]}});
        let plan = preview("pdf_split.preview", &p, &job).unwrap();
        let batch = preview("pdf_split.preview_many", &p, &job).unwrap();
        assert_eq!(plan["outputs"][0]["filename"], "示例_2.pdf");
        assert_eq!(batch["plans"][name.to_str().unwrap()], plan);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let done = run(&p, &job).unwrap();
        assert_eq!(
            done["output_files"][0],
            json!(dir.path().join("示例_2.pdf"))
        );
        p["config"]["signatures"][0] = json!("0".repeat(64));
        assert_eq!(
            preview("pdf_split.preview", &p, &job).unwrap()["valid"],
            false
        );
        assert_eq!(run(&p, &job).unwrap()["failed"], 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
