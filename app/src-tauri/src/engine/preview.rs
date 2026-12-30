use super::{
    error::DesktopError,
    manager::{EngineConfig, EngineEventSink, EngineManager, EngineNotification, EngineStatus},
};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Duration,
};
use tokio::sync::Mutex as AsyncMutex;

type PreviewWorker = Arc<StdMutex<Option<(u64, Arc<EngineManager>)>>>;

/// A separate long-lived worker keeps thumbnail & reference preview reads
/// independent of OCR's native document lock. Owns only preview jobs, never global state.
pub struct PreviewEngine {
    base_config: EngineConfig,
    outer_sink: Arc<dyn EngineEventSink>,
    worker: PreviewWorker,
    jobs: Arc<StdMutex<HashSet<String>>>,
    generation: Arc<AtomicU64>,
    start_lock: Arc<AsyncMutex<()>>,
}

struct PreviewEventSink {
    worker_generation: u64,
    current_generation: Arc<AtomicU64>,
    worker: PreviewWorker,
    jobs: Arc<StdMutex<HashSet<String>>>,
    outer_sink: Arc<dyn EngineEventSink>,
}

impl EngineEventSink for PreviewEventSink {
    fn emit(&self, notification: EngineNotification) {
        if self.current_generation.load(Ordering::Acquire) != self.worker_generation {
            return;
        }
        if notification.method == "engine.status" {
            let status = notification
                .params
                .get("status")
                .and_then(serde_json::Value::as_str);
            if status == Some("error") {
                let error = notification
                    .params
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("预览引擎已退出")
                    .to_owned();
                let mut worker_guard = self
                    .worker
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if worker_guard
                    .as_ref()
                    .is_some_and(|(gen, _)| *gen == self.worker_generation)
                {
                    worker_guard.take();
                }
                drop(worker_guard);
                fail_jobs(&self.jobs, &self.outer_sink, &error);
            }
            return;
        }
        if notification.method == "task.complete" {
            if let Some(task_id) = notification
                .params
                .get("task_id")
                .and_then(serde_json::Value::as_str)
            {
                let mut jobs = self
                    .jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                jobs.remove(task_id);
            }
        }
        self.outer_sink.emit(notification);
    }
}

fn fail_jobs(jobs: &StdMutex<HashSet<String>>, sink: &Arc<dyn EngineEventSink>, error: &str) {
    let drained = {
        let mut guard = jobs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.drain().collect::<Vec<_>>()
    };
    for task_id in drained {
        sink.emit(EngineNotification {
            method: "task.complete".into(),
            params: serde_json::json!({
                "task_id": task_id,
                "ok": false,
                "error": error,
            }),
        });
    }
}

impl PreviewEngine {
    pub fn new(base_config: EngineConfig, outer_sink: Arc<dyn EngineEventSink>) -> Self {
        let mut preview_config = base_config;
        preview_config
            .extra_env
            .retain(|(key, _)| key != "FILE_TOOLBOX_PREVIEW_ENGINE");
        preview_config
            .extra_env
            .push(("FILE_TOOLBOX_PREVIEW_ENGINE".into(), "1".into()));
        Self {
            base_config: preview_config,
            outer_sink,
            worker: Arc::new(StdMutex::new(None)),
            jobs: Arc::new(StdMutex::new(HashSet::new())),
            generation: Arc::new(AtomicU64::new(0)),
            start_lock: Arc::new(AsyncMutex::new(())),
        }
    }

    pub fn owns(&self, task_id: &str) -> bool {
        if task_id.is_empty() {
            return false;
        }
        self.jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(task_id)
    }

    async fn ready(&self) -> Result<Arc<EngineManager>, DesktopError> {
        let existing = {
            self.worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        if let Some((_, existing)) = existing {
            if matches!(existing.status().await, EngineStatus::Ready) {
                return Ok(existing);
            }
        }

        let _guard = self.start_lock.lock().await;
        let existing = {
            self.worker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        if let Some((_, existing)) = existing {
            if matches!(existing.status().await, EngineStatus::Ready) {
                return Ok(existing);
            }
        }

        let worker_generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let sink = Arc::new(PreviewEventSink {
            worker_generation,
            current_generation: Arc::clone(&self.generation),
            worker: Arc::clone(&self.worker),
            jobs: Arc::clone(&self.jobs),
            outer_sink: Arc::clone(&self.outer_sink),
        });
        let candidate = Arc::new(EngineManager::new(self.base_config.clone(), sink));
        if let Err(error) = candidate.start().await {
            let _ = candidate.shutdown().await;
            return Err(error);
        }
        if self.generation.load(Ordering::Acquire) != worker_generation {
            let _ = candidate.shutdown().await;
            return Err(DesktopError::new("ENGINE_EXITED", "预览引擎已关闭"));
        }
        *self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((worker_generation, Arc::clone(&candidate)));
        Ok(candidate)
    }

    pub async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, DesktopError> {
        let task_id = params
            .get("task_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        if let Some(ref id) = task_id {
            self.jobs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(id.clone());
        }
        let worker = match self.ready().await {
            Ok(worker) => worker,
            Err(error) => {
                if let Some(ref id) = task_id {
                    self.jobs
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .remove(id);
                }
                return Err(error);
            }
        };
        let result = worker.call(method, params, timeout).await;
        if result.is_err() {
            if let Some(ref id) = task_id {
                self.jobs
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(id);
            }
        }
        result
    }

    pub async fn cancel(&self, task_id: &str) -> Result<serde_json::Value, DesktopError> {
        if !self.owns(task_id) {
            return Ok(serde_json::json!({ "task_id": task_id, "cancelled": false }));
        }
        let worker = self.ready().await?;
        worker
            .call(
                "task.cancel",
                serde_json::json!({ "task_id": task_id }),
                Duration::from_secs(10),
            )
            .await
    }

    pub async fn shutdown(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        fail_jobs(&self.jobs, &self.outer_sink, "预览引擎已关闭");
        if let Some((_, worker)) = worker {
            let _ = worker.shutdown().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::manager::tests::{fixture_config, RecordingSink};
    use serde_json::json;

    #[tokio::test]
    async fn preview_engine_starts_lazily_filters_status_and_fails_jobs_on_crash() {
        let sink = Arc::new(RecordingSink::default());
        let preview = PreviewEngine::new(fixture_config(), sink.clone());
        assert!(!preview.owns("job-1"));

        let pong = preview
            .call("ping", json!({"task_id": "job-1"}), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(pong, json!({"pong": true}));
        assert!(preview.owns("job-1"));

        // Crash preview worker: must emit task.complete failure for job-1, NOT engine.status error.
        let _ = preview
            .call("crash", json!({}), Duration::from_secs(5))
            .await;

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let failed = sink.0.lock().unwrap().iter().any(|event| {
                    event.method == "task.complete"
                        && event.params.get("task_id") == Some(&json!("job-1"))
                        && event.params.get("ok") == Some(&json!(false))
                });
                if failed {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("preview crash did not fail active preview job");

        {
            let events = sink.0.lock().unwrap();
            assert!(
                !events.iter().any(|event| event.method == "engine.status"),
                "preview engine exit must never clobber main engine status"
            );
        }

        // Next call lazily spawns a fresh worker.
        let recovered = preview
            .call("ping", json!({}), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(recovered, json!({"pong": true}));
        preview.shutdown().await;
    }
}
