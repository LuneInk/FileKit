use crate::error::DesktopError;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * MIB;
pub const DISK_RESERVE: u64 = 8 * MIB;
const DISK_CHECK_INTERVAL: u64 = 8 * MIB;

/// Returns available physical RAM in bytes (Win32 GlobalMemoryStatusEx on Windows).
pub fn available_memory_bytes() -> u64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        }

        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 && status.ull_avail_phys > 0 {
            return status.ull_avail_phys;
        }
    }
    GIB
}

/// Reserve headroom for the OS and other applications during large exports.
pub fn memory_budget() -> u64 {
    let avail = available_memory_bytes();
    let fraction = ((avail as f64) * 0.55) as u64;
    fraction.clamp(256 * MIB, 2 * GIB)
}

pub fn check_memory(required: u64, budget: Option<u64>) -> Result<(), DesktopError> {
    let limit = budget.unwrap_or_else(memory_budget);
    if required > limit {
        return Err(DesktopError::new(
            "MEMORY_BUDGET_EXCEEDED",
            format!(
                "当前操作预计需要 {} MB 内存，超过可用预算 {} MB；请减少单次输出页数或启用按来源/页数分卷。",
                required / MIB,
                limit / MIB
            ),
        ));
    }
    Ok(())
}

/// Returns free bytes available to the caller on the drive hosting `dir`.
pub fn free_disk_bytes(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                directory_name: *const u16,
                free_bytes_available: *mut u64,
                total_number_of_bytes: *mut u64,
                total_number_of_free_bytes: *mut u64,
            ) -> i32;
        }

        let mut probe = dir.to_path_buf();
        while !probe.exists() {
            if !probe.pop() {
                break;
            }
        }
        let wide: Vec<u16> = probe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free_avail: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free)
        };
        if ok != 0 {
            return Some(free_avail);
        }
    }
    None
}

pub fn check_disk(output_dir: &Path, required_bytes: u64) -> Result<(), DesktopError> {
    if let Some(free) = free_disk_bytes(output_dir) {
        let needed = required_bytes.saturating_add(DISK_RESERVE);
        if free < needed {
            return Err(DesktopError::new(
                "DISK_SPACE_INSUFFICIENT",
                format!(
                    "磁盘剩余空间不足（剩余 {} MB，至少需要 {} MB），请清理空间或更换输出目录。",
                    free / MIB,
                    needed.div_ceil(MIB)
                ),
            ));
        }
    }
    Ok(())
}

/// Wrapper around any `Write` that checks free disk space every 8 MiB written.
pub struct CheckedOutputWriter<W: Write> {
    inner: W,
    output_dir: PathBuf,
    written_since_check: u64,
    total_written: u64,
}

impl<W: Write> CheckedOutputWriter<W> {
    pub fn new(inner: W, output_dir: PathBuf) -> Self {
        Self {
            inner,
            output_dir,
            written_since_check: 0,
            total_written: 0,
        }
    }

    pub fn into_inner(self) -> W {
        self.inner
    }

    pub fn total_written(&self) -> u64 {
        self.total_written
    }

    pub fn finish(&mut self) -> Result<(), DesktopError> {
        self.inner
            .flush()
            .map_err(|e| DesktopError::new("IO_ERROR", e.to_string()))?;
        check_disk(&self.output_dir, 0)
    }
}

impl<W: Write> Write for CheckedOutputWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written_since_check >= DISK_CHECK_INTERVAL {
            self.written_since_check = 0;
            check_disk(&self.output_dir, buf.len() as u64)
                .map_err(|e| io::Error::new(io::ErrorKind::StorageFull, e.message))?;
        }
        let n = self.inner.write(buf)?;
        self.written_since_check = self.written_since_check.saturating_add(n as u64);
        self.total_written = self.total_written.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}
