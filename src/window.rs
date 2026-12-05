use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ab_glyph::FontRef;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{Fullscreen, Icon, Window, WindowId};

use crate::draw::{self, Canvas};
use crate::shared::{Fast, Link, Shared, UsbState};
use crate::tray::{self, Step, Tray};
use crate::update::UpdateCheck;

const BACKGROUND: u32 = 0x17_18_20;
const TEXT: u32 = 0xe6_e4_ee;
const MUTED: u32 = 0xad_aa_bf;
const MINT: u32 = 0xa7_df_c1;
const WARN: u32 = 0xf2_c4_8d;
const LIVE: u32 = 0xff_5b_4f;
const PILL: u32 = 0x0c_0d_11;

const OVERLAY_TIME: Duration = Duration::from_secs(4);
const OVERLAY_FADE: f32 = 0.4;

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

struct Qr {
    size: usize,
    dark: Vec<bool>,
}

impl Qr {
    fn new(url: &str) -> Option<Qr> {
        let code = qrcode::QrCode::new(url).ok()?;
        Some(Qr { size: code.width(), dark: code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect() })
    }
}

/// The window icon: the brand icon as straight RGBA from `scripts/brand-icons.sh`, so the app
/// carries no PNG decoder. Wayland ignores window icons and reads the `.desktop` file instead.
struct AppIcon;

impl AppIcon {
    const SIDE: u32 = 64;
    const RGBA: &'static [u8] = include_bytes!("../assets/brand/icon-64.rgba");

    fn window() -> Icon {
        Icon::from_rgba(Self::RGBA.to_vec(), Self::SIDE, Self::SIDE).expect("the app icon is 64x64 RGBA")
    }
}

/// Events sent to the window's loop from other threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserEvent {
    /// New state or a new frame to show.
    Refresh,
    Tray(tray::Command),
}

/// Where the window was when the tray hid it, to reopen it the same way. Hiding closes the window,
/// because Wayland has no way to hide one and keep it.
#[derive(Default)]
struct Placement {
    size: Option<PhysicalSize<u32>>,
    position: Option<PhysicalPosition<i32>>,
    fullscreen: bool,
}

struct App {
    shared: Arc<Shared>,
    /// Absent only in the drawing tests, which run without an event loop, so without a tray.
    tray: Option<Tray>,
    window: Option<(Rc<Window>, Surface)>,
    visible: bool,
    placement: Placement,
    qr: Option<Qr>,
    iphone: Option<(String, Qr)>,
    title: String,
    activity: Instant,
    overlay_key: String,
    /// Whether the tray icon shows the live dot, so it is redrawn only when that changes.
    live: bool,
}

pub fn event_loop() -> EventLoop<UserEvent> {
    EventLoop::with_user_event().build().expect("could not create the window")
}

pub fn run(event_loop: EventLoop<UserEvent>, shared: Arc<Shared>) {
    let tray = Tray::start(event_loop.create_proxy());
    event_loop.run_app(&mut App::new(shared, Some(tray))).expect("window error");
}

fn blit(src: &[u32], sw: usize, sh: usize, dst: &mut [u32], dw: usize, dh: usize) {
    if (sw, sh) == (dw, dh) {
        return dst.copy_from_slice(src);
    }
    let (tw, th) = if sw * dh > sh * dw { (dw, (sh * dw / sw).max(1)) } else { ((sw * dh / sh).max(1), dh) };
    let (ox, oy) = ((dw - tw) / 2, (dh - th) / 2);
    if (tw, th) != (dw, dh) {
        dst.fill(0);
    }
    let xmap: Vec<usize> = (0..tw).map(|x| (x * sw / tw).min(sw - 1)).collect();
    for y in 0..th {
        let src_row = &src[(y * sh / th).min(sh - 1) * sw..][..sw];
        let row = &mut dst[(oy + y) * dw + ox..][..tw];
        for (p, &sx) in row.iter_mut().zip(&xmap) {
            *p = src_row[sx];
        }
    }
}

fn draw_qr(qr: &Qr, c: &mut Canvas, x: usize, y: usize, side: usize) {
    let total = qr.size + 8;
    let module = (side / total).max(1);
    let side = module * total;
    c.round_rect(x as f32, y as f32, side as f32, side as f32, (module * 2) as f32, (0xff_ff_ff, 1.0));
    for my in 0..qr.size {
        for mx in 0..qr.size {
            if !qr.dark[my * qr.size + mx] {
                continue;
            }
            let (px, py) = (x + (mx + 4) * module, y + (my + 4) * module);
            if px + module > c.w || py + module > c.h {
                continue;
            }
            for row in c.buf[py * c.w..].chunks_mut(c.w).take(module) {
                row[px..px + module].fill(0x11_11_14);
            }
        }
    }
}

struct Row {
    label: Option<&'static str>,
    text: String,
    bold: bool,
    size: f32,
    color: u32,
    space_before: f32,
}

impl Row {
    fn new(text: impl Into<String>, size: f32, color: u32, space_before: f32) -> Self {
        Row { label: None, text: text.into(), bold: false, size, color, space_before }
    }
}

type Placed = Vec<(f32, f32, &'static FontRef<'static>, f32, u32, String)>;

fn layout_rows(rows: &[Row], width: f32, scale: f32) -> (Placed, f32, f32) {
    let fonts = draw::fonts();
    let label_width =
        rows.iter().filter_map(|r| r.label.map(|l| draw::measure(&fonts.bold, r.size, l))).fold(0.0, f32::max);
    let label_col = if label_width > 0.0 { label_width + 14.0 * scale } else { 0.0 };
    let mut placed = Vec::new();
    let (mut y, mut block_width) = (0.0, 0.0_f32);
    for row in rows {
        let font = if row.bold { &fonts.bold } else { &fonts.regular };
        let indent = if row.label.is_some() { label_col } else { 0.0 };
        let line_height = (row.size * 1.4).round();
        y += row.space_before;
        for (i, line) in draw::wrap(font, row.size, &row.text, width - indent).into_iter().enumerate() {
            let baseline = y + row.size;
            if let (0, Some(label)) = (i, row.label) {
                placed.push((0.0, baseline, &fonts.bold, row.size, TEXT, label.to_string()));
            }
            block_width = block_width.max(indent + draw::measure(font, row.size, &line));
            placed.push((indent, baseline, font, row.size, row.color, line));
            y += line_height;
        }
    }
    (placed, block_width, y)
}

impl App {
    fn new(shared: Arc<Shared>, tray: Option<Tray>) -> Self {
        let qr = shared.wifi_url.as_deref().and_then(Qr::new);
        App {
            shared,
            tray,
            window: None,
            visible: true,
            placement: Placement::default(),
            qr,
            iphone: None,
            title: String::new(),
            activity: Instant::now(),
            overlay_key: String::new(),
            live: false,
        }
    }

    fn sync_iphone(&mut self) {
        let url = self.shared.iphone_url().filter(|_| self.shared.usb() != UsbState::Ready);
        if url.as_deref() != self.iphone.as_ref().map(|(u, _)| u.as_str()) {
            self.iphone = url.and_then(|u| Qr::new(&u).map(|qr| (u, qr)));
        }
    }

    /// Tells the tray when the camera starts or stops, so its icon gains or loses the live dot.
    fn sync_tray(&mut self) {
        let live = self.shared.frame().is_some();
        if live != self.live {
            self.live = live;
            if let Some(tray) = &self.tray {
                tray.set_live(live);
            }
        }
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) {
        let p = &self.placement;
        let mut attrs = Window::default_attributes().with_title("Akuku").with_window_icon(Some(AppIcon::window()));
        attrs = match p.size {
            Some(size) => attrs.with_inner_size(size),
            None => attrs.with_inner_size(LogicalSize::new(960.0, 540.0)),
        };
        if let Some(position) = p.position {
            attrs = attrs.with_position(position);
        }
        if p.fullscreen {
            attrs = attrs.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        #[cfg(target_os = "linux")]
        let attrs = attrs.with_name("akuku", "akuku");
        let window = Rc::new(event_loop.create_window(attrs).expect("could not open the window"));
        let context = softbuffer::Context::new(window.clone()).expect("softbuffer");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("softbuffer");
        self.window = Some((window, surface));
        self.visible = true;
        // The title is set again for the new window.
        self.title.clear();
        self.refresh();
    }

    fn close(&mut self) {
        if let Some((window, _)) = self.window.take() {
            let size = window.inner_size();
            if !window.is_minimized().unwrap_or(false) && size.width > 0 && size.height > 0 {
                self.placement = Placement {
                    size: Some(size),
                    position: window.outer_position().ok(),
                    fullscreen: window.fullscreen().is_some(),
                };
            }
        }
        self.visible = false;
    }

    fn tray(&mut self, event_loop: &ActiveEventLoop, command: tray::Command) {
        match command.step(self.visible) {
            Step::Open => self.open(event_loop),
            Step::Close => self.close(),
            Step::Focus => {
                if let Some((window, _)) = &self.window {
                    window.focus_window();
                }
            }
            Step::Exit => event_loop.exit(),
        }
    }

    fn status(&self) -> String {
        if cfg!(not(target_os = "linux")) {
            return "Akuku".into();
        }
        let s = &self.shared;
        let live = s.frame().is_some();
        let mut title = match (s.fast(), s.link(), live) {
            (Fast::On, _, true) => "Akuku — camera over USB".to_string(),
            (Fast::Starting | Fast::On, _, _) => "Akuku — starting the USB camera…".to_string(),
            (_, Link::Usb, true) => "Akuku — USB".to_string(),
            (_, Link::Wifi, true) => "Akuku — Wi-Fi".to_string(),
            (_, Link::Cable, true) => "Akuku — iPhone cable".to_string(),
            _ if self.iphone.is_some() => "Akuku — iPhone hotspot: scan the code with the iPhone".into(),
            _ => match s.usb() {
                UsbState::NoDebugging => {
                    "Akuku — phone plugged in: enable USB debugging in Developer options".into()
                }
                UsbState::Unauthorized => "Akuku — confirm USB debugging on the phone".into(),
                UsbState::Ready => "Akuku — phone on USB, turn the camera on".into(),
                UsbState::Absent if self.qr.is_some() => {
                    "Akuku — scan the code or plug in USB".into()
                }
                UsbState::Absent => "Akuku — plug the phone in over USB".into(),
            },
        };
        if live {
            title += &format!(" · {} fps", s.fps());
            if let Some(info) = s.camera() {
                title += &format!(" · {info}");
            }
        }
        #[cfg(target_os = "linux")]
        match s.camera_device() {
            Some(dev) => title += &format!(" · {dev}"),
            None => title += " · no virtual camera",
        }
        title
    }

    fn idle_rows(&self, scale: f32) -> Vec<Row> {
        let s = &self.shared;
        let fast = s.fast();
        let (title, note) = match (&fast, s.link(), s.usb()) {
            (Fast::Starting | Fast::On, _, _) => ("Starting the USB camera…", None),
            (Fast::Failed(e), Link::Usb | Link::Wifi | Link::Cable, _) => {
                ("Phone connected", Some((format!("USB camera unavailable: {e}"), WARN)))
            }
            (_, Link::Usb | Link::Wifi | Link::Cable, _) => {
                ("Phone connected", Some(("Waiting for video. Turn the camera on in the phone page.".into(), MINT)))
            }
            _ if self.iphone.is_some() => {
                ("iPhone on Personal Hotspot", Some(("Scan this code with the iPhone camera.".into(), MINT)))
            }
            (_, _, UsbState::NoDebugging) => {
                ("Phone plugged in", Some(("Enable USB debugging in Developer options.".into(), WARN)))
            }
            (_, _, UsbState::Unauthorized) => (
                "Phone plugged in",
                Some(("Confirm “Allow USB debugging?” on the phone.".into(), WARN)),
            ),
            (_, _, UsbState::Ready) => {
                ("Phone plugged in", Some(("Turn the camera on in the page that opened on the phone.".into(), MINT)))
            }
            (Fast::Failed(e), _, _) => ("Connect your phone", Some((format!("USB camera unavailable: {e}"), WARN))),
            _ => ("Connect your phone", None),
        };
        let mut rows = vec![Row { bold: true, ..Row::new(title, 30.0 * scale, TEXT, 0.0) }];
        if let Some((text, color)) = note {
            rows.push(Row::new(text, 17.0 * scale, color, 6.0 * scale));
        }
        if !matches!(fast, Fast::Starting | Fast::On) && self.iphone.is_none() {
            let step = |label, text: &str, first| Row {
                label: Some(label),
                ..Row::new(text, 16.0 * scale, MUTED, if first { 22.0 * scale } else { 6.0 * scale })
            };
            let usb = s.usb() == UsbState::Absent && s.link() == Link::None;
            if usb {
                rows.push(step("USB", "plug in an Android phone, the camera page opens by itself", true));
                rows.push(step("iPhone", "turn on Personal Hotspot, then plug in a cable", false));
            }
            if self.qr.is_some() {
                rows.push(step("Wi-Fi", "scan the code with your phone camera (same network)", !usb));
            }
        }
        let (footer, color) = self.device_line();
        rows.push(Row::new(footer, 14.0 * scale, color, 26.0 * scale));
        rows
    }

    fn device_line(&self) -> (String, u32) {
        #[cfg(target_os = "linux")]
        return match self.shared.camera_device() {
            Some(dev) => {
                let sys = format!("/sys/class/video4linux/{}/name", dev.trim_start_matches("/dev/"));
                let name = std::fs::read_to_string(sys).map(|n| n.trim().to_string()).unwrap_or_else(|_| "Akuku".into());
                (format!("Camera “{name}”: {dev} · F for full screen"), MUTED)
            }
            None => ("No virtual camera, the picture is only in this window".into(), WARN),
        };
        #[cfg(windows)]
        return match self.shared.camera_device() {
            Some(name) => (format!("Camera “{name}” · F for full screen"), MUTED),
            None => ("No virtual camera, the picture is only in this window".into(), WARN),
        };
        #[cfg(not(any(target_os = "linux", windows)))]
        ("F for full screen".into(), MUTED)
    }

    fn overlay_text(&self) -> (String, String) {
        let s = &self.shared;
        let link = match (s.fast(), s.link()) {
            (Fast::On, _) => "USB camera",
            (_, Link::Wifi) => "Wi-Fi",
            (_, Link::Cable) => "iPhone cable",
            _ => "USB",
        };
        let mut key = link.to_string();
        if let Some(info) = s.camera() {
            key += &format!(" · {info}");
        }
        #[cfg(target_os = "linux")]
        if let Some(dev) = s.camera_device() {
            key += &format!(" · {dev}");
        }
        let text = match key.split_once(" · ") {
            Some((first, rest)) => format!("{first} · {} fps · {rest}", s.fps()),
            None => format!("{key} · {} fps", s.fps()),
        };
        (key, text)
    }

    fn draw(&mut self) {
        let frame = self.shared.frame();
        let Some((window, _)) = &self.window else { return };
        let scale = window.scale_factor() as f32;
        let idle = if frame.is_none() { self.idle_rows(scale) } else { Vec::new() };
        let banner = self.shared.update().map(|v| UpdateCheck::banner(&v));
        let overlay = (cfg!(target_os = "linux") && frame.is_some()).then(|| self.overlay_text());
        let since = self.activity.elapsed();
        let Some((window, surface)) = self.window.as_mut() else { return };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else { return };
        let (dw, dh) = (size.width as usize, size.height as usize);
        match &frame {
            Some(f) => {
                blit(&f.pixels, f.width as usize, f.height as usize, &mut buffer, dw, dh);
                if let Some((key, text)) = overlay {
                    if key != self.overlay_key {
                        self.overlay_key = key;
                        self.activity = Instant::now();
                    }
                    let fade = 1.0 - (since.as_secs_f32() - OVERLAY_TIME.as_secs_f32()) / OVERLAY_FADE;
                    let alpha = fade.clamp(0.0, 1.0);
                    if alpha > 0.0 {
                        draw_overlay(&mut Canvas { buf: &mut buffer, w: dw, h: dh }, scale, &text, alpha);
                    }
                }
            }
            None => {
                self.overlay_key.clear();
                buffer.fill(BACKGROUND);
                let qr = self.iphone.as_ref().map(|(_, qr)| qr).or(self.qr.as_ref());
                let mut canvas = Canvas { buf: &mut buffer, w: dw, h: dh };
                draw_idle(&mut canvas, scale, qr, &idle, banner.as_deref());
            }
        }
        let _ = buffer.present();
    }

    fn refresh(&mut self) {
        self.sync_iphone();
        self.sync_tray();
        let title = self.status();
        if let Some((window, _)) = &self.window {
            if title != self.title {
                window.set_title(&title);
                self.title = title;
            }
            window.request_redraw();
        }
    }
}

fn draw_overlay(c: &mut Canvas, scale: f32, text: &str, alpha: f32) {
    let fonts = draw::fonts();
    let size = 15.0 * scale;
    let (pad, dot) = (14.0 * scale, 5.0 * scale);
    let max_text = c.w as f32 - 2.0 * 16.0 * scale - 2.0 * pad - 4.0 * dot;
    let text = draw::ellipsize(&fonts.regular, size, text, max_text);
    let width = 2.0 * pad + 2.0 * dot + 10.0 * scale + draw::measure(&fonts.regular, size, &text);
    let height = 36.0 * scale;
    let (x, y) = (16.0 * scale, c.h as f32 - 16.0 * scale - height);
    c.round_rect(x, y, width, height, height / 2.0, (PILL, 0.78 * alpha));
    c.circle(x + pad + dot, y + height / 2.0, dot, (LIVE, alpha));
    let baseline = y + height / 2.0 + size * 0.36;
    c.text(&fonts.regular, size, x + pad + 2.0 * dot + 10.0 * scale, baseline, (TEXT, alpha), &text);
}

/// A quiet notice centred at the bottom of the window. Returns the height it takes,
/// with its margins, so the content above can leave room for it.
fn draw_banner(c: &mut Canvas, scale: f32, text: &str) -> f32 {
    let fonts = draw::fonts();
    let size = 14.0 * scale;
    let (pad, edge, dot) = (14.0 * scale, 16.0 * scale, 4.0 * scale);
    let height = 32.0 * scale;
    let max_text = c.w as f32 - 2.0 * edge - 2.0 * pad - 2.0 * dot - 10.0 * scale;
    if max_text < 40.0 * scale || (c.h as f32) < 6.0 * height {
        return 0.0;
    }
    let text = draw::ellipsize(&fonts.regular, size, text, max_text);
    let width = 2.0 * pad + 2.0 * dot + 10.0 * scale + draw::measure(&fonts.regular, size, &text);
    let (x, y) = ((c.w as f32 - width) / 2.0, c.h as f32 - edge - height);
    c.round_rect(x, y, width, height, height / 2.0, (MINT, 0.12));
    c.circle(x + pad + dot, y + height / 2.0, dot, (MINT, 1.0));
    let baseline = y + height / 2.0 + size * 0.36;
    c.text(&fonts.regular, size, x + pad + 2.0 * dot + 10.0 * scale, baseline, (MINT, 1.0), &text);
    height + 2.0 * edge
}

fn draw_idle(c: &mut Canvas, scale: f32, qr: Option<&Qr>, rows: &[Row], banner: Option<&str>) {
    let reserved = banner.map_or(0.0, |text| draw_banner(c, scale, text));
    let (dw, dh) = (c.w as f32, c.h as f32 - reserved);
    let margin = 32.0 * scale;
    let gap = 48.0 * scale;
    let wide = qr.is_some() && dw >= dh * 1.1;
    let qr_side = match (qr, wide) {
        (None, _) => 0.0,
        (Some(_), true) => (dh * 0.58).min(dw * 0.42).min(560.0 * scale),
        (Some(_), false) => (dw * 0.62).min(dh * 0.45).min(560.0 * scale),
    };
    let column = if wide { (dw - 2.0 * margin - qr_side - gap).min(460.0 * scale) } else { (dw - 2.0 * margin).min(480.0 * scale) };
    let (placed, block_width, block_height) = layout_rows(rows, column.max(120.0 * scale), scale);
    let (text_x, text_y, qr_x, qr_y) = if wide {
        let total = qr_side + gap + block_width;
        let x = ((dw - total) / 2.0).max(margin);
        (x + qr_side + gap, (dh - block_height) / 2.0, x, (dh - qr_side) / 2.0)
    } else {
        let between = if qr.is_some() { 32.0 * scale } else { 0.0 };
        let top = ((dh - qr_side - between - block_height) / 2.0).max(margin.min(dh * 0.05));
        ((dw - block_width) / 2.0, top + qr_side + between, (dw - qr_side) / 2.0, top)
    };
    if let Some(qr) = qr {
        draw_qr(qr, c, qr_x.max(0.0) as usize, qr_y.max(0.0) as usize, qr_side as usize);
    }
    for (x, baseline, font, size, color, line) in placed {
        c.text(font, size, text_x + x, text_y + baseline, (color, 1.0), &line);
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.visible && self.window.is_none() {
            self.open(event_loop);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Refresh => self.refresh(),
            UserEvent::Tray(command) => self.tray(event_loop, command),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1)));
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. }) {
            self.refresh();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.refresh(),
            WindowEvent::CursorMoved { .. } => {
                if self.activity.elapsed() > Duration::from_millis(250) {
                    self.activity = Instant::now();
                    self.refresh();
                }
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key, state: ElementState::Pressed, repeat: false, .. },
                ..
            } => {
                let fullscreen = match logical_key {
                    Key::Named(NamedKey::F11) => true,
                    Key::Character(c) if c.eq_ignore_ascii_case("f") => true,
                    _ => false,
                };
                if let (true, Some((window, _))) = (fullscreen, &self.window) {
                    let next = if window.fullscreen().is_some() { None } else { Some(Fullscreen::Borderless(None)) };
                    window.set_fullscreen(next);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_icon_is_64_square_rgba_with_transparent_corners() {
        assert_eq!(AppIcon::RGBA.len(), (AppIcon::SIDE * AppIcon::SIDE * 4) as usize);
        AppIcon::window();
        let side = AppIcon::SIDE as usize;
        for i in [0, side - 1, (side - 1) * side, side * side - 1] {
            assert_eq!(AppIcon::RGBA[i * 4 + 3], 0, "pixel {i} is outside the tile");
        }
    }

    #[test]
    #[ignore]
    fn screenshots() {
        let Ok(dir) = std::env::var("AKUKU_SCREENSHOTS") else { return };
        let save = |name: &str, buf: &[u32], w: usize, h: usize| {
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            for p in buf {
                ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
            }
            std::fs::write(format!("{dir}/{name}.ppm"), ppm).unwrap();
        };
        let shared = Arc::new(Shared::new("code".into(), Some("https://192.168.1.20:8443/#t=0123456789abcdef".into())));
        #[cfg(target_os = "linux")]
        shared.set_camera_device(Some("/dev/video10".into()));
        let mut app = App::new(shared.clone(), None);
        for (name, usb, w, h) in [
            ("idle-wide", UsbState::Absent, 960, 540),
            ("idle-tall", UsbState::Absent, 917, 1032),
            ("usb-ready", UsbState::Ready, 960, 540),
            ("usb-no-debugging", UsbState::NoDebugging, 960, 540),
        ] {
            shared.set_usb(usb, None);
            let mut buf = vec![BACKGROUND; w * h];
            draw_idle(&mut Canvas { buf: &mut buf, w, h }, 1.0, app.iphone.as_ref().map(|(_, qr)| qr).or(app.qr.as_ref()), &app.idle_rows(1.0), None);
            save(name, &buf, w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        let banner = UpdateCheck::banner("0.6.0");
        for (name, w, h) in [("update-wide", 960, 540), ("update-tall", 917, 1032), ("update-small", 480, 360)] {
            let mut buf = vec![BACKGROUND; w * h];
            let mut canvas = Canvas { buf: &mut buf, w, h };
            draw_idle(&mut canvas, 1.0, app.qr.as_ref(), &app.idle_rows(1.0), Some(&banner));
            save(name, &buf, w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        shared.set_iphone_url(Some("https://filiposki54.github.io/akuku/cam/#t=code&d=hotspot".into()));
        app.sync_iphone();
        let (w, h) = (960, 540);
        let mut buf = vec![BACKGROUND; w * h];
        draw_idle(&mut Canvas { buf: &mut buf, w, h }, 1.0, app.iphone.as_ref().map(|(_, qr)| qr).or(app.qr.as_ref()), &app.idle_rows(1.0), None);
        save("iphone-hotspot", &buf, w, h);
        shared.connect(Link::Usb);
        shared.set_fps(30);
        shared.set_camera(Some("back camera 1920×1080 · H.264".into()));
        let (w, h) = (960, 540);
        let mut buf: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as u32, (i / w) as u32);
                (0x30 + x * 0x50 / w as u32) << 16 | (0x28 + y * 0x30 / h as u32) << 8 | 0x24
            })
            .collect();
        draw_overlay(&mut Canvas { buf: &mut buf, w, h }, 1.0, &app.overlay_text().1, 1.0);
        save("live", &buf, w, h);
    }
}
