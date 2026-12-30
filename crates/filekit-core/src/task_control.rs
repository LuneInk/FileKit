use crate::error::DesktopError;
use parking_lot::{Condvar, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub trait CancelCheck: Send + Sync {
    /// Checks cancellation and blocks cleanly if paused. Returns Err(TASK_CANCELLED) if cancelled.
    fn check(&self) -> Result<(), DesktopError>;
    fn is_cancelled(&self) -> bool;
}

type StateListener = Arc<dyn Fn(&str) + Send + Sync>;

/// Cooperative pause, resume and cancellation for the current worker task.
pub struct TaskControl {
    cancelled: AtomicBool,
    pause_requested: AtomicBool,
    finished: AtomicBool,
    state_lock: Mutex<TaskControlState>,
    condvar: Condvar,
    on_state_change: Mutex<Option<StateListener>>,
}

#[derive(Default)]
struct TaskControlState {
    in_queue: bool,
    paused_active: bool,
}

impl Default for TaskControl {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskControl {
    pub fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            pause_requested: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            state_lock: Mutex::new(TaskControlState::default()),
            condvar: Condvar::new(),
            on_state_change: Mutex::new(None),
        }
    }

    pub fn set_state_listener(&self, listener: StateListener) {
        *self.on_state_change.lock() = Some(listener);
    }

    fn emit_state(&self, state: &str) {
        let cb = self.on_state_change.lock().clone();
        if let Some(cb) = cb {
            cb(state);
        }
    }

    pub fn set_queued(&self, queued: bool) {
        self.state_lock.lock().in_queue = queued;
    }

    pub fn is_queued(&self) -> bool {
        self.state_lock.lock().in_queue
    }

    pub fn is_paused(&self) -> bool {
        self.pause_requested.load(Ordering::SeqCst)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    pub fn mark_finished(&self) {
        let _state = self.state_lock.lock();
        self.finished.store(true, Ordering::SeqCst);
        self.condvar.notify_all();
    }

    /// Cancel the task immediately, unblocking any pause wait.
    pub fn cancel(&self) -> bool {
        // Pair the predicate change with the condvar mutex, including on a
        // concurrent transition into the paused wait.
        let _state = self.state_lock.lock();
        if self.finished.load(Ordering::SeqCst) {
            return false;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        self.pause_requested.store(false, Ordering::SeqCst);
        self.condvar.notify_all();
        true
    }

    /// Request pause; returns `(paused_accepted, resulting_state)`.
    pub fn pause(&self) -> (bool, &'static str) {
        let mut guard = self.state_lock.lock();
        if self.cancelled.load(Ordering::SeqCst) {
            return (false, "cancelled");
        }
        if self.finished.load(Ordering::SeqCst) {
            return (false, "completed");
        }
        if self.pause_requested.swap(true, Ordering::SeqCst) {
            let state = if guard.in_queue || guard.paused_active {
                "paused"
            } else {
                "pausing"
            };
            return (true, state);
        }
        let state = if guard.in_queue {
            guard.paused_active = true;
            "paused"
        } else {
            "pausing"
        };
        drop(guard);
        self.emit_state(state);
        (true, state)
    }

    /// Resume a paused/pausing task; returns `(resumed_accepted, resulting_state)`.
    pub fn resume(&self) -> (bool, &'static str) {
        let mut guard = self.state_lock.lock();
        if self.cancelled.load(Ordering::SeqCst) {
            return (false, "cancelled");
        }
        if self.finished.load(Ordering::SeqCst) {
            return (false, "completed");
        }
        if !self.pause_requested.swap(false, Ordering::SeqCst) {
            let state = if guard.in_queue { "queued" } else { "running" };
            return (false, state);
        }
        guard.paused_active = false;
        let state = if guard.in_queue { "queued" } else { "running" };
        self.condvar.notify_all();
        drop(guard);
        self.emit_state(state);
        (true, state)
    }
}

impl CancelCheck for TaskControl {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn check(&self) -> Result<(), DesktopError> {
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(DesktopError::cancelled());
        }
        if self.pause_requested.load(Ordering::SeqCst) {
            let mut guard = self.state_lock.lock();
            if self.pause_requested.load(Ordering::SeqCst) && !self.cancelled.load(Ordering::SeqCst)
            {
                let became_paused = !guard.paused_active;
                guard.paused_active = true;
                if became_paused {
                    drop(guard);
                    self.emit_state("paused");
                    guard = self.state_lock.lock();
                }
                while self.pause_requested.load(Ordering::SeqCst)
                    && !self.cancelled.load(Ordering::SeqCst)
                    && !self.finished.load(Ordering::SeqCst)
                {
                    self.condvar.wait(&mut guard);
                }
                guard.paused_active = false;
            }
        }
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(DesktopError::cancelled());
        }
        Ok(())
    }
}

pub struct NoopCancel;

impl CancelCheck for NoopCancel {
    fn check(&self) -> Result<(), DesktopError> {
        Ok(())
    }
    fn is_cancelled(&self) -> bool {
        false
    }
}
