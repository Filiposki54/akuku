use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use crate::shared::Shared;

const LABEL: &str = "Akuku";
const FPS: u32 = 60;

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
union FormatUnion {
    pix: PixFormat,
    raw: [u8; 200],
    _align: [u64; 25],
}

#[repr(C)]
struct Format {
    kind: u32,
    fmt: FormatUnion,
}

const _: () = assert!(std::mem::size_of::<Format>() == 208);

#[repr(C)]
struct StreamParm {
    kind: u32,
    capability: u32,
    outputmode: u32,
    numerator: u32,
    denominator: u32,
    rest: [u32; 46],
}

const _: () = assert!(std::mem::size_of::<StreamParm>() == 204);

const VIDIOC_S_FMT: libc::c_ulong = 0xC0D0_5605;
const VIDIOC_S_PARM: libc::c_ulong = 0xC0CC_5616;
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const FIELD_NONE: u32 = 1;
const COLORSPACE_SRGB: u32 = 8;
const YUYV: u32 = u32::from_le_bytes(*b"YUYV");

struct Loopback {
    file: File,
    path: String,
    size: (u32, u32),
}

fn find() -> Option<String> {
    let mut entries: Vec<_> = fs::read_dir("/sys/class/video4linux").ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let virtual_devices: Vec<_> = entries
        .iter()
        .filter(|e| fs::read_link(e.path()).is_ok_and(|p| p.to_string_lossy().contains("/devices/virtual/")))
        .collect();
    let path = |e: &&fs::DirEntry| format!("/dev/{}", e.file_name().to_string_lossy());
    virtual_devices
        .iter()
        .find(|e| fs::read_to_string(e.path().join("name")).is_ok_and(|n| n.trim() == LABEL))
        .or(virtual_devices.first())
        .map(path)
}

impl Loopback {
    fn open(path: &str, width: u32, height: u32) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let mut format = Format {
            kind: BUF_TYPE_VIDEO_OUTPUT,
            fmt: FormatUnion { raw: [0; 200] },
        };
        format.fmt.pix = PixFormat {
            width,
            height,
            pixelformat: YUYV,
            field: FIELD_NONE,
            bytesperline: width * 2,
            sizeimage: width * height * 2,
            colorspace: COLORSPACE_SRGB,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        };
        let rc = unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut format as *mut Format) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        let size = unsafe { (format.fmt.pix.width, format.fmt.pix.height) };
        let mut parm = StreamParm {
            kind: BUF_TYPE_VIDEO_OUTPUT,
            capability: 0,
            outputmode: 0,
            numerator: 1,
            denominator: FPS,
            rest: [0; 46],
        };
        unsafe { libc::ioctl(file.as_raw_fd(), VIDIOC_S_PARM, &mut parm as *mut StreamParm) };
        Ok(Loopback { file, path: path.to_string(), size })
    }

    fn write(&mut self, yuyv: &[u8]) -> io::Result<()> {
        self.file.write_all(yuyv)
    }
}

fn to_yuyv(pixels: &[u32], yuyv: &mut [u8]) {
    let parts = if pixels.len() > 1920 * 1080 { 4 } else { 1 };
    let chunk = pixels.len().div_ceil(parts).next_multiple_of(2);
    std::thread::scope(|scope| {
        for (px, out) in pixels.chunks(chunk).zip(yuyv.chunks_mut(chunk * 2)) {
            scope.spawn(move || to_yuyv_part(px, out));
        }
    });
}

fn to_yuyv_part(pixels: &[u32], yuyv: &mut [u8]) {
    for (pair, out) in pixels.as_chunks::<2>().0.iter().zip(yuyv.as_chunks_mut::<4>().0) {
        let split = |p: u32| ((p >> 16 & 255) as i32, (p >> 8 & 255) as i32, (p & 255) as i32);
        let (r0, g0, b0) = split(pair[0]);
        let (r1, g1, b1) = split(pair[1]);
        let y = |r: i32, g: i32, b: i32| (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
        let (r, g, b) = ((r0 + r1) / 2, (g0 + g1) / 2, (b0 + b1) / 2);
        out[0] = y(r0, g0, b0);
        out[1] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
        out[2] = y(r1, g1, b1);
        out[3] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
    }
}

pub struct Sink {
    width: u32,
    height: u32,
    device: Option<String>,
    camera: Option<Loopback>,
    yuyv: Vec<u8>,
    next_open: Instant,
    warned: bool,
}

impl Sink {
    pub fn new(width: u32, height: u32, device: Option<String>) -> Self {
        Sink {
            width,
            height,
            device,
            camera: None,
            yuyv: vec![0u8; (width * height * 2) as usize],
            next_open: Instant::now(),
            warned: false,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width, height);
        self.yuyv = vec![0u8; (width * height * 2) as usize];
        self.camera = None;
        self.next_open = Instant::now();
        self.warned = false;
    }

    pub fn poll(&mut self, shared: &Shared, notify: &dyn Fn()) {
        if self.camera.is_some() || Instant::now() < self.next_open {
            return;
        }
        self.next_open = Instant::now() + Duration::from_secs(3);
        let (width, height) = (self.width, self.height);
        match self.device.clone().or_else(find) {
            Some(path) => match Loopback::open(&path, width, height) {
                Ok(cam) => {
                    if cam.size != (width, height) {
                        let (w, h) = cam.size;
                        println!("The virtual camera is in use at {w}×{h}, close it in other apps to change the resolution");
                        self.resize(cam.size);
                        shared.set_size(cam.size);
                        shared.set_size_busy();
                    }
                    let (width, height) = cam.size;
                    println!("Virtual camera: {path} ({width}×{height})");
                    shared.set_camera_device(Some(path));
                    self.camera = Some(cam);
                    self.warned = false;
                    notify();
                }
                Err(e) if !self.warned => {
                    eprintln!("Could not open {path}: {e}");
                    self.warned = true;
                }
                Err(_) => {}
            },
            None if !self.warned => {
                eprintln!("No virtual camera. Install Akuku with the command from https://filiposki54.github.io/akuku/ or run: sudo modprobe v4l2loopback");
                self.warned = true;
            }
            None => {}
        }
    }

    pub fn write(&mut self, pixels: &[u32], shared: &Shared, notify: &dyn Fn()) {
        let Some(cam) = self.camera.as_mut() else { return };
        to_yuyv(pixels, &mut self.yuyv);
        if let Err(e) = cam.write(&self.yuyv) {
            eprintln!("Writing to {} stopped: {e}", cam.path);
            self.camera = None;
            shared.set_camera_device(None);
            notify();
        }
    }
}
