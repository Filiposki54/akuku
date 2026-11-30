use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::cameras::{Direct, Lens};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Link {
    None,
    Usb,
    Wifi,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UsbState {
    Absent,
    NoDebugging,
    Unauthorized,
    Ready,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fast {
    Off,
    Starting,
    On,
    Failed(String),
}

pub enum Packet {
    Jpeg(Vec<u8>),
    H264 { data: Vec<u8>, key: bool },
    Reset,
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

const MAX_QUEUE: usize = 45;

pub struct Shared {
    pub token: String,
    pub wifi_url: Option<String>,
    queue: Mutex<VecDeque<Packet>>,
    wake: Condvar,
    next_id: AtomicU64,
    active: AtomicU64,
    link: Mutex<Link>,
    usb: Mutex<UsbState>,
    usb_serial: Mutex<Option<String>>,
    frame: Mutex<Option<Arc<Frame>>>,
    camera: Mutex<Option<String>>,
    #[cfg(any(target_os = "linux", windows))]
    device: Mutex<Option<String>>,
    fast_wanted: AtomicBool,
    fast: Mutex<Fast>,
    need_key: AtomicBool,
    fps: AtomicU32,
    mic: AtomicBool,
    size: Mutex<(u32, u32)>,
    size_busy: AtomicBool,
    lenses: Mutex<Vec<Lens>>,
    direct: Mutex<Option<Direct>>,
    generation: AtomicU64,
    screen_angle: AtomicU32,
}

impl Shared {
    pub fn new(token: String, wifi_url: Option<String>) -> Self {
        Shared {
            token,
            wifi_url,
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            next_id: AtomicU64::new(1),
            active: AtomicU64::new(0),
            link: Mutex::new(Link::None),
            usb: Mutex::new(UsbState::Absent),
            usb_serial: Mutex::new(None),
            frame: Mutex::new(None),
            camera: Mutex::new(None),
            #[cfg(any(target_os = "linux", windows))]
            device: Mutex::new(None),
            fast_wanted: AtomicBool::new(false),
            fast: Mutex::new(Fast::Off),
            need_key: AtomicBool::new(false),
            fps: AtomicU32::new(0),
            mic: AtomicBool::new(false),
            size: Mutex::new((1280, 720)),
            size_busy: AtomicBool::new(false),
            lenses: Mutex::new(Vec::new()),
            direct: Mutex::new(None),
            generation: AtomicU64::new(0),
            screen_angle: AtomicU32::new(0),
        }
    }

    pub fn connect(&self, link: Link) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.active.store(id, Ordering::SeqCst);
        *self.link.lock().unwrap() = link;
        id
    }

    pub fn is_active(&self, id: u64) -> bool {
        self.active.load(Ordering::SeqCst) == id
    }

    pub fn disconnect(&self, id: u64) {
        if self.active.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            *self.link.lock().unwrap() = Link::None;
        }
    }

    pub fn link(&self) -> Link {
        *self.link.lock().unwrap()
    }

    pub fn push(&self, packet: Packet) {
        let mut queue = self.queue.lock().unwrap();
        match &packet {
            Packet::Jpeg(_) => queue.retain(|p| !matches!(p, Packet::Jpeg(_))),
            Packet::Reset => queue.clear(),
            Packet::H264 { .. } if queue.len() >= MAX_QUEUE => {
                queue.clear();
                queue.push_back(Packet::Reset);
                self.need_key.store(true, Ordering::SeqCst);
            }
            Packet::H264 { .. } => {}
        }
        queue.push_back(packet);
        self.wake.notify_one();
    }

    pub fn take(&self, timeout: Duration) -> Option<Packet> {
        let guard = self.queue.lock().unwrap();
        let (mut guard, _) = self.wake.wait_timeout_while(guard, timeout, |q| q.is_empty()).unwrap();
        guard.pop_front()
    }

    pub fn request_key(&self) {
        self.need_key.store(true, Ordering::SeqCst);
    }

    pub fn take_key_request(&self) -> bool {
        self.need_key.swap(false, Ordering::SeqCst)
    }

    pub fn set_usb(&self, state: UsbState, serial: Option<String>) {
        *self.usb.lock().unwrap() = state;
        *self.usb_serial.lock().unwrap() = serial;
    }

    pub fn usb(&self) -> UsbState {
        *self.usb.lock().unwrap()
    }

    pub fn usb_serial(&self) -> Option<String> {
        self.usb_serial.lock().unwrap().clone()
    }

    pub fn want_fast(&self, on: bool) {
        self.fast_wanted.store(on, Ordering::SeqCst);
    }

    pub fn fast_wanted(&self) -> bool {
        self.fast_wanted.load(Ordering::SeqCst)
    }

    pub fn set_fast(&self, state: Fast) {
        *self.fast.lock().unwrap() = state;
    }

    pub fn fast(&self) -> Fast {
        self.fast.lock().unwrap().clone()
    }

    pub fn set_frame(&self, frame: Option<Arc<Frame>>) {
        *self.frame.lock().unwrap() = frame;
    }

    pub fn frame(&self) -> Option<Arc<Frame>> {
        self.frame.lock().unwrap().clone()
    }

    pub fn set_camera(&self, info: Option<String>) {
        *self.camera.lock().unwrap() = info;
    }

    pub fn camera(&self) -> Option<String> {
        self.camera.lock().unwrap().clone()
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn set_camera_device(&self, path: Option<String>) {
        *self.device.lock().unwrap() = path;
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn camera_device(&self) -> Option<String> {
        self.device.lock().unwrap().clone()
    }

    pub fn set_fps(&self, fps: u32) {
        self.fps.store(fps, Ordering::Relaxed);
    }

    pub fn fps(&self) -> u32 {
        self.fps.load(Ordering::Relaxed)
    }

    pub fn set_mic(&self, on: bool) {
        if self.mic.swap(on, Ordering::SeqCst) != on {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn set_screen_angle(&self, angle: u32) {
        if self.screen_angle.swap(angle, Ordering::SeqCst) != angle {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub fn screen_angle(&self) -> u32 {
        self.screen_angle.load(Ordering::SeqCst)
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn set_lenses(&self, lenses: Vec<Lens>) {
        *self.lenses.lock().unwrap() = lenses;
    }

    pub fn lenses(&self) -> Vec<Lens> {
        self.lenses.lock().unwrap().clone()
    }

    pub fn start_direct(&self, direct: Direct) {
        *self.direct.lock().unwrap() = Some(direct);
        self.generation.fetch_add(1, Ordering::SeqCst);
        if !matches!(self.fast(), Fast::On) {
            self.set_fast(Fast::Starting);
        }
        self.want_fast(true);
    }

    pub fn direct(&self) -> Option<Direct> {
        self.direct.lock().unwrap().clone()
    }

    pub fn set_size(&self, size: (u32, u32)) {
        *self.size.lock().unwrap() = size;
    }

    #[cfg(target_os = "linux")]
    pub fn set_size_busy(&self) {
        self.size_busy.store(true, Ordering::SeqCst);
    }

    pub fn take_size_busy(&self) -> bool {
        self.size_busy.swap(false, Ordering::SeqCst)
    }

    pub fn size(&self) -> (u32, u32) {
        *self.size.lock().unwrap()
    }

    pub fn mic(&self) -> bool {
        self.mic.load(Ordering::SeqCst)
    }
}
