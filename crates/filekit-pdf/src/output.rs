use super::*;
use filekit_core::{
    atomic::write_new_output,
    budget::{check_disk, CheckedOutputWriter},
};
use lopdf::Document;
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

pub trait Events: Send + Sync {
    fn progress(&self, phase: &str, current: usize, total: usize);
    fn authorize_output(&self, _dir: &Path) -> Result<()> {
        Ok(())
    }
    fn cached(&self, _dir: &Path, _unit: &str, _kind: &str) -> Result<Option<PathBuf>> {
        Ok(None)
    }
    fn commit(&self, _unit: &str, _kind: &str, _path: &Path) -> Result<()> {
        Ok(())
    }
    fn scan_resume(&self) -> Option<serde_json::Value> {
        None
    }
    fn scan_progress(&self, _page: usize, _total: usize, _data: &serde_json::Value) -> Result<()> {
        Ok(())
    }
    fn log(&self, _msg: &str) {}
}
impl Events for () {
    fn progress(&self, _: &str, _: usize, _: usize) {}
}

#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub guard: &'a InputGuard,
    pub ctl: &'a dyn CancelCheck,
    pub events: &'a dyn Events,
}

struct PublishGuard<'a> {
    job: &'a Job<'a>,
    dir: &'a Path,
}
impl CancelCheck for PublishGuard<'_> {
    fn check(&self) -> Result<()> {
        self.job.ctl.check()?;
        self.job.events.authorize_output(self.dir)
    }
    fn is_cancelled(&self) -> bool {
        self.job.ctl.is_cancelled()
    }
}

impl Job<'_> {
    pub fn prepare_output(&self, dir: &Path) -> Result<()> {
        if !dir.is_absolute() {
            return Err(error("请选择输出文件夹"));
        }
        self.events.authorize_output(dir)?;
        if !dir.is_dir() {
            std::fs::create_dir_all(dir)?;
            self.events.authorize_output(dir)?;
        }
        Ok(())
    }
    pub fn step(&self, phase: &str, current: usize, total: usize) -> Result<()> {
        self.ctl.check()?;
        self.events.progress(phase, current, total);
        Ok(())
    }
    pub fn publish<F>(
        &self,
        dir: &Path,
        filename: &str,
        unit: &str,
        kind: &str,
        estimate: u64,
        write: F,
    ) -> Result<PathBuf>
    where
        F: FnOnce(&mut CheckedOutputWriter<BufWriter<&mut File>>) -> Result<()>,
    {
        self.ctl.check()?;
        self.prepare_output(dir)?;
        if let Some(path) = self.events.cached(dir, unit, kind)? {
            return Ok(path);
        }
        check_disk(dir, estimate)?;
        let path = write_new_output(
            dir,
            filename,
            |file| {
                let mut writer = CheckedOutputWriter::new(
                    BufWriter::with_capacity(128 * 1024, file),
                    dir.to_owned(),
                );
                write(&mut writer)?;
                writer.finish()
            },
            &PublishGuard { job: self, dir },
        )?;
        if let Err(err) = self.events.commit(unit, kind, &path) {
            let message = format!(
                "文件已写入 {}，但未能记录完成状态。重试前请核对该文件。原因：{}",
                path.display(),
                err.message
            );
            self.events.log(&message);
            return Err(DesktopError::new("OUTPUT_RECORD_FAILED", message));
        }
        Ok(path)
    }
    pub fn publish_pdf(
        &self,
        dir: &Path,
        filename: &str,
        unit: &str,
        doc: &mut Document,
        compress: bool,
    ) -> Result<PathBuf> {
        let estimate = doc
            .objects
            .values()
            .filter_map(|o| o.as_stream().ok())
            .map(|s| s.content.len() as u64)
            .sum();
        self.publish(dir, filename, unit, "pdf", estimate, |out| {
            self.ctl.check()?;
            crate::optimize::optimize(doc, compress, self.ctl)?;
            doc.save_to(out)?;
            Ok(())
        })
    }
    pub fn bytes(&self, dir: &Path, filename: &str, unit: &str, data: &[u8]) -> Result<PathBuf> {
        self.publish(dir, filename, unit, "image", data.len() as u64, |w| {
            w.write_all(data)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct FullJournal;
    impl Events for FullJournal {
        fn progress(&self, _: &str, _: usize, _: usize) {}
        fn commit(&self, _: &str, _: &str, _: &Path) -> Result<()> {
            Err(error("任务记录空间不足"))
        }
    }

    #[test]
    fn failed_receipt_identifies_the_completed_file_and_preserves_its_contents() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job {
            guard: &InputGuard::unguarded(),
            ctl: &filekit_core::task_control::NoopCancel,
            events: &FullJournal,
        };
        let saved = dir.path().join("第1页.png");
        let failure = job
            .bytes(dir.path(), "第1页.png", "a", b"image")
            .unwrap_err();
        assert_eq!(failure.code, "OUTPUT_RECORD_FAILED");
        assert!(failure.message.contains(&*saved.to_string_lossy()));
        assert_eq!(std::fs::read(saved).unwrap(), b"image");
    }
}
