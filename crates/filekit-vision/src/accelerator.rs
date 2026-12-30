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
        Mutex, OnceLock,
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
// Kernel arguments and the two ping-pong buffers belong to one scan queue.
// Reuse them across pages, never across concurrent jobs or after an error.
struct Scratch {
    gray: Kernel,
    ellipse: Kernel,
    buffers: Option<Buffers>,
}

struct Buffers {
    a: Buffer<u8>,
    b: Buffer<u8>,
    input_capacity: usize,
    output_capacity: usize,
}

impl Buffers {
    fn new(
        context: &Context,
        input_capacity: usize,
        output_capacity: usize,
    ) -> opencl3::Result<Self> {
        // SAFETY: capacities are checked against the page limit in compute.
        // No host pointers are borrowed by these device allocations.
        let allocate =
            |size| unsafe { Buffer::create(context, CL_MEM_READ_WRITE, size, ptr::null_mut()) };
        Ok(Self {
            a: allocate(input_capacity)?,
            b: allocate(output_capacity)?,
            input_capacity,
            output_capacity,
        })
    }
}

/// In automatic modes most scans never pay the OpenCL startup and buffer
/// costs. Dense masks benefit from multiple passes on the device, whereas
/// grayscale alone has to transfer the entire RGB page for one operation.
pub(crate) struct Gpu {
    automatic: bool,
    device: OnceLock<Option<Session>>,
}

impl Gpu {
    pub fn new(automatic: bool) -> Self {
        Self {
            automatic,
            device: OnceLock::new(),
        }
    }
    fn session(&self) -> Option<&Session> {
        self.device.get_or_init(Session::open).as_ref()
    }
    pub fn attempted(&self) -> bool {
        self.device.get().is_some()
    }
    pub fn failed(&self) -> bool {
        self.device
            .get()
            .is_some_and(|s| s.as_ref().is_none_or(|g| g.failed.load(Ordering::Relaxed)))
    }
    pub fn passes(&self) -> usize {
        self.device
            .get()
            .and_then(Option::as_ref)
            .map_or(0, |g| g.passes.load(Ordering::Relaxed))
    }
    pub fn gray(&self, img: &RgbImage) -> Option<GrayImage> {
        if self.automatic {
            return None;
        }
        self.session()?.gray(img)
    }
    pub fn morphology(&self, src: &[u8], w: u32, h: u32, open: bool) -> Option<Vec<u8>> {
        // The compacted mask (including its halo), not page DPI, determines
        // how much work can amortize a device round trip.
        if self.automatic && src.len() < 1_000_000 {
            return None;
        }
        self.session()?.morphology(src, w, h, open)
    }
}

struct Session {
    shared: &'static Shared,
    queue: CommandQueue,
    scratch: Mutex<Scratch>,
    failed: AtomicBool,
    passes: AtomicUsize,
}
impl Session {
    fn open() -> Option<Self> {
        static SHARED: OnceLock<Option<Shared>> = OnceLock::new();
        let shared = SHARED.get_or_init(initialize).as_ref()?;
        let queue = CommandQueue::create_default(&shared.context, 0).ok()?;
        Some(Self {
            shared,
            queue,
            scratch: Mutex::new(Scratch {
                gray: Kernel::create(&shared.program, "gray").ok()?,
                ellipse: Kernel::create(&shared.program, "ellipse").ok()?,
                buffers: None,
            }),
            failed: AtomicBool::new(false),
            passes: AtomicUsize::new(0),
        })
    }
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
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
        let Ok(mut scratch) = self.scratch.lock() else {
            self.failed.store(true, Ordering::Relaxed);
            return None;
        };
        if self.failed() {
            return None;
        }
        let mut run = || -> opencl3::Result<Vec<u8>> {
            let Scratch {
                gray,
                ellipse,
                buffers,
            } = &mut *scratch;
            if buffers
                .as_ref()
                .is_none_or(|b| b.input_capacity < src.len() || b.output_capacity < n)
            {
                let (input, output) = buffers.take().map_or((src.len(), n), |b| {
                    (src.len().max(b.input_capacity), n.max(b.output_capacity))
                });
                *buffers = Some(Buffers::new(&self.shared.context, input, output)?);
            }
            let pair = buffers.as_mut().expect("device buffers initialized");
            let (mut a, mut b) = (&mut pair.a, &mut pair.b);
            let mut result = vec![0u8; n];
            // SAFETY: the source length is checked above. The grayscale kernel
            // reads 3*n bytes; both device buffers have room for at least n.
            // The queue is in-order. Host transfers finish before slices expire.
            unsafe {
                self.queue
                    .enqueue_write_buffer(a, CL_BLOCKING, 0, src, &[])?;
                if ops.is_empty() {
                    ExecuteKernel::new(gray)
                        .set_arg(&*a)
                        .set_arg(&*b)
                        .set_global_work_size(n)
                        .enqueue_nd_range(&self.queue)?;
                    std::mem::swap(&mut a, &mut b);
                } else {
                    for op in ops {
                        ExecuteKernel::new(ellipse)
                            .set_arg(&*a)
                            .set_arg(&*b)
                            .set_arg(&(w as i32))
                            .set_arg(&(h as i32))
                            .set_arg(op)
                            .set_global_work_size(n)
                            .enqueue_nd_range(&self.queue)?;
                        std::mem::swap(&mut a, &mut b);
                    }
                }
                self.queue
                    .enqueue_read_buffer(a, CL_BLOCKING, 0, &mut result, &[])?;
            }
            Ok(result)
        };
        match run() {
            Ok(output) => {
                self.passes.fetch_add(ops.len().max(1), Ordering::Relaxed);
                Some(output)
            }
            Err(_) => {
                scratch.buffers = None;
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
    fn automatic_mode_does_not_initialize_for_small_masks_or_gray() {
        let gpu = Gpu::new(true);
        assert!(gpu.gray(&RgbImage::new(300, 400)).is_none());
        assert!(gpu.morphology(&[0; 100], 10, 10, false).is_none());
        assert!(!gpu.attempted() && !gpu.failed());
        assert_eq!(gpu.passes(), 0);
    }
    #[test]
    fn accelerator_and_cpu_bit_exact_or_fallback() {
        configure_loader();
        let img = RgbImage::from_fn(423, 331, |x, y| {
            image::Rgb([(x * y) as u8, y as u8, x as u8])
        });
        let cpu = crate::rgb_to_gray(&img);
        let g = Gpu::new(false);
        if g.session().is_some() {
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
            // Change width, height and operation across calls. Reading stale pixels
            // from a previously larger frame must be impossible.
            for (w, h) in [(39, 53), (601, 395), (113, 57), (113, 57)] {
                let frame = RgbImage::from_fn(w, h, |x, y| {
                    image::Rgb([x as u8, (x + 3 * y) as u8, y as u8])
                });
                let gray = crate::rgb_to_gray(&frame);
                assert_eq!(g.gray(&frame).unwrap(), gray);
                let mask: Vec<u8> = gray
                    .as_raw()
                    .iter()
                    .map(|p| if *p > 150 { 255 } else { 0 })
                    .collect();
                assert_eq!(
                    g.morphology(&mask, w, h, true).unwrap(),
                    crate::stamp::cpu_morphology(mask, w as usize, h as usize, true)
                );
            }
            assert_eq!(g.passes(), 39);
            assert!(!g.failed());
            eprintln!("OpenCL: 39 real GPU passes, exact CPU match");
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
