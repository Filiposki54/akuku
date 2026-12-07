use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

use super::{IDLE_YUYV, fill_yuyv};
use crate::shared::Shared;

const LABEL: &str = "Akuku";
const FPS: u32 = 60;
const MAX_WIDTH: u32 = 3840;
const MAX_HEIGHT: u32 = 2160;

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

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

const _: () = assert!(std::mem::size_of::<Capability>() == 104);

const VIDIOC_QUERYCAP: libc::c_ulong = 0x8068_5600;
const VIDIOC_S_FMT: libc::c_ulong = 0xC0D0_5605;
const VIDIOC_S_PARM: libc::c_ulong = 0xC0CC_5616;
const BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const FIELD_NONE: u32 = 1;
const COLORSPACE_SRGB: u32 = 8;
const YUYV: u32 = u32::from_le_bytes(*b"YUYV");
const CAP_VIDEO_CAPTURE: u32 = 0x1;
const CAP_VIDEO_OUTPUT: u32 = 0x2;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const DRIVER: &[u8] = b"v4l2 loopback";

struct Loopback {
    file: File,
    path: String,
    size: (u32, u32),
    all_caps: bool,
}

impl Loopback {
    /// The v4l2loopback devices, the one named Akuku first, then by number.
    fn candidates() -> Vec<String> {
        let Ok(dir) = fs::read_dir("/sys/class/video4linux") else {
            return Vec::new();
        };
        let devices: Vec<(String, String)> = dir
            .flatten()
            .filter(|e| {
                fs::read_link(e.path())
                    .is_ok_and(|p| p.to_string_lossy().contains("/devices/virtual/"))
            })
            .map(|e| {
                let name = fs::read_to_string(e.path().join("name")).unwrap_or_default();
                (
                    e.file_name().to_string_lossy().into_owned(),
                    name.trim().to_string(),
                )
            })
            .collect();
        Self::order(devices)
            .into_iter()
            .map(|node| format!("/dev/{node}"))
            .filter(|path| Self::query(path).is_some_and(|cap| cap.driver.starts_with(DRIVER)))
            .collect()
    }

    fn order(mut devices: Vec<(String, String)>) -> Vec<String> {
        let number = |node: &str| {
            node.trim_start_matches(|c: char| !c.is_ascii_digit())
                .parse::<u32>()
                .unwrap_or(u32::MAX)
        };
        devices.sort_by_key(|(node, label)| (label != LABEL, number(node), node.clone()));
        devices.into_iter().map(|(node, _)| node).collect()
    }

    fn query(path: &str) -> Option<Capability> {
        let file = OpenOptions::new().read(true).open(path).ok()?;
        Self::capability(&file).ok()
    }

    fn capability(file: &File) -> io::Result<Capability> {
        let mut cap: Capability = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                VIDIOC_QUERYCAP,
                &mut cap as *mut Capability,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(cap)
    }

    /// With exclusive_caps=0 the device says it both captures and outputs,
    /// and Chrome, Meet, Discord and Zoom skip such devices.
    fn announces_all_caps(cap: &Capability) -> bool {
        let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
            cap.device_caps
        } else {
            cap.capabilities
        };
        caps & (CAP_VIDEO_CAPTURE | CAP_VIDEO_OUTPUT) == CAP_VIDEO_CAPTURE | CAP_VIDEO_OUTPUT
    }

    fn validate_format(pix: &PixFormat) -> io::Result<(u32, u32)> {
        if pix.pixelformat != YUYV {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device did not accept YUYV",
            ));
        }
        if pix.width == 0
            || pix.height == 0
            || pix.width > MAX_WIDTH
            || pix.height > MAX_HEIGHT
            || !pix.width.is_multiple_of(2)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device returned invalid dimensions",
            ));
        }
        let min_bytes = pix
            .width
            .checked_mul(pix.height)
            .and_then(|n| n.checked_mul(2))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "device dimensions overflow")
            })?;
        if pix.sizeimage < min_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "device returned undersized frame buffer",
            ));
        }
        Ok((pix.width, pix.height))
    }

    fn open(path: &str, width: u32, height: u32) -> io::Result<Self> {
        let bytesperline = width
            .checked_mul(2)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame width overflow"))?;
        let sizeimage = bytesperline
            .checked_mul(height)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame size overflow"))?;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let all_caps = Self::capability(&file).is_ok_and(|cap| Self::announces_all_caps(&cap));
        let mut format = Format {
            kind: BUF_TYPE_VIDEO_OUTPUT,
            fmt: FormatUnion { raw: [0; 200] },
        };
        format.fmt.pix = PixFormat {
            width,
            height,
            pixelformat: YUYV,
            field: FIELD_NONE,
            bytesperline,
            sizeimage,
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
        let size = Self::validate_format(unsafe { &format.fmt.pix })?;
        let mut parm = StreamParm {
            kind: BUF_TYPE_VIDEO_OUTPUT,
            capability: 0,
            outputmode: 0,
            numerator: 1,
            denominator: FPS,
            rest: [0; 46],
        };
        unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                VIDIOC_S_PARM,
                &mut parm as *mut StreamParm,
            )
        };
        Ok(Loopback {
            file,
            path: path.to_string(),
            size,
            all_caps,
        })
    }

    fn write(&mut self, yuyv: &[u8]) -> io::Result<()> {
        self.file.write_all(yuyv)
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
        let mut yuyv = vec![0u8; (width as usize) * (height as usize) * 2];
        fill_yuyv(&mut yuyv, IDLE_YUYV);
        Sink {
            width,
            height,
            device,
            camera: None,
            yuyv,
            next_open: Instant::now(),
            warned: false,
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn resize(&mut self, (width, height): (u32, u32)) {
        (self.width, self.height) = (width, height);
        self.yuyv = vec![0u8; (width as usize) * (height as usize) * 2];
        fill_yuyv(&mut self.yuyv, IDLE_YUYV);
        self.camera = None;
        self.next_open = Instant::now();
        self.warned = false;
    }

    pub fn yuyv_mut(&mut self) -> Option<&mut [u8]> {
        self.camera.as_ref().map(|_| self.yuyv.as_mut_slice())
    }

    pub fn fill_idle(&mut self) {
        fill_yuyv(&mut self.yuyv, IDLE_YUYV);
    }

    pub fn poll(&mut self, shared: &Shared, notify: &dyn Fn()) {
        if self.camera.is_some() || Instant::now() < self.next_open {
            return;
        }
        self.next_open = Instant::now() + Duration::from_secs(3);
        let paths = match &self.device {
            Some(path) => vec![path.clone()],
            None => Loopback::candidates(),
        };
        if paths.is_empty() {
            if !self.warned {
                eprintln!("{}", Self::missing_hint());
                self.warned = true;
            }
            return;
        }
        let (width, height) = (self.width, self.height);
        let mut errors = Vec::new();
        for path in paths {
            match Loopback::open(&path, width, height) {
                Ok(cam) => return self.opened(cam, shared, notify),
                Err(e) => errors.push(format!("{path}: {e}")),
            }
        }
        if !self.warned {
            eprintln!(
                "Could not open the virtual camera ({}). Another program may be writing to it, such as OBS Virtual Camera.",
                errors.join(", ")
            );
            self.warned = true;
        }
    }

    fn opened(&mut self, cam: Loopback, shared: &Shared, notify: &dyn Fn()) {
        if cam.size != (self.width, self.height) {
            let (w, h) = cam.size;
            println!(
                "The virtual camera is in use at {w}×{h}, close it in other apps to change the resolution"
            );
            self.resize(cam.size);
            shared.set_size(cam.size);
            shared.set_size_busy();
        }
        let (width, height) = cam.size;
        println!("Virtual camera: {} ({width}×{height})", cam.path);
        if cam.all_caps {
            eprintln!(
                "{} was loaded without exclusive_caps=1, so Chrome, Meet, Discord and Zoom do not list it. Paste the install command from https://filiposki54.github.io/akuku/ again, or reload v4l2loopback with exclusive_caps=1.",
                cam.path
            );
        }
        shared.set_camera_device(Some(cam.path.clone()));
        self.camera = Some(cam);
        self.warned = false;
        notify();
    }

    fn missing_hint() -> String {
        let release = fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let release = release.trim();
        let loaded = Path::new("/sys/module/v4l2loopback").exists();
        if !loaded && !release.is_empty() && !Path::new("/lib/modules").join(release).exists() {
            return "No virtual camera: the kernel was updated. Restart the computer to load it."
                .into();
        }
        "No virtual camera. Install Akuku with the command from https://filiposki54.github.io/akuku/ or run: sudo modprobe v4l2loopback exclusive_caps=1 card_label=Akuku".into()
    }

    pub fn write(&mut self, shared: &Shared, notify: &dyn Fn()) {
        let Some(cam) = self.camera.as_mut() else {
            return;
        };
        if let Err(e) = cam.write(&self.yuyv) {
            eprintln!("Writing to {} stopped: {e}", cam.path);
            self.camera = None;
            shared.set_camera_device(None);
            notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, l)| (n.to_string(), l.to_string()))
            .collect()
    }

    #[test]
    fn akuku_label_comes_first() {
        let order = Loopback::order(devices(&[
            ("video2", "OBS Virtual Camera"),
            ("video10", "Akuku"),
            ("video0", "Dummy video device"),
        ]));
        assert_eq!(order, ["video10", "video0", "video2"]);
    }

    #[test]
    fn devices_sort_by_number() {
        let order = Loopback::order(devices(&[
            ("video10", "a"),
            ("video9", "b"),
            ("video100", "c"),
        ]));
        assert_eq!(order, ["video9", "video10", "video100"]);
    }

    fn cap(capabilities: u32, device_caps: u32) -> Capability {
        Capability {
            driver: [0; 16],
            card: [0; 32],
            bus_info: [0; 32],
            version: 0,
            capabilities,
            device_caps,
            reserved: [0; 3],
        }
    }

    #[test]
    fn exclusive_caps_off_is_detected() {
        assert!(Loopback::announces_all_caps(&cap(CAP_DEVICE_CAPS | 3, 3)));
        assert!(!Loopback::announces_all_caps(&cap(
            CAP_DEVICE_CAPS | 3,
            CAP_VIDEO_OUTPUT
        )));
        assert!(!Loopback::announces_all_caps(&cap(
            CAP_DEVICE_CAPS | 3,
            CAP_VIDEO_CAPTURE
        )));
        assert!(Loopback::announces_all_caps(&cap(3, 0)));
    }

    fn pix(width: u32, height: u32, pixelformat: u32, sizeimage: u32) -> PixFormat {
        PixFormat {
            width,
            height,
            pixelformat,
            field: FIELD_NONE,
            bytesperline: width.saturating_mul(2),
            sizeimage,
            colorspace: COLORSPACE_SRGB,
            priv_: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        }
    }

    #[test]
    fn validate_format_checks_pixelformat_dimensions_and_sizeimage() {
        assert_eq!(
            Loopback::validate_format(&pix(1280, 720, YUYV, 1280 * 720 * 2)).unwrap(),
            (1280, 720)
        );
        assert_eq!(
            Loopback::validate_format(&pix(1280, 720, YUYV, 1280 * 720 * 2 + 64)).unwrap(),
            (1280, 720)
        );
        assert!(
            Loopback::validate_format(&pix(
                1280,
                720,
                u32::from_le_bytes(*b"MJPG"),
                1280 * 720 * 2
            ))
            .is_err()
        );
        assert!(Loopback::validate_format(&pix(0, 720, YUYV, 0)).is_err());
        assert!(Loopback::validate_format(&pix(1280, 0, YUYV, 0)).is_err());
        assert!(Loopback::validate_format(&pix(1281, 720, YUYV, 1281 * 720 * 2)).is_err());
        assert!(Loopback::validate_format(&pix(4096, 2160, YUYV, 4096 * 2160 * 2)).is_err());
        assert!(Loopback::validate_format(&pix(1280, 720, YUYV, 1280 * 720 * 2 - 1)).is_err());
        assert!(Loopback::validate_format(&pix(u32::MAX - 1, u32::MAX, YUYV, u32::MAX)).is_err());
    }
}
