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
    Cable,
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

impl Packet {
    fn bytes(&self) -> usize {
        match self {
            Packet::Jpeg(data) | Packet::H264 { data, .. } => data.len(),
            Packet::Reset => 0,
        }
    }
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

const MAX_QUEUE: usize = 45;
const MAX_QUEUE_BYTES: usize = 48 << 20;

#[derive(Default)]
struct Queue {
    packets: VecDeque<Packet>,
    bytes: usize,
}

impl Queue {
    fn len(&self) -> usize {
        self.packets.len()
    }

    fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    fn clear(&mut self) {
        self.packets.clear();
        self.bytes = 0;
    }

    fn push_back(&mut self, packet: Packet) {
        self.bytes += packet.bytes();
        self.packets.push_back(packet);
    }

    fn pop_front(&mut self) -> Option<Packet> {
        let packet = self.packets.pop_front()?;
        self.bytes = self.bytes.saturating_sub(packet.bytes());
        Some(packet)
    }

    fn remove_jpegs(&mut self) {
        self.packets.retain(|p| {
            if matches!(p, Packet::Jpeg(_)) {
                self.bytes = self.bytes.saturating_sub(p.bytes());
                false
            } else {
                true
            }
        });
    }
}

struct ActiveLink {
    next_id: u64,
    id: u64,
    link: Link,
}

impl Default for ActiveLink {
    fn default() -> Self {
        ActiveLink {
            next_id: 1,
            id: 0,
            link: Link::None,
        }
    }
}

impl ActiveLink {
    fn connect(&mut self, link: Link) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.id = id;
        self.link = link;
        id
    }

    fn is_active(&self, id: u64) -> bool {
        id != 0 && self.id == id
    }

    fn disconnect(&mut self, id: u64) {
        if id != 0 && self.id == id {
            self.id = 0;
            self.link = Link::None;
        }
    }
}

pub struct Shared {
    pub token: String,
    pub wifi_url: Option<String>,
    iphone_url: Mutex<Option<String>>,
    queue: Mutex<Queue>,
    wake: Condvar,
    active: Mutex<ActiveLink>,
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
    base_size: Mutex<(u32, u32)>,
    size_busy: AtomicBool,
    lenses: Mutex<Vec<Lens>>,
    direct: Mutex<Option<Direct>>,
    generation: AtomicU64,
    screen_angle: AtomicU32,
    update: Mutex<Option<String>>,
}

impl Shared {
    pub fn new(token: String, wifi_url: Option<String>) -> Self {
        Shared {
            token,
            wifi_url,
            iphone_url: Mutex::new(None),
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            active: Mutex::new(ActiveLink::default()),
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
            base_size: Mutex::new((1280, 720)),
            size_busy: AtomicBool::new(false),
            lenses: Mutex::new(Vec::new()),
            direct: Mutex::new(None),
            generation: AtomicU64::new(0),
            screen_angle: AtomicU32::new(0),
            update: Mutex::new(None),
        }
    }

    pub fn connect(&self, link: Link) -> u64 {
        self.active.lock().unwrap().connect(link)
    }

    pub fn is_active(&self, id: u64) -> bool {
        self.active.lock().unwrap().is_active(id)
    }

    pub fn disconnect(&self, id: u64) {
        self.active.lock().unwrap().disconnect(id);
    }

    pub fn link(&self) -> Link {
        self.active.lock().unwrap().link
    }

    pub fn push(&self, packet: Packet) {
        let mut queue = self.queue.lock().unwrap();
        match &packet {
            Packet::Reset => {
                queue.clear();
                queue.push_back(packet);
            }
            Packet::Jpeg(_) => {
                queue.remove_jpegs();
                if packet.bytes() > MAX_QUEUE_BYTES {
                    return;
                }
                if queue.bytes.saturating_add(packet.bytes()) > MAX_QUEUE_BYTES {
                    let had_h264 = queue
                        .packets
                        .iter()
                        .any(|p| matches!(p, Packet::H264 { .. }));
                    queue.clear();
                    if had_h264 {
                        queue.push_back(Packet::Reset);
                        self.need_key.store(true, Ordering::SeqCst);
                    }
                }
                queue.push_back(packet);
            }
            Packet::H264 { .. } => {
                if packet.bytes() > MAX_QUEUE_BYTES {
                    queue.clear();
                    queue.push_back(Packet::Reset);
                    self.need_key.store(true, Ordering::SeqCst);
                    self.wake.notify_one();
                    return;
                }
                if queue.len() >= MAX_QUEUE
                    || queue.bytes.saturating_add(packet.bytes()) > MAX_QUEUE_BYTES
                {
                    queue.clear();
                    queue.push_back(Packet::Reset);
                    self.need_key.store(true, Ordering::SeqCst);
                }
                queue.push_back(packet);
            }
        }
        self.wake.notify_one();
    }

    pub fn take(&self, timeout: Duration) -> Option<Packet> {
        let guard = self.queue.lock().unwrap();
        let (mut guard, _) = self
            .wake
            .wait_timeout_while(guard, timeout, |q| q.is_empty())
            .unwrap();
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

    pub fn set_iphone_url(&self, url: Option<String>) {
        *self.iphone_url.lock().unwrap() = url;
    }

    pub fn iphone_url(&self) -> Option<String> {
        self.iphone_url.lock().unwrap().clone()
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

    /// Records the newer release version found by the update check.
    pub fn set_update(&self, version: Option<String>) {
        *self.update.lock().unwrap() = version;
    }

    pub fn update(&self) -> Option<String> {
        self.update.lock().unwrap().clone()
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
        if size != crate::setup::UHD {
            *self.base_size.lock().unwrap() = size;
        }
    }

    pub fn base_size(&self) -> (u32, u32) {
        *self.base_size.lock().unwrap()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_session_and_link_update_atomically() {
        let shared = Shared::new("tok".into(), None);
        assert_eq!(shared.link(), Link::None);
        assert!(!shared.is_active(0));
        shared.disconnect(0);

        let first = shared.connect(Link::Usb);
        assert!(shared.is_active(first));
        assert_eq!(shared.link(), Link::Usb);

        let second = shared.connect(Link::Wifi);
        assert!(!shared.is_active(first));
        assert!(shared.is_active(second));
        assert_eq!(shared.link(), Link::Wifi);

        shared.disconnect(first);
        assert!(shared.is_active(second));
        assert_eq!(shared.link(), Link::Wifi);

        shared.disconnect(second);
        assert!(!shared.is_active(second));
        assert_eq!(shared.link(), Link::None);
    }

    #[test]
    fn queue_resets_when_byte_cap_exceeded() {
        let shared = Shared::new("tok".into(), None);
        for _ in 0..3 {
            shared.push(Packet::H264 {
                data: vec![1u8; 20 << 20],
                key: true,
            });
        }
        assert!(shared.take_key_request());
        let q = shared.queue.lock().unwrap();
        assert!(q.bytes <= MAX_QUEUE_BYTES);
        assert_eq!(q.len(), 2);
        assert!(matches!(q.packets.front(), Some(Packet::Reset)));
        assert!(
            matches!(q.packets.back(), Some(Packet::H264 { data, .. }) if data.len() == (20 << 20))
        );
    }

    #[test]
    fn oversized_single_packets_are_dropped_safely() {
        let shared = Shared::new("tok".into(), None);
        shared.push(Packet::H264 {
            data: vec![0u8; MAX_QUEUE_BYTES + 1],
            key: true,
        });
        assert!(shared.take_key_request());
        assert!(matches!(shared.take(Duration::ZERO), Some(Packet::Reset)));
        assert!(shared.take(Duration::ZERO).is_none());

        shared.push(Packet::Jpeg(vec![0u8; MAX_QUEUE_BYTES + 1]));
        assert!(shared.take(Duration::ZERO).is_none());
    }

    #[test]
    fn replacing_jpeg_updates_tracked_bytes() {
        let shared = Shared::new("tok".into(), None);
        shared.push(Packet::Jpeg(vec![1u8; 1024]));
        shared.push(Packet::Jpeg(vec![2u8; 512]));
        let q = shared.queue.lock().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q.bytes, 512);
    }

    #[test]
    fn queue_resets_at_max_packet_count() {
        let shared = Shared::new("tok".into(), None);
        for i in 0..MAX_QUEUE {
            shared.push(Packet::H264 {
                data: vec![i as u8; 16],
                key: i == 0,
            });
        }
        assert!(!shared.take_key_request());
        shared.push(Packet::H264 {
            data: vec![99u8; 16],
            key: false,
        });
        assert!(shared.take_key_request());
        assert!(matches!(shared.take(Duration::ZERO), Some(Packet::Reset)));
        assert!(
            matches!(shared.take(Duration::ZERO), Some(Packet::H264 { data, .. }) if data == vec![99u8; 16])
        );
        assert!(shared.take(Duration::ZERO).is_none());
    }
}
