//! Fixed concurrency, bounded waiting and cooperative pause/cancellation.
//! The supervisor can still issue control requests while a worker is rendering.
use super::{reply, task::Task, Result, Stores};
use filekit_core::DesktopError;
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const RUNNING: usize = 3;
const WAITING: usize = 50;
#[derive(Default)]
struct State {
    active: HashMap<String, Arc<Task>>,
    pending: VecDeque<Arc<Task>>,
    stopped: bool,
}
#[derive(Default)]
pub struct Queue {
    state: Mutex<State>,
    changed: Condvar,
}
impl Queue {
    pub fn submit(
        &self,
        rpc_id: &Value,
        method: &str,
        kind: &'static str,
        p: Value,
        stores: Option<Arc<Stores>>,
    ) -> Result<()> {
        let id = p["task_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{kind}_{}", Uuid::new_v4().simple()));
        if id.len() > 256 || id.chars().any(char::is_control) {
            return Err(DesktopError::protocol("无效任务 ID"));
        }
        let mut state = self.state.lock();
        if state.stopped || state.pending.len() >= WAITING {
            return Err(DesktopError::new("QUEUE_FULL", "任务队列已满，请稍后再试"));
        }
        if state.active.contains_key(&id) || state.pending.iter().any(|t| t.id == id) {
            return Err(DesktopError::protocol("任务 ID 已存在"));
        }
        let busy = state.active.len() + state.pending.iter().filter(|t| !t.ctl.is_paused()).count();
        let queued = busy >= RUNNING;
        let position = (busy + 1).saturating_sub(RUNNING);
        let task = Task::create(id.clone(), method.to_owned(), kind, p, queued, stores)?;
        // A fast job must not be able to complete before its acknowledgement.
        reply(
            rpc_id,
            Ok(json!({"task_id":id,"queued":queued,"position":position})),
        );
        state.pending.push_back(task);
        self.changed.notify_one();
        Ok(())
    }
    pub fn control(&self, method: &str, id: &str) -> Value {
        let mut state = self.state.lock();
        let index = state.pending.iter().position(|t| t.id == id);
        let task = index
            .and_then(|i| state.pending.get(i))
            .or_else(|| state.active.get(id))
            .cloned();
        let mut response = json!({"task_id":id});
        if method == "task.cancel" {
            let cancelled = task.as_ref().is_some_and(|t| t.ctl.cancel());
            response["cancelled"] = json!(cancelled);
            if let Some(i) = index {
                if let Some(t) = state.pending.remove(i) {
                    drop(state);
                    t.finish(Err(DesktopError::cancelled()), Duration::ZERO);
                }
            } else if let Some(t) = task.filter(|_| cancelled) {
                t.state("cancelling");
            }
            return response;
        }
        let pause = method == "task.pause";
        let (accepted, current) = task.map_or((false, ""), |t| {
            if pause {
                t.ctl.pause()
            } else {
                t.ctl.resume()
            }
        });
        if !pause && accepted {
            self.changed.notify_one();
        }
        response[if pause { "paused" } else { "resumed" }] = json!(accepted);
        response["state"] = json!(current);
        response
    }
    fn next(&self) -> Option<Arc<Task>> {
        let mut state = self.state.lock();
        loop {
            if state.stopped {
                return None;
            }
            if let Some(index) = state.pending.iter().position(|t| !t.ctl.is_paused()) {
                let t = state.pending.remove(index)?;
                t.begin();
                state.active.insert(t.id.clone(), t.clone());
                return Some(t);
            }
            self.changed.wait(&mut state);
        }
    }
    pub fn work(&self) {
        while let Some(task) = self.next() {
            let start = Instant::now();
            let result = catch_unwind(AssertUnwindSafe(|| task.run())).unwrap_or_else(|_| {
                Err(DesktopError::new(
                    "TASK_PANIC",
                    "文件解析异常，本次任务已停止",
                ))
            });
            task.finish(result, start.elapsed());
            self.state.lock().active.remove(&task.id);
        }
    }
    pub fn stop(&self) {
        let mut state = self.state.lock();
        state.stopped = true;
        for t in state.active.values() {
            t.ctl.cancel();
        }
        self.changed.notify_all();
        let waiting = std::mem::take(&mut state.pending);
        drop(state);
        for t in waiting {
            t.ctl.cancel();
            t.finish(Err(DesktopError::cancelled()), Duration::ZERO);
        }
    }
}
