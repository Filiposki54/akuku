use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ab_glyph::FontRef;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{CursorIcon, Fullscreen, Icon, Theme, Window, WindowId, WindowLevel};

use crate::background::Trouble;
use crate::draw::{self, Canvas, Paint};
use crate::i18n::{self, LangChoice, Text};
use crate::setup::{self, PairingCode};
use crate::shared::{Fast, Frame, Link, Shared, UsbState};
use crate::tray::{self, Step, Tray};
use crate::update::{
    BannerAction, BannerView, Notify, Quit, UpdateCheck, UpdateState, Updater, Version,
};

// The brand palette: ink, white, concrete, graphite and yellow, plus the one red of the live dot.
const INK: u32 = 0x11_11_11;
const STAGE: u32 = 0x151616;
const SOFT: u32 = 0xba_be_bd;
const WHITE: u32 = 0xff_ff_ff;
const CONCRETE: u32 = 0xed_ed_eb;
const GRAPHITE: u32 = 0x5c_5c_5c;
const GOLD: u32 = 0xff_c9_00;
const PUPIL: u32 = 0x2b_2b_2b;
const YELLOW: u32 = 0xff_da_35;
const YELLOW_HOVER: u32 = 0xf0_c8_1e;
const TILE_DOT: u32 = 0xe0_af_00;
/// The brand red, and only where the station says something is live or something is broken: the
/// LIVE pill and the marker beside a failure.
const RED: u32 = 0xe8_32_2b;
/// Warnings are ink on a pale yellow chip, never red.
const NOTICE: u32 = 0xff_f4_cc;
/// The status chip while something failed: ink on pale red, still without the red itself.
const ALARM: u32 = 0xfd_ec_ea;
/// The translucent pill that carries the technical line over the picture.
const PILL: u32 = 0x0c_0d_11;

#[cfg(target_os = "linux")]
pub(crate) mod omarchy;
pub(crate) mod theme;
use theme::ThemeChoice;

#[derive(Clone, Copy, PartialEq)]
struct TextColors {
    title: u32,
    muted: Paint,
    faint: Paint,
}

impl TextColors {
    const DARK: Self = Self {
        title: WHITE,
        muted: (CONCRETE, 0.66),
        faint: (CONCRETE, 0.55),
    };
    const LIGHT: Self = Self {
        title: INK,
        muted: (GRAPHITE, 1.0),
        faint: (GRAPHITE, 1.0),
    };

    #[cfg(target_os = "linux")]
    fn themed(foreground: u32) -> Self {
        Self {
            title: foreground,
            muted: (foreground, 0.82),
            faint: (foreground, 0.75),
        }
    }
}

/// The button at the right end of the header that switches to the next theme. It names the theme
/// in use, so a click that lands on a look the system already had still shows it did something.
#[derive(Clone, Debug, Default)]
struct ThemeButton {
    name: String,
    hover: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Palette {
    background: u32,
    foreground: u32,
    soft: u32,
    secondary: u32,
    accent: u32,
    accent_text: u32,
    dot: Paint,
    idle_background: u32,
    preview_text: TextColors,
    ready: u32,
    sidebar: u32,
    panel_text: TextColors,
}

impl Palette {
    fn akuku(dark: bool) -> Self {
        Self {
            background: STAGE,
            foreground: WHITE,
            soft: SOFT,
            secondary: CONCRETE,
            accent: YELLOW,
            accent_text: INK,
            dot: (TILE_DOT, 1.0),
            idle_background: INK,
            preview_text: TextColors::DARK,
            ready: 0xab_eb_bd,
            sidebar: if dark { 0x20_21_21 } else { 0xf6_f5_ee },
            panel_text: if dark {
                TextColors::DARK
            } else {
                TextColors::LIGHT
            },
        }
    }
}

const OVERLAY_TIME: Duration = Duration::from_secs(4);
const OVERLAY_FADE: f32 = 0.4;

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

struct Qr {
    size: usize,
    dark: Vec<bool>,
}

impl Qr {
    /// 11×11 pixel-art Akuku mark aligned 1:1 to QR modules for standard Wi-Fi codes.
    const LOGO_11: &'static [&'static [u8]] = &[
        b".GGGGGGGGG.",
        b"GGGGGGGGGRG",
        b"GGGGGGGGGGG",
        b"GGGGGGGGGGG",
        b"GGGGGGGGGGG",
        b"GGIIIIIIIGG",
        b"GGIIPPWIIGG",
        b"GGIIPPPIIGG",
        b"GGGIIIIIGGG",
        b"GGGGIIIGGGG",
        b".GGGGGGGGG.",
    ];
    /// 9×9 pixel-art Akuku mark for compact QR codes.
    const LOGO_9: &'static [&'static [u8]] = &[
        b".GGGGGGG.",
        b"GGGGGGGRG",
        b"GGGGGGGGG",
        b"GGGGGGGGG",
        b"GGIIIIIGG",
        b"GGIIPWIGG",
        b"GGIIIIIGG",
        b"GGGIIIGGG",
        b".GGGGGGG.",
    ];

    fn new(url: &str) -> Option<Qr> {
        // High error correction (30%) keeps the code scannable with the centred pixel logo.
        let code = qrcode::QrCode::with_error_correction_level(url, qrcode::EcLevel::H).ok()?;
        Some(Qr {
            size: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|c| c == qrcode::Color::Dark)
                .collect(),
        })
    }

    fn logo(&self) -> Option<&'static [&'static [u8]]> {
        if self.size >= 41 {
            Some(Self::LOGO_11)
        } else if self.size >= 29 {
            Some(Self::LOGO_9)
        } else {
            None
        }
    }

    fn module_color(&self, mx: usize, my: usize) -> Option<u32> {
        if let Some(logo) = self.logo() {
            let n = logo.len();
            let clear = n + 2;
            let start = (self.size - clear) / 2;
            let end = start + clear;
            if (start..end).contains(&mx) && (start..end).contains(&my) {
                let lx = mx.checked_sub(start + 1);
                let ly = my.checked_sub(start + 1);
                if let (Some(lx), Some(ly)) = (lx, ly)
                    && lx < n
                    && ly < n
                {
                    return match logo[ly][lx] {
                        b'G' => Some(GOLD),
                        b'I' => Some(INK),
                        b'P' => Some(PUPIL),
                        b'R' => Some(RED),
                        _ => None,
                    };
                }
                return None;
            }
        }
        self.dark[my * self.size + mx].then_some(INK)
    }

    /// Keeps `slot` showing the code for `url`, building it again only when the link changes.
    fn sync(slot: &mut Option<(String, Qr)>, url: Option<String>) {
        if url.as_deref() != slot.as_ref().map(|(u, _)| u.as_str()) {
            *slot = url.and_then(|u| Qr::new(&u).map(|qr| (u, qr)));
        }
    }

    /// The card side at most `side` pixels that still holds whole modules.
    fn fitted(&self, side: usize) -> usize {
        (side / (self.size + 8)).max(1) * (self.size + 8)
    }
}

/// The window icon: the brand icon as straight RGBA from `scripts/brand-icons.sh`, so the app
/// carries no PNG decoder. Wayland ignores window icons and reads the `.desktop` file instead.
pub(crate) struct AppIcon;

impl AppIcon {
    pub(crate) const SIDE: u32 = 64;
    pub(crate) const RGBA: &'static [u8] = include_bytes!("../assets/brand/icon-64.rgba");

    fn window() -> Icon {
        Icon::from_rgba(Self::RGBA.to_vec(), Self::SIDE, Self::SIDE)
            .expect("the app icon is 64x64 RGBA")
    }
}

/// Events sent to the window's loop from other threads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserEvent {
    /// New state or a new frame to show.
    Refresh,
    Tray(tray::Command),
    /// An update is ready to take over; exit cleanly so it can install or relaunch.
    Quit,
}

/// Where the window was when the tray hid it, to reopen it the same way. Hiding closes the window,
/// because Wayland has no way to hide one and keep it.
#[derive(Default)]
struct Placement {
    size: Option<PhysicalSize<u32>>,
    position: Option<PhysicalPosition<i32>>,
    fullscreen: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MiniState {
    Off,
    /// Asked the window manager for the mini size asynchronously; waiting for a matching resize.
    Pending {
        restore: PhysicalSize<u32>,
        requested_at: Instant,
    },
    /// The window actually shrank into mini mode and stays on top until restored or enlarged.
    Active {
        restore: PhysicalSize<u32>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mini {
    state: MiniState,
    // A compositor may restore the compact size when it leaves fullscreen.
    after_fullscreen: Option<PhysicalSize<u32>>,
}

impl Mini {
    const SIZE: LogicalSize<u32> = LogicalSize::new(384, 216);
    const PENDING_TIMEOUT: Duration = Duration::from_millis(500);

    fn new() -> Self {
        Self {
            state: MiniState::Off,
            after_fullscreen: None,
        }
    }

    fn is_active(&self) -> bool {
        matches!(self.state, MiniState::Active { .. })
    }

    fn hides_live_chrome(&self, shell: &Shell, fullscreen: bool) -> bool {
        fullscreen || self.is_active() || !shell.live_chrome()
    }

    fn target(scale: f64) -> PhysicalSize<u32> {
        Self::SIZE.to_physical::<u32>(scale)
    }

    /// Whether `actual` is a valid mini size after requesting `Self::SIZE` from `before`.
    /// Rejects compositors that ignored the resize (e.g. tiled Wayland/Hyprland) or kept room
    /// for the live chrome.
    fn accepted(before: PhysicalSize<u32>, actual: PhysicalSize<u32>, scale: f64) -> bool {
        if actual.width == 0 || actual.height == 0 || Shell::shows_live_chrome(actual, scale) {
            return false;
        }
        let target = Self::target(scale);
        let width_ok = actual.width <= target.width + 1 || actual.width < before.width;
        let height_ok = actual.height <= target.height + 1 || actual.height < before.height;
        width_ok && height_ok
    }

    fn expire_pending(&mut self, now: Instant) {
        if let MiniState::Pending { requested_at, .. } = self.state
            && now.saturating_duration_since(requested_at) >= Self::PENDING_TIMEOUT
        {
            self.state = MiniState::Off;
        }
    }

    /// Applies the immediate result of `window.request_inner_size(Mini::SIZE)`.
    /// Wayland returns `Some(actual)` synchronously; X11, Windows and macOS return `None` and
    /// deliver the new size asynchronously through `WindowEvent::Resized`.
    fn on_enter(
        &mut self,
        before: PhysicalSize<u32>,
        immediate: Option<PhysicalSize<u32>>,
        current: PhysicalSize<u32>,
        scale: f64,
        now: Instant,
    ) -> Option<WindowLevel> {
        let actual = immediate.unwrap_or(current);
        if Self::accepted(before, actual, scale) {
            self.state = MiniState::Active { restore: before };
            return Some(WindowLevel::AlwaysOnTop);
        }
        self.state = if immediate.is_none() {
            MiniState::Pending {
                restore: before,
                requested_at: now,
            }
        } else {
            MiniState::Off
        };
        None
    }

    /// Synchronises mini state with the window's actual size after a resize, scale change or
    /// redraw.
    fn on_resize(
        &mut self,
        actual: PhysicalSize<u32>,
        scale: f64,
        fullscreen: bool,
        now: Instant,
    ) -> Option<WindowLevel> {
        self.expire_pending(now);
        if fullscreen {
            return match std::mem::replace(&mut self.state, MiniState::Off) {
                MiniState::Active { restore } => {
                    self.after_fullscreen = Some(restore);
                    Some(WindowLevel::Normal)
                }
                MiniState::Pending { .. } | MiniState::Off => None,
            };
        }
        if actual.width == 0 || actual.height == 0 {
            return None;
        }
        match self.state {
            MiniState::Off => None,
            MiniState::Pending { restore, .. } => {
                if Self::accepted(restore, actual, scale) {
                    self.state = MiniState::Active { restore };
                    Some(WindowLevel::AlwaysOnTop)
                } else {
                    None
                }
            }
            MiniState::Active { .. } => {
                if Shell::shows_live_chrome(actual, scale) {
                    self.state = MiniState::Off;
                    Some(WindowLevel::Normal)
                } else {
                    None
                }
            }
        }
    }

    /// Leaves mini mode (or cancels a pending entry), returning the normal size to restore and
    /// whether the window level needs resetting to `Normal`.
    fn exit(&mut self, now: Instant) -> Option<(PhysicalSize<u32>, bool)> {
        self.expire_pending(now);
        match std::mem::replace(&mut self.state, MiniState::Off) {
            MiniState::Off => None,
            MiniState::Pending { restore, .. } => Some((restore, false)),
            MiniState::Active { restore } => Some((restore, true)),
        }
    }

    /// Takes the pre-mini size when closing an active mini window to the tray. While only
    /// pending, the window has not shrunk yet so its current size is used.
    fn take_restore_for_close(&mut self) -> Option<PhysicalSize<u32>> {
        match std::mem::replace(&mut self.state, MiniState::Off) {
            MiniState::Active { restore } => Some(restore),
            MiniState::Pending { .. } | MiniState::Off => self.after_fullscreen.take(),
        }
    }
}

struct App {
    /// The saved theme: a `ThemeChoice` id, or on Omarchy one of its choices.
    theme: String,
    /// Where the theme button is now, while the header shows.
    theme_rect: Option<Rect>,
    theme_hover: bool,
    theme_pressed: bool,
    lang: LangChoice,
    text: &'static Text,
    palette: Option<Palette>,
    #[cfg(target_os = "linux")]
    omarchy: Option<omarchy::Omarchy>,
    #[cfg(target_os = "linux")]
    next_palette_check: Instant,
    shared: Arc<Shared>,
    /// Absent only in the drawing tests, which run without an event loop, so without a tray.
    tray: Option<Tray>,
    proxy: Option<EventLoopProxy<UserEvent>>,
    window: Option<(Rc<Window>, Surface)>,
    visible: bool,
    placement: Placement,
    mini: Mini,
    panel_open: bool,
    tab: CameraTab,
    camera_pressed: Option<CameraAction>,
    camera_hover: Option<CameraAction>,
    camera_visible: bool,
    qr: Option<(String, Qr)>,
    iphone: Option<(String, Qr)>,
    title: String,
    activity: Instant,
    overlay_active: bool,
    /// Whether the tray icon shows the live dot, so it is redrawn only when that changes.
    live: bool,
    /// Last update menu entry sent to the tray, so it updates only when changed.
    tray_update: (String, bool),
    /// Hit targets of the currently rendered update banner, in physical pixels.
    banner: BannerLayout,
    cursor: Option<(f32, f32)>,
    banner_hover: Option<BannerHit>,
    banner_pressed: Option<BannerHit>,
    /// The still parts of the live window, kept between frames.
    chrome: Option<Chrome>,
    /// Modifier state from `ModifiersChanged`. winit 0.30 does not put it on the key event, and
    /// a focus loss can miss the releases, so it is cleared when the window loses focus.
    modifiers: ModifiersState,
    /// The nick being typed in the name tag tab.
    nick_edit: Option<String>,
}

pub fn event_loop() -> EventLoop<UserEvent> {
    EventLoop::with_user_event()
        .build()
        .expect("could not create the window")
}

pub fn run(event_loop: EventLoop<UserEvent>, shared: Arc<Shared>) {
    let proxy = event_loop.create_proxy();
    let tray = Tray::start(proxy.clone());
    tray.set_framing(shared.framing());
    tray.set_blur(shared.blur());
    let mut app = App::new(shared, Some(tray), Some(proxy));
    #[cfg(target_os = "linux")]
    {
        app.omarchy = omarchy::Omarchy::detect();
    }
    app.apply_theme();
    event_loop.run_app(&mut app).expect("window error");
}

/// Scales a camera frame into the window buffer.
struct Blit;

impl Blit {
    /// The frame filling the whole window. Where the shapes differ the bars around it are ink.
    fn fill(src: &[u32], sw: usize, sh: usize, dst: &mut [u32], dw: usize, dh: usize) {
        if (sw, sh) != (dw, dh) {
            dst.fill(INK);
        }
        Blit::into(
            src,
            sw,
            sh,
            dst,
            dw,
            dh,
            &Rect::new(0.0, 0.0, dw as f32, dh as f32),
        );
    }

    /// The frame scaled to fit `area`, centred in it, leaving the rest of the buffer as it was.
    fn into(src: &[u32], sw: usize, sh: usize, dst: &mut [u32], dw: usize, dh: usize, area: &Rect) {
        let (ax, ay, aw, ah) = area.cells(dw, dh);
        if sw == 0 || sh == 0 || aw == 0 || ah == 0 || src.len() < sw * sh {
            return;
        }
        if (sw, sh) == (dw, dh) && (ax, ay, aw, ah) == (0, 0, dw, dh) {
            return dst.copy_from_slice(src);
        }
        let (tw, th) = if sw * ah > sh * aw {
            (aw, (sh * aw / sw).max(1))
        } else {
            ((sw * ah / sh).max(1), ah)
        };
        let (ox, oy) = (ax + (aw - tw) / 2, ay + (ah - th) / 2);
        let xmap: Vec<usize> = (0..tw).map(|x| (x * sw / tw).min(sw - 1)).collect();
        for y in 0..th {
            let src_row = &src[(y * sh / th).min(sh - 1) * sw..][..sw];
            let row = &mut dst[(oy + y) * dw + ox..][..tw];
            for (p, &sx) in row.iter_mut().zip(&xmap) {
                *p = src_row[sx];
            }
        }
    }
}

fn draw_qr(qr: &Qr, c: &mut Canvas, x: usize, y: usize, side: usize) {
    let side = qr.fitted(side);
    let module = side / (qr.size + 8);
    c.round_rect(
        x as f32,
        y as f32,
        side as f32,
        side as f32,
        (module * 2) as f32,
        (WHITE, 1.0),
    );
    for my in 0..qr.size {
        for mx in 0..qr.size {
            let Some(color) = qr.module_color(mx, my) else {
                continue;
            };
            let (px, py) = (x + (mx + 4) * module, y + (my + 4) * module);
            if px + module > c.w || py + module > c.h {
                continue;
            }
            for row in c.buf[py * c.w..].chunks_mut(c.w).take(module) {
                row[px..px + module].fill(color);
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    /// The same rectangle in whole pixels, clipped to a `w`×`h` buffer.
    fn cells(&self, w: usize, h: usize) -> (usize, usize, usize, usize) {
        let snap = |v: f32, edge: usize| v.round().clamp(0.0, edge as f32) as usize;
        let x = snap(self.x, w);
        let y = snap(self.y, h);
        (
            x,
            y,
            snap(self.right(), w).saturating_sub(x),
            snap(self.bottom(), h).saturating_sub(y),
        )
    }
}

/// The shared header, accent strip, preview and optional sidebar.
struct Shell {
    scale: f32,
    width: f32,
    height: f32,
    /// Where the header and the tile strip end, and the preview area begins.
    top: f32,
    /// The sidebar width, or zero when the window is too narrow for one.
    sidebar: f32,
}

impl Shell {
    const HEADER: f32 = 52.0;
    const STRIP: f32 = 5.0;
    const SIDEBAR: f32 = 340.0;
    /// Narrower than this and the sidebar has no room, so its content moves under the code.
    const WIDE_ENOUGH: f32 = 720.0;
    const MIN_LIVE_HEIGHT: f32 = 210.0;

    fn new(width: f32, height: f32, scale: f32) -> Shell {
        let sidebar = if width >= Self::WIDE_ENOUGH * scale {
            Self::SIDEBAR * scale
        } else {
            0.0
        };
        Shell {
            scale,
            width,
            height,
            top: (Self::HEADER + Self::STRIP) * scale,
            sidebar,
        }
    }

    fn wide(&self) -> bool {
        self.sidebar > 0.0
    }

    fn live_chrome(&self) -> bool {
        self.wide() && self.height >= Self::MIN_LIVE_HEIGHT * self.scale
    }

    fn shows_live_chrome(size: PhysicalSize<u32>, scale: f64) -> bool {
        Shell::new(size.width as f32, size.height as f32, scale as f32).live_chrome()
    }

    /// The dark area that holds the code card, or the picture.
    fn preview(&self) -> Rect {
        Rect::new(
            0.0,
            self.top,
            self.width - self.sidebar,
            self.height - self.top,
        )
    }

    /// The white column on the right, inside its margins.
    fn panel(&self) -> Rect {
        let pad = 24.0 * self.scale;
        Rect::new(
            self.width - self.sidebar + pad,
            self.top + pad,
            self.sidebar - 2.0 * pad,
            self.height - self.top - 2.0 * pad,
        )
    }

    const THEME_ICON: f32 = 15.0;

    /// Where the theme button goes, or `None` when it would run into the logo.
    fn theme_button(&self, button: &ThemeButton) -> Option<Rect> {
        let s = self.scale;
        let f = draw::fonts();
        let size = 13.0 * s;
        let width = draw::measure(&f.bold, size, &button.name) + Self::THEME_ICON * s + 32.0 * s;
        let height = 30.0 * s;
        // A long theme name must not run into the logo.
        let logo =
            24.0 * s + 38.0 * s + draw::measure_spaced(&f.extra_bold, 25.0 * s, "Akuku", -0.8 * s);
        let x = self.width - 16.0 * s - width;
        (x >= logo + 24.0 * s)
            .then(|| Rect::new(x, (Self::HEADER * s - height) / 2.0, width, height))
    }

    /// Draws the brand, the theme button, the status on the right and the accent strip. Returns
    /// where the brand ends, so the live window can put its own status after it.
    fn header(&self, c: &mut Canvas, colors: Palette, status: &str, theme: &ThemeButton) -> f32 {
        let s = self.scale;
        let f = draw::fonts();
        let mid = Self::HEADER * s * 0.5;
        let margin = 24.0 * s;
        Self::icon(c, margin, mid - 14.0 * s, 28.0 * s);
        let x = margin + 38.0 * s;
        let logo = c.text_spaced(
            &f.extra_bold,
            25.0 * s,
            x,
            mid + 8.0 * s,
            (colors.foreground, 1.0),
            "Akuku",
            -0.8 * s,
        );
        let mut brand = x + logo;
        if self.width > 490.0 * s {
            brand += 13.0 * s;
            brand += c.text(
                &f.display,
                15.0 * s,
                brand,
                mid + 6.0 * s,
                (colors.soft, 0.65),
                "アクク",
            );
        }
        let size = 13.0 * s;
        let mut right = self.width - margin;
        if let Some(r) = self.theme_button(theme) {
            right = r.x - 20.0 * s;
            c.round_rect(
                r.x,
                r.y,
                r.w,
                r.h,
                r.h * 0.3,
                (colors.foreground, if theme.hover { 0.16 } else { 0.08 }),
            );
            let icon = Self::THEME_ICON * s;
            c.contrast(
                r.x + 12.0 * s + icon / 2.0,
                r.y + r.h / 2.0,
                icon / 2.0,
                1.6 * s,
                (colors.foreground, 1.0),
            );
            c.text(
                &f.bold,
                size,
                r.x + 20.0 * s + icon,
                r.y + r.h * 0.5 + size * 0.36,
                (colors.foreground, 1.0),
                &theme.name,
            );
        }
        let left = right - draw::measure(&f.regular, size, status);
        if !status.is_empty() && left > x + logo + 30.0 * s {
            c.circle(left - 13.0 * s, mid, 3.8 * s, (colors.accent, 1.0));
            c.text(
                &f.regular,
                size,
                left,
                mid + 4.5 * s,
                (colors.secondary, 1.0),
                status,
            );
        }
        let strip = Self::STRIP * s;
        c.round_rect(
            0.0,
            self.top - strip,
            self.width,
            strip,
            0.0,
            (colors.accent, 1.0),
        );
        let mut dot = 4.0 * s;
        while dot < self.width {
            c.circle(dot, self.top - strip / 2.0, s, colors.dot);
            dot += 8.0 * s;
        }
        brand
    }

    fn draw(&self, c: &mut Canvas, colors: Palette, status: &str, theme: &ThemeButton) {
        self.header(c, colors, status, theme);
        self.fill_sidebar(c, colors);
    }

    fn fill_sidebar(&self, c: &mut Canvas, colors: Palette) {
        if self.wide() {
            c.round_rect(
                self.width - self.sidebar,
                self.top,
                self.sidebar,
                self.height - self.top,
                0.0,
                (colors.sidebar, 1.0),
            );
        }
    }

    /// Brand mark from assets/brand/icon.svg.
    fn icon(c: &mut Canvas, x: f32, y: f32, size: f32) {
        c.brand_icon(x, y, size);
    }

    /// The normal scan screen leaves the QR quiet zone intact. Smaller windows stack the
    /// headline below the code. Connection errors and USB prompts use the detailed panel.
    fn scan(
        &self,
        c: &mut Canvas,
        qr: &Qr,
        idle: &Idle,
        banner: Option<&BannerView>,
        hovered: Option<BannerHit>,
    ) -> BannerLayout {
        let f = draw::fonts();
        let (w, h) = (self.width, self.height);
        let s = self.scale;
        let t = idle.text;
        let hotspot = idle.scan == Some((t.scan_hotspot_title, t.scan_hotspot_note));
        let stacked = w < 620.0 * s && h > w * 1.12;
        let unit = s
            .min(w / if stacked { 360.0 } else { 820.0 })
            .min((h - self.top) / if stacked { 540.0 } else { 398.0 });
        let colors = idle.colors;
        c.buf.fill(colors.background);
        self.header(
            c,
            colors,
            if idle.fault.is_some() {
                t.headline_preview_only
            } else if hotspot {
                t.status_hotspot
            } else {
                t.status_waiting_for_phone
            },
            &idle.theme,
        );
        let footer = 64.0 * unit;
        let mut area = Rect::new(0.0, self.top, w, h - self.top - footer);
        let banner_layout = banner
            .map(|view| draw_banner(c, &area, unit, view, hovered))
            .unwrap_or_default();
        area.h -= banner_layout.reserved;
        let unit = unit.min(area.h / if stacked { 495.0 } else { 262.0 });
        let max_side = if stacked {
            (area.h * 0.47).min(w - 52.0 * unit)
        } else {
            (w * 0.42).min(area.h - 56.0 * unit)
        };
        let side = qr.fitted(max_side.min(342.0 * unit) as usize) as f32;
        let cx = if stacked { w / 2.0 } else { w * 0.255 };
        let cy = if stacked {
            area.y + area.h * 0.30
        } else {
            area.y + area.h / 2.0
        };
        let (x, y) = ((cx - side / 2.0).round(), (cy - side / 2.0).round());
        draw_qr(qr, c, x as usize, y as usize, side as usize);
        // Framing marks sit outside the white border.
        for dx in [-1.0, 1.0] {
            for dy in [-1.0, 1.0] {
                let px = cx + dx * (side / 2.0 + 12.0 * unit);
                let py = cy + dy * (side / 2.0 + 12.0 * unit);
                let len = 22.0 * unit;
                let stroke = 3.0 * unit;
                c.round_rect(
                    px - len * dx.max(0.0),
                    py,
                    len + stroke,
                    stroke,
                    unit,
                    (colors.accent, 1.0),
                );
                c.round_rect(
                    px,
                    py - len * dy.max(0.0),
                    stroke,
                    len + stroke,
                    unit,
                    (colors.accent, 1.0),
                );
            }
        }
        let x = if stacked { 26.0 * unit } else { w * 0.52 };
        let mut y = if stacked {
            area.y + area.h * 0.61
        } else {
            cy - 109.0 * unit
        };
        let size = if stacked { 40.0 } else { 57.0 } * unit;
        let label = if hotspot {
            "01   /   PERSONAL HOTSPOT"
        } else {
            "01   /   WI-FI"
        };
        c.text_spaced(
            &f.mono,
            14.0 * unit,
            x,
            y,
            (colors.accent, 1.0),
            label,
            1.1 * unit,
        );
        y += 14.0 * unit;
        for line in [
            t.scan_with,
            if hotspot {
                t.scan_with_iphone
            } else {
                t.scan_with_phone
            },
        ] {
            y += size * 0.95;
            c.text_spaced(
                &f.extra_bold,
                size,
                x,
                y,
                (colors.foreground, 1.0),
                line,
                -1.7 * unit,
            );
        }
        y += 13.0 * unit;
        let lines = if hotspot {
            [t.scan_hotspot_keep, t.scan_prompt_short]
        } else {
            [t.scan_wifi_same, t.scan_prompt_long]
        };
        let body = if stacked { 15.0 } else { 18.0 } * unit;
        for line in lines {
            y += 1.36 * body;
            c.text(&f.regular, body, x, y, (colors.soft, 1.0), line);
        }
        let next = idle
            .fault
            .as_ref()
            .map_or(t.scan_next_allow, |fault| fault.headline);
        c.text(&f.bold, body, x, y + body * 2.0, (colors.accent, 1.0), next);
        let base = h - footer;
        c.round_rect(0.0, base, w, 1.0, 0.0, (colors.foreground, 0.13));
        let x = 25.0 * unit;
        let note = if let Some(fault) = &idle.fault {
            &fault.detail
        } else if hotspot {
            t.keep_iphone_cable
        } else if stacked {
            t.no_wifi_short
        } else {
            t.no_wifi_long
        };
        let baseline = base + footer * 0.58;
        c.text(
            &f.regular,
            15.0 * unit,
            x,
            baseline,
            (colors.secondary, 1.0),
            note,
        );
        if !stacked {
            let security = t.encrypted_connection;
            let size = 13.0 * unit;
            c.text(
                &f.regular,
                size,
                w - x - draw::measure(&f.regular, size, security),
                baseline,
                (colors.soft, 1.0),
                security,
            );
        }
        banner_layout
    }
}

/// One of the fonts the program embeds.
#[derive(Clone, Copy)]
enum Font {
    Regular,
    Bold,
    ExtraBold,
    /// The small Japanese labels, as in ばあ!
    Japanese,
}

impl Font {
    fn get(self) -> &'static FontRef<'static> {
        let fonts = draw::fonts();
        match self {
            Font::Regular => &fonts.regular,
            Font::Bold => &fonts.bold,
            Font::ExtraBold => &fonts.extra_bold,
            Font::Japanese => &fonts.japanese,
        }
    }

    fn measure(self, size: f32, tracking: f32, text: &str) -> f32 {
        draw::measure_spaced(self.get(), size, text, tracking)
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
}

/// Something the waiting screen draws. Everything is placed before it is drawn, so the layout
/// can be measured first and nothing runs off a small window.
enum Op {
    Text {
        font: Font,
        size: f32,
        x: f32,
        y: f32,
        tracking: f32,
        color: Paint,
        text: String,
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        paint: Paint,
    },
    Disc {
        x: f32,
        y: f32,
        r: f32,
        paint: Paint,
    },
}

impl Op {
    fn draw(&self, c: &mut Canvas, dx: f32, dy: f32) {
        match self {
            Op::Text {
                font,
                size,
                x,
                y,
                tracking,
                color,
                text,
            } => {
                if *tracking == 0.0 {
                    c.text(font.get(), *size, x + dx, y + dy, *color, text);
                } else {
                    c.text_spaced(font.get(), *size, x + dx, y + dy, *color, text, *tracking);
                }
            }
            Op::Rect {
                x,
                y,
                w,
                h,
                r,
                paint,
            } => c.round_rect(x + dx, y + dy, *w, *h, *r, *paint),
            Op::Disc { x, y, r, paint } => c.circle(x + dx, y + dy, *r, *paint),
        }
    }
}

/// Lays out text top-down at a fixed width and remembers the height, for either the white
/// sidebar or the dark preview area.
struct Board {
    ops: Vec<Op>,
    scale: f32,
    width: f32,
    colors: TextColors,
    y: f32,
}

impl Board {
    fn new(scale: f32, width: f32, colors: TextColors) -> Board {
        Board {
            ops: Vec::new(),
            scale,
            width,
            colors,
            y: 0.0,
        }
    }

    fn height(&self) -> f32 {
        self.y
    }

    fn draw(&self, c: &mut Canvas, x: f32, y: f32) {
        for op in &self.ops {
            op.draw(c, x, y);
        }
    }

    fn title(&self) -> Paint {
        (self.colors.title, 1.0)
    }

    fn muted(&self) -> Paint {
        self.colors.muted
    }

    fn faint(&self) -> Paint {
        self.colors.faint
    }

    fn gap(&mut self, height: f32) {
        self.y += height;
    }

    /// Wrapped text, starting `indent` pixels from the left edge.
    fn text(&mut self, font: Font, size: f32, color: Paint, align: Align, indent: f32, text: &str) {
        let width = (self.width - indent).max(size * 4.0);
        let line = (size * 1.35).round();
        for text in draw::wrap(font.get(), size, text, width) {
            let w = font.measure(size, 0.0, &text);
            let x = match align {
                Align::Left => indent,
                Align::Center => indent + (width - w).max(0.0) / 2.0,
            };
            self.ops.push(Op::Text {
                font,
                size,
                x,
                y: self.y + size,
                tracking: 0.0,
                color,
                text,
            });
            self.y += line;
        }
    }

    /// A small uppercase label above a group.
    fn label(&mut self, text: &str) {
        let size = 10.5 * self.scale;
        let color = self.faint();
        self.ops.push(Op::Text {
            font: Font::ExtraBold,
            size,
            x: 0.0,
            y: self.y + size,
            tracking: 0.14 * size,
            color,
            text: text.to_uppercase(),
        });
        self.y += (size * 1.2).round();
    }

    /// A numbered step: a circle with its number, then the step and its explanation.
    fn step(&mut self, index: usize, title: &str, note: &str) {
        let s = self.scale;
        let (radius, size, note_size) = (11.0 * s, 15.0 * s, 13.0 * s);
        let center = self.y + size * 0.66;
        let paint = if index == 0 {
            (YELLOW, 1.0)
        } else {
            (CONCRETE, 1.0)
        };
        self.ops.push(Op::Disc {
            x: radius,
            y: center,
            r: radius,
            paint,
        });
        let number = (index + 1).to_string();
        let number_size = 11.5 * s;
        let number_width = Font::ExtraBold.measure(number_size, 0.0, &number);
        self.ops.push(Op::Text {
            font: Font::ExtraBold,
            size: number_size,
            x: radius - number_width / 2.0,
            y: center + number_size * 0.36,
            tracking: 0.0,
            color: (INK, 1.0),
            text: number,
        });
        let (title_color, note_color) = (self.title(), self.muted());
        let indent = radius * 2.0 + 12.0 * s;
        self.text(Font::Bold, size, title_color, Align::Left, indent, title);
        self.text(
            Font::Regular,
            note_size,
            note_color,
            Align::Left,
            indent,
            note,
        );
    }

    /// A line of the status list: a tick on a concrete disc for what works, the one red mark for
    /// what does not, and the fact itself beside it.
    fn status(&mut self, mark: Mark, text: &str) {
        let s = self.scale;
        let (radius, size) = (9.0 * s, 14.0 * s);
        let center = self.y + size * 0.66;
        let (disc, glyph, glyph_size, glyph_paint) = match mark {
            Mark::Works => ((CONCRETE, 1.0), "✓", 11.0 * s, (INK, 1.0)),
            Mark::Fails => ((RED, 1.0), "!", 12.0 * s, (WHITE, 1.0)),
        };
        self.ops.push(Op::Disc {
            x: radius,
            y: center,
            r: radius,
            paint: disc,
        });
        let width = Font::ExtraBold.measure(glyph_size, 0.0, glyph);
        self.ops.push(Op::Text {
            font: Font::ExtraBold,
            size: glyph_size,
            x: radius - width / 2.0,
            y: center + glyph_size * 0.36,
            tracking: 0.0,
            color: glyph_paint,
            text: glyph.to_string(),
        });
        let color = self.title();
        self.text(
            Font::Regular,
            size,
            color,
            Align::Left,
            2.0 * radius + 10.0 * s,
            text,
        );
    }

    /// A short row: a label in the left column and its text after it.
    fn row(&mut self, label: &str, text: &str, column: f32) {
        let s = self.scale;
        let size = 12.5 * s;
        let color = self.muted();
        self.ops.push(Op::Text {
            font: Font::ExtraBold,
            size: 11.0 * s,
            x: 0.0,
            y: self.y + size,
            tracking: 0.0,
            color,
            text: label.to_string(),
        });
        self.text(Font::Regular, size, color, Align::Left, column, text);
    }

    /// A label with its value under it: graphite label, ink value. The value wraps, so a long
    /// camera name stays inside the column.
    fn field(&mut self, label: &str, value: &str) {
        let s = self.scale;
        let size = 10.5 * s;
        let color = self.muted();
        self.ops.push(Op::Text {
            font: Font::ExtraBold,
            size,
            x: 0.0,
            y: self.y + size,
            tracking: 0.02 * size,
            color,
            text: label.to_string(),
        });
        self.y += (size * 1.2).round();
        self.gap(5.0 * s);
        let color = self.title();
        self.text(Font::Regular, 13.5 * s, color, Align::Left, 0.0, value);
    }

    /// A pill with a dot and its text: concrete while the app waits, pale red once it failed.
    fn chip(&mut self, text: &str, tone: Tone) {
        let s = self.scale;
        let size = 12.5 * s;
        let (pad, dot, gap, height) = (12.0 * s, 3.5 * s, 8.0 * s, 26.0 * s);
        let background = match tone {
            Tone::Waiting => (CONCRETE, 1.0),
            Tone::Alarm => (ALARM, 1.0),
        };
        let dot_paint = match tone {
            Tone::Waiting => (YELLOW, 1.0),
            // The one red of the window marks the failure itself in the list; the chip stays ink.
            Tone::Alarm => (INK, 1.0),
        };
        let text = draw::ellipsize(
            Font::Bold.get(),
            size,
            text,
            (self.width - 2.0 * (pad + dot) - gap).max(size * 4.0),
        );
        let width =
            (2.0 * pad + 2.0 * dot + gap + Font::Bold.measure(size, 0.0, &text)).min(self.width);
        self.ops.push(Op::Rect {
            x: 0.0,
            y: self.y,
            w: width,
            h: height,
            r: height / 2.0,
            paint: background,
        });
        self.ops.push(Op::Disc {
            x: pad + dot,
            y: self.y + height / 2.0,
            r: dot,
            paint: dot_paint,
        });
        self.ops.push(Op::Text {
            font: Font::Bold,
            size,
            x: pad + 2.0 * dot + gap,
            y: self.y + height / 2.0 + size * 0.36,
            tracking: 0.0,
            color: (INK, 1.0),
            text,
        });
        self.y += height;
    }

    /// A warning: ink text on a pale yellow chip.
    fn notice(&mut self, text: &str) {
        let s = self.scale;
        let size = 13.0 * s;
        let (pad_x, pad_y) = (10.0 * s, 8.0 * s);
        let line = (size * 1.35).round();
        let lines = draw::wrap(
            Font::Regular.get(),
            size,
            text,
            (self.width - 2.0 * pad_x).max(size * 4.0),
        );
        let height = lines.len() as f32 * line + 2.0 * pad_y;
        self.ops.push(Op::Rect {
            x: 0.0,
            y: self.y,
            w: self.width,
            h: height,
            r: 10.0 * s,
            paint: (NOTICE, 1.0),
        });
        for text in lines {
            self.ops.push(Op::Text {
                font: Font::Regular,
                size,
                x: pad_x,
                y: self.y + pad_y + size,
                tracking: 0.0,
                color: (INK, 1.0),
                text,
            });
            self.y += line;
        }
        self.y += 2.0 * pad_y;
    }
}

/// The mood of the status chip at the foot of the sidebar.
#[derive(Clone, Copy)]
enum Tone {
    /// Nothing is wrong, the app is simply waiting.
    Waiting,
    /// Something the app detects failed.
    Alarm,
}

/// What a status row says about one fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Works,
    Fails,
}

/// One line of the status list: the phone is connected, the camera did not start.
#[derive(Debug)]
struct Status {
    mark: Mark,
    text: String,
}

impl Status {
    fn works(text: String) -> Status {
        Status {
            mark: Mark::Works,
            text,
        }
    }

    fn fails(text: String) -> Status {
        Status {
            mark: Mark::Fails,
            text,
        }
    }
}

/// How much of the waiting screen a small window still has room for.
#[derive(Clone, Copy)]
struct Detail {
    captions: bool,
    other: bool,
    device: bool,
}

impl Detail {
    const FULL: Detail = Detail {
        captions: true,
        other: true,
        device: true,
    };
    const PLAIN: Detail = Detail {
        captions: true,
        other: false,
        device: true,
    };
    const SPARE: Detail = Detail {
        captions: true,
        other: false,
        device: false,
    };
    const LEAST: Detail = Detail {
        captions: false,
        other: false,
        device: false,
    };
    const LADDER: [Detail; 4] = [Detail::FULL, Detail::PLAIN, Detail::SPARE, Detail::LEAST];
}

/// The sidebar: what to do at the top, the status at the foot.
struct Panel {
    top: Board,
    foot: Board,
    gap: f32,
}

impl Panel {
    fn new(idle: &Idle, scale: f32, colors: TextColors, width: f32, detail: Detail) -> Panel {
        let mut top = Board::new(scale, width, colors);
        let t = idle.text;
        if idle.steps {
            top.label(t.label_get_connected);
            top.gap(10.0 * scale);
            for (i, (title, note)) in t.steps().iter().enumerate() {
                if i > 0 {
                    top.gap(14.0 * scale);
                }
                top.step(i, title, note);
            }
        } else if idle.statuses.is_empty() {
            let color = top.title();
            top.text(
                Font::Bold,
                20.0 * scale,
                color,
                Align::Left,
                0.0,
                &idle.title,
            );
            if let Some(note) = &idle.note {
                top.gap(10.0 * scale);
                if idle.warn {
                    top.notice(note);
                } else {
                    let color = top.muted();
                    top.text(Font::Regular, 13.5 * scale, color, Align::Left, 0.0, note);
                }
            }
        } else {
            // A failure the app really sees: what still works, and what broke.
            top.label(t.label_status);
            top.gap(12.0 * scale);
            for (i, status) in idle.statuses.iter().enumerate() {
                if i > 0 {
                    top.gap(12.0 * scale);
                }
                top.status(status.mark, &status.text);
            }
        }
        if idle.other && detail.other {
            top.gap(22.0 * scale);
            top.label(t.no_wifi_plug_in_usb);
            top.gap(9.0 * scale);
            for (i, (label, text)) in t.other_paths().iter().enumerate() {
                if i > 0 {
                    top.gap(4.0 * scale);
                }
                top.row(label, text, 46.0 * scale);
            }
        }

        let mut foot = Board::new(scale, width, colors);
        if let Some((chip, tone)) = idle.chip {
            foot.chip(chip, tone);
            foot.gap(10.0 * scale);
        }
        if detail.device
            && let Some(device) = &idle.device
        {
            let color = foot.muted();
            foot.text(Font::Regular, 11.5 * scale, color, Align::Left, 0.0, device);
        }
        Panel {
            top,
            foot,
            gap: 24.0 * scale,
        }
    }

    fn height(&self) -> f32 {
        self.top.height() + self.gap + self.foot.height()
    }

    /// The top block at `top`, the foot right under it.
    fn draw(&self, c: &mut Canvas, x: f32, top: f32) {
        self.top.draw(c, x, top);
        self.foot.draw(c, x, top + self.top.height() + self.gap);
    }

    /// The top block at `top`, the foot at the bottom of the column.
    fn draw_pinned(&self, c: &mut Canvas, x: f32, top: f32, bottom: f32) {
        self.top.draw(c, x, top);
        self.foot.draw(c, x, bottom - self.foot.height());
    }

    /// The largest scale at which the panel still fits `room` pixels.
    fn fitted(
        idle: &Idle,
        scale: f32,
        colors: TextColors,
        width: f32,
        room: f32,
        detail: Detail,
    ) -> f32 {
        let mut fitting = scale;
        for _ in 0..3 {
            let height = Panel::new(idle, fitting, colors, width, detail).height();
            if height <= room {
                break;
            }
            fitting = (fitting * room / height).max(scale * 0.6);
        }
        fitting
    }
}

/// The white code card on the dark preview area, with the line under it.
struct Code<'a> {
    qr: &'a Qr,
    side: f32,
    caption: Option<Board>,
}

impl<'a> Code<'a> {
    fn new(
        qr: &'a Qr,
        scale: f32,
        want: f32,
        width: f32,
        captions: Option<(&str, &str)>,
        colors: TextColors,
    ) -> Code<'a> {
        let caption = captions.map(|(title, note)| {
            let mut board = Board::new(scale, width, colors);
            board.gap(18.0 * scale);
            board.text(
                Font::Bold,
                16.0 * scale,
                board.title(),
                Align::Center,
                0.0,
                title,
            );
            board.gap(6.0 * scale);
            board.text(
                Font::Regular,
                13.0 * scale,
                board.muted(),
                Align::Center,
                0.0,
                note,
            );
            board
        });
        Code {
            qr,
            side: qr.fitted(want.max(1.0) as usize) as f32,
            caption,
        }
    }

    /// Fits the card and its lines into `room` pixels of height.
    fn fitted(
        qr: &'a Qr,
        scale: f32,
        width: f32,
        room: f32,
        captions: Option<(&str, &str)>,
        colors: TextColors,
    ) -> Code<'a> {
        let want = (width * 0.62).min(300.0 * scale).min(room - 130.0 * scale);
        let mut code = Code::new(qr, scale, want, width, captions, colors);
        for _ in 0..2 {
            let height = code.height();
            if height <= room {
                break;
            }
            code = Code::new(
                qr,
                scale,
                code.side * room / height,
                width,
                captions,
                colors,
            );
        }
        code
    }

    fn height(&self) -> f32 {
        self.side + self.caption.as_ref().map_or(0.0, |board| board.height())
    }

    fn draw(&self, c: &mut Canvas, area: &Rect, y: f32) {
        let x = area.x + (area.w - self.side) / 2.0;
        draw_qr(
            self.qr,
            c,
            x.max(0.0) as usize,
            y.max(0.0) as usize,
            self.side as usize,
        );
        if let Some(caption) = &self.caption {
            caption.draw(c, area.x, y + self.side);
        }
    }
}

/// A failure the app really sees, in the words of a station announcement: what broke, and the
/// detail it knows.
struct Fault {
    headline: &'static str,
    detail: String,
}

impl Fault {
    const PAD: f32 = 20.0;
    const MAX_WIDTH: f32 = 440.0;
    const MARGIN: f32 = 20.0;

    fn new(headline: &'static str, detail: impl Into<String>) -> Fault {
        Fault {
            headline,
            detail: detail.into(),
        }
    }

    /// The board's width in an area `area` pixels wide: a comfortable column, narrower in a small
    /// window.
    fn width(scale: f32, area: f32) -> f32 {
        (area - 2.0 * Self::MARGIN * scale)
            .min(Self::MAX_WIDTH * scale)
            .max(120.0 * scale)
    }

    /// The largest scale at which the board still fits `room` pixels of height.
    fn fitted(&self, scale: f32, width: f32, room: f32) -> f32 {
        let mut fitting = scale;
        for _ in 0..3 {
            let height = self.board(fitting, width).height();
            if height <= room {
                break;
            }
            fitting = (fitting * room / height).max(scale * 0.6);
        }
        fitting
    }

    /// The yellow board `width` pixels wide: the ink "!" in a white disc, the headline and then the
    /// detail, wrapped so none of it is lost.
    fn board(&self, scale: f32, width: f32) -> Board {
        let s = scale;
        let pad = Self::PAD * s;
        // The text keeps `pad` from both edges; the board itself is `width` wide.
        let mut board = Board::new(s, width - pad, TextColors::LIGHT);
        let radius = 13.0 * s;
        let center = pad + radius;
        board.ops.push(Op::Disc {
            x: center,
            y: center,
            r: radius,
            paint: (WHITE, 1.0),
        });
        let bang = 17.0 * s;
        let bang_width = Font::ExtraBold.measure(bang, 0.0, "!");
        board.ops.push(Op::Text {
            font: Font::ExtraBold,
            size: bang,
            x: center - bang_width / 2.0,
            y: center + bang * 0.36,
            tracking: 0.0,
            color: (INK, 1.0),
            text: "!".into(),
        });
        board.y = center + radius + 14.0 * s;
        board.text(
            Font::Bold,
            20.0 * s,
            (INK, 1.0),
            Align::Left,
            pad,
            self.headline,
        );
        board.gap(6.0 * s);
        board.text(
            Font::Regular,
            13.0 * s,
            (GRAPHITE, 1.0),
            Align::Left,
            pad,
            &self.detail,
        );
        board.gap(pad);
        board.ops.insert(
            0,
            Op::Rect {
                x: 0.0,
                y: 0.0,
                w: width,
                h: board.y,
                r: 16.0 * s,
                paint: (YELLOW, 1.0),
            },
        );
        board
    }
}

/// A fitted fault board, with the width it was laid out at so it can be centred.
struct Alert {
    board: Board,
    width: f32,
}

impl Alert {
    fn new(fault: &Fault, scale: f32, width: f32) -> Alert {
        Alert {
            board: fault.board(scale, width),
            width,
        }
    }

    fn height(&self) -> f32 {
        self.board.height()
    }

    fn draw(&self, c: &mut Canvas, area: &Rect, y: f32) {
        self.board.draw(c, area.x + (area.w - self.width) / 2.0, y);
    }
}

/// What the window shows while there is no picture yet.
struct Idle {
    text: &'static Text,
    colors: Palette,
    title: String,
    note: Option<String>,
    warn: bool,
    /// Draw the three numbered steps instead of the title.
    steps: bool,
    /// Offer USB and iPhone next to the Wi-Fi code.
    other: bool,
    /// What still works and what broke, instead of the title.
    statuses: Vec<Status>,
    /// The failure on the yellow board over the code.
    fault: Option<Fault>,
    chip: Option<(&'static str, Tone)>,
    device: Option<String>,
    /// The two lines under the code card, when the code is what the screen asks for.
    scan: Option<(&'static str, &'static str)>,
    theme: ThemeButton,
}

impl Idle {
    fn new() -> Idle {
        Idle {
            text: &i18n::EN,
            colors: Palette::akuku(false),
            title: String::new(),
            note: None,
            warn: false,
            steps: false,
            other: false,
            statuses: Vec::new(),
            fault: None,
            chip: None,
            device: None,
            scan: None,
            theme: ThemeButton::default(),
        }
    }

    /// How the phone is connected, in a few words.
    fn path(link: Link) -> &'static str {
        match link {
            Link::Usb => "USB",
            Link::Wifi => "Wi-Fi",
            Link::Cable => "iPhone cable",
            Link::None => "no link",
        }
    }
}

/// The dark area's content, top down: the yellow fault board, the white code card and, in a window
/// too narrow for a sidebar, the panel as well.
struct Stack<'a> {
    scale: f32,
    alert: Option<Alert>,
    code: Option<Code<'a>>,
    panel: Option<Panel>,
}

impl<'a> Stack<'a> {
    /// The board and the code, fitted into `room` pixels of the preview area.
    fn preview(idle: &Idle, qr: Option<&'a Qr>, scale: f32, area: &Rect, room: f32) -> Stack<'a> {
        let alert = idle.fault.as_ref().map(|fault| {
            let width = Fault::width(scale, area.w);
            // A detail of several lines makes the board a little smaller before it costs the code
            // its place. The 2 pixels cover the rounding in `fitted`.
            let beside = room - (Self::MIN_CODE + Self::GAP + 2.0) * scale;
            let small = fault.fitted(scale, width, beside);
            let fitting = if qr.is_some() && small >= scale * 0.8 {
                small
            } else {
                fault.fitted(scale, width, room)
            };
            Alert::new(fault, fitting, width)
        });
        // The code is what the person acts on, so it keeps its place and the board sits above it;
        // when the board has eaten the room, a code too small to scan is worse than none.
        let left = room
            - alert
                .as_ref()
                .map_or(0.0, |alert| alert.height() + Self::GAP * scale);
        let code = qr
            .filter(|_| left >= Self::MIN_CODE * scale)
            .map(|qr| Code::fitted(qr, scale, area.w, left, idle.scan, idle.colors.preview_text));
        Stack {
            scale,
            alert,
            code,
            panel: None,
        }
    }

    /// Everything on the dark area of a window too narrow for a sidebar.
    fn narrow(
        idle: &Idle,
        qr: Option<&'a Qr>,
        scale: f32,
        width: f32,
        detail: Detail,
        room: f32,
    ) -> Stack<'a> {
        let alert = idle
            .fault
            .as_ref()
            .map(|fault| Alert::new(fault, scale, Fault::width(scale, width)));
        let card = (width * 0.62).min(220.0 * scale);
        let scan = detail.captions.then_some(idle.scan).flatten();
        let code = qr.map(|qr| Code::new(qr, scale, card, width, scan, idle.colors.preview_text));
        let mut stack = Stack {
            scale,
            alert,
            code,
            panel: Some(Panel::new(
                idle,
                scale,
                idle.colors.preview_text,
                width,
                detail,
            )),
        };
        // Beside a failure the board and the status keep the room: a code shrunk until it cannot
        // be scanned helps nobody, and the window can be made bigger.
        if idle.fault.is_some() && stack.height() > room {
            stack.code = None;
        }
        stack
    }

    const GAP: f32 = 22.0;
    /// The smallest code, with its captions, that a phone still scans.
    const MIN_CODE: f32 = 200.0;

    fn gap(&self) -> f32 {
        Self::GAP * self.scale
    }

    fn height(&self) -> f32 {
        let parts = [
            self.alert.as_ref().map(Alert::height),
            self.code.as_ref().map(Code::height),
            self.panel.as_ref().map(Panel::height),
        ];
        let mut height = 0.0;
        let mut count = 0u32;
        for part in parts.into_iter().flatten() {
            height += part;
            count += 1;
        }
        height + count.saturating_sub(1) as f32 * self.gap()
    }

    fn draw(&self, c: &mut Canvas, area: &Rect, y: f32) {
        let mut y = y;
        if let Some(alert) = &self.alert {
            alert.draw(c, area, y);
            y += alert.height() + self.gap();
        }
        if let Some(code) = &self.code {
            code.draw(c, area, y);
            y += code.height() + self.gap();
        }
        if let Some(panel) = &self.panel {
            panel.draw(c, area.x, y);
        }
    }
}

/// Values picked out of the text the phone sends about its camera.
struct Technical;

impl Technical {
    /// The picture size, when the phone names one, as in "back camera 1920×1080 · H.264".
    fn resolution(info: &str) -> Option<String> {
        let chars: Vec<char> = info.chars().collect();
        for (cross, _) in chars.iter().enumerate().filter(|(_, c)| **c == '×') {
            let left = chars[..cross]
                .iter()
                .rposition(|c| !c.is_ascii_digit())
                .map_or(0, |i| i + 1);
            let right = chars[cross + 1..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if cross - left >= 2 && right >= 2 {
                return Some(chars[left..cross + 1 + right].iter().collect());
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum CameraTab {
    Stream,
    Image,
    Info,
    Tag,
}

#[derive(Clone, Debug, PartialEq)]
struct ScanView {
    status: String,
    holding: bool,
    // Side to point to, or zero to offer either side. Tilts point at forehead height.
    arrows: Option<(i8, bool)>,
}

impl ScanView {
    fn new(scan: crate::nametag::Scan, text: &Text) -> Self {
        let countdown = scan.countdown();
        let prompt = match scan.faces {
            0 => text.tag_missing,
            1 if scan.retry => text.tag_retry,
            1 => [
                text.tag_face_learning,
                text.tag_turn,
                text.tag_turn_back,
                text.tag_tilt,
                text.tag_tilt_back,
            ][scan.step],
            _ => text.tag_many,
        };
        let label = match countdown {
            Some(seconds) => format!("{}  {seconds}", text.tag_hold),
            None => prompt.to_owned(),
        };
        Self {
            status: format!("{}/{}  {label}", scan.step + 1, crate::nametag::SAMPLES),
            holding: countdown.is_some(),
            arrows: (countdown.is_none() && scan.faces == 1 && !scan.retry && scan.step != 0)
                .then(|| (scan.arrow(), scan.step >= 3)),
        }
    }

    /// Draw on the window after the video blit. The virtual camera never sees the guide.
    fn draw(&self, c: &mut Canvas, preview: &Rect, frame: &Frame, scale: f32) {
        let fit = (preview.w / frame.width as f32).min(preview.h / frame.height as f32);
        let (w, h) = (frame.width as f32 * fit, frame.height as f32 * fit);
        let (cx, cy) = (preview.x + preview.w * 0.5, preview.y + preview.h * 0.5);
        let ry = (h * 0.35).min(w * 0.38);
        let rx = ry * 0.76;
        if ry < 30.0 {
            return;
        }
        let unit = scale.min(ry / 95.);
        let ink = if self.holding { 0x85_ff_a5 } else { WHITE };
        // Closely spaced dots form a smooth stroke with a dark rim on bright backgrounds.
        let steps = (std::f32::consts::TAU * ry).ceil() as usize;
        for (radius, color) in [(3.0, PILL), (1.7, ink)] {
            for i in 0..steps {
                let (sin, cos) = (std::f32::consts::TAU * i as f32 / steps as f32).sin_cos();
                c.circle(cx + rx * cos, cy + ry * sin, radius * unit, (color, 1.0));
            }
        }
        let font = &draw::fonts().bold;
        if let Some((side, tilt)) = self.arrows {
            let y = if tilt { cy - ry * 0.68 } else { cy };
            for (sign, label) in [(-1, "←"), (1, "→")] {
                if side != 0 && side != sign {
                    continue;
                }
                let x = cx + sign as f32 * (rx + 28.0 * unit);
                c.circle(x, y, 19.0 * unit, (PILL, 0.88));
                let size = 24.0 * unit;
                c.text(
                    font,
                    size,
                    x - draw::measure(font, size, label) / 2.0,
                    y + size * 0.32,
                    (WHITE, 1.0),
                    label,
                );
            }
        }
        let size =
            (16.0 * unit).min((preview.w - 24.0 * unit) / draw::measure(font, 1.0, &self.status));
        let width = draw::measure(font, size, &self.status);
        let y = cy + ry + 26.0 * unit;
        c.round_rect(
            cx - width / 2.0 - 12.0 * unit,
            y - 17.0 * unit,
            width + 24.0 * unit,
            34.0 * unit,
            17.0 * unit,
            (PILL, 0.92),
        );
        c.text(
            font,
            size,
            cx - width / 2.0,
            y + size * 0.34,
            (ink, 1.0),
            &self.status,
        );
    }
}

/// What the name tag tab shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct TagView {
    nick: String,
    /// The nick being typed, while the field has the keyboard.
    editing: Option<String>,
    on: bool,
    owner: bool,
    learning: Option<ScanView>,
}

#[derive(Clone, Debug, PartialEq)]
enum CameraAction {
    Toggle,
    Close,
    Mini,
    Fullscreen,
    Tab(CameraTab),
    Adjust(u64, String),
    Slide(u64, &'static str, f32, f32),
    /// The auto-framing switch, which the computer does itself.
    Framing,
    /// The background blur switch, also the computer's own.
    Blur,
    TagEdit,
    TagOnOff,
    TagLearn,
    TagCancel,
    TagForget,
}

/// The small line icons on the header buttons and the panel's close button.
#[derive(Clone, Copy)]
enum Glyph {
    Mini,
    Fullscreen,
    Tune,
    Close,
}

impl Glyph {
    /// Draws the glyph centred in `r`, in strokes about 1.8 px thick at the 34 px button size.
    fn draw(self, c: &mut Canvas, r: &Rect, ink: u32) {
        let u = r.h / 34.0;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let t = 1.8 * u;
        let paint = (ink, 1.0);
        match self {
            Glyph::Mini => {
                let (w, h) = (18.0 * u, 14.0 * u);
                let (x, y) = (cx - w / 2.0, cy - h / 2.0);
                c.round_rect(x, y, w, t, t / 2.0, paint);
                c.round_rect(x, y + h - t, w, t, t / 2.0, paint);
                c.round_rect(x, y, t, h, t / 2.0, paint);
                c.round_rect(x + w - t, y, t, h, t / 2.0, paint);
                c.round_rect(
                    x + w - 10.0 * u,
                    y + h - 8.0 * u,
                    7.0 * u,
                    5.0 * u,
                    u,
                    paint,
                );
            }
            Glyph::Fullscreen => {
                let (half, arm) = (8.0 * u, 5.5 * u);
                for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                    let x = if sx < 0.0 { cx - half } else { cx + half - arm };
                    let y = if sy < 0.0 { cy - half } else { cy + half - t };
                    c.round_rect(x, y, arm, t, t / 2.0, paint);
                    let x = if sx < 0.0 { cx - half } else { cx + half - t };
                    let y = if sy < 0.0 { cy - half } else { cy + half - arm };
                    c.round_rect(x, y, t, arm, t / 2.0, paint);
                }
            }
            Glyph::Tune => {
                for (dy, knob) in [(-5.5, 3.5), (0.0, -3.5), (5.5, 1.0)] {
                    let y = cy + dy * u;
                    c.round_rect(cx - 8.5 * u, y - t / 2.0, 17.0 * u, t, t / 2.0, paint);
                    c.circle(cx + knob * u, y, 2.7 * u, paint);
                }
            }
            Glyph::Close => {
                let font = &draw::fonts().regular;
                let size = 24.0 * u;
                let w = draw::measure(font, size, "×");
                c.text(font, size, cx - w / 2.0, cy + 8.0 * u, paint, "×");
            }
        }
    }
}

#[derive(Default)]
struct Buttons(Vec<(Rect, CameraAction)>);

impl Buttons {
    fn hit(&self, x: f32, y: f32) -> Option<CameraAction> {
        self.0
            .iter()
            .find(|(rect, _)| rect.contains(x, y))
            .map(|(_, action)| action.clone())
    }
}

/// What the sidebar says while the picture is coming through.
struct Live {
    text: &'static Text,
    panel_open: bool,
    tab: CameraTab,
    controls: (u64, String),
    size_refused: bool,
    framing: bool,
    blur: bool,
    blur_trouble: Option<Trouble>,
    hover: Option<CameraAction>,
    drag: Option<(&'static str, u16)>,
    ready: bool,
    connection: String,
    colors: Palette,
    headline: &'static str,
    rows: Vec<(&'static str, String)>,
    theme: ThemeButton,
    tag: TagView,
}

impl Live {
    const BUTTON: f32 = 34.0;

    /// The live header: the brand, then one status line (the headline in its colour and the
    /// connection), and on the right the mini, full screen and camera panel buttons.
    fn header(&self, c: &mut Canvas, shell: &Shell, buttons: &mut Buttons) {
        let f = draw::fonts();
        let s = shell.scale;
        let brand = shell.header(c, self.colors, "", &self.theme);
        let side = Self::BUTTON * s;
        let y = (Shell::HEADER * s - side) / 2.0;
        let mut left = shell
            .theme_button(&self.theme)
            .map_or(shell.width - 14.0 * s, |r| r.x - 6.0 * s);
        for (action, glyph) in [
            (CameraAction::Toggle, Glyph::Tune),
            (CameraAction::Fullscreen, Glyph::Fullscreen),
            (CameraAction::Mini, Glyph::Mini),
        ] {
            left -= side;
            let selected = action == CameraAction::Toggle && self.panel_open;
            let r = Rect::new(left, y, side, side);
            self.icon_button(
                c,
                buttons,
                r,
                action,
                glyph,
                self.colors.foreground,
                selected,
            );
            left -= 6.0 * s;
        }
        let x = brand + 24.0 * s;
        let room = left - 14.0 * s - x;
        let (bold, regular) = (&f.bold, &f.regular);
        let size = 13.0 * s;
        let dot = 16.0 * s;
        if room < dot + 40.0 * s {
            return;
        }
        let color = if self.ready {
            self.colors.ready
        } else {
            self.colors.accent
        };
        let mid = Shell::HEADER * s * 0.5;
        c.circle(x + 4.0 * s, mid, 4.0 * s, (color, 1.0));
        let headline = draw::ellipsize(bold, size, self.headline, room - dot);
        let used = c.text(bold, size, x + dot, mid + 4.5 * s, (color, 1.0), &headline);
        let rest = room - dot - used;
        let connection = format!("  ·  {}", self.connection);
        if headline == self.headline && rest > draw::measure(regular, size, "  ·  ") + 40.0 * s {
            c.text(
                regular,
                size,
                x + dot + used,
                mid + 4.5 * s,
                (self.colors.secondary, 0.8),
                &draw::ellipsize(regular, size, &connection, rest),
            );
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the place, the action, the glyph and its colours all differ between buttons"
    )]
    fn icon_button(
        &self,
        c: &mut Canvas,
        buttons: &mut Buttons,
        r: Rect,
        action: CameraAction,
        glyph: Glyph,
        ink: u32,
        selected: bool,
    ) {
        let hover = self.hover.as_ref() == Some(&action);
        let (bg, fg) = if selected {
            (
                (self.colors.accent, if hover { 0.87 } else { 1.0 }),
                self.colors.accent_text,
            )
        } else {
            ((ink, if hover { 0.14 } else { 0.06 }), ink)
        };
        c.round_rect(r.x, r.y, r.w, r.h, r.h * 0.28, bg);
        glyph.draw(c, &r, fg);
        buttons.0.push((r, action));
    }

    fn button(
        &self,
        c: &mut Canvas,
        buttons: &mut Buttons,
        r: Rect,
        label: &str,
        action: CameraAction,
        selected: bool,
    ) {
        let ink = self.colors.panel_text.title;
        let hover = self.hover.as_ref() == Some(&action);
        let grouped = matches!(action, CameraAction::Tab(_)) || matches!(label, "<" | ">");
        let (bg, fg) = if selected {
            (
                (self.colors.accent, if hover { 0.87 } else { 1.0 }),
                self.colors.accent_text,
            )
        } else {
            (
                (
                    ink,
                    if hover {
                        0.14
                    } else if grouped {
                        0.0
                    } else {
                        0.07
                    },
                ),
                ink,
            )
        };
        c.round_rect(r.x, r.y, r.w, r.h, r.h * 0.26, bg);
        let font = &draw::fonts().bold;
        let size = r.h
            * if matches!(label, "<" | ">") {
                0.62
            } else {
                0.4
            };
        let center = r.x + r.w / 2.0;
        c.text(
            font,
            size,
            center - draw::measure(font, size, label) * 0.5,
            r.y + r.h * 0.5 + size * 0.34,
            (fg, 1.0),
            label,
        );
        buttons.0.push((r, action));
    }

    // @key is the position in ten-thousandths of the track's range.
    // Older pages send only the display value and keep the step buttons.
    fn slider_position(&self, key: &str) -> Option<u16> {
        if !matches!(key, "zoom" | "exposureCompensation" | "brightness") {
            return None;
        }
        self.controls.1.split(';').find_map(|part| {
            let (name, value) = part.strip_prefix('@')?.split_once('=')?;
            (name == key)
                .then_some(value)?
                .parse()
                .ok()
                .filter(|p| *p <= 10000)
        })
    }

    fn controls(&self, c: &mut Canvas, panel: &Rect, scale: f32, buttons: &mut Buttons) {
        let f = draw::fonts();
        let t = self.text;
        let ink = self.colors.panel_text.title;
        let (x, y, w) = (panel.x, panel.y, panel.w);
        let s = scale.min(panel.h / 350.0);
        c.text(
            &f.extra_bold,
            24.0 * s,
            x,
            y + 24.0 * s,
            (ink, 1.0),
            t.camera_button,
        );
        self.icon_button(
            c,
            buttons,
            Rect::new(x + w - 32.0 * s, y, 32.0 * s, 32.0 * s),
            CameraAction::Close,
            Glyph::Close,
            ink,
            false,
        );
        c.round_rect(x, y + 48.0 * s, w, 40.0 * s, 11.0 * s, (ink, 0.07));
        for (i, (tab, label)) in [
            (CameraTab::Stream, t.tab_stream),
            (CameraTab::Image, t.tab_image),
            (CameraTab::Info, t.tab_info),
            (CameraTab::Tag, t.tab_tag),
        ]
        .into_iter()
        .enumerate()
        {
            self.button(
                c,
                buttons,
                Rect::new(
                    x + 3.0 * s + i as f32 * (w - 6.0 * s) / 4.0,
                    y + 51.0 * s,
                    (w - 6.0 * s) / 4.0,
                    34.0 * s,
                ),
                label,
                CameraAction::Tab(tab),
                self.tab == tab,
            );
        }
        let top = y + 100.0 * s;
        if self.tab == CameraTab::Info {
            self.sidebar(c, &Rect::new(x, top, w, panel.bottom() - top), scale);
            return;
        }
        if self.tab == CameraTab::Tag {
            self.tag_rows(
                c,
                &Rect::new(x, top, w, panel.bottom() - top),
                scale,
                buttons,
            );
            return;
        }
        let mut top = top;
        if self.controls.1.is_empty() {
            c.text(
                &f.bold,
                14.0 * s,
                x,
                top + 22.0 * s,
                (ink, 1.0),
                t.reload_phone_page,
            );
            // Auto-framing and the blur are the computer's own, so their switches stay without the
            // phone's controls.
            if self.tab != CameraTab::Image {
                return;
            }
            top += 44.0 * s;
        }
        let rows: &[(&str, &str)] = match self.tab {
            CameraTab::Stream => &[
                ("lens", t.ctl_lens),
                ("size", t.ctl_quality),
                ("rate", t.ctl_frame_rate),
                ("pause", t.ctl_picture),
                ("mic", t.ctl_microphone),
            ],
            _ => &[
                ("rotate", t.ctl_rotation),
                ("flip", t.ctl_flip),
                ("zoom", t.ctl_zoom),
                ("exposureCompensation", t.ctl_exposure),
                ("brightness", t.ctl_brightness),
                ("focusMode", t.ctl_focus),
            ],
        };
        let mut y = top;
        let visible = rows
            .iter()
            .filter(|(key, _)| {
                self.controls
                    .1
                    .split(';')
                    .any(|entry| entry.starts_with(key))
            })
            .count()
            + if self.tab == CameraTab::Image { 2 } else { 0 };
        let mut bottom = panel.bottom();
        let notice = match self.blur_trouble {
            _ if self.size_refused && self.tab == CameraTab::Stream => Some(t.quality_in_use),
            Some(Trouble::Slow) => Some(t.blur_slow),
            Some(Trouble::Failed) => Some(t.blur_failed),
            None => None,
        };
        if let Some(notice) = notice {
            let mut why = Board::new(s, w, self.colors.panel_text);
            why.notice(notice);
            bottom -= why.height() + 8.0 * s;
            why.draw(c, x, bottom + 8.0 * s);
        }
        let height = ((bottom - top) / visible.max(1) as f32).min(60.0 * scale);
        for &(key, label) in rows {
            let Some(entry) = self
                .controls
                .1
                .split(';')
                .find_map(|part| part.strip_prefix(key).filter(|v| v.starts_with(['=', '~'])))
            else {
                continue;
            };
            let editable = entry.starts_with('=');
            let focus = editable && key == "focusMode";
            let value = &entry[1..];
            let mid = y + height * 0.5;
            let unit = (height * 0.8).min(35.0 * scale);
            let size = (unit * 0.46).min(14.0 * scale);
            if y > top {
                c.round_rect(x, y, w, 1.0, 0.0, (ink, 0.12));
            }
            c.text(&f.bold, size, x, mid + size * 0.34, (ink, 1.0), label);
            let right = x + w;
            if editable && let Some(pos) = self.slider_position(key) {
                let left = x + 96.0 * scale;
                let width = 72.0 * scale;
                let action = CameraAction::Slide(self.controls.0, key, left, width);
                let drag = self.drag.filter(|(k, _)| *k == key);
                let thumb = left + width * f32::from(drag.map_or(pos, |(_, p)| p)) / 10000.0;
                let radius = if drag.is_some() || self.hover.as_ref() == Some(&action) {
                    0.52
                } else {
                    0.41
                } * size;
                c.round_rect(
                    left,
                    mid - scale * 2.0,
                    width,
                    scale * 4.0,
                    scale * 2.0,
                    (ink, 0.2),
                );
                c.round_rect(
                    left,
                    mid - scale * 2.0,
                    thumb - left,
                    scale * 4.0,
                    scale * 2.0,
                    (ink, 0.75),
                );
                c.circle(thumb, mid, radius, (ink, 1.0));
                buttons.0.push((
                    Rect::new(left - size / 2.0, mid - unit / 2.0, width + size, unit),
                    action,
                ));
                let text = draw::ellipsize(&f.bold, size, value, 44.0 * scale);
                c.text(
                    &f.bold,
                    size,
                    left + width + 10.0 * scale,
                    mid + size * 0.34,
                    (ink, 1.0),
                    &text,
                );
                self.button(
                    c,
                    buttons,
                    Rect::new(right - 66.0 * scale, mid - unit / 2.0, 66.0 * scale, unit),
                    t.ctl_reset,
                    CameraAction::Adjust(self.controls.0, format!("adjust:{key}:reset")),
                    false,
                );
                y += height;
                continue;
            }
            let single = matches!(key, "pause" | "mic");
            if editable {
                if single {
                    if value != "Paused" {
                        c.circle(
                            right - 171.0 * scale,
                            mid,
                            size * 0.24,
                            (self.colors.ready, 1.0),
                        );
                    }
                    let action = if key == "mic" {
                        t.action_mute
                    } else if value == "Live" {
                        t.action_pause
                    } else {
                        t.action_resume
                    };
                    self.button(
                        c,
                        buttons,
                        Rect::new(right - 90.0 * scale, mid - unit / 2.0, 90.0 * scale, unit),
                        action,
                        CameraAction::Adjust(self.controls.0, format!("adjust:{key}:+")),
                        false,
                    );
                } else if focus {
                    // One switch, not two arrows: the page treats both directions of
                    // `adjust:focusMode` as the same toggle, so only `+` is sent.
                    self.switch(
                        c,
                        Rect::new(right - 174.0 * scale, mid - unit / 2.0, 174.0 * scale, unit),
                        value == "Locked",
                        &t.control_value("focusMode", value, true),
                        CameraAction::Adjust(self.controls.0, format!("adjust:{key}:+")),
                        buttons,
                    );
                } else {
                    c.round_rect(
                        right - 174.0 * scale,
                        mid - unit / 2.0,
                        174.0 * scale,
                        unit,
                        unit * 0.28,
                        (ink, 0.07),
                    );
                    for (left, dir, symbol) in
                        [(right - 174.0 * scale, "-", "<"), (right - unit, "+", ">")]
                    {
                        self.button(
                            c,
                            buttons,
                            Rect::new(left, mid - unit / 2.0, unit, unit),
                            symbol,
                            CameraAction::Adjust(self.controls.0, format!("adjust:{key}:{dir}")),
                            false,
                        );
                    }
                }
            }
            if !focus {
                let center = if editable && single {
                    right - 132.0 * scale
                } else {
                    right - 87.0 * scale
                };
                let display = t.control_value(key, value, editable);
                let max = if !editable {
                    170.0
                } else if single {
                    72.0
                } else {
                    100.0
                };
                let text = draw::ellipsize(&f.bold, size, &display, max * scale);
                c.text(
                    &f.bold,
                    size,
                    center - draw::measure(&f.bold, size, &text) / 2.0,
                    mid + size * 0.34,
                    if editable {
                        (ink, 1.0)
                    } else {
                        self.colors.panel_text.muted
                    },
                    &text,
                );
            }
            y += height;
        }
        if self.tab == CameraTab::Image {
            // These run on the computer, so their rows do not wait for the phone's controls.
            for (label, on, action) in [
                (t.ctl_auto_framing, self.framing, CameraAction::Framing),
                (t.ctl_blur, self.blur, CameraAction::Blur),
            ] {
                let mid = y + height * 0.5;
                let unit = (height * 0.8).min(35.0 * scale);
                let size = (unit * 0.46).min(14.0 * scale);
                if y > top {
                    c.round_rect(x, y, w, 1.0, 0.0, (ink, 0.12));
                }
                let label = draw::ellipsize(&f.bold, size, label, w - 184.0 * scale);
                c.text(&f.bold, size, x, mid + size * 0.34, (ink, 1.0), &label);
                self.switch(
                    c,
                    Rect::new(x + w - 174.0 * scale, mid - unit / 2.0, 174.0 * scale, unit),
                    on,
                    if on { t.val_on } else { t.val_off },
                    action,
                    buttons,
                );
                y += height;
            }
        }
    }

    /// A row's single switch, such as focus lock or auto-framing, labelled with its state. The focus
    /// switch shows the state the phone last confirmed: clicking it only asks the phone to toggle,
    /// and the row changes when the page answers with `controls:`. Both old arrows sent the same
    /// toggle, so one never did anything.
    fn switch(
        &self,
        c: &mut Canvas,
        r: Rect,
        locked: bool,
        display: &str,
        action: CameraAction,
        buttons: &mut Buttons,
    ) {
        let ink = self.colors.panel_text.title;
        let hover = self.hover.as_ref() == Some(&action);
        c.round_rect(
            r.x,
            r.y,
            r.w,
            r.h,
            r.h * 0.28,
            (ink, if hover { 0.14 } else { 0.07 }),
        );
        let track = r.h * 0.6;
        let width = track * 1.8;
        let x = r.right() - r.h * 0.36 - width;
        let y = r.y + (r.h - track) / 2.0;
        let fill = if locked {
            (self.colors.accent, 1.0)
        } else {
            (ink, 0.18)
        };
        c.round_rect(x, y, width, track, track / 2.0, fill);
        let knob = track / 2.0 - r.h * 0.08;
        let center = if locked {
            width - track / 2.0
        } else {
            track / 2.0
        };
        c.circle(
            x + center,
            y + track / 2.0,
            knob,
            (if locked { self.colors.accent_text } else { ink }, 1.0),
        );
        let font = &draw::fonts().bold;
        let size = r.h * 0.4;
        let room = (x - r.x - r.h * 0.5).max(0.0);
        let label = draw::ellipsize(font, size, display, room);
        c.text(
            font,
            size,
            r.x + r.h * 0.36,
            r.y + r.h * 0.5 + size * 0.34,
            (ink, 1.0),
            &label,
        );
        buttons.0.push((r, action));
    }

    /// The name tag tab: the nick field, the on/off switch, whose face gets it, and a note
    /// that the face stays on this computer.
    fn tag_rows(&self, c: &mut Canvas, area: &Rect, scale: f32, buttons: &mut Buttons) {
        let f = draw::fonts();
        let t = self.text;
        let ink = self.colors.panel_text.title;
        let (x, w, right) = (area.x, area.w, area.right());
        let height = (area.h / 4.0).min(60.0 * scale);
        let unit = (height * 0.8).min(35.0 * scale);
        let size = (unit * 0.46).min(14.0 * scale);
        let tag = &self.tag;
        for row in 0..3 {
            let y = area.y + row as f32 * height;
            let mid = y + height * 0.5;
            if row > 0 {
                c.round_rect(x, y, w, 1.0, 0.0, (ink, 0.12));
            }
            if row == 2
                && let Some(scan) = &tag.learning
            {
                let bw =
                    (draw::measure(&f.bold, unit * 0.4, t.tag_cancel) + unit).max(90.0 * scale);
                let status = scan.status.as_str();
                let font_size =
                    size.min(size * (w - bw - 8.0 * scale) / draw::measure(&f.bold, size, status));
                c.text(
                    &f.bold,
                    font_size,
                    x,
                    mid + font_size * 0.34,
                    (ink, 1.0),
                    status,
                );
                self.button(
                    c,
                    buttons,
                    Rect::new(right - bw, mid - unit / 2.0, bw, unit),
                    t.tag_cancel,
                    CameraAction::TagCancel,
                    false,
                );
                continue;
            }
            let label = [t.tag_nick, t.tag_show, t.tag_face][row];
            c.text(&f.bold, size, x, mid + size * 0.34, (ink, 1.0), label);
            let field = Rect::new(right - 174.0 * scale, mid - unit / 2.0, 174.0 * scale, unit);
            match row {
                0 => {
                    let hover = self.hover == Some(CameraAction::TagEdit);
                    let editing = tag.editing.is_some();
                    c.round_rect(
                        field.x,
                        field.y,
                        field.w,
                        field.h,
                        field.h * 0.28,
                        if editing {
                            (self.colors.accent, 1.0)
                        } else {
                            (ink, if hover { 0.14 } else { 0.07 })
                        },
                    );
                    let (text, paint) = match &tag.editing {
                        Some(typed) => (format!("{typed}|"), (self.colors.accent_text, 1.0)),
                        None if tag.nick.is_empty() => {
                            (t.tag_nick_hint.to_owned(), self.colors.panel_text.muted)
                        }
                        None => (tag.nick.clone(), (ink, 1.0)),
                    };
                    let room = field.w - field.h * 0.72;
                    let text = draw::ellipsize(&f.bold, size, &text, room);
                    c.text(
                        &f.bold,
                        size,
                        field.x + field.h * 0.36,
                        mid + size * 0.34,
                        paint,
                        &text,
                    );
                    buttons.0.push((field, CameraAction::TagEdit));
                }
                1 => self.switch(
                    c,
                    field,
                    tag.on,
                    if tag.on { t.tag_on } else { t.tag_off },
                    CameraAction::TagOnOff,
                    buttons,
                ),
                _ => {
                    let (status, action, label) = match tag.owner {
                        true => (
                            t.tag_face_known.to_owned(),
                            Some(CameraAction::TagForget),
                            t.tag_forget,
                        ),
                        false => (
                            t.tag_face_any.to_owned(),
                            Some(CameraAction::TagLearn),
                            t.tag_learn,
                        ),
                    };
                    let small = size * 0.9;
                    let text = draw::ellipsize(&f.bold, small, &status, w * 0.42);
                    c.text(
                        &f.bold,
                        small,
                        x + 56.0 * scale,
                        mid + small * 0.34,
                        self.colors.panel_text.muted,
                        &text,
                    );
                    if let Some(action) = action {
                        let bw =
                            (draw::measure(&f.bold, unit * 0.4, label) + unit).max(90.0 * scale);
                        self.button(
                            c,
                            buttons,
                            Rect::new(right - bw, mid - unit / 2.0, bw, unit),
                            label,
                            action,
                            false,
                        );
                    }
                }
            }
        }
        let note = draw::ellipsize(&f.regular, size * 0.9, t.tag_note, w);
        c.text(
            &f.regular,
            size * 0.9,
            x,
            area.y + 3.0 * height + size * 1.4,
            self.colors.panel_text.muted,
            &note,
        );
    }

    const BAA: &'static str = "ばあ!";

    /// The window with the picture in it: the cached chrome, the picture fitted into the preview
    /// area, then the two pills. The chrome is kept between frames, because rasterising the
    /// sidebar costs far more than copying it.
    #[allow(
        clippy::too_many_arguments,
        reason = "the chrome, the picture and the pills each come from a different place"
    )]
    fn draw(
        &self,
        c: &mut Canvas,
        scale: f32,
        shell: &Shell,
        frame: &Frame,
        chrome: &mut Option<Chrome>,
        technical: &str,
        paused: bool,
    ) {
        let key = Chrome::key(shell, scale, self);
        if chrome
            .as_ref()
            .is_none_or(|cached| cached.colors != self.colors || !cached.matches(&key))
        {
            *chrome = Some(Chrome::new(shell, scale, self, &key));
        }
        if let Some(cached) = chrome.as_ref() {
            c.buf.copy_from_slice(&cached.pixels);
        }
        let preview = if self.panel_open {
            shell.preview()
        } else {
            Rect::new(0.0, shell.top, shell.width, shell.height - shell.top)
        };
        Blit::into(
            &frame.pixels,
            frame.width as usize,
            frame.height as usize,
            c.buf,
            c.w,
            c.h,
            &preview,
        );
        if self.panel_open
            && self.tab == CameraTab::Tag
            && !paused
            && let Some(scan) = &self.tag.learning
        {
            scan.draw(c, &preview, frame, scale);
        }
        Pills::draw(c, &preview, scale, technical, paused, 1.0, self.text);
    }

    /// Everything the header and the sidebar show, so the cache can tell when it went stale.
    fn key(&self) -> String {
        let mut key = format!(
            "{:?} {} {} {} {} {:?} {:?} {} {} {} {:?} {:?} {:?} {:?}",
            self.theme,
            self.panel_open,
            self.ready,
            self.headline,
            self.connection,
            self.tab,
            self.controls,
            self.size_refused,
            self.framing,
            self.blur,
            self.blur_trouble,
            self.hover,
            self.drag,
            self.tag
        );
        for (label, value) in &self.rows {
            key.push('\u{1}');
            key.push_str(label);
            key.push('\u{1}');
            key.push_str(value);
        }
        key
    }

    fn sidebar(&self, c: &mut Canvas, panel: &Rect, scale: f32) {
        let top = self.board(scale, panel.w);
        if top.height() <= panel.h {
            top.draw(c, panel.x, panel.y);
        } else {
            // Rounding makes the height not quite proportional, so measure the fitted size too.
            let mut fitting = (scale * panel.h / top.height()).max(scale * 0.6);
            for _ in 0..2 {
                let height = self.board(fitting, panel.w).height();
                if height <= panel.h {
                    break;
                }
                fitting = (fitting * panel.h / height).max(scale * 0.6);
            }
            self.board(fitting, panel.w).draw(c, panel.x, panel.y);
        }
    }

    /// ばあ! over the headline and the rows, laid out top down at `scale`.
    fn board(&self, scale: f32, width: f32) -> Board {
        let mut board = Board::new(scale, width, self.colors.panel_text);
        let size = 30.0 * scale;
        board.ops.push(Op::Text {
            font: Font::Japanese,
            size,
            x: 0.0,
            y: board.y + size,
            tracking: 0.0,
            color: board.title(),
            text: Live::BAA.to_string(),
        });
        board.y += (size * 1.12).round();
        board.gap(10.0 * scale);
        board.text(
            Font::Bold,
            23.0 * scale,
            board.title(),
            Align::Left,
            0.0,
            self.headline,
        );
        board.gap(30.0 * scale);
        for (i, (label, value)) in self.rows.iter().enumerate() {
            if i > 0 {
                board.gap(18.0 * scale);
            }
            board.field(label, value);
        }
        board
    }
}

/// The still parts of the live window: header, tile strip, white sidebar and the ink the picture
/// sits on. It only changes with the window size or the header or sidebar text, so it is rasterised once
/// and copied into every frame.
struct Chrome {
    buttons: Buttons,
    colors: Palette,
    key: String,
    pixels: Vec<u32>,
}

impl Chrome {
    fn key(shell: &Shell, scale: f32, live: &Live) -> String {
        format!("{}×{}@{scale}·{}", shell.width, shell.height, live.key())
    }

    fn new(shell: &Shell, scale: f32, live: &Live, key: &str) -> Chrome {
        let (w, h) = (shell.width as usize, shell.height as usize);
        let mut pixels = vec![live.colors.background; w * h];
        let mut canvas = Canvas {
            buf: &mut pixels,
            w,
            h,
        };
        let mut buttons = Buttons::default();
        if live.panel_open {
            shell.fill_sidebar(&mut canvas, live.colors);
            live.controls(&mut canvas, &shell.panel(), scale, &mut buttons);
        }
        live.header(&mut canvas, shell, &mut buttons);
        Chrome {
            buttons,
            colors: live.colors,
            key: key.to_string(),
            pixels,
        }
    }

    fn matches(&self, key: &str) -> bool {
        self.key == key
    }
}

/// The pills over the top-left corner of the picture: the red LIVE one and the technical line.
struct Pills;

impl Pills {
    fn draw(
        c: &mut Canvas,
        area: &Rect,
        scale: f32,
        technical: &str,
        paused: bool,
        alpha: f32,
        text: &Text,
    ) {
        if alpha <= 0.0 {
            return;
        }
        let fonts = draw::fonts();
        let height = 30.0 * scale;
        let (pad, dot, gap, edge) = (12.0 * scale, 5.0 * scale, 8.0 * scale, 16.0 * scale);
        let (x, y) = (area.x + edge, area.y + edge);
        let size = 12.0 * scale;
        let tracking = 0.16 * size;
        let (label, fill, ink) = if paused {
            (text.pill_paused, YELLOW, INK)
        } else {
            (text.pill_live, PILL, WHITE)
        };
        let width = 2.0 * pad + 2.0 * dot + gap + Font::ExtraBold.measure(size, tracking, label);
        let mid = y + height / 2.0;
        c.round_rect(x, y, width, height, 7.0 * scale, (fill, alpha));
        c.circle(
            x + pad + dot,
            mid,
            dot,
            (if paused { INK } else { RED }, alpha),
        );
        c.text_spaced(
            &fonts.extra_bold,
            size,
            x + pad + 2.0 * dot + gap,
            mid + size * 0.36,
            (ink, alpha),
            label,
            tracking,
        );

        // Then the only numbers the app really knows, in DM Mono.
        if technical.is_empty() {
            return;
        }
        let size = 12.5 * scale;
        let text_x = x + width + gap;
        let room = area.right() - edge - text_x - 2.0 * pad;
        if room < 6.0 * size {
            return;
        }
        let text = draw::ellipsize(&fonts.mono, size, technical, room);
        let pill = 2.0 * pad + draw::measure(&fonts.mono, size, &text);
        c.round_rect(text_x, y, pill, height, 7.0 * scale, (PILL, 0.84 * alpha));
        c.text(
            &fonts.mono,
            size,
            text_x + pad,
            mid + size * 0.36,
            (WHITE, alpha),
            &text,
        );
    }
}

impl App {
    /// Ctrl, Alt or Super turn a letter into the system's shortcut, not ours; Shift is fine.
    fn plain_letter(mods: ModifiersState) -> bool {
        !(mods.control_key() || mods.alt_key() || mods.super_key())
    }

    fn preview_key(key: &Key, mods: ModifiersState) -> Option<char> {
        if !Self::plain_letter(mods) {
            return None;
        }
        match key {
            Key::Character(c) if c.eq_ignore_ascii_case("m") => Some('m'),
            Key::Character(c) if c.eq_ignore_ascii_case("d") => Some('d'),
            _ => None,
        }
    }

    fn can_toggle_panel(&self, size: PhysicalSize<u32>, scale: f64, fullscreen: bool) -> bool {
        self.shared.frame().is_some()
            && !fullscreen
            && !self.mini.is_active()
            && Shell::shows_live_chrome(size, scale)
    }

    fn sync_mini(&mut self) {
        let Some((window, _)) = &self.window else {
            return;
        };
        let size = window.inner_size();
        let scale = window.scale_factor();
        let fullscreen = window.fullscreen().is_some();
        if !fullscreen
            && size.width > 0
            && size.height > 0
            && let Some(normal) = self.mini.after_fullscreen.take()
            && !Shell::shows_live_chrome(size, scale)
        {
            let _ = window.request_inner_size(normal);
        }
        if let Some(level) = self.mini.on_resize(size, scale, fullscreen, Instant::now()) {
            window.set_window_level(level);
        }
    }

    fn exit_mini(&mut self) {
        let Some((window, _)) = &self.window else {
            return;
        };
        if let Some((size, reset_level)) = self.mini.exit(Instant::now()) {
            if reset_level {
                window.set_window_level(WindowLevel::Normal);
            }
            let _ = window.request_inner_size(size);
        }
    }

    fn mini(&mut self) {
        let Some((window, _)) = &self.window else {
            return;
        };
        if window.fullscreen().is_some() {
            return;
        }
        let now = Instant::now();
        if let Some((size, reset_level)) = self.mini.exit(now) {
            if reset_level {
                window.set_window_level(WindowLevel::Normal);
            }
            let _ = window.request_inner_size(size);
        } else if self.shared.frame().is_some() {
            let before = window.inner_size();
            let scale = window.scale_factor();
            let immediate = window.request_inner_size(Mini::SIZE);
            let current = window.inner_size();
            if let Some(level) = self.mini.on_enter(before, immediate, current, scale, now) {
                window.set_window_level(level);
            }
        }
    }

    /// What a key does to full screen: `Some(true)` enter, `Some(false)` leave, `None` ignore.
    /// F11 always toggles and plain F only without Ctrl/Alt/Super; Escape only leaves full
    /// screen, never enters it from a normal window.
    fn fullscreen_toggle(key: &Key, mods: ModifiersState, fullscreen: bool) -> Option<bool> {
        match key {
            Key::Named(NamedKey::F11) => Some(!fullscreen),
            Key::Named(NamedKey::Escape) if fullscreen => Some(false),
            Key::Character(c) if Self::plain_letter(mods) && c.eq_ignore_ascii_case("f") => {
                Some(!fullscreen)
            }
            _ => None,
        }
    }

    fn new(
        shared: Arc<Shared>,
        tray: Option<Tray>,
        proxy: Option<EventLoopProxy<UserEvent>>,
    ) -> Self {
        let mut qr = None;
        Qr::sync(&mut qr, shared.wifi_url());
        let lang = setup::saved_lang();
        let text = lang.resolve().text();
        App {
            theme: setup::saved_theme(),
            theme_rect: None,
            theme_hover: false,
            theme_pressed: false,
            lang,
            text,
            palette: None,
            #[cfg(target_os = "linux")]
            omarchy: None,
            #[cfg(target_os = "linux")]
            next_palette_check: Instant::now(),
            shared,
            tray,
            proxy,
            window: None,
            visible: true,
            placement: Placement::default(),
            mini: Mini::new(),
            nick_edit: None,
            panel_open: false,
            tab: CameraTab::Stream,
            camera_pressed: None,
            camera_hover: None,
            camera_visible: false,
            qr,
            iphone: None,
            title: String::new(),
            activity: Instant::now(),
            overlay_active: false,
            live: false,
            tray_update: (text.tray_check_update.into(), true),
            banner: BannerLayout::default(),
            cursor: None,
            banner_hover: None,
            banner_pressed: None,
            chrome: None,
            modifiers: ModifiersState::empty(),
        }
    }

    fn sync_codes(&mut self) {
        Qr::sync(&mut self.qr, self.shared.wifi_url());
        let iphone = self
            .shared
            .iphone_url()
            .filter(|_| self.shared.usb() != UsbState::Ready);
        Qr::sync(&mut self.iphone, iphone);
    }

    /// Tells the tray when the picture starts or stops going out, or when update status changes.
    fn sync_tray(&mut self) {
        let live = self.shared.frame().is_some() && !self.shared.paused();
        if live != self.live {
            self.live = live;
            if let Some(tray) = &self.tray {
                tray.set_live(live);
            }
        }
        let update_item = self.shared.update_state().tray_item(self.text);
        if update_item != self.tray_update {
            self.tray_update = update_item.clone();
            if let Some(tray) = &self.tray {
                tray.set_update(update_item.0, update_item.1);
            }
        }
    }

    fn update_notify(&self) -> Notify {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(UserEvent::Refresh);
            }
        })
    }

    fn update_quit(&self) -> Quit {
        let proxy = self.proxy.clone();
        Arc::new(move || {
            if let Some(proxy) = &proxy {
                let _ = proxy.send_event(UserEvent::Quit);
            }
        })
    }

    fn start_update_check(&self) {
        UpdateCheck::spawn_manual(self.shared.clone(), self.update_notify());
    }

    fn start_update_install(&self, version: Version) {
        Updater::spawn(
            self.shared.clone(),
            version,
            self.update_notify(),
            self.update_quit(),
        );
    }

    fn run_banner_action(&mut self, action: BannerAction) {
        match action {
            BannerAction::Install(version) => self.start_update_install(version),
            BannerAction::Check => self.start_update_check(),
            BannerAction::Dismiss => {
                self.shared.set_update_state(UpdateState::Idle);
                self.refresh();
            }
        }
    }

    fn handle_tray_update(&mut self, event_loop: &ActiveEventLoop) {
        match self.shared.update_state() {
            UpdateState::Available(version)
            | UpdateState::Failed {
                version: Some(version),
                ..
            } => self.start_update_install(version),
            UpdateState::Idle
            | UpdateState::UpToDate
            | UpdateState::Failed { version: None, .. } => {
                self.start_update_check();
                if !self.visible && self.shared.frame().is_none() {
                    self.open(event_loop);
                }
            }
            UpdateState::Checking
            | UpdateState::Downloading { .. }
            | UpdateState::Installing(_) => {}
        }
    }

    fn open(&mut self, event_loop: &ActiveEventLoop) {
        let p = &self.placement;
        let mut attrs = Window::default_attributes()
            .with_title("Akuku")
            .with_window_icon(Some(AppIcon::window()));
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
        let window = Rc::new(
            event_loop
                .create_window(attrs)
                .expect("could not open the window"),
        );
        let context = softbuffer::Context::new(window.clone()).expect("softbuffer");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("softbuffer");
        self.window = Some((window, surface));
        self.apply_theme();
        self.visible = true;
        // The title is set again for the new window.
        self.title.clear();
        self.refresh();
    }

    fn close(&mut self) {
        self.shared.tag.stop_learning();
        if let Some((window, _)) = self.window.take() {
            let size = self
                .mini
                .take_restore_for_close()
                .unwrap_or_else(|| window.inner_size());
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
            #[cfg(windows)]
            Step::Theme(theme) => self.set_theme(theme.id().into()),
            Step::ResetPairing => self.reset_pairing(event_loop),
            Step::Update => self.handle_tray_update(event_loop),
            Step::Language(choice) => self.set_lang(choice),
            Step::Framing(on) => self.set_framing(on),
            Step::Blur(on) => self.set_blur(on),
            Step::Exit => {
                if self.shared.request_shutdown() {
                    event_loop.exit();
                }
            }
        }
    }

    fn reset_pairing(&mut self, event_loop: &ActiveEventLoop) {
        match PairingCode::reset() {
            Ok(token) => {
                self.shared.replace_token(token);
                self.refresh();
                if self.visible {
                    if let Some((window, _)) = &self.window {
                        window.focus_window();
                    }
                } else {
                    self.open(event_loop);
                }
            }
            Err(e) => eprintln!("Could not reset pairing: {e}"),
        }
    }

    fn set_framing(&mut self, on: bool) {
        self.shared.set_framing(on);
        if let Some(tray) = &self.tray {
            tray.set_framing(on);
        }
        self.refresh();
    }

    fn set_blur(&mut self, on: bool) {
        self.shared.set_blur(on);
        if let Some(tray) = &self.tray {
            tray.set_blur(on);
        }
        self.refresh();
    }

    fn theme_button(&self) -> ThemeButton {
        ThemeButton {
            name: self.theme_name(),
            hover: self.theme_hover,
        }
    }

    fn theme_name(&self) -> String {
        #[cfg(target_os = "linux")]
        if self.omarchy.is_some() {
            return omarchy::Omarchy::label(&self.theme, self.text);
        }
        ThemeChoice::from_id(&self.theme).label(self.text).into()
    }

    /// Takes the saved theme's palette, and tells the window frame on systems that draw it.
    fn apply_theme(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(themes) = &self.omarchy {
            self.palette = themes.resolve(&self.theme);
            return;
        }
        let choice = ThemeChoice::from_id(&self.theme);
        self.palette = choice.palette();
        // Linux frames are the compositor's, and X11 reads no choice as a request for dark.
        #[cfg(not(target_os = "linux"))]
        if let Some((window, _)) = &self.window {
            window.set_theme(choice.mode());
        }
    }

    fn set_theme(&mut self, id: String) {
        if let Err(error) = setup::save_theme(&id) {
            eprintln!("Could not save theme: {error}");
            return;
        }
        self.theme = id;
        self.apply_theme();
        if let Some(tray) = &self.tray {
            tray.theme_changed();
        }
        self.refresh();
    }

    /// What the theme button does: the next theme in the same order as the tray lists them.
    fn next_theme(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(themes) = &self.omarchy {
            let next = themes.next(&self.theme);
            return self.set_theme(next);
        }
        self.set_theme(ThemeChoice::from_id(&self.theme).next().id().into());
    }

    fn set_lang(&mut self, choice: LangChoice) {
        if let Err(error) = setup::save_lang(choice) {
            eprintln!("Could not save language: {error}");
        }
        self.lang = choice;
        self.text = choice.resolve().text();
        self.chrome = None;
        if let Some(tray) = &self.tray {
            tray.set_lang(choice);
        }
        self.refresh();
    }

    fn status(&self) -> String {
        if cfg!(not(target_os = "linux")) {
            return "Akuku".into();
        }
        let s = &self.shared;
        let t = self.text;
        let live = s.frame().is_some();
        let mut title = match (s.fast(), s.link(), live) {
            (Fast::On, _, true) => t.title_usb_camera.to_string(),
            (Fast::Starting | Fast::On, _, _) => t.title_starting_usb.to_string(),
            (_, Link::Usb, true) => t.title_usb.to_string(),
            (_, Link::Wifi, true) => t.title_wifi.to_string(),
            (_, Link::Cable, true) => t.title_iphone_cable.to_string(),
            _ if self.iphone.is_some() => t.title_iphone_hotspot.into(),
            _ => match s.usb() {
                UsbState::NoAdb => t.title_no_adb.into(),
                UsbState::NoDebugging => t.title_no_debugging.into(),
                UsbState::Unauthorized => t.title_unauthorized.into(),
                UsbState::Ready => t.title_usb_ready.into(),
                UsbState::Absent if self.qr.is_some() => t.title_scan_or_usb.into(),
                UsbState::Absent => t.title_plug_in_usb.into(),
            },
        };
        if live {
            if s.paused() {
                title += t.title_paused_suffix;
            }
            title += &format!(" · {} fps", s.fps());
            if let Some(info) = s.camera() {
                title += &format!(" · {}", t.camera_info(&info));
            }
        }
        #[cfg(target_os = "linux")]
        match s.camera_device() {
            Some(dev) => title += &format!(" · {dev}"),
            None => title += t.title_no_virtual_camera,
        }
        title
    }

    fn colors(&self) -> Palette {
        self.palette.unwrap_or_else(|| {
            Palette::akuku(
                self.window
                    .as_ref()
                    .is_some_and(|(w, _)| w.theme() == Some(Theme::Dark)),
            )
        })
    }

    fn idle(&self) -> Idle {
        let s = &self.shared;
        let t = self.text;
        let fast = s.fast();
        let mut idle = Idle::new();
        idle.text = t;
        idle.colors = self.colors();
        idle.theme = self.theme_button();
        match (&fast, s.link(), s.usb()) {
            (Fast::Starting | Fast::On, _, _) => idle.title = t.idle_starting_usb.into(),
            (Fast::Failed(e), Link::Usb | Link::Wifi | Link::Cable, _) => {
                // The camera the app starts for itself is what failed, so the brand board shows
                // up and the code stays: Wi-Fi is the other platform to take.
                idle.statuses = vec![
                    Status::works(t.idle_phone_connected_path(Idle::path(s.link()))),
                    Status::fails(t.idle_usb_unavailable_err(e)),
                ];
                idle.fault = Some(Fault::new(t.fault_usb_headline, t.usb_error(e)));
                idle.scan = Some((t.scan_wifi_title, t.scan_wifi_instead_note));
                idle.chip = Some((t.chip_usb_unavailable, Tone::Alarm));
            }
            (_, Link::Usb | Link::Wifi | Link::Cable, _) => {
                idle.title = t.idle_phone_connected.into();
                idle.note = Some(t.idle_waiting_video.into());
            }
            _ if self.iphone.is_some() => {
                idle.title = t.idle_iphone_hotspot.into();
                idle.note = Some(t.idle_scan_with_iphone.into());
                idle.scan = Some((t.scan_hotspot_title, t.scan_hotspot_note));
            }
            (_, _, UsbState::NoAdb) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.note = Some(t.idle_install_adb.into());
            }
            (_, _, UsbState::NoDebugging) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.note = Some(t.idle_enable_usb_debug.into());
            }
            (_, _, UsbState::Unauthorized) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.note = Some(t.idle_confirm_usb_debug.into());
            }
            (_, _, UsbState::Ready) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.note = Some(t.idle_turn_on_camera_page.into());
            }
            (Fast::Failed(e), _, _) => {
                idle.title = t.idle_connect_phone.into();
                idle.warn = true;
                idle.note = Some(t.idle_usb_unavailable_err(e));
            }
            _ if self.qr.is_some() => {
                idle.steps = true;
                idle.chip = Some((t.chip_waiting, Tone::Waiting));
                idle.scan = Some((t.scan_wifi_title, t.scan_wifi_note));
            }
            _ => idle.title = t.idle_connect_phone.into(),
        }
        idle.other = s.usb() == UsbState::Absent
            && s.link() == Link::None
            && self.iphone.is_none()
            && !matches!(fast, Fast::Starting | Fast::On);
        idle.device = self.device_line();
        // No system camera means the picture only lives in this window. That is a failure the app
        // can see, but a failed USB camera is the more useful thing to say, so it keeps the board.
        if idle.device.is_none() && idle.fault.is_none() {
            let (reason, step) = t.no_camera(s.no_camera());
            idle.fault = Some(Fault::new(reason, step));
            idle.chip = Some((t.chip_no_camera, Tone::Alarm));
        }
        idle
    }

    /// The name the system gives the virtual camera, when there is one.
    #[cfg(target_os = "linux")]
    fn camera_title(&self) -> Option<String> {
        let dev = self.shared.camera_device()?;
        let sys = format!(
            "/sys/class/video4linux/{}/name",
            dev.trim_start_matches("/dev/")
        );
        Some(
            std::fs::read_to_string(sys)
                .map(|n| n.trim().to_string())
                .unwrap_or_else(|_| "Akuku".into()),
        )
    }

    #[cfg(windows)]
    fn camera_title(&self) -> Option<String> {
        self.shared.camera_device()
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn camera_title(&self) -> Option<String> {
        None
    }

    /// The camera the picture also goes to, in the foot of the sidebar, when the system has one.
    fn device_line(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        return match (self.shared.camera_device(), self.camera_title()) {
            (Some(dev), Some(name)) => Some(self.text.device_line_linux(&name, &dev)),
            _ => None,
        };
        #[cfg(windows)]
        return self
            .camera_title()
            .map(|name| self.text.device_line_win(&name));
        #[cfg(not(any(target_os = "linux", windows)))]
        Some(self.text.device_line_other.into())
    }

    /// The sidebar while the picture is coming through, built from what the app really knows.
    fn live(&self) -> Live {
        let s = &self.shared;
        let t = self.text;
        let mut rows = Vec::new();
        if let Some(info) = s.camera() {
            rows.push((t.row_phone, t.camera_info(&info)));
        }
        let connection = self.connection_line();
        rows.push((t.row_connection, connection.clone()));
        let camera = self.camera_row();
        let paused = s.paused();
        let ready = camera.is_some() && !paused;
        let headline = if camera.is_none() {
            t.headline_preview_only
        } else if paused {
            t.headline_picture_paused
        } else {
            match s.blur_trouble() {
                Some(Trouble::Slow) => t.headline_blur_slow,
                Some(Trouble::Failed) => t.headline_blur_failed,
                None => t.headline_choose_akuku,
            }
        };
        let camera = camera.unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                return t.missing_macos.into();
            }
            let (reason, step) = t.no_camera(s.no_camera());
            format!("{reason} {step}")
        });
        rows.push((t.row_system_camera, camera));
        Live {
            text: t,
            panel_open: self.panel_open,
            controls: s.controls(),
            size_refused: s.size_refused(),
            framing: s.framing(),
            blur: s.blur(),
            blur_trouble: s.blur_trouble(),
            tab: self.tab,
            hover: self.camera_hover.clone(),
            drag: self.slider_drag(),
            connection,
            ready,
            rows,
            colors: self.colors(),
            headline,
            theme: self.theme_button(),
            tag: {
                let tag = s.tag.get();
                TagView {
                    nick: tag.nick,
                    editing: self.nick_edit.clone(),
                    on: tag.on,
                    owner: tag.owner.is_some(),
                    learning: tag.learning.map(|scan| ScanView::new(scan, self.text)),
                }
            },
        }
    }

    /// How the picture gets here. Only the two paths that run the phone page over WebRTC over TLS
    /// say "encrypted"; the USB page comes over the cable as plain HTTP from localhost, and the
    /// fast USB camera is scrcpy, not the phone page at all.
    fn connection_line(&self) -> String {
        let t = self.text;
        match (self.shared.fast(), self.shared.link()) {
            (Fast::On, _) => t.conn_usb_camera.into(),
            (_, Link::Wifi) => t.conn_wifi_encrypted.into(),
            (_, Link::Cable) => t.conn_iphone_cable_encrypted.into(),
            _ => t.conn_usb.into(),
        }
    }

    /// The virtual camera the picture also goes to, for the live sidebar.
    fn camera_row(&self) -> Option<String> {
        let name = self.camera_title()?;
        #[cfg(target_os = "linux")]
        if let Some(dev) = self.shared.camera_device() {
            return Some(format!("{name}: {dev}"));
        }
        Some(name)
    }

    /// The technical line over the picture. Only values the app knows: the resolution when the
    /// phone names one, and the frame rate. Nothing measures latency, so nothing draws it.
    fn technical_line(&self) -> String {
        let fps = self.shared.fps();
        match self
            .shared
            .camera()
            .as_deref()
            .and_then(Technical::resolution)
        {
            Some(size) => format!("{size} · {fps} fps"),
            None => format!("{fps} fps"),
        }
    }

    fn draw(&mut self) {
        let frame = self.shared.frame();
        let paused = self.shared.paused();
        if frame.is_none() {
            self.panel_open = false;
            self.exit_mini();
        }
        // A nick field that went out of sight keeps what was typed and lets go of the keys.
        if self.nick_edit.is_some() && !self.nick_field_shown() {
            self.finish_nick(true);
        }
        self.sync_mini();
        let idle = frame.is_none().then(|| self.idle());
        let banner = self
            .shared
            .update_state()
            .banner(Updater::can_self_update(&self.shared), self.text);
        let live = frame.is_some().then(|| self.live());
        let technical = live.as_ref().map(|_| self.technical_line());
        let hovered = self.banner_hover;
        let theme = self.theme_button();
        let Some((window, surface)) = self.window.as_mut() else {
            return;
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        let scale = window.scale_factor() as f32;
        let fullscreen = window.fullscreen().is_some();
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        let (dw, dh) = (size.width as usize, size.height as usize);
        let mut canvas = Canvas {
            buf: &mut buffer,
            w: dw,
            h: dh,
        };
        let shell = Shell::new(dw as f32, dh as f32, scale);
        let whole = Rect::new(0.0, 0.0, dw as f32, dh as f32);
        let hide_chrome = self.mini.hides_live_chrome(&shell, fullscreen);
        if hide_chrome || !self.panel_open || self.tab != CameraTab::Tag || paused {
            self.shared.tag.stop_learning();
        }
        self.camera_visible = false;
        self.theme_rect = if hide_chrome && frame.is_some() {
            None
        } else {
            shell.theme_button(&theme)
        };
        let next_banner = match (&frame, &live, &technical) {
            // Full screen, mini mode, or a window too narrow for a sidebar: the picture takes
            // everything it can and the pills fade away once the mouse and the keys rest.
            (Some(f), _, Some(technical)) if hide_chrome => {
                Blit::fill(
                    &f.pixels,
                    f.width as usize,
                    f.height as usize,
                    canvas.buf,
                    dw,
                    dh,
                );
                if !self.overlay_active {
                    self.overlay_active = true;
                    self.activity = Instant::now();
                }
                let fade = 1.0
                    - (self.activity.elapsed().as_secs_f32() - OVERLAY_TIME.as_secs_f32())
                        / OVERLAY_FADE;
                Pills::draw(
                    &mut canvas,
                    &whole,
                    scale,
                    technical,
                    paused,
                    if paused { 1.0 } else { fade.clamp(0.0, 1.0) },
                    self.text,
                );
                BannerLayout::default()
            }
            (Some(f), Some(live), Some(technical)) => {
                self.overlay_active = false;
                self.camera_visible = true;
                live.draw(
                    &mut canvas,
                    scale,
                    &shell,
                    f,
                    &mut self.chrome,
                    technical,
                    paused,
                );
                BannerLayout::default()
            }
            _ => {
                self.overlay_active = false;
                let qr = self.iphone.as_ref().or(self.qr.as_ref()).map(|(_, qr)| qr);
                if let Some(idle) = &idle {
                    draw_idle(&mut canvas, scale, qr, idle, banner.as_ref(), hovered)
                } else {
                    BannerLayout::default()
                }
            }
        };
        let _ = buffer.present();
        self.banner = next_banner;
        self.sync_banner_cursor();
    }

    // Preview locally during capture, enqueue just one command on release.
    fn slider_drag(&self) -> Option<(&'static str, u16)> {
        let pressed = self.camera_pressed.as_ref()?;
        let CameraAction::Slide(_, key, left, width) = pressed else {
            return None;
        };
        if !self.camera_visible
            || !self
                .chrome
                .as_ref()?
                .buttons
                .0
                .iter()
                .any(|(_, a)| a == pressed)
        {
            return None;
        }
        let fraction = ((self.cursor?.0 - left) / width).clamp(0.0, 1.0);
        Some((key, (fraction * 10000.0).round() as u16))
    }

    /// Typing in the nick field: Enter keeps the nick, Escape drops the change.
    fn type_nick(&mut self, event: &KeyEvent) {
        let Some(typed) = self.nick_edit.as_mut() else {
            return;
        };
        match &event.logical_key {
            Key::Named(NamedKey::Enter) => self.finish_nick(true),
            Key::Named(NamedKey::Escape) => self.finish_nick(false),
            Key::Named(NamedKey::Backspace) => {
                typed.pop();
            }
            _ => {
                if let Some(text) = &event.text
                    && !self.modifiers.control_key()
                    && !self.modifiers.super_key()
                {
                    typed.extend(text.chars().filter(|c| !c.is_control()));
                    let kept: String = typed.chars().take(24).collect();
                    *typed = kept;
                }
            }
        }
    }

    fn nick_field_shown(&self) -> bool {
        self.panel_open && self.tab == CameraTab::Tag && self.camera_visible
    }

    fn finish_nick(&mut self, keep: bool) {
        if let Some(typed) = self.nick_edit.take()
            && keep
        {
            let nick = typed.trim().to_owned();
            let was_empty = self.shared.tag.get().nick.is_empty();
            self.shared.tag.set_nick(&nick);
            // The first nick also switches the sign on: typing it is asking for it.
            if was_empty && !nick.is_empty() {
                self.shared.tag.set_on(true);
            }
        }
    }

    fn camera_hit(&self) -> Option<CameraAction> {
        let (x, y) = self.cursor?;
        if !self.camera_visible {
            return None;
        }
        self.chrome.as_ref()?.buttons.hit(x, y)
    }

    fn theme_hit(&self) -> bool {
        self.cursor
            .zip(self.theme_rect)
            .is_some_and(|((x, y), r)| r.contains(x, y))
    }

    fn sync_banner_cursor(&mut self) {
        let camera = self.camera_hit();
        let hit = self.cursor.and_then(|(x, y)| self.banner.hit(x, y));
        let theme = self.theme_hit();
        if hit != self.banner_hover || camera != self.camera_hover || theme != self.theme_hover {
            self.camera_hover = camera;
            self.banner_hover = hit;
            self.theme_hover = theme;
            if let Some((window, _)) = &self.window {
                window.set_cursor(if hit.is_some() || self.camera_hover.is_some() || theme {
                    CursorIcon::Pointer
                } else {
                    CursorIcon::Default
                });
                window.request_redraw();
            }
        }
    }

    fn refresh(&mut self) {
        self.sync_codes();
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BannerHit {
    Primary,
    Dismiss,
}

#[derive(Clone, Debug, Default)]
struct BannerLayout {
    reserved: f32,
    primary: Option<(Rect, BannerAction)>,
    dismiss: Option<Rect>,
}

impl BannerLayout {
    fn hit(&self, x: f32, y: f32) -> Option<BannerHit> {
        if self.primary.as_ref().is_some_and(|(r, _)| r.contains(x, y)) {
            return Some(BannerHit::Primary);
        }
        if self.dismiss.is_some_and(|r| r.contains(x, y)) {
            return Some(BannerHit::Dismiss);
        }
        None
    }
}

/// An interactive update notice centred at the bottom of the preview area. Returns the
/// reserved height and clickable button rectangles so content stays clear and clicks hit.
fn draw_banner(
    c: &mut Canvas,
    area: &Rect,
    scale: f32,
    view: &BannerView,
    hovered: Option<BannerHit>,
) -> BannerLayout {
    let fonts = draw::fonts();
    let size = 13.5 * scale;
    let btn_size = 12.5 * scale;
    let (pad_l, edge, dot) = (14.0 * scale, 14.0 * scale, 4.0 * scale);
    let height = 36.0 * scale;
    let btn_h = 26.0 * scale;
    let btn_pad = 12.0 * scale;
    let gap = 10.0 * scale;
    let dismiss_d = 24.0 * scale;

    let btn_w = view
        .button
        .as_ref()
        .map(|(label, _)| draw::measure(&fonts.bold, btn_size, label) + 2.0 * btn_pad);
    let progress_w = view
        .progress
        .filter(|_| btn_w.is_none() && area.w >= 360.0 * scale)
        .map(|_| 68.0 * scale);
    let controls_w = btn_w.map_or(0.0, |w| gap + w)
        + if view.dismiss {
            6.0 * scale + dismiss_d
        } else {
            0.0
        }
        + progress_w.map_or(0.0, |w| gap + w);
    let pad_r = if btn_w.is_some() || view.dismiss {
        6.0 * scale
    } else {
        14.0 * scale
    };

    let max_text = area.w - 2.0 * edge - pad_l - pad_r - 2.0 * dot - gap - controls_w;
    if max_text < 40.0 * scale || area.h < 6.0 * height {
        return BannerLayout::default();
    }
    let text = draw::ellipsize(&fonts.regular, size, &view.text, max_text);
    let text_w = draw::measure(&fonts.regular, size, &text);
    let width = pad_l + 2.0 * dot + gap + text_w + controls_w + pad_r;
    let x = area.x + (area.w - width) / 2.0;
    let y = area.bottom() - edge - height;
    let mid = y + height / 2.0;

    let bg = if view.alarm { ALARM } else { CONCRETE };
    let dot_color = if view.alarm { RED } else { YELLOW };
    c.round_rect(x, y, width, height, height / 2.0, (bg, 1.0));
    c.circle(x + pad_l + dot, mid, dot, (dot_color, 1.0));
    let baseline = mid + size * 0.36;
    let text_x = x + pad_l + 2.0 * dot + gap;
    c.text(&fonts.regular, size, text_x, baseline, (INK, 1.0), &text);

    let mut cursor_x = text_x + text_w;
    if let (Some(pw), Some(progress)) = (progress_w, view.progress) {
        cursor_x += gap;
        let bar_h = 6.0 * scale;
        let bar_y = mid - bar_h / 2.0;
        c.round_rect(cursor_x, bar_y, pw, bar_h, bar_h / 2.0, (INK, 0.14));
        let fill_w = (pw * progress.clamp(0.0, 1.0)).max(bar_h);
        c.round_rect(cursor_x, bar_y, fill_w, bar_h, bar_h / 2.0, (YELLOW, 1.0));
        cursor_x += pw;
    }

    let mut primary = None;
    if let (Some((label, action)), Some(bw)) = (&view.button, btn_w) {
        cursor_x += gap;
        let rect = Rect::new(cursor_x, mid - btn_h / 2.0, bw, btn_h);
        let fill = match (action, hovered == Some(BannerHit::Primary)) {
            (BannerAction::Dismiss, true) => 0xdf_df_db,
            (BannerAction::Dismiss, false) => WHITE,
            (_, true) => YELLOW_HOVER,
            (_, false) => YELLOW,
        };
        c.round_rect(rect.x, rect.y, rect.w, rect.h, rect.h / 2.0, (fill, 1.0));
        c.text(
            &fonts.bold,
            btn_size,
            rect.x + btn_pad,
            mid + btn_size * 0.36,
            (INK, 1.0),
            label,
        );
        primary = Some((rect, action.clone()));
        cursor_x += bw;
    }

    let mut dismiss = None;
    if view.dismiss {
        cursor_x += 6.0 * scale;
        let rect = Rect::new(cursor_x, mid - dismiss_d / 2.0, dismiss_d, dismiss_d);
        if hovered == Some(BannerHit::Dismiss) {
            c.round_rect(rect.x, rect.y, rect.w, rect.h, dismiss_d / 2.0, (INK, 0.12));
        }
        let x_size = 14.0 * scale;
        let x_w = draw::measure(&fonts.bold, x_size, "×");
        c.text(
            &fonts.bold,
            x_size,
            rect.x + (dismiss_d - x_w) / 2.0,
            mid + x_size * 0.34,
            (INK, 0.8),
            "×",
        );
        dismiss = Some(rect);
    }

    BannerLayout {
        reserved: height + 2.0 * edge,
        primary,
        dismiss,
    }
}

fn draw_idle(
    c: &mut Canvas,
    scale: f32,
    qr: Option<&Qr>,
    idle: &Idle,
    banner: Option<&BannerView>,
    hovered: Option<BannerHit>,
) -> BannerLayout {
    let shell = Shell::new(c.w as f32, c.h as f32, scale);
    if (idle.steps
        || idle.scan == Some((idle.text.scan_hotspot_title, idle.text.scan_hotspot_note)))
        && let Some(qr) = qr
        && shell.width >= 320.0 * scale
        && shell.height >= 240.0 * scale
    {
        return shell.scan(c, qr, idle, banner, hovered);
    }
    c.buf.fill(idle.colors.idle_background);
    shell.draw(
        c,
        idle.colors,
        if idle.fault.is_some() {
            idle.text.status_check_setup
        } else {
            idle.text.status_connecting
        },
        &idle.theme,
    );
    let preview = shell.preview();
    let banner_layout = banner
        .map(|view| draw_banner(c, &preview, scale, view, hovered))
        .unwrap_or_default();
    let room = (preview.h - banner_layout.reserved).max(0.0);

    if shell.wide() {
        let panel = shell.panel();
        let fitting = Panel::fitted(
            idle,
            scale,
            idle.colors.panel_text,
            panel.w,
            panel.h,
            Detail::FULL,
        );
        Panel::new(idle, fitting, idle.colors.panel_text, panel.w, Detail::FULL).draw_pinned(
            c,
            panel.x,
            panel.y,
            panel.bottom(),
        );
        let stack = Stack::preview(idle, qr, scale, &preview, room);
        stack.draw(
            c,
            &preview,
            preview.y + ((room - stack.height()) / 2.0).max(0.0),
        );
        return banner_layout;
    }

    // A narrow window keeps everything on the dark area, under the code. The richest version
    // that still fits when shrunk to a readable size wins; only below that does it shrink more.
    const FLOOR: f32 = 0.65;
    let margin = 20.0 * scale;
    let width = (shell.width - 2.0 * margin)
        .min(520.0 * scale)
        .max(160.0 * scale);
    let column = Rect::new((shell.width - width) / 2.0, preview.y, width, room);
    let mut detail = Detail::LEAST;
    for step in Detail::LADDER {
        if Stack::narrow(idle, qr, scale * FLOOR, width, step, room).height() <= room {
            detail = step;
            break;
        }
    }
    let mut fitting = scale;
    for _ in 0..4 {
        let needed = Stack::narrow(idle, qr, fitting, width, detail, room).height();
        if needed <= room || fitting <= 0.4 * scale {
            break;
        }
        fitting *= (room / needed).min(0.99);
    }
    let stack = Stack::narrow(idle, qr, fitting, width, detail, room);
    stack.draw(
        c,
        &column,
        preview.y + ((room - stack.height()) / 2.0).max(0.0),
    );
    banner_layout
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
            UserEvent::Quit => event_loop.exit(),
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let next = Instant::now() + Duration::from_secs(1);
        #[cfg(target_os = "linux")]
        if let Some(themes) = &self.omarchy {
            // Frame events can indefinitely postpone ResumeTimeReached during a call.
            if Instant::now() >= self.next_palette_check {
                self.next_palette_check = next;
                // The tray saves the theme picked there, and Omarchy can switch its own.
                let saved = setup::saved_theme();
                let palette = themes.resolve(&saved);
                if self.palette != palette || self.theme != saved {
                    self.palette = palette;
                    self.theme = saved;
                    self.refresh();
                }
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(self.next_palette_check));
            return;
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: winit::event::StartCause) {
        if matches!(cause, winit::event::StartCause::ResumeTimeReached { .. }) {
            self.refresh();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                if self.shared.request_shutdown() {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ThemeChanged(_) => {
                #[cfg(windows)]
                if let Some(mode) = ThemeChoice::from_id(&self.theme).mode()
                    && let Some((window, _)) = &self.window
                {
                    window.set_theme(Some(mode));
                }
                self.refresh();
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.sync_mini();
                self.refresh();
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some((position.x as f32, position.y as f32));
                self.sync_banner_cursor();
                if matches!(self.camera_pressed, Some(CameraAction::Slide(..)))
                    && let Some((window, _)) = &self.window
                {
                    window.request_redraw();
                }
                if self.activity.elapsed() > Duration::from_millis(250) {
                    self.activity = Instant::now();
                    self.refresh();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.camera_pressed = None;
                self.banner_pressed = None;
                self.theme_pressed = false;
                self.sync_banner_cursor();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => {
                    self.camera_pressed = self.camera_hit();
                    if self.slider_drag().is_some() {
                        self.refresh();
                    }
                    self.banner_pressed = self.cursor.and_then(|(x, y)| self.banner.hit(x, y));
                    self.theme_pressed = self.theme_hit();
                }
                ElementState::Released => {
                    let drag = self.slider_drag();
                    if let Some(action) = self
                        .camera_pressed
                        .take()
                        .filter(|a| drag.is_some() || Some(a) == self.camera_hit().as_ref())
                    {
                        // Read before the nick is kept: keeping a first nick switches the sign on.
                        let was_on = self.shared.tag.get().on;
                        if action != CameraAction::TagEdit {
                            self.finish_nick(true);
                        }
                        match action {
                            CameraAction::TagEdit => {
                                if self.nick_edit.is_none() {
                                    self.nick_edit = Some(self.shared.tag.get().nick);
                                }
                            }
                            CameraAction::TagOnOff => self.shared.tag.set_on(!was_on),
                            CameraAction::TagLearn => self.shared.tag.learn(),
                            CameraAction::TagCancel => self.shared.tag.stop_learning(),
                            CameraAction::TagForget => {
                                if let Err(e) = self.shared.tag.forget() {
                                    eprintln!("Could not forget the face: {e}");
                                }
                            }
                            CameraAction::Toggle => self.panel_open = !self.panel_open,
                            CameraAction::Close => self.panel_open = false,
                            CameraAction::Mini => self.mini(),
                            CameraAction::Fullscreen => {
                                if let Some((window, _)) = &self.window {
                                    window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                                }
                            }
                            CameraAction::Tab(tab) => self.tab = tab,
                            CameraAction::Adjust(id, command) => self.shared.adjust(id, command),
                            CameraAction::Framing => self.set_framing(!self.shared.framing()),
                            CameraAction::Blur => self.set_blur(!self.shared.blur()),
                            CameraAction::Slide(id, key, ..) => {
                                if let Some((_, pos)) = drag {
                                    self.shared.adjust(id, format!("adjust:{key}:{pos}"));
                                }
                            }
                        }
                        self.refresh();
                    }
                    if std::mem::take(&mut self.theme_pressed) && self.theme_hit() {
                        self.next_theme();
                    }
                    let pressed = self.banner_pressed.take();
                    let released = self.cursor.and_then(|(x, y)| self.banner.hit(x, y));
                    if pressed.is_some() && pressed == released {
                        match released {
                            Some(BannerHit::Primary) => {
                                if let Some((_, action)) = self.banner.primary.clone() {
                                    self.run_banner_action(action);
                                }
                            }
                            Some(BannerHit::Dismiss) => {
                                self.shared.set_update_state(UpdateState::Idle);
                                self.refresh();
                            }
                            None => {}
                        }
                    }
                }
            },
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::Focused(false) => {
                // A release missed while another window had focus must not block plain shortcuts.
                self.modifiers = ModifiersState::empty();
            }
            WindowEvent::KeyboardInput { event, .. }
                if self.nick_edit.is_some() && self.nick_field_shown() =>
            {
                if event.state == ElementState::Pressed {
                    self.type_nick(&event);
                    self.refresh();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } => {
                self.activity = Instant::now();
                let mods = self.modifiers;
                match Self::preview_key(&logical_key, mods) {
                    Some('m') => self.mini(),
                    Some('d')
                        if self.window.as_ref().is_some_and(|(w, _)| {
                            self.can_toggle_panel(
                                w.inner_size(),
                                w.scale_factor(),
                                w.fullscreen().is_some(),
                            )
                        }) =>
                    {
                        self.panel_open = !self.panel_open
                    }
                    _ => {}
                }
                let fullscreen = self
                    .window
                    .as_ref()
                    .is_some_and(|(w, _)| w.fullscreen().is_some());
                let toggle = Self::fullscreen_toggle(&logical_key, mods, fullscreen);
                self.refresh();
                if let (Some(enter), Some((window, _))) = (toggle, &self.window) {
                    window.set_fullscreen(if enter {
                        Some(Fullscreen::Borderless(None))
                    } else {
                        None
                    });
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::shared::NoCamera;
    use crate::shared::PageLink;
    use std::net::Ipv4Addr;

    /// Whether the system has a name for this camera, which is what the device line would show.
    #[cfg(target_os = "linux")]
    fn named(device: &str) -> bool {
        let sys = format!(
            "/sys/class/video4linux/{}/name",
            device.trim_start_matches("/dev/")
        );
        std::path::Path::new(&sys).exists()
    }

    #[test]
    fn preview_shortcuts_leave_other_keys_alone() {
        for (key, mods, action) in [
            ("M", ModifiersState::empty(), Some('m')),
            ("m", ModifiersState::empty(), Some('m')),
            ("D", ModifiersState::empty(), Some('d')),
            ("d", ModifiersState::empty(), Some('d')),
            ("f", ModifiersState::empty(), None),
            ("minus", ModifiersState::empty(), None),
            // Ctrl, Alt or Super with a letter is the system's shortcut, not ours.
            ("M", ModifiersState::SUPER, None),
            ("d", ModifiersState::ALT, None),
        ] {
            assert_eq!(
                App::preview_key(&Key::Character(key.into()), mods),
                action,
                "{key:?} with {mods:?}"
            );
        }
    }

    #[test]
    fn mini_mode_tracks_actual_window_size_and_async_resizes() {
        let shared = Arc::new(Shared::new("code".into(), None));
        shared.connect(Link::Wifi);
        shared.set_frame(Some(Arc::new(Frame {
            width: 16,
            height: 9,
            pixels: vec![INK; 16 * 9],
        })));
        let mut app = App::new(shared, None, None);
        let t0 = Instant::now();

        // Tiled Wayland/Hyprland: compositor ignores request_inner_size synchronously and returns
        // the unchanged tiled size. Mini must not activate, hide UI, pin on top, or block D.
        let tiled = PhysicalSize::new(950, 1040);
        let tiled_shell = Shell::new(tiled.width as f32, tiled.height as f32, 1.0);
        assert_eq!(app.mini.on_enter(tiled, Some(tiled), tiled, 1.0, t0), None);
        assert!(!app.mini.is_active());
        assert!(!app.mini.hides_live_chrome(&tiled_shell, false));
        assert!(app.can_toggle_panel(tiled, 1.0, false));
        assert_eq!(app.mini.exit(t0), None);

        // Narrow tiled window that still refuses to shrink must not activate mini either.
        let narrow_tiled = PhysicalSize::new(600, 1040);
        assert_eq!(
            app.mini
                .on_enter(narrow_tiled, Some(narrow_tiled), narrow_tiled, 1.0, t0),
            None
        );
        assert!(!app.mini.is_active());

        // Floating Wayland: compositor shrinks synchronously -> active mini, hides chrome, blocks
        // D, and M restores the saved normal size and Normal window level.
        let normal = PhysicalSize::new(960, 540);
        let mini_size = PhysicalSize::new(384, 216);
        let mini_shell = Shell::new(mini_size.width as f32, mini_size.height as f32, 1.0);
        assert_eq!(
            app.mini
                .on_enter(normal, Some(mini_size), mini_size, 1.0, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        assert!(app.mini.is_active());
        assert!(app.mini.hides_live_chrome(&mini_shell, false));
        assert!(!app.can_toggle_panel(mini_size, 1.0, false));
        assert_eq!(app.mini.exit(t0), Some((normal, true)));
        assert!(!app.mini.is_active());

        // Manual resize while in mini:
        // 1) Resizing within compact bounds keeps mini exitable and restores the original size.
        assert_eq!(
            app.mini
                .on_enter(normal, Some(mini_size), mini_size, 1.0, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        let manual_small = PhysicalSize::new(480, 270);
        assert_eq!(app.mini.on_resize(manual_small, 1.0, false, t0), None);
        assert!(app.mini.is_active());
        assert_eq!(app.mini.exit(t0), Some((normal, true)));

        // 2) Manually enlarging to a full-UI size (or tiling back) leaves mini and clears AlwaysOnTop.
        assert_eq!(
            app.mini
                .on_enter(normal, Some(mini_size), mini_size, 1.0, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        let manual_large = PhysicalSize::new(900, 600);
        let large_shell = Shell::new(manual_large.width as f32, manual_large.height as f32, 1.0);
        assert_eq!(
            app.mini.on_resize(manual_large, 1.0, false, t0),
            Some(WindowLevel::Normal)
        );
        assert!(!app.mini.is_active());
        assert!(!app.mini.hides_live_chrome(&large_shell, false));
        assert!(app.can_toggle_panel(manual_large, 1.0, false));

        // Async Wayland compositor without TILED state: shrinks immediately, then overrides via
        // configure back to tiled size -> cleanly leaves mini and restores UI/D.
        assert_eq!(
            app.mini
                .on_enter(tiled, Some(mini_size), mini_size, 1.0, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        assert_eq!(
            app.mini
                .on_resize(tiled, 1.0, false, t0 + Duration::from_millis(16)),
            Some(WindowLevel::Normal)
        );
        assert!(!app.mini.is_active());
        assert!(app.can_toggle_panel(tiled, 1.0, false));

        // Async resize (X11/Windows/macOS): request_inner_size returns None; UI and D stay
        // available while pending, stale/intermediate large resizes do not break pending, and the
        // eventual mini resize activates mini and pins AlwaysOnTop.
        assert_eq!(app.mini.on_enter(normal, None, normal, 1.0, t0), None);
        assert!(!app.mini.is_active());
        assert!(app.can_toggle_panel(normal, 1.0, false));
        assert_eq!(
            app.mini
                .on_resize(normal, 1.0, false, t0 + Duration::from_millis(10)),
            None
        );
        assert_eq!(
            app.mini.on_resize(
                PhysicalSize::new(780, 440),
                1.0,
                false,
                t0 + Duration::from_millis(20),
            ),
            None
        );
        assert_eq!(
            app.mini
                .on_resize(mini_size, 1.0, false, t0 + Duration::from_millis(30)),
            Some(WindowLevel::AlwaysOnTop)
        );
        assert!(app.mini.is_active());
        assert_eq!(app.mini.take_restore_for_close(), Some(normal));
        assert!(!app.mini.is_active());

        // Async tiling WM that ignores the request: a single-axis tile shrink does not trigger
        // mini, close keeps the current size, and pending expires cleanly after the timeout.
        assert_eq!(app.mini.on_enter(tiled, None, tiled, 1.0, t0), None);
        assert_eq!(
            app.mini.on_resize(
                PhysicalSize::new(680, 1040),
                1.0,
                false,
                t0 + Duration::from_millis(40),
            ),
            None
        );
        assert!(!app.mini.is_active());
        assert_eq!(
            app.mini
                .on_resize(mini_size, 1.0, false, t0 + Mini::PENDING_TIMEOUT),
            None
        );
        assert!(!app.mini.is_active());
        assert_eq!(app.mini.on_enter(tiled, None, tiled, 1.0, t0), None);
        assert_eq!(app.mini.take_restore_for_close(), None);

        // Synchronous inner_size update with None return (Windows/macOS) activates immediately.
        assert_eq!(
            app.mini.on_enter(normal, None, mini_size, 1.0, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        assert!(app.mini.is_active());

        // Minimising (0x0) leaves active mini untouched; external fullscreen exits it.
        assert_eq!(
            app.mini.on_resize(PhysicalSize::new(0, 0), 1.0, false, t0),
            None
        );
        assert!(app.mini.is_active());
        assert_eq!(
            app.mini
                .on_resize(PhysicalSize::new(1920, 1080), 1.0, true, t0),
            Some(WindowLevel::Normal)
        );
        assert!(!app.mini.is_active());

        assert_eq!(app.mini.after_fullscreen.take(), Some(normal));

        // HiDPI / fractional scaling keeps logical thresholds consistent.
        let hidpi_tiled = PhysicalSize::new(1425, 1560);
        let hidpi_mini = PhysicalSize::new(576, 324);
        assert_eq!(
            app.mini
                .on_enter(hidpi_tiled, Some(hidpi_tiled), hidpi_tiled, 1.5, t0),
            None
        );
        assert_eq!(
            app.mini
                .on_enter(hidpi_tiled, Some(hidpi_mini), hidpi_mini, 1.5, t0),
            Some(WindowLevel::AlwaysOnTop)
        );
        assert_eq!(
            app.mini
                .on_resize(PhysicalSize::new(768, 432), 2.0, false, t0),
            None
        );
        assert!(app.mini.is_active());
        assert_eq!(app.mini.exit(t0), Some((hidpi_tiled, true)));
    }

    #[test]
    fn f_and_f11_toggle_full_screen() {
        for (key, mods, fullscreen, want) in [
            (
                Key::Named(NamedKey::F11),
                ModifiersState::empty(),
                false,
                Some(true),
            ),
            (
                Key::Named(NamedKey::F11),
                ModifiersState::empty(),
                true,
                Some(false),
            ),
            (
                Key::Character("f".into()),
                ModifiersState::empty(),
                false,
                Some(true),
            ),
            (
                Key::Character("F".into()),
                ModifiersState::empty(),
                true,
                Some(false),
            ),
            (
                Key::Character("g".into()),
                ModifiersState::empty(),
                false,
                None,
            ),
            // Ctrl+F must not toggle in either state; Escape only leaves full screen.
            (
                Key::Character("f".into()),
                ModifiersState::CONTROL,
                false,
                None,
            ),
            (
                Key::Character("F".into()),
                ModifiersState::CONTROL,
                true,
                None,
            ),
            (
                Key::Named(NamedKey::Escape),
                ModifiersState::empty(),
                false,
                None,
            ),
            (
                Key::Named(NamedKey::Escape),
                ModifiersState::empty(),
                true,
                Some(false),
            ),
        ] {
            assert_eq!(
                App::fullscreen_toggle(&key, mods, fullscreen),
                want,
                "{key:?} {mods:?} fullscreen={fullscreen}"
            );
        }
    }

    #[test]
    fn app_icon_is_64_square_rgba_with_transparent_corners() {
        assert_eq!(
            AppIcon::RGBA.len(),
            (AppIcon::SIDE * AppIcon::SIDE * 4) as usize
        );
        AppIcon::window();
        let side = AppIcon::SIDE as usize;
        for i in [0, side - 1, (side - 1) * side, side * side - 1] {
            assert_eq!(AppIcon::RGBA[i * 4 + 3], 0, "pixel {i} is outside the tile");
        }
    }

    #[test]
    #[ignore]
    fn screenshots() {
        let Ok(dir) = std::env::var("AKUKU_SCREENSHOTS") else {
            return;
        };
        let save = |name: &str, buf: &[u32], w: usize, h: usize| {
            let mut ppm = format!("P6 {w} {h} 255\n").into_bytes();
            for p in buf {
                ppm.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
            }
            std::fs::write(format!("{dir}/{name}.ppm"), ppm).unwrap();
        };
        let shared = Arc::new(Shared::new(
            "code".into(),
            Some(PageLink::Served {
                ip: Ipv4Addr::new(192, 0, 2, 20),
            }),
        ));
        // A camera path the system has no name for, so the line under the code reads “Akuku” and
        // no machine's camera name reaches a screenshot.
        #[cfg(target_os = "linux")]
        let device: String = (10..99)
            .map(|n| format!("/dev/video{n}"))
            .find(|dev| !named(dev))
            .expect("a camera path with no name under /sys");
        #[cfg(target_os = "linux")]
        shared.set_camera_device(Some(device.clone()));
        let mut app = App::new(shared.clone(), None, None);
        #[cfg(target_os = "linux")]
        if let Some(path) = std::env::var_os("AKUKU_SCREENSHOT_THEME") {
            app.palette = Some(omarchy::Omarchy::read(path.as_ref()).expect("theme palette"));
        }
        if let Ok(id) = std::env::var("AKUKU_SCREENSHOT_WINDOWS_THEME") {
            app.palette = ThemeChoice::from_id(&id).palette();
            app.theme = id;
        }
        let shot = |app: &App, banner: Option<&BannerView>, w: usize, h: usize| -> Vec<u32> {
            let mut buf = vec![INK; w * h];
            let qr = app.iphone.as_ref().or(app.qr.as_ref()).map(|(_, qr)| qr);
            draw_idle(
                &mut Canvas {
                    buf: &mut buf,
                    w,
                    h,
                },
                1.0,
                qr,
                &app.idle(),
                banner,
                None,
            );
            buf
        };
        for (name, usb, w, h) in [
            ("idle-wide", UsbState::Absent, 960, 540),
            ("idle-tall", UsbState::Absent, 917, 1032),
            ("idle-portrait", UsbState::Absent, 360, 600),
            ("idle-small", UsbState::Absent, 480, 360),
            ("idle-half", UsbState::Absent, 700, 620),
            ("usb-ready", UsbState::Ready, 960, 540),
            ("usb-no-adb", UsbState::NoAdb, 960, 540),
            ("usb-no-debugging", UsbState::NoDebugging, 960, 540),
            ("usb-unauthorized", UsbState::Unauthorized, 960, 540),
        ] {
            shared.set_usb(usb, None);
            save(name, &shot(&app, None, w, h), w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        let v060 = Version::parse("0.6.0").unwrap();
        let banner = UpdateState::Available(v060.clone())
            .banner(true, &i18n::EN)
            .unwrap();
        for (name, w, h) in [
            ("update-wide", 960, 540),
            ("update-tall", 917, 1032),
            ("update-small", 480, 360),
        ] {
            save(name, &shot(&app, Some(&banner), w, h), w, h);
        }
        let downloading = UpdateState::Downloading {
            version: v060.clone(),
            done: 21,
            total: Some(50),
        }
        .banner(true, &i18n::EN)
        .unwrap();
        save(
            "update-downloading",
            &shot(&app, Some(&downloading), 960, 540),
            960,
            540,
        );
        let failed = UpdateState::Failed {
            version: Some(v060),
            reason: "could not reach download server".into(),
        }
        .banner(true, &i18n::EN)
        .unwrap();
        save(
            "update-failed",
            &shot(&app, Some(&failed), 960, 540),
            960,
            540,
        );
        // The two failures the window really sees: the USB camera not starting, and no system
        // camera to hand the picture to.
        let session = shared.connect(Link::Usb);
        shared.set_fast(Fast::Failed(
            "scrcpy: could not start the server on the phone".into(),
        ));
        for (name, w, h) in [("error-fast", 960, 540), ("error-fast-small", 480, 360)] {
            save(name, &shot(&app, None, w, h), w, h);
        }
        shared.set_fast(Fast::Off);
        shared.disconnect(session);
        #[cfg(target_os = "linux")]
        {
            shared.set_camera_device(None);
            for (name, w, h) in [
                ("error-no-camera", 960, 540),
                ("error-no-camera-small", 480, 360),
                ("error-no-camera-portrait", 360, 600),
            ] {
                save(name, &shot(&app, None, w, h), w, h);
            }
            shared.set_camera_device(Some(device));
        }
        shared.set_usb(UsbState::Absent, None);
        shared.set_iphone_link(Some(PageLink::Direct {
            ip: Ipv4Addr::new(172, 20, 10, 2),
            port: crate::WIFI_PORT,
            fingerprint: "A".repeat(43),
        }));
        app.sync_codes();
        let (w, h) = (960, 540);
        save("iphone-hotspot", &shot(&app, None, w, h), w, h);
        shared.set_iphone_link(None);
        app.sync_codes();
        shared.connect(Link::Wifi);
        shared.set_fps(30);
        shared.set_camera(Some("back camera 1920×1080 · H.264".into()));
        let (fw, fh) = (1280usize, 720usize);
        let frame = Frame {
            width: fw as u32,
            height: fh as u32,
            pixels: (0..fw * fh)
                .map(|i| {
                    let (x, y) = ((i % fw) as u32, (i / fw) as u32);
                    (0x30 + x * 0x50 / fw as u32) << 16 | (0x28 + y * 0x30 / fh as u32) << 8 | 0x24
                })
                .collect(),
        };
        let technical = app.technical_line();
        let mut live = app.live();
        for (name, w, h, full) in [
            ("live-wide", 960, 540, false),
            ("live-controls", 960, 540, false),
            ("live-full", 960, 540, true),
            ("live-mini", 384, 216, true),
            ("live-short", 760, 300, false),
            ("live-narrow", 480, 360, true),
            ("live-image", 960, 540, false),
            ("live-image-framing", 960, 540, false),
            ("live-image-blur", 960, 540, false),
            ("live-image-blur-slow", 960, 540, false),
            ("live-tag", 960, 540, false),
            ("live-tag-edit", 960, 540, false),
            ("live-tag-scan", 960, 540, false),
            ("live-tag-owner", 960, 540, false),
        ] {
            live.panel_open = name == "live-controls"
                || name.starts_with("live-image")
                || name.starts_with("live-tag");
            live.framing = name == "live-image-framing";
            live.blur = name.starts_with("live-image-blur");
            live.blur_trouble = (name == "live-image-blur-slow").then_some(Trouble::Slow);
            if name.starts_with("live-tag") {
                live.tab = CameraTab::Tag;
                live.tag = TagView {
                    nick: "Mikołaj".into(),
                    editing: (name == "live-tag-edit").then(|| "Mikoł".into()),
                    on: true,
                    owner: name == "live-tag-owner",
                    learning: (name == "live-tag-scan").then(|| ScanView {
                        status: format!("3/5  {}  2", live.text.tag_hold),
                        holding: true,
                        arrows: None,
                    }),
                };
            }
            if name.starts_with("live-image") {
                live.tab = CameraTab::Image;
                live.controls.1 = "rotate=0°;flip=Off;zoom=2.0×;exposureCompensation=+0.5;brightness=+12;focusMode=Auto;@zoom=2500;@exposureCompensation=6250;@brightness=8000".into();
            }
            let mut buf = vec![INK; w * h];
            if full {
                Blit::fill(
                    &frame.pixels,
                    frame.width as usize,
                    frame.height as usize,
                    &mut buf,
                    w,
                    h,
                );
                Pills::draw(
                    &mut Canvas {
                        buf: &mut buf,
                        w,
                        h,
                    },
                    &Rect::new(0.0, 0.0, w as f32, h as f32),
                    1.0,
                    &technical,
                    false,
                    1.0,
                    &i18n::EN,
                );
            } else {
                let shell = Shell::new(w as f32, h as f32, 1.0);
                live.draw(
                    &mut Canvas {
                        buf: &mut buf,
                        w,
                        h,
                    },
                    1.0,
                    &shell,
                    &frame,
                    &mut app.chrome,
                    &technical,
                    false,
                );
            }
            save(name, &buf, w, h);
        }
    }

    #[test]
    fn idle_screens_draw_the_code_at_every_size() {
        // The same window without a pairing link draws no code, so the difference is the code.
        let shared = Arc::new(Shared::new(
            "code".into(),
            Some(PageLink::Served {
                ip: Ipv4Addr::new(192, 0, 2, 20),
            }),
        ));
        let bare = Arc::new(Shared::new("code".into(), None));
        // With a virtual camera; without one the window shows that failure, which narrow windows draw instead of the code.
        #[cfg(any(target_os = "linux", windows))]
        for s in [&shared, &bare] {
            s.set_camera_device(Some("/dev/video10".into()));
        }
        let (app, no_link) = (
            App::new(shared.clone(), None, None),
            App::new(bare.clone(), None, None),
        );
        let banner = UpdateState::Available(Version::parse("0.6.0").unwrap())
            .banner(true, &i18n::EN)
            .unwrap();
        // A QR code is rows of white and ink modules: count white-to-ink edges. A blank card adds two per row.
        let edges = |buf: &[u32]| {
            buf.windows(2)
                .filter(|p| p[0] == WHITE && p[1] == INK)
                .count()
        };
        for usb in [
            UsbState::Absent,
            UsbState::Ready,
            UsbState::NoAdb,
            UsbState::NoDebugging,
            UsbState::Unauthorized,
        ] {
            shared.set_usb(usb, None);
            bare.set_usb(usb, None);
            for (w, h) in [(960, 540), (917, 1032), (700, 620), (480, 360), (320, 240)] {
                // Known gap: at 320 x 240 the update banner leaves no room for the code.
                let banners: &[Option<&BannerView>] = if w < 480 {
                    &[None]
                } else {
                    &[None, Some(&banner)]
                };
                for &banner in banners {
                    let draw = |app: &App| {
                        let mut buf = vec![INK; w * h];
                        draw_idle(
                            &mut Canvas {
                                buf: &mut buf,
                                w,
                                h,
                            },
                            1.0,
                            app.qr.as_ref().map(|(_, qr)| qr),
                            &app.idle(),
                            banner,
                            None,
                        );
                        buf
                    };
                    let with = draw(&app);
                    // Measured: the smallest real code adds 372 edges, a card with no modules at most 261.
                    let code = edges(&with).saturating_sub(edges(&draw(&no_link)));
                    assert!(
                        code > 320,
                        "{usb:?} {w}x{h} banner {}: no QR code drawn ({code} module edges)",
                        banner.is_some()
                    );
                    assert!(
                        with.contains(&YELLOW),
                        "{usb:?} {w}x{h}: no platform-tile strip"
                    );
                }
            }
        }
    }

    #[test]
    fn shows_only_the_failures_it_can_see() {
        let shared = Arc::new(Shared::new(
            "code".into(),
            Some(PageLink::Served {
                ip: Ipv4Addr::new(192, 0, 2, 20),
            }),
        ));
        #[cfg(any(target_os = "linux", windows))]
        shared.set_camera_device(Some("/dev/video10".into()));
        let app = App::new(shared.clone(), None, None);

        // A phone that still needs something done on it is a request, not a failure.
        shared.set_usb(UsbState::Unauthorized, None);
        let idle = app.idle();
        assert!(idle.fault.is_none());
        assert!(idle.statuses.is_empty());

        // The USB camera failing is a failure, and the other platform is Wi-Fi.
        shared.set_usb(UsbState::Absent, None);
        shared.connect(Link::Usb);
        shared.set_fast(Fast::Failed("scrcpy: no video".into()));
        let idle = app.idle();
        let fault = idle.fault.as_ref().expect("a failed camera is a failure");
        assert!(fault.detail.contains("scrcpy: no video"));
        assert_eq!(idle.statuses.len(), 2);
        assert_eq!(idle.statuses[1].mark, Mark::Fails);

        // No system camera: the picture only lives in this window.
        #[cfg(any(target_os = "linux", windows))]
        {
            shared.set_fast(Fast::Off);
            shared.set_camera_device(None);
            let idle = app.idle();
            let fault = idle.fault.as_ref().expect("no system camera is a failure");
            assert_eq!(fault.headline, app.text.no_system_camera_short);
        }
        // The window says why, and what helps.
        #[cfg(target_os = "linux")]
        {
            shared.set_no_camera(NoCamera::Restart);
            let idle = app.idle();
            let fault = idle.fault.as_ref().expect("no system camera is a failure");
            assert_eq!(fault.headline, app.text.camera_needs_restart);
            assert_eq!(fault.detail, app.text.restart_for_camera);
        }
    }

    #[test]
    fn live_header_buttons_open_mini_full_screen_and_panel() {
        let shared = Arc::new(Shared::new("code".into(), None));
        let app = App::new(shared, None, None);
        let mut live = app.live();
        let shell = Shell::new(960.0, 540.0, 1.0);
        for open in [false, true] {
            live.panel_open = open;
            let key = Chrome::key(&shell, 1.0, &live);
            let chrome = Chrome::new(&shell, 1.0, &live, &key);
            let mut header: Vec<_> = chrome
                .buttons
                .0
                .iter()
                .filter(|(r, _)| r.bottom() <= Shell::HEADER)
                .collect();
            header.sort_by(|a, b| b.0.x.total_cmp(&a.0.x));
            let actions: Vec<_> = header.iter().map(|(_, a)| a.clone()).collect();
            assert_eq!(
                actions,
                [
                    CameraAction::Toggle,
                    CameraAction::Fullscreen,
                    CameraAction::Mini
                ],
                "right to left in the header, panel {open}"
            );
            for (r, action) in &header {
                assert!(r.right() <= shell.width && r.x > shell.width / 2.0);
                let hit = chrome.buttons.hit(r.x + r.w / 2.0, r.y + r.h / 2.0);
                assert_eq!(hit.as_ref(), Some(action));
            }
            let below = chrome.buttons.0.iter().filter(|(r, _)| r.y >= shell.top);
            if open {
                assert!(
                    below
                        .clone()
                        .any(|(r, a)| *a == CameraAction::Close
                            && r.x >= shell.width - shell.sidebar),
                    "the open panel closes with its own button"
                );
            } else {
                assert_eq!(below.count(), 0, "no bar under the picture");
            }
        }
    }

    #[test]
    fn letterboxes_the_picture_into_the_preview() {
        let (dw, dh) = (20, 10);
        let mut buf = vec![0u32; dw * dh];
        let src = vec![0xff_00_00u32; 8 * 4];
        // A 2:1 picture in an 8×6 area: 8 wide, 4 tall, one pixel of ink above and below.
        Blit::into(&src, 8, 4, &mut buf, dw, dh, &Rect::new(4.0, 2.0, 8.0, 6.0));
        assert_eq!(buf[3 * dw + 4], 0xff_00_00);
        assert_eq!(buf[6 * dw + 11], 0xff_00_00);
        assert_eq!(
            buf[2 * dw + 4],
            0,
            "the bar above the picture stays untouched"
        );
        assert_eq!(buf[7 * dw + 4], 0, "and so does the bar below it");
        assert_eq!(buf[3 * dw + 3], 0, "nothing spills left of the area");
        assert_eq!(buf[3 * dw + 12], 0, "nor right of it");
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn reads_the_resolution_from_the_camera_text() {
        for (text, want) in [
            ("back camera 1920×1080 · H.264", Some("1920×1080")),
            ("front camera 640×480", Some("640×480")),
            ("camera × broken", None),
            ("Akuku", None),
        ] {
            assert_eq!(Technical::resolution(text).as_deref(), want, "{text:?}");
        }
    }

    #[test]
    fn update_banner_button_hit_tests_and_triggers_action() {
        let shared = Arc::new(Shared::new("code".into(), None));
        let mut app = App::new(shared.clone(), None, None);
        let (w, h) = (960, 540);
        let mut buf = vec![INK; w * h];
        let mut canvas = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        let area = Rect::new(0.0, 57.0, w as f32, h as f32 - 57.0 - 64.0);
        let v = Version::parse("0.6.0").unwrap();

        let available = UpdateState::Available(v.clone())
            .banner(true, &i18n::EN)
            .unwrap();
        let layout = draw_banner(&mut canvas, &area, 1.0, &available, None);
        let (rect, action) = layout
            .primary
            .as_ref()
            .expect("available banner has a clickable button");
        assert_eq!(*action, BannerAction::Install(v.clone()));
        assert_eq!(
            layout.hit(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
            Some(BannerHit::Primary)
        );
        assert_eq!(layout.hit(rect.x - 10.0, rect.y + rect.h / 2.0), None);
        assert!(layout.dismiss.is_none());

        // Clicking Dismiss on UpToDate clears the banner back to Idle.
        shared.set_update_state(UpdateState::UpToDate);
        let up_to_date = shared.update_state().banner(true, &i18n::EN).unwrap();
        let ok_layout = draw_banner(&mut canvas, &area, 1.0, &up_to_date, None);
        let (_, dismiss_action) = ok_layout.primary.expect("up-to-date has OK button");
        app.run_banner_action(dismiss_action);
        assert_eq!(shared.update_state(), UpdateState::Idle);

        // While downloading, no button is clickable.
        let downloading = UpdateState::Downloading {
            version: v.clone(),
            done: 50,
            total: Some(100),
        }
        .banner(true, &i18n::EN)
        .unwrap();
        let busy = draw_banner(&mut canvas, &area, 1.0, &downloading, None);
        assert!(busy.primary.is_none());
        assert!(busy.dismiss.is_none());

        // On failure, both Retry and Dismiss buttons hit-test cleanly.
        let failed = UpdateState::Failed {
            version: Some(v),
            reason: "offline".into(),
        }
        .banner(true, &i18n::EN)
        .unwrap();
        let err = draw_banner(&mut canvas, &area, 1.0, &failed, None);
        let dismiss = err.dismiss.expect("failed banner has a dismiss button");
        assert_eq!(
            err.hit(dismiss.x + dismiss.w / 2.0, dismiss.y + dismiss.h / 2.0),
            Some(BannerHit::Dismiss)
        );
    }
}
