use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::background::Trouble;
use crate::cameras::{Direct, Lens};
use crate::update::{UpdateState, Version};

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
    /// An Android phone is on USB, but this computer has no adb.
    NoAdb,
    NoDebugging,
    Unauthorized,
    Ready,
}

/// Why the system has no virtual camera.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "only the Linux driver tells these apart")
)]
pub enum NoCamera {
    #[default]
    Missing,
    /// The kernel was updated, and its driver loads only after a restart.
    Restart,
    /// The driver is not loaded, and Secure Boot refuses one that is not signed.
    SecureBoot,
    /// The camera is there but did not open, usually because another program writes to it.
    Busy,
}

/// Where the eyelid is. Only `Open` lets others see the picture: in the other two the virtual camera
/// gets the cover.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Lid {
    /// "A…": nobody sees the picture, not even this window. The phone calls it paused.
    Shut,
    /// "A ku…": only this window shows the picture.
    Peek,
    /// "A kuku!": everybody sees it.
    Open,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fast {
    Off,
    Starting,
    On,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Pairing {
    pub token: String,
    pub generation: u64,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PageLink {
    Direct {
        ip: Ipv4Addr,
        port: u16,
        fingerprint: String,
    },
    Served {
        ip: Ipv4Addr,
    },
}

impl PageLink {
    pub fn url(&self, token: &str) -> String {
        match self {
            PageLink::Direct {
                ip,
                port,
                fingerprint,
            } => format!("{}#t={token}&d={ip}:{port}&f={fingerprint}", crate::PAGE),
            PageLink::Served { ip } => format!("https://{ip}:{}/#t={token}", crate::WIFI_PORT),
        }
    }
}

pub enum Packet {
    Jpeg(Vec<u8>),
    H264 {
        data: Vec<u8>,
        key: bool,
        /// When the phone took the picture, in microseconds on its own clock, if it says so.
        taken: Option<i64>,
    },
    Reset,
}

/// How the picture is turned on the computer before the preview and the virtual camera see it:
/// flipped first, then rotated clockwise by `quarter` quarter turns.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Orientation {
    /// Clockwise quarter turns: 0, 1, 2 or 3.
    pub quarter: u8,
    pub flip: Flip,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Flip {
    #[default]
    None,
    /// Left-right mirror.
    Mirror,
    /// Top-bottom flip.
    Vertical,
}

impl Orientation {
    /// Parses the wire and disk form: `0`, `90`, `180`, `270`, each optionally with an `m`
    /// (mirror) or `v` (flip) suffix, e.g. `90m`.
    pub fn parse(text: &str) -> Option<Self> {
        let (deg, flip) = if let Some(rest) = text.strip_suffix('m') {
            (rest, Flip::Mirror)
        } else if let Some(rest) = text.strip_suffix('v') {
            (rest, Flip::Vertical)
        } else {
            (text, Flip::None)
        };
        let quarter = match deg {
            "0" => 0,
            "90" => 1,
            "180" => 2,
            "270" => 3,
            _ => return None,
        };
        Some(Orientation { quarter, flip })
    }

    pub fn encode(&self) -> String {
        let suffix = match self.flip {
            Flip::None => "",
            Flip::Mirror => "m",
            Flip::Vertical => "v",
        };
        format!("{}{suffix}", u16::from(self.quarter) * 90)
    }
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

    fn disconnect(&mut self, id: u64) -> bool {
        if id != 0 && self.id == id {
            self.clear();
            true
        } else {
            false
        }
    }

    fn clear(&mut self) {
        self.id = 0;
        self.link = Link::None;
    }
}

/// Whether the phone page is out of sight: a locked phone, another app or tab. Its camera stops then,
/// and nobody who locked the phone expects to be on air again just because it is unlocked.
#[derive(Default)]
struct Away {
    hidden: bool,
    back: Option<Instant>,
}

impl Away {
    /// The camera may start again a little after the page is back.
    const TAIL: Duration = Duration::from_secs(3);

    fn set(&mut self, on: bool) {
        if self.hidden && !on {
            self.back = Some(Instant::now());
        }
        self.hidden = on;
    }

    fn counts(&self) -> bool {
        self.hidden || self.back.is_some_and(|t| t.elapsed() < Self::TAIL)
    }

    /// Whether a change of camera may keep the lid open through a pause. The phone may tell of a
    /// change from before the lock only after it, so while the page is out of sight none does.
    fn excuses(&self, change: Instant) -> bool {
        !self.hidden && self.back.is_none_or(|t| change > t)
    }
}

struct State {
    wifi: Option<PageLink>,
    iphone: Option<PageLink>,
    active: ActiveLink,
    usb: UsbState,
    usb_serial: Option<String>,
    camera: Option<String>,
    controls: String,
    commands: Vec<String>,
    #[cfg(any(target_os = "linux", windows))]
    device: Option<String>,
    no_camera: NoCamera,
    fast_wanted: bool,
    fast: Fast,
    fps: u32,
    picture_at: Option<Instant>,
    mic: bool,
    lid: Lid,
    /// Akuku runs with its window, so a lost picture comes back covered.
    window: bool,
    /// Whether the window needs the picture although the lid is shut, because the lid is moving.
    lid_moving: bool,
    /// How many times something else than the window asked for the cover.
    covers: u32,
    /// The picture stands still, so others see the cover until it moves again.
    stalled: bool,
    /// When somebody last asked for another lens, size or frame rate, which restarts the camera.
    camera_change: Option<Instant>,
    /// The phone page came or went while the USB camera streamed.
    page_changed: bool,
    away: Away,
    size: (u32, u32),
    base_size: (u32, u32),
    size_busy: bool,
    camera_in_use: bool,
    size_refused: bool,
    lenses: Vec<Lens>,
    direct: Option<Direct>,
    generation: u64,
    screen_angle: u32,
    orient: Orientation,
    update: UpdateState,
    shutting_down: bool,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    relaunch: Option<PathBuf>,
}

impl State {
    fn move_lid(&mut self, lid: Lid) {
        self.lid = lid;
        if lid == Lid::Open {
            // Somebody uncovered the picture after the phone came back.
            self.away.back = None;
        }
    }

    /// A lost phone must not come back on air by itself, so an open lid shuts. Without the window
    /// only the phone could open it again, so there it stays as the phone left it.
    fn lose_picture(&mut self) {
        if !self.window {
            return;
        }
        self.covers += 1;
        if self.lid == Lid::Open {
            self.lid = Lid::Shut;
        }
    }

    /// The phone page came or went. The USB camera streams without the page, so its picture is not
    /// lost with it. The next page may be another phone, so its own picture starts covered.
    fn change_page(&mut self) {
        self.controls.clear();
        self.commands.clear();
        if self.fast == Fast::On {
            self.page_changed = true;
        } else {
            self.away = Away::default();
            self.lose_picture();
        }
    }

    fn set_size(&mut self, size: (u32, u32)) {
        self.size = size;
        self.size_refused = false;
        if size != crate::setup::UHD {
            self.base_size = size;
        }
    }
}

impl Default for State {
    fn default() -> Self {
        State {
            wifi: None,
            iphone: None,
            active: ActiveLink::default(),
            usb: UsbState::Absent,
            usb_serial: None,
            camera: None,
            controls: String::new(),
            commands: Vec::new(),
            #[cfg(any(target_os = "linux", windows))]
            device: None,
            no_camera: NoCamera::default(),
            fast_wanted: false,
            fast: Fast::Off,
            fps: 0,
            picture_at: None,
            mic: false,
            lid: Lid::Open,
            window: false,
            lid_moving: false,
            covers: 0,
            stalled: false,
            camera_change: None,
            page_changed: false,
            away: Away::default(),
            size: (1280, 720),
            base_size: (1280, 720),
            size_busy: false,
            camera_in_use: false,
            size_refused: false,
            lenses: Vec::new(),
            direct: None,
            generation: 0,
            screen_angle: 0,
            orient: Orientation::default(),
            update: UpdateState::Idle,
            shutting_down: false,
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            relaunch: None,
        }
    }
}

pub struct Shared {
    pairing: Mutex<Pairing>,
    queue: Mutex<Queue>,
    wake: Condvar,
    need_key: AtomicBool,
    frame: Mutex<Option<Arc<Frame>>>,
    state: Mutex<State>,
    state_dir: OnceLock<PathBuf>,
    framing: AtomicBool,
    blur: AtomicBool,
    blur_trouble: Mutex<Option<Trouble>>,
    pub tag: crate::nametag::Tag,
}

impl Shared {
    pub fn new(token: String, wifi: Option<PageLink>) -> Self {
        Shared {
            pairing: Mutex::new(Pairing {
                token,
                generation: 0,
            }),
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            need_key: AtomicBool::new(false),
            framing: AtomicBool::new(false),
            blur: AtomicBool::new(false),
            blur_trouble: Mutex::new(None),
            frame: Mutex::new(None),
            state: Mutex::new(State {
                wifi,
                ..State::default()
            }),
            state_dir: OnceLock::new(),
            tag: crate::nametag::Tag::default(),
        }
    }

    pub fn pairing(&self) -> Pairing {
        self.pairing.lock().unwrap().clone()
    }

    pub fn pairing_generation(&self) -> u64 {
        self.pairing.lock().unwrap().generation
    }

    pub fn replace_token(&self, token: String) {
        {
            let mut pairing = self.pairing.lock().unwrap();
            pairing.token = token;
            pairing.generation += 1;
        }
        self.want_fast(false);
        let mut s = self.state.lock().unwrap();
        s.active.clear();
        s.change_page();
        s.lose_picture();
    }

    pub fn wifi_url(&self) -> Option<String> {
        let link = self.state.lock().unwrap().wifi.clone()?;
        Some(link.url(&self.pairing().token))
    }

    pub fn set_wifi_link(&self, link: Option<PageLink>) {
        self.state.lock().unwrap().wifi = link;
    }

    /// The state directory, set once at startup. While it is unset (in tests) nothing is
    /// written to disk.
    pub fn set_state_dir(&self, dir: PathBuf) {
        let _ = self.state_dir.set(dir);
    }

    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    pub fn state_dir(&self) -> Option<&PathBuf> {
        self.state_dir.get()
    }

    pub fn connect(&self, link: Link) -> u64 {
        let mut s = self.state.lock().unwrap();
        // A phone can come back before its old session ended.
        s.change_page();
        // Nobody knows what the phone did while it had no page.
        s.away.hidden |= s.fast == Fast::On && s.active.link == Link::None;
        s.away.set(false);
        s.active.connect(link)
    }

    pub fn is_active(&self, id: u64) -> bool {
        self.state.lock().unwrap().active.is_active(id)
    }

    pub fn disconnect(&self, id: u64) {
        let mut s = self.state.lock().unwrap();
        if s.active.disconnect(id) {
            s.change_page();
        }
    }

    pub fn link(&self) -> Link {
        self.state.lock().unwrap().active.link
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
        let mut s = self.state.lock().unwrap();
        s.usb = state;
        s.usb_serial = serial;
    }

    pub fn set_iphone_link(&self, link: Option<PageLink>) {
        self.state.lock().unwrap().iphone = link;
    }

    pub fn iphone_url(&self) -> Option<String> {
        let link = self.state.lock().unwrap().iphone.clone()?;
        Some(link.url(&self.pairing().token))
    }

    pub fn usb(&self) -> UsbState {
        self.state.lock().unwrap().usb
    }

    pub fn usb_serial(&self) -> Option<String> {
        self.state.lock().unwrap().usb_serial.clone()
    }

    pub fn want_fast(&self, on: bool) {
        self.state.lock().unwrap().fast_wanted = on;
    }

    pub fn fast_wanted(&self) -> bool {
        self.state.lock().unwrap().fast_wanted
    }

    pub fn set_fast(&self, state: Fast) {
        let mut s = self.state.lock().unwrap();
        // The page sends its own picture from here on.
        if !matches!(state, Fast::On | Fast::Starting)
            && (std::mem::take(&mut s.page_changed) || s.away.hidden)
        {
            s.lose_picture();
        }
        s.fast = state;
    }

    pub fn fast(&self) -> Fast {
        self.state.lock().unwrap().fast.clone()
    }

    pub fn set_frame(&self, frame: Option<Arc<Frame>>) {
        *self.frame.lock().unwrap() = frame;
    }

    pub fn frame(&self) -> Option<Arc<Frame>> {
        self.frame.lock().unwrap().clone()
    }

    /// Records the current update check / install state.
    pub fn set_update_state(&self, update: UpdateState) {
        self.state.lock().unwrap().update = update;
    }

    /// Sets `Available(version)` only when no manual check or install is already active.
    pub fn set_update_available(&self, version: Version) {
        let mut s = self.state.lock().unwrap();
        if matches!(s.update, UpdateState::Idle | UpdateState::UpToDate) {
            s.update = UpdateState::Available(version);
        }
    }

    /// Transitions to `Checking` unless an update check or install is already running.
    pub fn begin_update_check(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.update.is_busy() {
            return false;
        }
        s.update = UpdateState::Checking;
        true
    }

    /// Transitions to `Downloading` unless an update check, install or shutdown is active.
    pub fn begin_update_install(&self, version: Version) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.update.is_busy() || s.shutting_down {
            return false;
        }
        s.update = UpdateState::Downloading {
            version,
            done: 0,
            total: None,
        };
        true
    }

    /// Transitions from `Downloading` to `Installing` unless shutdown already started.
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    pub fn begin_update_commit(&self, version: Version) -> bool {
        let mut s = self.state.lock().unwrap();
        if s.shutting_down {
            return false;
        }
        s.update = UpdateState::Installing(version);
        true
    }

    /// Marks the app as shutting down unless an update commit (`Installing`) is in progress.
    pub fn request_shutdown(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        if matches!(s.update, UpdateState::Installing(_)) {
            return false;
        }
        s.shutting_down = true;
        true
    }

    pub fn update_state(&self) -> UpdateState {
        self.state.lock().unwrap().update.clone()
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub fn set_relaunch(&self, exe: PathBuf) {
        self.state.lock().unwrap().relaunch = Some(exe);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub fn take_relaunch(&self) -> Option<PathBuf> {
        self.state.lock().unwrap().relaunch.take()
    }

    pub fn set_controls(&self, id: u64, controls: &str) {
        let mut s = self.state.lock().unwrap();
        if s.active.is_active(id)
            && controls.len() <= 512
            && !controls.chars().any(char::is_control)
        {
            controls.clone_into(&mut s.controls);
        }
    }

    pub fn controls(&self) -> (u64, String) {
        let s = self.state.lock().unwrap();
        (s.active.id, s.controls.clone())
    }

    pub fn adjust(&self, id: u64, command: String) {
        let mut s = self.state.lock().unwrap();
        if s.active.is_active(id) && !s.controls.is_empty() && s.commands.len() < 16 {
            s.commands.push(command);
        }
    }

    pub fn take_commands(&self, id: u64) -> Vec<String> {
        let mut s = self.state.lock().unwrap();
        if s.active.is_active(id) {
            std::mem::take(&mut s.commands)
        } else {
            Vec::new()
        }
    }

    pub fn set_camera(&self, info: Option<String>) {
        self.state.lock().unwrap().camera = info;
    }

    pub fn camera(&self) -> Option<String> {
        self.state.lock().unwrap().camera.clone()
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn set_camera_device(&self, path: Option<String>) {
        self.state.lock().unwrap().device = path;
    }

    #[cfg(any(target_os = "linux", windows))]
    pub fn camera_device(&self) -> Option<String> {
        self.state.lock().unwrap().device.clone()
    }

    /// Says why there is no camera; true when the reason is new.
    #[cfg(target_os = "linux")]
    pub fn set_no_camera(&self, reason: NoCamera) -> bool {
        std::mem::replace(&mut self.state.lock().unwrap().no_camera, reason) != reason
    }

    pub fn no_camera(&self) -> NoCamera {
        self.state.lock().unwrap().no_camera
    }

    pub fn set_fps(&self, fps: u32) {
        self.state.lock().unwrap().fps = fps;
    }

    pub fn fps(&self) -> u32 {
        self.state.lock().unwrap().fps
    }

    /// When the last picture went out to the window and the virtual camera.
    pub fn set_picture_at(&self, at: Instant) {
        self.state.lock().unwrap().picture_at = Some(at);
    }

    pub fn picture_at(&self) -> Option<Instant> {
        self.state.lock().unwrap().picture_at
    }

    pub fn set_mic(&self, on: bool) {
        let mut s = self.state.lock().unwrap();
        if s.mic != on {
            s.mic = on;
            s.generation += 1;
        }
    }

    pub fn set_screen_angle(&self, angle: u32) {
        let mut s = self.state.lock().unwrap();
        if s.screen_angle != angle {
            s.screen_angle = angle;
            s.generation += 1;
        }
    }

    pub fn screen_angle(&self) -> u32 {
        self.state.lock().unwrap().screen_angle
    }

    pub fn set_orient(&self, orient: Orientation) {
        let mut state = self.state.lock().unwrap();
        if state.orient == orient {
            return;
        }
        state.orient = orient;
        drop(state);
        if let Some(dir) = self.state_dir.get() {
            crate::setup::write_orient(dir, orient);
        }
    }

    /// Turns auto-framing on or off and keeps the choice for the next start.
    pub fn set_framing(&self, on: bool) {
        if self.framing.swap(on, Ordering::Relaxed) != on
            && let Some(dir) = self.state_dir.get()
        {
            crate::setup::write_framing(dir, on);
        }
    }

    pub fn framing(&self) -> bool {
        self.framing.load(Ordering::Relaxed)
    }

    /// Turns the background blur on or off and keeps the choice for the next start.
    pub fn set_blur(&self, on: bool) {
        if self.blur.swap(on, Ordering::Relaxed) != on
            && let Some(dir) = self.state_dir.get()
        {
            crate::setup::write_blur(dir, on);
        }
    }

    pub fn blur(&self) -> bool {
        self.blur.load(Ordering::Relaxed)
    }

    /// Why the blur does not work as it should now, for the window.
    pub fn set_blur_trouble(&self, trouble: Option<Trouble>) {
        *self.blur_trouble.lock().unwrap() = trouble;
    }

    pub fn blur_trouble(&self) -> Option<Trouble> {
        *self.blur_trouble.lock().unwrap()
    }

    pub fn orient(&self) -> Orientation {
        self.state.lock().unwrap().orient
    }

    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap().generation
    }

    pub fn set_lenses(&self, lenses: Vec<Lens>) {
        self.state.lock().unwrap().lenses = lenses;
    }

    pub fn lenses(&self) -> Vec<Lens> {
        self.state.lock().unwrap().lenses.clone()
    }

    pub fn start_direct(&self, direct: Direct) {
        let mut s = self.state.lock().unwrap();
        s.direct = Some(direct);
        s.camera_change = Some(Instant::now());
        s.generation += 1;
        if !matches!(s.fast, Fast::On) {
            s.fast = Fast::Starting;
        }
        s.fast_wanted = true;
    }

    pub fn direct(&self) -> Option<Direct> {
        self.state.lock().unwrap().direct.clone()
    }

    pub fn set_size(&self, size: (u32, u32)) {
        self.state.lock().unwrap().set_size(size);
    }

    /// A size somebody chose. The phone's camera restarts for it, which is no loss of the picture.
    pub fn choose_size(&self, size: (u32, u32)) {
        let mut s = self.state.lock().unwrap();
        if s.size != size {
            s.camera_change = Some(Instant::now());
        }
        s.set_size(size);
    }

    pub fn base_size(&self) -> (u32, u32) {
        self.state.lock().unwrap().base_size
    }

    #[cfg(target_os = "linux")]
    pub fn set_size_busy(&self) {
        self.state.lock().unwrap().size_busy = true;
    }

    /// Another program started or stopped reading the virtual camera.
    #[cfg(any(target_os = "linux", test))]
    pub fn set_camera_in_use(&self, in_use: bool) {
        let mut s = self.state.lock().unwrap();
        s.camera_in_use = in_use;
        s.size_refused &= in_use;
    }

    /// Refuses a new size while another program reads the virtual camera: the driver keeps the
    /// old one until that program stops, so trying would only restart the phone's camera.
    pub fn refuse_size(&self, size: (u32, u32)) -> bool {
        let mut s = self.state.lock().unwrap();
        let refused = s.camera_in_use && s.size != size;
        if refused {
            s.size_busy = true;
            s.size_refused = true;
        }
        refused
    }

    /// A new size was refused and the program that blocks it still reads the camera.
    pub fn size_refused(&self) -> bool {
        self.state.lock().unwrap().size_refused
    }

    pub fn take_size_busy(&self) -> bool {
        std::mem::take(&mut self.state.lock().unwrap().size_busy)
    }

    pub fn size(&self) -> (u32, u32) {
        self.state.lock().unwrap().size
    }

    pub fn mic(&self) -> bool {
        self.state.lock().unwrap().mic
    }

    /// The phone moves the lid, which showed `seen` there. Nothing restarts: the phone goes on sending
    /// and the computer goes on decoding. Only the page that is still connected may ask, so the last
    /// word of the one before does not uncover the next.
    pub fn phone_lid(&self, id: u64, to: Lid, seen: Lid) {
        let mut s = self.state.lock().unwrap();
        // Somebody covered the picture and the phone had not heard of it yet: it may not undo that.
        if !s.active.is_active(id) || (to > s.lid && s.lid < seen) {
            return;
        }
        s.covers += u32::from(to != Lid::Open);
        s.move_lid(to);
    }

    /// Whether the lid gives others the cover instead of the picture.
    pub fn paused(&self) -> bool {
        self.lid() != Lid::Open
    }

    pub fn lid(&self) -> Lid {
        self.state.lock().unwrap().lid
    }

    pub fn set_lid(&self, lid: Lid) {
        self.state.lock().unwrap().move_lid(lid);
    }

    pub fn covers(&self) -> u32 {
        self.state.lock().unwrap().covers
    }

    /// The hand lets the lid go, which it took when `covers` was this. If somebody locked the phone
    /// meanwhile, the hand may only cover.
    pub fn let_go_lid(&self, to: Lid, covers: u32) {
        let mut s = self.state.lock().unwrap();
        let to = if s.covers == covers {
            to
        } else {
            to.min(s.lid)
        };
        s.move_lid(to);
    }

    /// With the window, the person decides in it when others see the first picture.
    pub fn start_covered(&self) {
        let mut s = self.state.lock().unwrap();
        s.window = true;
        s.lid = Lid::Peek;
    }

    /// The stream stopped, with or without the end of the session. The pause while the phone changes
    /// to the lens, size or frame rate somebody just asked for is not a loss: then this returns true,
    /// and the caller asks again until the picture is back, because a pause that lasts is one.
    pub fn lose_picture(&self) -> bool {
        const RESTART: Duration = Duration::from_secs(8);
        let mut s = self.state.lock().unwrap();
        let restarts = s.active.link != Link::None
            && s.camera_change
                .is_some_and(|t| t.elapsed() < RESTART && s.away.excuses(t));
        if !restarts {
            s.lose_picture();
        }
        restarts
    }

    /// The phone page went out of sight or came back. The USB camera streams on without the page, so
    /// only a pause of its picture counts, see `is_away`.
    pub fn set_away(&self, id: u64, on: bool) {
        let mut s = self.state.lock().unwrap();
        if s.active.is_active(id) {
            s.away.set(on);
            if on && s.fast != Fast::On {
                s.lose_picture();
            }
        }
    }

    /// Somebody locked the phone. That is a loss even while the picture still comes.
    pub fn phone_locked(&self) {
        self.state.lock().unwrap().lose_picture();
    }

    /// Whether nobody looks at the phone page, or did not a moment ago. A pause of the picture is a
    /// loss then, however short.
    pub fn is_away(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.active.link == Link::None || s.away.counts()
    }

    pub fn change_camera(&self) {
        self.state.lock().unwrap().camera_change = Some(Instant::now());
    }

    /// A picture goes out. Unless the old camera may still have sent it, the change is over and the
    /// next pause is a loss again.
    pub fn camera_settled(&self) {
        const OLD_PICTURES: Duration = Duration::from_secs(1);
        let mut s = self.state.lock().unwrap();
        s.camera_change = s.camera_change.filter(|t| t.elapsed() < OLD_PICTURES);
    }

    #[cfg(test)]
    pub fn camera_changed_ago(&self, ago: Duration) {
        self.state.lock().unwrap().camera_change = Instant::now().checked_sub(ago);
    }

    /// Whether others get the cover, for either reason.
    pub fn covered(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.lid != Lid::Open || s.stalled
    }

    pub fn set_stalled(&self, on: bool) {
        self.state.lock().unwrap().stalled = on;
    }

    pub fn stalled(&self) -> bool {
        self.state.lock().unwrap().stalled
    }

    /// The lid and whether the picture stands still, both of the same moment.
    pub fn lid_and_stall(&self) -> (Lid, bool) {
        let s = self.state.lock().unwrap();
        (s.lid, s.stalled)
    }

    pub fn set_lid_moving(&self, on: bool) {
        self.state.lock().unwrap().lid_moving = on;
    }

    /// Whether the window shows any of the picture, so a shut lid costs no scaling.
    pub fn lid_shows_picture(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.lid != Lid::Shut || s.lid_moving
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_parses_and_encodes_the_wire_format() {
        assert_eq!(
            Orientation::default(),
            Orientation {
                quarter: 0,
                flip: Flip::None
            }
        );
        assert_eq!(
            Orientation::parse("90m"),
            Some(Orientation {
                quarter: 1,
                flip: Flip::Mirror
            })
        );
        for text in ["0", "90", "180", "270", "0v", "90m", "180v", "270m"] {
            assert_eq!(Orientation::parse(text).unwrap().encode(), text, "{text}");
        }
        for bad in ["", "45", "360", "90n", "90mm", "x90", "90 m", "-90"] {
            assert!(Orientation::parse(bad).is_none(), "{bad:?}");
        }
    }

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
    fn no_session_starts_on_air() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        let first = shared.connect(Link::Wifi);
        assert_eq!(shared.lid(), Lid::Peek);
        assert!(
            shared.paused(),
            "the phone must hear that others see the cover"
        );
        shared.phone_lid(first, Lid::Open, Lid::Shut);
        assert_eq!(shared.lid(), Lid::Open, "Resume on the phone is a choice");

        // The phone comes back before its old session is dropped.
        let second = shared.connect(Link::Wifi);
        shared.phone_lid(first, Lid::Open, Lid::Shut);
        assert_eq!(shared.lid(), Lid::Shut);
        shared.set_lid(Lid::Open);
        shared.disconnect(first);
        assert_eq!(shared.lid(), Lid::Open, "only the active session counts");
        shared.disconnect(second);
        assert_eq!(shared.lid(), Lid::Shut);

        let third = shared.connect(Link::Wifi);
        shared.set_lid(Lid::Open);
        shared.replace_token("new".into());
        assert_eq!(shared.lid(), Lid::Shut);
        shared.disconnect(third);
    }

    #[test]
    fn only_a_lost_picture_shuts_the_lid() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        shared.lose_picture();
        assert_eq!(shared.lid(), Lid::Peek, "others see the cover anyway");
        let page = shared.connect(Link::Usb);
        shared.set_lid(Lid::Open);
        shared.lose_picture();
        assert_eq!(shared.lid(), Lid::Shut);

        // A camera that restarts with the settings somebody chose is not lost.
        shared.set_lid(Lid::Open);
        shared.change_camera();
        assert!(shared.lose_picture());
        assert_eq!(shared.lid(), Lid::Open);
        // One that stays away is.
        shared.camera_changed_ago(Duration::from_secs(9));
        assert!(!shared.lose_picture());
        assert_eq!(shared.lid(), Lid::Shut);
        // Only another size restarts the camera.
        shared.set_lid(Lid::Open);
        shared.choose_size(shared.size());
        assert!(!shared.lose_picture());
        shared.set_lid(Lid::Open);
        shared.choose_size((640, 360));
        assert!(shared.lose_picture());
        // Nobody chose the size that a USB camera leaves behind when its cable goes.
        shared.camera_changed_ago(Duration::from_secs(2));
        shared.camera_settled();
        shared.set_size((1920, 1080));
        assert!(!shared.lose_picture());
        shared.set_lid(Lid::Open);

        // The USB camera streams on without the phone page.
        shared.set_fast(Fast::On);
        shared.disconnect(page);
        shared.connect(Link::Usb);
        assert_eq!(shared.lid(), Lid::Open);
        shared.replace_token("new".into());
        assert_eq!(shared.lid(), Lid::Shut, "a new pairing never starts on air");
    }

    #[test]
    fn a_page_out_of_sight_shuts_the_lid_unless_the_usb_camera_streams() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        let old = shared.connect(Link::Usb);
        let page = shared.connect(Link::Usb);
        shared.set_lid(Lid::Open);
        shared.set_away(old, true);
        assert_eq!(shared.lid(), Lid::Open, "only the active page counts");
        assert!(!shared.is_away());
        shared.change_camera();
        shared.set_away(page, true);
        assert_eq!(shared.lid(), Lid::Shut, "its camera stops now");
        shared.set_away(page, false);
        assert_eq!(shared.lid(), Lid::Shut);
        assert!(shared.is_away(), "its camera needs a moment");
        shared.set_lid(Lid::Open);
        assert!(!shared.is_away(), "somebody uncovered it");

        shared.set_fast(Fast::On);
        shared.set_lid(Lid::Open);
        shared.set_away(page, true);
        assert_eq!(shared.lid(), Lid::Open, "the USB camera streams on");
        shared.set_fast(Fast::Off);
        assert_eq!(shared.lid(), Lid::Shut, "the page is still out of sight");
        shared.connect(Link::Usb);
        assert!(!shared.is_away());

        // A lens that somebody chose just before the lock reaches the phone only after it.
        let page = shared.connect(Link::Usb);
        shared.set_fast(Fast::On);
        shared.set_lid(Lid::Open);
        shared.connect(Link::Usb);
        assert!(!shared.is_away(), "both pages were in sight");
        shared.disconnect(page);
        assert!(!shared.is_away());
        shared.replace_token("new".into());
        assert!(shared.is_away(), "no page at all");
    }

    #[test]
    fn a_page_that_comes_during_the_usb_camera_starts_covered_after_it() {
        for end in [Fast::Off, Fast::Failed("unplugged".into())] {
            let shared = Shared::new("tok".into(), None);
            shared.start_covered();
            shared.connect(Link::Usb);
            shared.set_fast(Fast::On);
            shared.set_lid(Lid::Open);
            shared.connect(Link::Wifi);
            // Another lens of the USB camera.
            shared.set_fast(Fast::Starting);
            shared.set_fast(Fast::On);
            assert_eq!(shared.lid(), Lid::Open, "the USB camera streams on");
            shared.set_fast(end);
            assert_eq!(shared.lid(), Lid::Shut, "nobody uncovered this phone");

            // The page that was there all along goes on with its own camera.
            shared.set_fast(Fast::On);
            shared.set_lid(Lid::Open);
            shared.set_fast(Fast::Off);
            assert_eq!(shared.lid(), Lid::Open);
        }
    }

    #[test]
    fn a_hand_on_the_lid_does_not_undo_a_lock() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        let page = shared.connect(Link::Usb);
        // What happens while the hand holds the lid, and where it may leave it at most.
        let let_go = |during: &dyn Fn(), to| {
            shared.set_lid(Lid::Open);
            let covers = shared.covers();
            shared.set_lid(Lid::Peek);
            during();
            shared.let_go_lid(to, covers);
            shared.lid()
        };
        let locked = || shared.phone_locked();
        assert_eq!(let_go(&|| {}, Lid::Open), Lid::Open);
        assert_eq!(let_go(&locked, Lid::Open), Lid::Peek);
        assert_eq!(let_go(&locked, Lid::Shut), Lid::Shut);
        let paused = || shared.phone_lid(page, Lid::Shut, Lid::Shut);
        assert_eq!(let_go(&paused, Lid::Open), Lid::Shut, "paused on the phone");
    }

    #[test]
    fn without_the_window_the_phone_alone_covers_the_picture() {
        let shared = Shared::new("tok".into(), None);
        let first = shared.connect(Link::Wifi);
        assert!(!shared.paused());
        shared.disconnect(first);
        assert!(!shared.paused(), "nobody at the computer could open it");
        let second = shared.connect(Link::Wifi);
        shared.phone_lid(second, Lid::Shut, Lid::Shut);
        shared.disconnect(second);
        shared.connect(Link::Wifi);
        assert!(shared.paused(), "a paused phone does not come back on air");
    }

    #[test]
    fn queue_resets_when_byte_cap_exceeded() {
        let shared = Shared::new("tok".into(), None);
        for _ in 0..3 {
            shared.push(Packet::H264 {
                data: vec![1u8; 20 << 20],
                key: true,
                taken: None,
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
            taken: None,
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
                taken: None,
            });
        }
        assert!(!shared.take_key_request());
        shared.push(Packet::H264 {
            data: vec![99u8; 16],
            key: false,
            taken: None,
        });
        assert!(shared.take_key_request());
        assert!(matches!(shared.take(Duration::ZERO), Some(Packet::Reset)));
        assert!(
            matches!(shared.take(Duration::ZERO), Some(Packet::H264 { data, .. }) if data == vec![99u8; 16])
        );
        assert!(shared.take(Duration::ZERO).is_none());
    }
}
