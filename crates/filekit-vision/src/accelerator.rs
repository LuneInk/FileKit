//! Optional OpenCL 1.2 preprocessing. Only integer operations run on the GPU.
//! Algorithm decisions (stamp thresholds, QR decoding, feature matches) are
//! always made on the CPU. All host transfers below are blocking.
use image::{GrayImage, RgbImage};
use opencl3::{
    command_queue::CommandQueue,
    context::Context,
    device::{get_all_devices, Device, CL_DEVICE_TYPE_GPU},
    kernel::{ExecuteKernel, Kernel},
    memory::{Buffer, CL_MEM_READ_WRITE},
    program::Program,
    types::CL_BLOCKING,
};
use std::{
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        OnceLock,
    },
};

const SOURCE: &str = r#"
kernel void gray(global const uchar* src, global uchar* dst) {
    size_t i = get_global_id(0);
    dst[i] = (4899 * src[3*i] + 9617 * src[3*i+1] + 1868 * src[3*i+2] + 8192) >> 14;
}
kernel void ellipse(global const uchar* src, global uchar* dst, int width, int height, int dilate) {
    int i = get_global_id(0), x = i % width, y = i / width;
    uchar found = dilate ? 255 : 0;
    for (int dy=-2;dy<=2;dy++) {
        if (y+dy < 0 || y+dy >= height) continue;
        int half_width = (dy==-2 || dy==2) ? 0 : 2;
        for (int dx=-half_width;dx<=half_width;dx++) {
            if (x+dx>=0 && x+dx<width && src[(y+dy)*width+x+dx]==found) {
                dst[i]=found;
                return;
            }
        }
    }
    dst[i]=255-found;
}
"#;

#[cfg(windows)]
fn system_loader() -> Option<std::path::PathBuf> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buf = [0u16; 1024];
    // SAFETY: the buffer holds the number of UTF-16 units passed to Windows.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let path = std::path::PathBuf::from(String::from_utf16(&buf[..n]).ok()?).join("OpenCL.dll");
    path.is_file().then_some(path)
}

/// Called before any jobs start. Ignore any inherited library override.
pub fn configure_loader() {
    #[cfg(windows)]
    if let Some(path) = system_loader() {
        std::env::set_var("OPENCL_DYLIB_PATH", path);
    }
}

struct Shared {
    program: Program,
    context: Context,
}
fn initialize() -> Option<Shared> {
    #[cfg(windows)]
    if std::env::var_os("OPENCL_DYLIB_PATH")? != system_loader()?.as_os_str() {
        return None;
    }
    for id in get_all_devices(CL_DEVICE_TYPE_GPU).ok()? {
        let Ok(context) = Context::from_device(&Device::new(id)) else {
            continue;
        };
        if let Ok(program) = Program::create_and_build_from_source(&context, SOURCE, "") {
            return Some(Shared { program, context });
        }
    }
    None
}
pub(crate) struct Gpu {
    shared: &'static Shared,
    queue: CommandQueue,
    failed: AtomicBool,
    passes: AtomicUsize,
}
impl Gpu {
    pub fn new() -> Option<Self> {
        static SHARED: OnceLock<Option<Shared>> = OnceLock::new();
        let shared = SHARED.get_or_init(initialize).as_ref()?;
        let queue = CommandQueue::create_default(&shared.context, 0).ok()?;
        Some(Self {
            shared,
            queue,
            failed: AtomicBool::new(false),
            passes: AtomicUsize::new(0),
        })
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
    pub fn passes(&self) -> usize {
        self.passes.load(Ordering::Relaxed)
    }
    pub fn gray(&self, img: &RgbImage) -> Option<GrayImage> {
        let (w, h) = img.dimensions();
        GrayImage::from_raw(w, h, self.compute(img.as_raw(), w, h, &[])?)
    }
    pub fn morphology(&self, src: &[u8], w: u32, h: u32, open: bool) -> Option<Vec<u8>> {
        let ops: &[i32] = if open {
            &[1, 1, 0, 0, 0, 1]
        } else {
            &[1, 1, 0, 0]
        };
        self.compute(src, w, h, ops)
    }
    fn compute(&self, src: &[u8], w: u32, h: u32, ops: &[i32]) -> Option<Vec<u8>> {
        let n = (w as usize).checked_mul(h as usize)?;
        if self.failed()
            || n == 0
            || n > filekit_pdf::MAX_PIXELS as usize
            || src.len() != if ops.is_empty() { n * 3 } else { n }
        {
            return None;
        }
        let run = || -> opencl3::Result<Vec<u8>> {
            let mut result = vec![0u8; n];
            // SAFETY: the source length is checked above. The grayscale kernel
            // reads 3*n bytes, every other buffer is exactly n bytes. Work sizes
            // equal the output length. The queue is in-order, and all events
            // complete before the host buffers leave this scope.
            unsafe {
                let mut a = Buffer::<u8>::create(
                    &self.shared.context,
                    CL_MEM_READ_WRITE,
                    src.len(),
                    ptr::null_mut(),
                )?;
                let mut b = Buffer::<u8>::create(
                    &self.shared.context,
                    CL_MEM_READ_WRITE,
                    n,
                    ptr::null_mut(),
                )?;
                self.queue
                    .enqueue_write_buffer(&mut a, CL_BLOCKING, 0, src, &[])?;
                if ops.is_empty() {
                    let kernel = Kernel::create(&self.shared.program, "gray")?;
                    ExecuteKernel::new(&kernel)
                        .set_arg(&a)
                        .set_arg(&b)
                        .set_global_work_size(n)
                        .enqueue_nd_range(&self.queue)?;
                    std::mem::swap(&mut a, &mut b);
                } else {
                    let kernel = Kernel::create(&self.shared.program, "ellipse")?;
                    for op in ops {
                        ExecuteKernel::new(&kernel)
                            .set_arg(&a)
                            .set_arg(&b)
                            .set_arg(&(w as i32))
                            .set_arg(&(h as i32))
                            .set_arg(op)
                            .set_global_work_size(n)
                            .enqueue_nd_range(&self.queue)?;
                        std::mem::swap(&mut a, &mut b);
                    }
                }
                self.queue
                    .enqueue_read_buffer(&a, CL_BLOCKING, 0, &mut result, &[])?;
            }
            Ok(result)
        };
        match run() {
            Ok(output) => {
                self.passes.fetch_add(ops.len().max(1), Ordering::Relaxed);
                Some(output)
            }
            Err(_) => {
                self.failed.store(true, Ordering::Relaxed);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accelerator_and_cpu_bit_exact_or_fallback() {
        configure_loader();
        let img = RgbImage::from_fn(423, 331, |x, y| {
            image::Rgb([(x * y) as u8, y as u8, x as u8])
        });
        let cpu = crate::rgb_to_gray(&img);
        let gpu = Gpu::new();
        if let Some(g) = gpu {
            assert_eq!(g.gray(&img).unwrap(), cpu);
            for open in [true, false] {
                let mask = cpu
                    .as_raw()
                    .iter()
                    .map(|v| if v % 100 < 2 { 255 } else { 0 })
                    .collect::<Vec<_>>();
                let processed = g.morphology(&mask, 423, 331, open).unwrap();
                assert_eq!(
                    processed,
                    crate::stamp::cpu_morphology(mask, 423, 331, open)
                );
            }
            assert_eq!(g.passes(), 11);
            eprintln!("OpenCL: 11 real GPU passes, exact CPU match");
        } else {
            assert!(
                std::env::var_os("FILEKIT_REQUIRE_OPENCL").is_none(),
                "OpenCL GPU required for this hardware check"
            );
            eprintln!("OpenCL unavailable, checking CPU fallback");
            assert_eq!(crate::scan::gray(&img, None), cpu);
        }
        assert_eq!(crate::scan::gray(&img, None), cpu);
    }
}
