//! PDFium belongs to the caller. Workers only receive detached RGB buffers,
//! even when a decoder asks for another DPI. Commit in source order.
use super::{
    detector::{Completed, Detector},
    plan::Plan,
    PageResult,
};
use filekit_core::budget::{check_memory, memory_budget, MIB};
use filekit_pdf::{
    error,
    source::{render_scan, render_size},
    Job, Result, Source,
};
use image::RgbImage;
use serde_json::Value;
use std::{
    collections::VecDeque,
    ops::Range,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::mpsc,
    time::Instant,
};

pub(super) struct Schedule {
    pub mode: &'static str,
    pub threads: usize,
    pub depth: usize,
    pub gpu: bool,
}

impl Schedule {
    pub fn new(o: &Value, plan: &Plan<'_>, count: usize) -> Result<Self> {
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        let big = count >= 100 && plan.roi.is_none();
        let (mode, threads, depth, gpu) = match o["performance_mode"].as_str() {
            Some("eco") => ("eco", 1, 1, false),
            Some("smart") => (
                "smart",
                cores.div_ceil(2).min(6),
                if big { 3 } else { 2 },
                big && plan.stamp,
            ),
            Some("performance") => ("performance", cores.min(8), 4, count >= 50 && plan.stamp),
            // Old presets and interrupted tasks keep their explicit switches.
            Some("custom") | None => (
                "custom",
                if o["enable_multithread"] == true {
                    cores.min(8)
                } else {
                    1
                },
                3,
                o["enable_gpu"] == true,
            ),
            _ => return Err(error("性能模式无效，请重新选择扫描性能模式")),
        };
        // Never pre-render pages which a user-defined skip might exclude.
        let depth = if plan.skip_pages > 0 {
            1
        } else {
            depth.min(threads).min(count).max(1)
        };
        Ok(Self {
            mode,
            threads,
            depth,
            gpu,
        })
    }
}

/// Reserve simultaneous scratch buffers, not just RGB. A retry retains
/// the first view while another image is rendered and decoded.
fn page_budget(plan: Plan<'_>, pixels: u64, retry_pixels: u64) -> u64 {
    let bytes_per_pixel = if plan.feature {
        32
    } else if plan.qr {
        24
    } else {
        20
    };
    let base = pixels * bytes_per_pixel;
    let retry = if retry_pixels == 0 {
        0
    } else {
        pixels * if plan.roi.is_some() { 7 } else { 4 } + retry_pixels * 24
    };
    base.max(retry) + 24 * MIB
}

enum Message {
    Retry {
        index: usize,
        dpi: usize,
        reply: mpsc::Sender<Result<RgbImage>>,
    },
    Finished {
        index: usize,
        page: Box<Result<Completed>>,
    },
}

struct Pending {
    cost: u64,
    page: Option<Result<Completed>>,
}

fn process(
    worker: Detector<'_>,
    job: &Job<'_>,
    index: usize,
    img: RgbImage,
    send: mpsc::Sender<Message>,
) {
    // The coordinator owns a sender too. Always signal completion, even if
    // a third-party decoder panics, so it cannot wait forever on this slot.
    let page = catch_unwind(AssertUnwindSafe(|| {
        worker.evaluate(
            img,
            |dpi| {
                let (reply, response) = mpsc::channel();
                send.send(Message::Retry { index, dpi, reply })
                    .map_err(|_| error("扫描渲染已结束"))?;
                response.recv().map_err(|_| error("扫描渲染已中断"))?
            },
            job,
        )
    }))
    .unwrap_or_else(|_| Err(error(format!("第 {} 页识别异常中断", index + 1))));
    let _ = send.send(Message::Finished {
        index,
        page: Box::new(page),
    });
}

/// A worker may request another DPI from any slot. Never wait on just the
/// oldest worker's receiver: later workers can occupy all available threads.
fn take_next(
    events: &mpsc::Receiver<Message>,
    pending: &mut VecDeque<Pending>,
    first: usize,
    mut render: impl FnMut(usize, usize) -> Result<RgbImage>,
) -> Result<(u64, Completed)> {
    while pending.front().is_some_and(|slot| slot.page.is_none()) {
        match events.recv().map_err(|_| error("扫描识别已中断"))? {
            Message::Retry { index, dpi, reply } => {
                let _ = reply.send(render(index, dpi));
            }
            Message::Finished { index, page } => {
                let slot = index
                    .checked_sub(first)
                    .and_then(|offset| pending.get_mut(offset))
                    .ok_or_else(|| error("扫描页序异常"))?;
                slot.page = Some(*page);
            }
        }
    }
    let slot = pending.pop_front().ok_or_else(|| error("扫描队列为空"))?;
    Ok((slot.cost, slot.page.ok_or_else(|| error("扫描结果为空"))??))
}

pub(super) fn scan(
    detector: &mut Detector<'_>,
    job: &Job<'_>,
    source: &Source,
    range: Range<usize>,
    mut commit: impl FnMut(usize, PageResult, usize) -> Result<()>,
) -> Result<()> {
    let pool = detector.pool.clone();
    let plan = detector.plan;
    let retry_dpi = plan.retry_dpis().max();
    let budget = memory_budget();
    let mut reserved = 0;
    let mut i = range.start;
    let total = range.end;
    let depth = detector.stats.pipeline_depth;
    pool.in_place_scope_fifo(|scope| {
        // Dropping events before joining the scope also disconnects waiting
        // retry replies on cancellation, a render error or a failed commit.
        let (sender, events) = mpsc::channel();
        let mut pdf = source.document()?;
        let mut rendered = 0;
        let mut pending = VecDeque::new();
        while i < total {
            job.step("scanning", i, total)?;
            while pending.len() < depth && i + pending.len() < total {
                job.ctl.check()?;
                let index = i + pending.len();
                // Release PDFium's page caches. Reopen only the same verified
                // in-memory bytes, never the possibly modified path on disk.
                if rendered == 128 {
                    pdf = source.document()?;
                    rendered = 0;
                }
                let page = pdf.pages().get(index as i32).map_err(error)?;
                let pixels = |dpi| render_size(&page, dpi, None).map(|(w, h)| w as u64 * h as u64);
                let cost = page_budget(
                    plan,
                    pixels(plan.dpi)?,
                    retry_dpi.map(pixels).transpose()?.unwrap_or(0),
                );
                if !pending.is_empty() && reserved + cost > budget {
                    break;
                }
                check_memory(cost, Some(budget))?;
                let start = Instant::now();
                let img = render_scan(&page, plan.dpi)?;
                rendered += 1;
                detector.stats.render_seconds += start.elapsed().as_secs_f64();
                let worker = detector.worker();
                let send = sender.clone();
                scope.spawn_fifo(move |_| process(worker, job, index, img, send));
                pending.push_back(Pending { cost, page: None });
                reserved += cost;
            }
            detector.stats.peak_in_flight = detector.stats.peak_in_flight.max(pending.len());
            let (cost, page) = take_next(&events, &mut pending, i, |index, dpi| {
                job.ctl.check()?;
                let page = pdf.pages().get(index as i32).map_err(error)?;
                render_scan(&page, dpi)
            })?;
            reserved -= cost;
            job.ctl.check()?;
            let result = detector.accept(page, job);
            let skip = if result.marked {
                plan.skip_pages.min(total - i - 1)
            } else {
                0
            };
            detector.stats.pages_skipped += skip;
            let next = i + 1 + skip;
            commit(i, result, next)?;
            i = next;
        }
        Ok(())
    })
}
