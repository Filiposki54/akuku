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
use crate::i18n::{LangChoice, Text};
use crate::setup::{self, PairingCode};
use crate::shared::{Fast, Frame, Lid, Link, Shared, UsbState};
use crate::tray::{self, Step, Tray};
use crate::update::{
    BannerAction, BannerView, Notify, Quit, UpdateCheck, UpdateState, Updater, Version,
};

// The brand palette: ink, white, concrete, graphite and yellow, plus the one red of the live dot.
const INK: u32 = 0x11_11_11;
const SOFT: u32 = 0xba_be_bd;
const WHITE: u32 = 0xff_ff_ff;
const CONCRETE: u32 = 0xed_ed_eb;
const GRAPHITE: u32 = 0x5c_5c_5c;
const GOLD: u32 = 0xff_c9_00;
const PUPIL: u32 = 0x2b_2b_2b;
const YELLOW: u32 = 0xff_da_35;
/// The brand red, and only where the station says something is live or something is broken: the
/// dot on the lid and the marker beside a failure.
const RED: u32 = 0xe8_32_2b;
/// Warnings are ink on a pale yellow chip, never red.
const NOTICE: u32 = 0xff_f4_cc;
/// The translucent pill that carries the technical line over the picture.
const PILL: u32 = 0x0c_0d_11;

pub(crate) mod eyelid;
mod idle;
#[cfg(target_os = "linux")]
pub(crate) mod omarchy;
pub(crate) mod theme;
use eyelid::{Action, Eyelid, Facts, Knob, Now, Pull, Skin, Stage, Tool, lerp};
use idle::{Fault, Idle, Mood, Status};
use theme::ThemeChoice;

#[derive(Clone, Copy, PartialEq)]
struct TextColors {
    title: u32,
    muted: Paint,
    faint: Paint,
    /// What the text is on, for a letter cut out of a filled mark.
    ground: u32,
}

impl TextColors {
    const DARK: Self = Self {
        title: WHITE,
        muted: (CONCRETE, 0.66),
        faint: (CONCRETE, 0.55),
        ground: INK,
    };
    const LIGHT: Self = Self {
        title: INK,
        muted: (GRAPHITE, 1.0),
        faint: (GRAPHITE, 1.0),
        ground: WHITE,
    };

    fn on(ground: u32, title: u32) -> Self {
        Self {
            title,
            muted: (title, 0.82),
            faint: (title, 0.7),
            ground,
        }
    }
}

/// The button at the right end of the header that switches to the next theme. Under the mouse it names
/// the theme in use, so a click that lands on a look the system already had still shows it did something.
#[derive(Clone, Debug, Default)]
struct ThemeButton {
    name: String,
    hover: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Palette {
    accent: u32,
    accent_text: u32,
    ready: u32,
    sidebar: u32,
    panel_text: TextColors,
    /// The lid, what is written on it, and the socket under it.
    lid: u32,
    lid_text: u32,
    socket: u32,
}

impl Palette {
    fn akuku(dark: bool) -> Self {
        Self {
            accent: YELLOW,
            accent_text: INK,
            ready: if dark { 0xab_eb_bd } else { 0x16_66_39 },
            sidebar: if dark { 0x20_21_21 } else { 0xf6_f5_ee },
            panel_text: if dark {
                TextColors::DARK
            } else {
                TextColors::LIGHT
            },
            lid: GOLD,
            lid_text: INK,
            socket: if dark { 0x5e_4a_06 } else { 0xed_b7_00 },
        }
    }

    /// The WCAG contrast ratio of two `0xrrggbb` colors, from 1 to 21.
    fn contrast(a: u32, b: u32) -> f32 {
        let luminance = |color: u32| {
            let channel = |shift: u32| {
                let value = ((color >> shift) & 0xff) as f32 / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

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
    fn fitted(&self, side: f32) -> usize {
        (side.max(0.0) as usize / (self.size + 8)).max(1) * (self.size + 8)
    }

    /// Paints the code with its quiet zone into a square of `side` pixels, which `fitted` gave. It is
    /// printed on the lid itself, or on a white card when the lid is too dark to scan ink on.
    fn draw(&self, c: &mut Canvas, x: f32, y: f32, side: f32, skin: &Skin) {
        let module = side as usize / (self.size + 8);
        if Palette::contrast(skin.lid, INK) < 7.0 {
            c.round_rect(x, y, side, side, module as f32 * 2.0, (WHITE, 1.0));
        }
        let (x, y) = (x.round() as i32, y.round() as i32);
        let cells = |at: usize, from: i32, end: usize| {
            let from = from + ((at + 4) * module) as i32;
            let clip = |v: i32| v.clamp(0, end as i32) as usize;
            clip(from)..clip(from + module as i32)
        };
        for my in 0..self.size {
            for mx in 0..self.size {
                let Some(color) = self.module_color(mx, my) else {
                    continue;
                };
                let columns = cells(mx, x, c.w);
                for row in cells(my, y, c.h) {
                    c.buf[row * c.w..][..c.w][columns.clone()].fill(color);
                }
            }
        }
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
    /// Whether the tray icon shows the live dot, so it is redrawn only when that changes.
    live: bool,
    /// Last update menu entry sent to the tray, so it updates only when changed.
    tray_update: (String, bool),
    /// Hit targets of the currently rendered update banner, in physical pixels.
    banner: BannerLayout,
    cursor: Option<(f32, f32)>,
    banner_hover: Option<BannerHit>,
    banner_pressed: Option<BannerHit>,
    /// The camera panel as it was last drawn.
    chrome: Option<Chrome>,
    /// The last update notice, which slides away when it is over.
    notice: Option<BannerView>,
    /// The phone's lens in the last drawing. A new one is worth a look at its name.
    lens: Option<String>,
    /// Modifier state from `ModifiersChanged`. winit 0.30 does not put it on the key event, and
    /// a focus loss can miss the releases, so it is cleared when the window loses focus.
    modifiers: ModifiersState,
    /// The nick being typed in the name tag tab.
    nick_edit: Option<String>,
    eyelid: Eyelid,
    /// The last screen without a picture, which slides away when the picture comes.
    waiting: Option<Idle>,
    /// Whether somebody asked for the help. The picture ends it.
    help: bool,
    /// What stood beside the code last time.
    said: String,
    /// When the picture was lost, to say so before the code comes back.
    lost: Option<Instant>,
    had_picture: bool,
    /// The system's theme, for the choice that follows it.
    dark: bool,
    cursor_icon: std::cell::Cell<CursorIcon>,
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
}

/// The window with the camera panel in it, or without room for one.
struct Shell {
    scale: f32,
    width: f32,
    height: f32,
}

impl Shell {
    const SIDEBAR: f32 = 340.0;
    /// Narrower than this and the panel has no room.
    const WIDE_ENOUGH: f32 = 720.0;
    const MIN_LIVE_HEIGHT: f32 = 210.0;

    fn new(width: f32, height: f32, scale: f32) -> Shell {
        Shell {
            scale,
            width,
            height,
        }
    }

    fn live_chrome(&self) -> bool {
        self.width >= Self::WIDE_ENOUGH * self.scale
            && self.height >= Self::MIN_LIVE_HEIGHT * self.scale
    }

    fn shows_live_chrome(size: PhysicalSize<u32>, scale: f64) -> bool {
        Shell::new(size.width as f32, size.height as f32, scale as f32).live_chrome()
    }

    /// In whole pixels, so the panel and the picture beside it meet without a gap.
    fn sidebar_width(scale: f32) -> f32 {
        (Self::SIDEBAR * scale).round()
    }

    /// The camera panel's column on the right.
    fn sidebar(&self) -> Rect {
        let width = Self::sidebar_width(self.scale);
        Rect::new(self.width - width, 0.0, width, self.height)
    }

    /// The same column inside its margins.
    fn panel(&self) -> Rect {
        let pad = 24.0 * self.scale;
        let r = self.sidebar();
        Rect::new(r.x + pad, pad, r.w - 2.0 * pad, r.h - 2.0 * pad)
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
    fn shift(&mut self, dy: f32) {
        let (Op::Text { y, .. } | Op::Rect { y, .. } | Op::Disc { y, .. }) = self;
        *y += dy;
    }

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

    /// Puts another board under this one.
    fn append(&mut self, other: Board) {
        for mut op in other.ops {
            op.shift(self.y);
            self.ops.push(op);
        }
        self.y += other.y;
    }

    /// The board at the largest scale up to `scale` at which it still fits `room` pixels.
    fn fitted(scale: f32, room: f32, make: impl Fn(f32) -> Board) -> Board {
        let mut fitting = scale;
        let mut board = make(scale);
        for _ in 0..4 {
            if board.height() <= room || fitting <= scale * 0.5 {
                break;
            }
            // Rounding makes the height not quite proportional, so measure the smaller one too.
            fitting = (fitting * room / board.height() * 0.99).max(scale * 0.5);
            board = make(fitting);
        }
        board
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
        let paint = self.title();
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
            color: (self.colors.ground, 1.0),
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

    /// A line of the status list: a tick on a filled disc for what works, the one red mark for
    /// what does not, and the fact itself beside it.
    fn status(&mut self, mark: Mark, text: &str) {
        let s = self.scale;
        let (radius, size) = (9.0 * s, 14.0 * s);
        let center = self.y + size * 0.66;
        let (disc, glyph, glyph_size, glyph_paint) = match mark {
            Mark::Works => (self.title(), "✓", 11.0 * s, (self.colors.ground, 1.0)),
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

/// What a status row says about one fact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Works,
    Fails,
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

    /// Draws over the picture at `preview`. The virtual camera never sees the guide.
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
    /// The help on the screen without a picture.
    Help,
}

impl CameraAction {
    /// The setting a slider sets.
    fn slides(&self) -> Option<&'static str> {
        match self {
            CameraAction::Slide(_, key, ..) => Some(key),
            _ => None,
        }
    }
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
    fn draw(self, c: &mut Canvas, r: &Rect, paint: Paint) {
        let u = r.h / 34.0;
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let t = 1.8 * u;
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

/// What the sidebar says while the picture is coming through.
struct Live {
    text: &'static Text,
    tab: CameraTab,
    controls: (u64, String),
    size_refused: bool,
    framing: bool,
    blur: bool,
    blur_trouble: Option<Trouble>,
    hover: Option<CameraAction>,
    drag: Option<(&'static str, u16)>,
    colors: Palette,
    headline: &'static str,
    rows: Vec<(&'static str, String)>,
    tag: TagView,
}

impl Live {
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
        glyph.draw(c, &r, (fg, 1.0));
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
            let single = key == "mic";
            if editable {
                if single {
                    c.circle(
                        right - 171.0 * scale,
                        mid,
                        size * 0.24,
                        (self.colors.ready, 1.0),
                    );
                    self.button(
                        c,
                        buttons,
                        Rect::new(right - 90.0 * scale, mid - unit / 2.0, 90.0 * scale, unit),
                        t.action_mute,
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

    /// Everything the panel shows, so the cache can tell when it went stale.
    fn key(&self) -> String {
        let mut key = format!(
            "{} {:?} {:?} {} {} {} {:?} {:?} {:?} {:?}",
            self.headline,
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

/// The camera panel, drawn again only when something on it changes, because rasterising it costs far
/// more than copying it.
struct Chrome {
    buttons: Buttons,
    colors: Palette,
    key: String,
    /// The column on the right, `width` pixels wide.
    pixels: Vec<u32>,
    width: usize,
    tab: CameraTab,
    /// The tab before this one while it fades away, and how much of this one shows.
    before: Option<Vec<u32>>,
    shows: f32,
}

impl Chrome {
    fn key(shell: &Shell, live: &Live) -> String {
        let (w, h, scale) = (shell.width, shell.height, shell.scale);
        format!("{w}×{h}@{scale}·{}", live.key())
    }

    fn new(shell: &Shell, live: &Live, key: String) -> Chrome {
        let (w, h) = (shell.width as usize, shell.height as usize);
        let from = shell.sidebar().x as usize;
        let mut pixels = vec![live.colors.sidebar; w * h];
        let mut canvas = Canvas {
            buf: &mut pixels,
            w,
            h,
        };
        let mut buttons = Buttons::default();
        live.controls(&mut canvas, &shell.panel(), shell.scale, &mut buttons);
        Chrome {
            buttons,
            colors: live.colors,
            key,
            pixels: pixels
                .chunks(w)
                .flat_map(|row| &row[from..])
                .copied()
                .collect(),
            width: w - from,
            tab: live.tab,
            before: None,
            shows: 1.0,
        }
    }

    /// Keeps `slot` showing the panel as it is now.
    fn sync(slot: &mut Option<Chrome>, shell: &Shell, live: &Live) {
        let key = Chrome::key(shell, live);
        let stale = |kept: &Chrome| kept.colors != live.colors || kept.key != key;
        if slot.as_ref().is_some_and(|kept| !stale(kept)) {
            return;
        }
        let mut new = Chrome::new(shell, live, key);
        if let Some(old) = slot.take().filter(|o| o.pixels.len() == new.pixels.len()) {
            (new.before, new.shows) = if old.tab == new.tab {
                (old.before, old.shows)
            } else {
                (Some(old.pixels), 0.0)
            };
        }
        *slot = Some(new);
    }

    /// Copies the panel into the window with its left edge at `x`. `soon` is how much of the way to
    /// another tab goes by in this drawing. Returns whether the tabs still change.
    fn draw(&mut self, c: &mut Canvas, x: usize, soon: f32) -> bool {
        let moving = self.before.is_some() && Eyelid::ease(&mut self.shows, 1.0, soon);
        if !moving {
            self.before = None;
        }
        let wide = self.width.min(c.w.saturating_sub(x));
        let part = (self.shows * 256.0) as u32;
        for (y, row) in c.buf.chunks_exact_mut(c.w).enumerate() {
            let Some(new) = self.pixels.get(y * self.width..(y + 1) * self.width) else {
                break;
            };
            let row = &mut row[x..x + wide];
            row.copy_from_slice(&new[..wide]);
            if let Some(old) = &self.before {
                for (p, &old) in row.iter_mut().zip(&old[y * self.width..]) {
                    *p = lerp(old, *p, part);
                }
            }
        }
        moving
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
            live: false,
            tray_update: (text.tray_check_update.into(), true),
            banner: BannerLayout::default(),
            cursor: None,
            banner_hover: None,
            banner_pressed: None,
            chrome: None,
            notice: None,
            lens: None,
            modifiers: ModifiersState::empty(),
            eyelid: Eyelid::new(),
            waiting: None,
            help: false,
            said: String::new(),
            lost: None,
            had_picture: false,
            dark: false,
            cursor_icon: std::cell::Cell::new(CursorIcon::Default),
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
        self.palette.unwrap_or_else(|| Palette::akuku(self.dark))
    }

    /// How long the window says that it looks for a phone it just lost, before it shows the code.
    const LOOKS: Duration = Duration::from_secs(8);

    fn idle(&self) -> Idle {
        let s = &self.shared;
        let t = self.text;
        let fast = s.fast();
        let mut idle = Idle::new(t);
        let wait = |idle: &mut Idle| {
            idle.mood = Mood::Wait;
            idle.slogan = t.lid_almost;
            idle.status = t.status_connecting;
        };
        match (&fast, s.link(), s.usb()) {
            (Fast::Starting | Fast::On, _, _) => {
                wait(&mut idle);
                idle.title = t.idle_starting_usb.into();
            }
            (Fast::Failed(e), Link::Usb | Link::Wifi | Link::Cable, _) => {
                // The camera the app starts for itself is what failed, so the board shows up and the
                // code stays: Wi-Fi is the other way in.
                idle.status = t.status_check_setup;
                idle.statuses = vec![
                    Status::works(t.idle_phone_connected_path(Idle::path(s.link()))),
                    Status::fails(t.idle_usb_unavailable_err(e)),
                ];
                idle.notes = vec![t.scan_wifi_title.into(), t.scan_wifi_instead_note.into()];
                idle.fault = Some(Fault::new(t.fault_usb_headline, t.usb_error(e)));
            }
            (_, Link::Usb | Link::Wifi | Link::Cable, _) => {
                wait(&mut idle);
                idle.title = t.idle_phone_connected.into();
                idle.notes = vec![t.idle_waiting_video.into()];
            }
            _ if self.lost.is_some_and(|t| t.elapsed() < Self::LOOKS) => {
                idle.mood = Mood::Wait;
                idle.slogan = t.lid_search;
                idle.notes = vec![t.lid_others_covered.into()];
            }
            _ if self.iphone.is_some() => {
                idle.status = t.status_hotspot;
                idle.title = t.scan_hotspot_title.into();
                idle.notes = [
                    t.scan_hotspot_note,
                    t.scan_hotspot_keep,
                    t.keep_iphone_cable,
                ]
                .map(String::from)
                .into();
            }
            (_, _, UsbState::NoAdb) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.notes = vec![t.idle_install_adb.into()];
            }
            (_, _, UsbState::NoDebugging) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.notes = vec![t.idle_enable_usb_debug.into()];
            }
            (_, _, UsbState::Unauthorized) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.warn = true;
                idle.notes = vec![t.idle_confirm_usb_debug.into()];
            }
            (_, _, UsbState::Ready) => {
                idle.title = t.idle_phone_plugged_in.into();
                idle.notes = vec![t.idle_turn_on_camera_page.into()];
            }
            (Fast::Failed(e), _, _) => {
                idle.title = t.idle_connect_phone.into();
                idle.warn = true;
                idle.notes = vec![t.idle_usb_unavailable_err(e)];
            }
            _ if self.qr.is_some() => {
                idle.plain = true;
                idle.status = "";
            }
            _ => idle.title = t.idle_connect_phone.into(),
        }
        idle.other = s.usb() == UsbState::Absent
            && s.link() == Link::None
            && self.iphone.is_none()
            && !matches!(fast, Fast::Starting | Fast::On);
        idle.help = self.help && idle.mood == Mood::Scan;
        idle.device = self.device_line();
        // No system camera means the picture only lives in this window. That is a failure the app
        // can see, but a failed USB camera is the more useful thing to say, so it keeps the board.
        if idle.device.is_none() && idle.fault.is_none() {
            let (reason, step) = t.no_camera(s.no_camera());
            idle.fault = Some(Fault::new(reason, step));
            idle.status = t.status_check_setup;
        }
        if idle.mood == Mood::Scan && self.qr.is_none() && self.iphone.is_none() {
            idle.slogan = "";
        }
        idle
    }

    /// Remembers when a picture went away, because that is not the same as never having had one.
    fn track_picture(&mut self, has: bool) {
        if has {
            self.lost = None;
        } else if self.had_picture {
            self.lost = Some(Instant::now());
        }
        self.had_picture = has;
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

    /// The camera the picture also goes to, when the system has one.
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

    /// What to do in the call, unless the background blur has a problem that others can see.
    fn headline_on_air(&self) -> &'static str {
        match self.shared.blur_trouble() {
            Some(Trouble::Slow) => self.text.headline_blur_slow,
            Some(Trouble::Failed) => self.text.headline_blur_failed,
            None => self.text.headline_choose_akuku,
        }
    }

    /// The sidebar while the picture is coming through, built from what the app really knows.
    fn live(&self) -> Live {
        let s = &self.shared;
        let t = self.text;
        let mut rows = Vec::new();
        if let Some(info) = s.camera() {
            rows.push((t.row_phone, t.camera_info(&info)));
        }
        rows.push((t.row_connection, self.connection_line()));
        let camera = self.camera_row();
        let headline = if camera.is_none() {
            t.headline_preview_only
        } else if s.paused() {
            t.headline_covered
        } else {
            self.headline_on_air()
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
            controls: s.controls(),
            size_refused: s.size_refused(),
            framing: s.framing(),
            blur: s.blur(),
            blur_trouble: s.blur_trouble(),
            tab: self.tab,
            hover: self.camera_hover.clone(),
            drag: self.slider_drag(),
            rows,
            colors: self.colors(),
            headline,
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

    /// The picture size and the frame rate. Only values the app knows: the resolution when the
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

    /// The setting the phone reported for `key`, when the computer may change it.
    fn phone_setting<'a>(controls: &'a str, key: &str) -> Option<&'a str> {
        controls
            .split(';')
            .find_map(|part| part.strip_prefix(key)?.strip_prefix('='))
    }

    /// What the window shows around the picture.
    fn facts(&self) -> Facts {
        let s = &self.shared;
        let t = self.text;
        let (id, controls) = s.controls();
        let get = |key: &str| Self::phone_setting(&controls, key);
        let place = |key: &str| {
            let at = get(&format!("@{key}"))?.parse::<u16>().ok()?;
            Some(f32::from(at.min(10000)) / 10000.0)
        };
        let ask = |command: &str| {
            let command = format!("adjust:{command}");
            Some(Action::Click(CameraAction::Adjust(id, command)))
        };
        let mut knobs = Vec::new();
        let mut add = |tool, label: String, on, action| {
            knobs.push(Knob {
                tool,
                label,
                on,
                action,
            });
        };
        if let Some(lens) = get("lens") {
            let label = t.control_value("lens", lens, true);
            add(Tool::Lens, label, true, ask("lens:+"));
        }
        let framing = Some(Action::Click(CameraAction::Framing));
        add(Tool::Framing, t.lid_framing.into(), s.framing(), framing);
        let blur = Some(Action::Click(CameraAction::Blur));
        add(Tool::Blur, t.lid_blur.into(), s.blur(), blur);
        if let Some(flip) = get("flip") {
            let on = flip == "Mirror";
            let way = if on { "flip:-" } else { "flip:+" };
            add(Tool::Mirror, t.val_mirror.into(), on, ask(way));
        }
        for (tool, key) in [
            (Tool::Light, "exposureCompensation"),
            (Tool::Light, "brightness"),
            (Tool::Zoom, "zoom"),
        ] {
            let (Some(value), Some(at)) = (get(key), place(key)) else {
                continue;
            };
            let label = match tool {
                Tool::Zoom => format!("{} {value}", t.ctl_zoom),
                _ => t.lid_light.into(),
            };
            add(tool, label, true, Some(Action::Slide(id, key, at)));
        }
        // One slider for the light is enough. The panel has both.
        let mut lights = 0;
        knobs.retain(|k| {
            lights += u32::from(k.tool == Tool::Light);
            k.tool != Tool::Light || lights == 1
        });
        // The computer can only mute. The phone turns the microphone on.
        let mic = s.mic();
        let label = if mic { t.lid_heard } else { t.lid_muted };
        let action = if mic { ask("mic:+") } else { None };
        knobs.push(Knob {
            tool: Tool::Mic,
            label: label.into(),
            on: mic,
            action,
        });
        let camera = self.has_camera();
        let technical = self.technical_line();
        Facts {
            camera,
            mic,
            stalled: s.stalled(),
            knobs,
            headline: if camera {
                self.headline_on_air()
            } else {
                t.headline_preview_only
            },
            detail: format!("{technical} · {}", self.connection_line()),
            technical,
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn has_camera(&self) -> bool {
        self.shared.camera_device().is_some()
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn has_camera(&self) -> bool {
        false
    }

    fn draw(&mut self) {
        self.sync_mini();
        if self.shared.frame().is_none() {
            // Not in `paint`, which runs without the window.
            self.exit_mini();
        }
        let Some((window, mut surface)) = self.window.take() else {
            return;
        };
        self.dark = window.theme() == Some(Theme::Dark);
        let size = window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
            && surface.resize(w, h).is_ok()
            && let Ok(mut buffer) = surface.buffer_mut()
        {
            let mut canvas = Canvas {
                buf: &mut buffer,
                w: size.width as usize,
                h: size.height as usize,
            };
            let fullscreen = window.fullscreen().is_some();
            let moving = self.paint(&mut canvas, window.scale_factor() as f32, fullscreen);
            // The next redraw waits for the screen, so the animation is smooth and never spins.
            window.pre_present_notify();
            let _ = buffer.present();
            if moving {
                window.request_redraw();
            }
        }
        self.window = Some((window, surface));
        self.sync_hover();
        self.sync_cursor();
    }

    /// Draws the whole window. Returns whether something still moves.
    fn paint(&mut self, c: &mut Canvas, scale: f32, fullscreen: bool) -> bool {
        let frame = self.shared.frame();
        self.track_picture(frame.is_some());
        if frame.is_none() {
            self.panel_open = false;
            self.eyelid.pull = None;
            let mut idle = self.idle();
            let says = idle.says();
            self.help &= idle.mood == Mood::Scan && (says.is_empty() || says == self.said);
            idle.help = self.help;
            self.said = says;
            self.waiting = Some(idle);
        } else {
            self.help = false;
            if !self.eyelid.leaves_idle() {
                self.waiting = None;
            }
        }
        // A nick field that went out of sight keeps what was typed and lets go of the keys.
        if self.nick_edit.is_some() && !self.nick_field_shown() {
            self.finish_nick(true);
        }
        let lid = self.shared.lid();
        let shell = Shell::new(c.w as f32, c.h as f32, scale);
        let room = !self.mini.hides_live_chrome(&shell, fullscreen);
        let panel = self.panel_open && room;
        let out = self.eyelid.slide(panel, (shell.width, shell.height, scale));
        // While it slides away it still takes clicks, where it shows.
        self.camera_visible = out > 0.0;
        if !panel || self.tab != CameraTab::Tag || lid == Lid::Shut {
            self.shared.tag.stop_learning();
        }
        let aspect = frame.as_ref().map_or(16.0 / 9.0, |f| {
            f.width.max(1) as f32 / f.height.max(1) as f32
        });
        let stage = Stage::new(shell.width, shell.height, scale, aspect, out);
        let facts = self.facts();
        let lens = Self::phone_setting(&self.shared.controls().1, "lens").map(str::to_owned);
        if lens.is_some() && lens != self.lens {
            if self.lens.is_some() {
                self.activity = Instant::now();
            }
            self.lens = lens;
        }
        // Without a picture the panel leaves as it was.
        let live = (self.camera_visible && frame.is_some()).then(|| self.live());
        let banner = self
            .shared
            .update_state()
            .banner(Updater::can_self_update(&self.shared), self.text)
            .filter(|_| frame.is_none());
        let wanted = banner.is_some();
        self.notice = banner.or(self.notice.take());
        let qr = self.iphone.as_ref().or(self.qr.as_ref()).map(|(_, qr)| qr);
        let now = Now {
            text: self.text,
            skin: Skin::new(&self.colors()),
            lid,
            live: frame.as_deref().map(|frame| (frame, &facts)),
            idle: self.waiting.as_ref().map(|idle| (idle, qr)),
            banner: self.notice.as_ref().map(|view| (view, wanted)),
            banner_hover: self.banner_hover,
            header: room || fullscreen && shell.live_chrome(),
            fullscreen,
            panel_open: panel,
            theme: self.theme_button(),
            hover: self.camera_hover.as_ref(),
            drag: self
                .slider_drag()
                .map(|(key, at)| (key, f32::from(at) / 10000.0)),
            cursor: self.cursor,
            activity: self.activity,
        };
        let (mut moving, layout) = self.eyelid.draw(c, &stage, &now);
        self.banner = layout;
        if let Some(live) = &live {
            if let (Some(scan), Some(frame)) = (&live.tag.learning, &frame)
                && live.tab == CameraTab::Tag
            {
                scan.draw(c, &self.eyelid.picture, frame, scale);
            }
            Chrome::sync(&mut self.chrome, &shell, live);
        }
        // A lid that is on its way needs the picture behind it, even from shut to shut.
        self.shared
            .set_lid_moving(frame.is_some() && (moving || self.eyelid.pull.is_some()));
        if let Some(chrome) = self.chrome.as_mut().filter(|_| out > 0.0) {
            moving |= chrome.draw(c, stage.w as usize, self.eyelid.soon());
        }
        moving || out != f32::from(u8::from(panel))
    }

    // Preview locally during capture, enqueue just one command on release.
    fn slider_drag(&self) -> Option<(&'static str, u16)> {
        let pressed = self.camera_pressed.as_ref()?;
        let key = pressed.slides()?;
        // The slider may have moved with the panel since it was pressed.
        let (dx, now) = self
            .buttons()
            .find(|(_, _, a)| *a == pressed)
            .or_else(|| self.buttons().find(|(_, _, a)| a.slides() == Some(key)))
            .map(|(_, dx, a)| (dx, a))?;
        let &CameraAction::Slide(_, _, left, width) = now else {
            return None;
        };
        let fraction = ((self.cursor?.0 - left - dx) / width).clamp(0.0, 1.0);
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

    /// Everything of the camera one can click now, in the panel and on the stage: where it is, and
    /// how far to the right of its place in the open panel.
    fn buttons(&self) -> impl Iterator<Item = (Rect, f32, &CameraAction)> {
        let panel = self.chrome.as_ref().filter(|_| self.camera_visible);
        let dx = self.eyelid.panel_away();
        let panel = panel.into_iter().flat_map(|chrome| {
            // Until the other tab is the one to see, only the tabs and the way out are where they seem.
            let seen = chrome.before.is_none() || chrome.shows > 0.5;
            let buttons = chrome.buttons.0.iter();
            buttons.filter(move |(_, a)| {
                seen || matches!(a, CameraAction::Tab(_) | CameraAction::Close)
            })
        });
        let panel = panel.map(move |(r, a)| (Rect { x: r.x + dx, ..*r }, dx, a));
        panel.chain(self.eyelid.buttons.0.iter().map(|(r, a)| (*r, 0.0, a)))
    }

    fn camera_hit(&self) -> Option<CameraAction> {
        let (x, y) = self.cursor?;
        self.buttons()
            .find(|(rect, ..)| rect.contains(x, y))
            .map(|(.., action)| action.clone())
    }

    fn theme_hit(&self) -> bool {
        self.cursor
            .zip(self.eyelid.theme)
            .is_some_and(|((x, y), r)| r.contains(x, y))
    }

    /// Notices what is under the mouse now. The next drawing shows it.
    fn sync_hover(&mut self) {
        let camera = self.camera_hit();
        let hit = self.cursor.and_then(|(x, y)| self.banner.hit(x, y));
        let theme = self.theme_hit();
        if hit != self.banner_hover || camera != self.camera_hover || theme != self.theme_hover {
            self.camera_hover = camera;
            self.banner_hover = hit;
            self.theme_hover = theme;
            if let Some((window, _)) = &self.window {
                window.request_redraw();
            }
        }
    }

    fn sync_cursor(&self) {
        let Some((window, _)) = &self.window else {
            return;
        };
        let icon = if self.eyelid.pull.as_ref().is_some_and(|p| p.moved) {
            CursorIcon::Grabbing
        } else if self.banner_hover.is_some() || self.camera_hover.is_some() || self.theme_hover {
            CursorIcon::Pointer
        } else if self.eyelid.on_pill(self.cursor) {
            CursorIcon::Grab
        } else {
            CursorIcon::Default
        };
        if self.cursor_icon.replace(icon) != icon {
            window.set_cursor(icon);
        }
    }

    /// The mouse or the focus is gone: a slider keeps its value, and the lid stays with what others
    /// see now.
    fn let_go_mouse(&mut self) {
        self.eyelid.pull = None;
        self.camera_pressed = None;
        self.banner_pressed = None;
        self.theme_pressed = false;
        if let Some((window, _)) = &self.window {
            window.request_redraw();
        }
    }

    /// The mouse moved while it holds the lid.
    fn drag_lid(&mut self, y: f32) {
        let Some((window, _)) = &self.window else {
            return;
        };
        let (height, scale) = (
            window.inner_size().height as f32,
            window.scale_factor() as f32,
        );
        let Some(pull) = self.eyelid.pull.as_mut() else {
            return;
        };
        if !pull.follow(y, height, scale) {
            return;
        }
        let over = pull.over();
        // The picture needs to be there as soon as the lid moves.
        self.shared.set_lid_moving(true);
        // Covering cannot wait for the hand: others lose the picture as the lid comes down.
        if self.shared.lid() == Lid::Open && over != Lid::Open {
            self.shared.set_lid(Lid::Peek);
            self.refresh();
        }
    }

    /// The mouse let the lid go, or clicked the pill.
    fn let_go_lid(&mut self, pull: &Pull) {
        let scale = self
            .window
            .as_ref()
            .map_or(1.0, |(w, _)| w.scale_factor() as f32);
        if pull.moved {
            self.shared.let_go_lid(pull.let_go(scale), pull.covers);
        } else if pull.on_pill && self.eyelid.on_pill(self.cursor) {
            let to = self.shared.lid().pressed();
            self.shared.let_go_lid(to, pull.covers);
        }
        self.refresh();
    }

    /// Whether a key moved the lid. Space goes one step up, and shuts an open lid at once.
    fn lid_key(&mut self, key: &Key) -> bool {
        if self.shared.frame().is_none() || !Self::plain_letter(self.modifiers) {
            return false;
        }
        let lid = self.shared.lid();
        let to = match key {
            Key::Named(NamedKey::Space) => lid.pressed(),
            Key::Named(NamedKey::ArrowUp) => lid.step(true),
            Key::Named(NamedKey::ArrowDown) => lid.step(false),
            _ => return false,
        };
        self.eyelid.pull = None;
        self.shared.set_lid(to);
        true
    }

    /// Whether a key opened or closed the help. Escape only closes it.
    fn help_key(&mut self, key: &Key) -> bool {
        let shows = self.shared.frame().is_none() && self.idle().mood == Mood::Scan;
        if !shows || !Self::plain_letter(self.modifiers) {
            return false;
        }
        self.help = match key {
            Key::Named(NamedKey::F1) => !self.help,
            Key::Character(c) if c.eq_ignore_ascii_case("h") || c == "?" => !self.help,
            Key::Named(NamedKey::Escape) if self.help => false,
            _ => return false,
        };
        true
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

/// The update notice, an ink pill between `left` and `right`. Returns its clickable rectangles.
fn draw_banner(
    c: &mut Canvas,
    y: f32,
    left: f32,
    right: f32,
    scale: f32,
    view: &BannerView,
    hovered: Option<BannerHit>,
) -> BannerLayout {
    let fonts = draw::fonts();
    let size = 13.5 * scale;
    let btn_size = 12.5 * scale;
    let room = right - left;
    let (pad_l, dot) = (14.0 * scale, 4.0 * scale);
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
        .filter(|_| btn_w.is_none() && room >= 360.0 * scale)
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

    let max_text = room - pad_l - pad_r - 2.0 * dot - gap - controls_w;
    if max_text < 40.0 * scale {
        return BannerLayout::default();
    }
    let text = draw::ellipsize(&fonts.regular, size, &view.text, max_text);
    let text_w = draw::measure(&fonts.regular, size, &text);
    let width = pad_l + 2.0 * dot + gap + text_w + controls_w + pad_r;
    let x = left + (room - width) / 2.0;
    let mid = y + height / 2.0;

    let dot_color = if view.alarm { RED } else { YELLOW };
    c.round_rect(x, y, width, height, height / 2.0, (INK, 1.0));
    c.circle(x + pad_l + dot, mid, dot, (dot_color, 1.0));
    let baseline = mid + size * 0.36;
    let text_x = x + pad_l + 2.0 * dot + gap;
    c.text(&fonts.regular, size, text_x, baseline, (WHITE, 1.0), &text);

    let mut cursor_x = text_x + text_w;
    if let (Some(pw), Some(progress)) = (progress_w, view.progress) {
        cursor_x += gap;
        let bar_h = 6.0 * scale;
        let bar_y = mid - bar_h / 2.0;
        c.round_rect(cursor_x, bar_y, pw, bar_h, bar_h / 2.0, (WHITE, 0.2));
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
            (_, true) => WHITE,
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
            c.round_rect(
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                dismiss_d / 2.0,
                (WHITE, 0.2),
            );
        }
        let x_size = 14.0 * scale;
        let x_w = draw::measure(&fonts.bold, x_size, "×");
        c.text(
            &fonts.bold,
            x_size,
            rect.x + (dismiss_d - x_w) / 2.0,
            mid + x_size * 0.34,
            (WHITE, 0.8),
            "×",
        );
        dismiss = Some(rect);
    }

    BannerLayout { primary, dismiss }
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
                let (x, y) = (position.x as f32, position.y as f32);
                self.cursor = Some((x, y));
                self.activity = Instant::now();
                self.drag_lid(y);
                self.sync_hover();
                self.sync_cursor();
                // A mouse can report far more often than the screen draws.
                if self.eyelid.since_drawn() > Duration::from_millis(12)
                    && let Some((window, _)) = &self.window
                {
                    window.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = None;
                self.let_go_mouse();
                self.sync_hover();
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
                    self.activity = Instant::now();
                    let taken = self.camera_pressed.is_some() || self.theme_pressed;
                    let stage = self.eyelid.stage_width();
                    if let Some((_, y)) = self.cursor.filter(|(x, _)| *x < stage && !taken)
                        && self.shared.frame().is_some()
                    {
                        // Before the lid, so a lock between the two counts.
                        let covers = self.shared.covers();
                        self.eyelid.pull = Some(Pull::new(
                            self.shared.lid(),
                            covers,
                            y,
                            self.eyelid.on_pill(self.cursor),
                        ));
                    }
                }
                ElementState::Released => {
                    if let Some(pull) = self.eyelid.pull.take() {
                        self.let_go_lid(&pull);
                    }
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
                            CameraAction::Help => self.help = !self.help,
                            CameraAction::Toggle => self.panel_open = !self.panel_open,
                            CameraAction::Close => self.panel_open = false,
                            CameraAction::Mini => self.mini(),
                            CameraAction::Fullscreen => {
                                if let Some((window, _)) = &self.window {
                                    let on = window.fullscreen().is_none();
                                    let full = on.then_some(Fullscreen::Borderless(None));
                                    window.set_fullscreen(full);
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
                self.let_go_mouse();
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
                if self.lid_key(&logical_key) || self.help_key(&logical_key) {
                    return self.refresh();
                }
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
    use crate::i18n;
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
        // Each picture is the window at rest: the first drawing of a new size starts where it ends.
        let shot = |app: &mut App, w: usize, h: usize| -> Vec<u32> {
            let mut buf = vec![INK; w * h];
            app.eyelid = Eyelid::new();
            app.chrome = None;
            app.lost = None;
            app.had_picture = false;
            app.activity = Instant::now();
            app.eyelid.rest(shared.frame().is_none());
            let mut canvas = Canvas {
                buf: &mut buf,
                w,
                h,
            };
            app.paint(&mut canvas, 1.0, false);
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
            save(name, &shot(&mut app, w, h), w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        for lang in ["en", "pl", "es", "ja"] {
            app.text = LangChoice::parse(lang).resolve().text();
            for (size, w, h) in [
                ("wide", 960, 540),
                ("tall", 917, 1032),
                ("portrait", 360, 600),
                ("small", 480, 360),
                ("half", 700, 620),
            ] {
                for help in [false, true] {
                    app.help = help;
                    let page = if help { "help" } else { "start" };
                    save(
                        &format!("{page}-{lang}-{size}"),
                        &shot(&mut app, w, h),
                        w,
                        h,
                    );
                }
            }
        }
        app.help = false;
        app.text = LangChoice::En.resolve().text();
        let v060 = Version::parse("0.6.0").unwrap();
        for (name, state, w, h) in [
            (
                "update-wide",
                UpdateState::Available(v060.clone()),
                960,
                540,
            ),
            (
                "update-tall",
                UpdateState::Available(v060.clone()),
                917,
                1032,
            ),
            (
                "update-small",
                UpdateState::Available(v060.clone()),
                480,
                360,
            ),
            (
                "update-downloading",
                UpdateState::Downloading {
                    version: v060.clone(),
                    done: 21,
                    total: Some(50),
                },
                960,
                540,
            ),
            (
                "update-failed",
                UpdateState::Failed {
                    version: Some(v060),
                    reason: "could not reach download server".into(),
                },
                960,
                540,
            ),
        ] {
            shared.set_update_state(state);
            save(name, &shot(&mut app, w, h), w, h);
        }
        shared.set_update_state(UpdateState::Idle);
        // The two failures the window really sees: the USB camera not starting, and no system
        // camera to hand the picture to.
        let session = shared.connect(Link::Usb);
        shared.set_fast(Fast::Failed(
            "scrcpy: could not start the server on the phone".into(),
        ));
        for (name, w, h) in [("error-fast", 960, 540), ("error-fast-small", 480, 360)] {
            save(name, &shot(&mut app, w, h), w, h);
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
                save(name, &shot(&mut app, w, h), w, h);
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
        save("iphone-hotspot", &shot(&mut app, w, h), w, h);
        shared.set_iphone_link(None);
        app.sync_codes();
        let session = shared.connect(Link::Wifi);
        for (name, w, h) in [("connecting", 960, 540), ("connecting-small", 480, 360)] {
            save(name, &shot(&mut app, w, h), w, h);
        }
        shared.set_fps(30);
        shared.set_camera(Some("back camera 1920×1080 · H.264".into()));
        shared.set_controls(session, "lens=Main;size=1080p;rate=30 fps;mic=On;rotate=0°;flip=Mirror;zoom=2.0×;exposureCompensation=+0.5;brightness=+12;focusMode=Auto;@zoom=2500;@exposureCompensation=6250;@brightness=8000");
        shared.set_mic(true);
        shared.set_frame(Some(Arc::new(photo())));
        shared.tag.set_nick("Mikołaj");
        for (state, lid) in [
            ("shut", Lid::Shut),
            ("peek", Lid::Peek),
            ("open", Lid::Open),
        ] {
            shared.set_lid(lid);
            for (size, w, h) in [
                ("wide", 960, 540),
                ("large", 1920, 1080),
                ("half", 700, 620),
                ("tall", 500, 900),
                ("short", 760, 300),
                ("small", 480, 360),
                ("mini", 384, 216),
            ] {
                save(&format!("{state}-{size}"), &shot(&mut app, w, h), w, h);
            }
            for (tab, name) in [
                (CameraTab::Stream, "stream"),
                (CameraTab::Image, "image"),
                (CameraTab::Info, "info"),
                (CameraTab::Tag, "tag"),
            ] {
                app.panel_open = true;
                app.tab = tab;
                save(
                    &format!("{state}-panel-{name}"),
                    &shot(&mut app, 960, 540),
                    960,
                    540,
                );
            }
            app.panel_open = false;
        }
        // The names under the icons, one shot for each control under the mouse.
        shared.set_lid(Lid::Peek);
        for lang in ["en", "pl", "es", "ja"] {
            app.text = LangChoice::parse(lang).resolve().text();
            for (size, w, h) in [("half", 620, 500), ("tall", 500, 900)] {
                shot(&mut app, w, h);
                for (i, (r, _)) in app.eyelid.buttons.0.clone().iter().enumerate() {
                    if r.y < 50.0 {
                        continue;
                    }
                    app.cursor = Some((r.x + 9.0, r.y + 9.0));
                    let mut buf = Vec::new();
                    for _ in 0..40 {
                        app.eyelid.wait(16);
                        buf = paint(&mut app, w, h, false).0;
                    }
                    save(&format!("name-{lang}-{size}-{i}"), &buf, w, h);
                }
                app.cursor = None;
            }
        }
        for (w, h) in [(1280, 720), (1920, 1080), (3840, 2160), (720, 1280)] {
            save(&format!("cover-{w}x{h}"), &Eyelid::still(w, h), w, h);
        }
    }

    /// A still picture with something at every edge: a face-like blob and four corner patches.
    fn photo() -> Frame {
        let path = std::env::var_os("AKUKU_SCREENSHOT_PHOTO");
        let (fw, fh) = (1280usize, 720usize);
        if let Some(raw) = path.and_then(|p| std::fs::read(p).ok()) {
            // Raw 1280×720 RGB.
            return Frame {
                width: fw as u32,
                height: fh as u32,
                pixels: raw
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .map(|p| u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]))
                    .collect(),
            };
        }
        let pixels = (0..fw * fh).map(|i| {
            let (x, y) = ((i % fw) as f32, (i / fw) as f32);
            if (x - 640.0).hypot(y - 330.0) < 190.0 {
                0xc9_8b_62
            } else if x.min(fw as f32 - x) < 90.0 && y.min(fh as f32 - y) < 90.0 {
                0x2f_5d_9e
            } else {
                0x7f_a8_a0
            }
        });
        Frame {
            width: fw as u32,
            height: fh as u32,
            pixels: pixels.collect(),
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
        #[cfg(any(target_os = "linux", windows))]
        for s in [&shared, &bare] {
            s.set_camera_device(Some("/dev/video10".into()));
        }
        let mut app = App::new(shared.clone(), None, None);
        let mut no_link = App::new(bare.clone(), None, None);
        for app in [&mut app, &mut no_link] {
            app.palette = Some(Palette::akuku(false));
        }
        // A QR code is rows of lid and ink modules: count lid-to-ink edges.
        let edges = |buf: &[u32]| {
            buf.windows(2)
                .filter(|p| p[0] == GOLD && p[1] == INK)
                .count()
        };
        let update = UpdateState::Available(Version::parse("0.6.0").unwrap());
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
                for state in [UpdateState::Idle, update.clone()] {
                    shared.set_update_state(state.clone());
                    bare.set_update_state(state.clone());
                    let draw = |app: &mut App| {
                        let mut buf = vec![0; w * h];
                        let mut canvas = Canvas {
                            buf: &mut buf,
                            w,
                            h,
                        };
                        app.paint(&mut canvas, 1.0, false);
                        buf
                    };
                    let with = draw(&mut app);
                    let code = edges(&with).saturating_sub(edges(&draw(&mut no_link)));
                    assert!(
                        code > 320,
                        "{usb:?} {w}x{h} {state:?}: no QR code drawn ({code} module edges)"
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
        assert_eq!(idle.mood, Mood::Scan, "Wi-Fi is the other way in");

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

    /// A window with a picture, as it looks when nothing moves.
    fn with_picture(lid: Lid) -> App {
        let shared = Arc::new(Shared::new("code".into(), None));
        shared.connect(Link::Wifi);
        shared.set_frame(Some(Arc::new(photo())));
        shared.set_lid(lid);
        let mut app = App::new(shared, None, None);
        app.eyelid.rest(false);
        app
    }

    /// Returns the window and whether something still moves.
    fn paint(app: &mut App, w: usize, h: usize, fullscreen: bool) -> (Vec<u32>, bool) {
        let mut buf = vec![0; w * h];
        let mut canvas = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        let moving = app.paint(&mut canvas, 1.0, fullscreen);
        (buf, moving)
    }

    #[test]
    fn the_panel_slides_with_the_picture_and_turns_back_without_a_jump() {
        const W: usize = 960;
        for lid in [Lid::Shut, Lid::Peek, Lid::Open] {
            let mut app = with_picture(lid);
            paint(&mut app, W, 540, false);
            let place = |app: &App| (app.eyelid.stage_width(), app.eyelid.picture.w);
            let (home, mut last) = (place(&app), place(&app));
            let mut edges = Vec::new();
            // Out, back before it got there, out again and at last away.
            for (open, frames) in [(true, 9), (false, 4), (true, 200), (false, 200)] {
                app.panel_open = open;
                for _ in 0..frames {
                    app.eyelid.wait(16);
                    let (buf, moving) = paint(&mut app, W, 540, false);
                    let now = place(&app);
                    let jump = (now.0 - last.0).abs().max((now.1 - last.1).abs());
                    assert!(jump < 60.0, "{lid:?}: {jump} pixels at once");
                    let edge = now.0 as usize;
                    if edge < W {
                        let panel = app.colors().sidebar;
                        assert_eq!((buf[edge], buf[W - 1]), (panel, panel), "no gap");
                        // A click lands on what shows there.
                        let close = app.buttons().find(|(.., a)| **a == CameraAction::Close);
                        let r = close.expect("the panel's own button").0;
                        assert_eq!((r.right() - now.0).round(), 316.0);
                        if r.right() < W as f32 {
                            app.cursor = Some((r.x + 5.0, r.y + 5.0));
                            assert_eq!(app.camera_hit(), Some(CameraAction::Close));
                            app.cursor = None;
                        }
                    }
                    last = now;
                    edges.push(edge);
                    if !moving {
                        break;
                    }
                }
            }
            assert!(edges[8] > 620 && edges[8] < 900, "half way: {}", edges[8]);
            assert!(edges.contains(&620), "all the way out");
            assert_eq!(place(&app), home, "nothing is left of the panel");
            assert!(app.buttons().all(|(.., a)| *a != CameraAction::Close));
        }
    }

    #[test]
    fn icons_say_their_name_beside_the_picture() {
        for lang in ["en", "pl", "es", "ja"] {
            for (w, h) in [(620, 500), (620, 352), (440, 460), (500, 900)] {
                let mut app = with_picture(Lid::Peek);
                app.text = LangChoice::parse(lang).resolve().text();
                let (id, _) = app.shared.controls();
                let shared = app.shared.clone();
                let controls = |lens: &str| {
                    let rest = "flip=Off;zoom=2.0×;brightness=+12;@zoom=2500;@brightness=8000";
                    shared.set_controls(id, &format!("lens={lens};{rest}"));
                };
                controls("Main");
                let plain = paint(&mut app, w, h, false).0;
                let changed = |a: &[u32], b: &[u32]| -> Vec<(f32, f32)> {
                    let other = a.iter().zip(b).enumerate().filter(|(_, (a, b))| a != b);
                    other
                        .map(|(i, _)| ((i % w) as f32, (i / w) as f32))
                        .collect()
                };
                let icons: Vec<Rect> = app
                    .buttons()
                    .map(|(r, ..)| r)
                    .filter(|r| r.y > 50.0)
                    .collect();
                // The narrowest row has room for one slider only.
                let all = if w == 440 { 5 } else { 6 };
                assert_eq!(icons.len(), all, "{lang} {w}x{h}");
                for (i, r) in icons.iter().enumerate() {
                    app.cursor = Some((r.x + 9.0, r.y + 9.0));
                    let mut buf = Vec::new();
                    for _ in 0..60 {
                        app.eyelid.wait(16);
                        buf = paint(&mut app, w, h, false).0;
                    }
                    let name = changed(&plain, &buf);
                    // The first three always say theirs: nobody guesses them.
                    assert_eq!(name.is_empty(), i < 3, "{lang} {w}x{h}: icon {i}");
                    let picture = app.eyelid.picture;
                    for (x, y) in name {
                        assert!(!picture.contains(x, y), "{lang} {w}x{h}: over the picture");
                        assert!(y > r.bottom() && y < h as f32 - 1.0, "under its icon");
                    }
                }
                app.cursor = None;
                for _ in 0..60 {
                    app.eyelid.wait(16);
                    paint(&mut app, w, h, false);
                }
                controls("Telephoto");
                let other = paint(&mut app, w, h, false).0;
                let name = changed(&plain, &other);
                assert!(!name.is_empty(), "another lens has another name");
                let r = icons[0];
                assert!(name.iter().all(|&(_, y)| y > r.bottom()));
            }
        }
    }

    #[test]
    fn no_name_stands_on_an_open_picture() {
        let mut app = with_picture(Lid::Open);
        let (id, _) = app.shared.controls();
        let mut with_lens = |lens: &str| {
            app.shared
                .set_controls(id, &format!("lens={lens};flip=Off"));
            let mut buf = Vec::new();
            for _ in 0..60 {
                app.eyelid.wait(16);
                buf = paint(&mut app, 620, 500, false).0;
            }
            assert!(app.buttons().any(|(r, ..)| r.y > 50.0), "the icons show");
            buf
        };
        assert!(with_lens("Main") == with_lens("Telephoto"));
    }

    #[test]
    fn a_click_during_a_change_of_tabs_hits_only_what_shows() {
        let mut app = with_picture(Lid::Open);
        let (id, _) = app.shared.controls();
        app.shared.set_controls(id, "lens=Main;size=720p;rate=30");
        app.panel_open = true;
        paint(&mut app, 960, 540, false);
        let tabs = |app: &App| {
            // The panel is 340 wide, and its own button stays where it is too.
            let panel = app.buttons().filter(|(r, ..)| r.x > 620.0);
            let fixed = |a: &CameraAction| matches!(a, CameraAction::Tab(_) | CameraAction::Close);
            let (fixed, rest): (Vec<_>, Vec<_>) = panel.partition(|(.., a)| fixed(a));
            (fixed.len(), rest.len())
        };
        let before = tabs(&app);
        assert!(before.0 > 1 && before.1 > 0, "{before:?}");
        app.tab = CameraTab::Tag;
        paint(&mut app, 960, 540, false);
        assert_eq!(tabs(&app), (before.0, 0), "the old tab still shows");
        for _ in 0..60 {
            app.eyelid.wait(16);
            paint(&mut app, 960, 540, false);
        }
        assert!(tabs(&app).1 > 0);
    }

    #[test]
    fn header_buttons_open_mini_full_screen_and_panel() {
        for lid in [Lid::Shut, Lid::Peek, Lid::Open] {
            for open in [false, true] {
                let mut app = with_picture(lid);
                app.panel_open = open;
                paint(&mut app, 960, 540, false);
                let mut header: Vec<_> = app
                    .eyelid
                    .buttons
                    .0
                    .iter()
                    .filter(|(r, _)| r.bottom() < 50.0)
                    .cloned()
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
                    "right to left, {lid:?}, panel {open}"
                );
                for (r, action) in header {
                    app.cursor = Some((r.x + r.w / 2.0, r.y + r.h / 2.0));
                    assert_eq!(app.camera_hit(), Some(action));
                }
                assert!(
                    app.eyelid.theme.is_some(),
                    "the theme button stays in reach"
                );
                let closes = app.buttons().any(|(.., a)| *a == CameraAction::Close);
                assert_eq!(closes, open, "the open panel closes with its own button");
            }
        }
        // Full screen has a way out, and the smallest window has only the pill.
        let mut app = with_picture(Lid::Peek);
        paint(&mut app, 1920, 1080, true);
        let has = |app: &App, action| app.eyelid.buttons.0.iter().any(|(_, a)| *a == action);
        assert!(has(&app, CameraAction::Fullscreen) && !has(&app, CameraAction::Toggle));
        paint(&mut app, 384, 216, false);
        assert!(app.eyelid.buttons.0.is_empty() && app.eyelid.tab.w > 0.0);
    }

    #[test]
    fn help_opens_with_a_key_or_a_click_and_ends_with_the_picture() {
        let help = |(_, a): &&(Rect, CameraAction)| *a == CameraAction::Help;
        let shared = Arc::new(Shared::new(
            "code".into(),
            Some(PageLink::Served {
                ip: Ipv4Addr::new(192, 0, 2, 20),
            }),
        ));
        let mut app = App::new(shared, None, None);
        for (w, h) in [(960, 540), (480, 360), (360, 600)] {
            app.eyelid = Eyelid::new();
            app.eyelid.rest(true);
            paint(&mut app, w, h, false);
            let button = app.eyelid.buttons.0.iter().find(help);
            let (r, _) = button.expect("a way to the help");
            let theme = app.eyelid.theme.as_ref().unwrap();
            assert!(r.right() < theme.x && r.bottom() < 46.0, "{w}x{h}");
            app.cursor = Some((r.x + r.w / 2.0, r.y + r.h / 2.0));
            assert_eq!(app.camera_hit(), Some(CameraAction::Help));
        }
        // A message moves the code over, and the button makes room for it.
        app.sync_codes();
        for usb in [UsbState::Absent, UsbState::Unauthorized] {
            app.shared.set_usb(usb, None);
            for (w, h) in [(960, 540), (480, 360), (320, 240), (360, 600)] {
                app.eyelid = Eyelid::new();
                app.eyelid.rest(true);
                paint(&mut app, w, h, false);
                let stage = Stage::new(w as f32, h as f32, 1.0, 16.0 / 9.0, 0.0);
                let skin = Skin::new(&Palette::akuku(false));
                let places = app.idle();
                let qr = app.qr.as_ref().map(|(_, qr)| qr);
                let places = places.start(&stage, &skin, qr, 46.0, 0.0, 0.0);
                let code = places.code.expect("a code to scan");
                let (r, _) = app.eyelid.buttons.0.iter().find(help).unwrap();
                let theme = app.eyelid.theme.as_ref().unwrap();
                let apart = r.right() <= code.x || r.x >= code.right() || r.bottom() <= code.y;
                assert!(apart, "{usb:?} {w}x{h}: {r:?} on {code:?}");
                assert!(r.right() < theme.x, "{usb:?} {w}x{h}: {r:?} on {theme:?}");
            }
        }
        app.shared.set_usb(UsbState::Absent, None);
        let escape = Key::Named(NamedKey::Escape);
        assert!(!app.help_key(&escape), "Escape still leaves full screen");
        for key in [
            Key::Character("h".into()),
            Key::Character("?".into()),
            Key::Named(NamedKey::F1),
        ] {
            assert!(app.help_key(&key) && app.idle().help, "{key:?} opens it");
            assert!(app.help_key(&key) && !app.idle().help, "{key:?} closes it");
        }
        let h = Key::Character("H".into());
        app.modifiers = ModifiersState::CONTROL;
        assert!(!app.help_key(&h) && !app.help);
        app.modifiers = ModifiersState::empty();
        assert!(app.help_key(&h) && app.help_key(&escape) && !app.help);
        // So does something new to say, which would not show under it in a small window.
        paint(&mut app, 480, 360, false);
        for usb in [UsbState::Unauthorized, UsbState::Ready] {
            assert!(app.help_key(&h));
            paint(&mut app, 480, 360, false);
            assert!(app.help, "nothing new was said");
            app.shared.set_usb(usb, None);
            paint(&mut app, 480, 360, false);
            assert!(!app.help, "{usb:?} is something to do");
        }
        app.shared.set_usb(UsbState::Absent, None);
        // The picture ends it, and then the keys belong to the picture.
        assert!(app.help_key(&h));
        app.shared.connect(Link::Wifi);
        app.shared.set_frame(Some(Arc::new(photo())));
        paint(&mut app, 960, 540, false);
        assert!(!app.help && !app.help_key(&h));
        app.eyelid.rest(false);
        paint(&mut app, 960, 540, false);
        assert!(!app.eyelid.buttons.0.iter().any(|b| help(&b)));
    }

    #[test]
    fn a_click_on_the_pill_begins_and_ends_there() {
        for (from_pill, locked, lid) in [
            (false, false, Lid::Peek),
            (true, false, Lid::Open),
            (true, true, Lid::Peek),
        ] {
            let mut app = with_picture(Lid::Peek);
            app.shared.start_covered();
            paint(&mut app, 960, 560, false);
            let pill = app.eyelid.tab;
            let on = Some((pill.x + pill.w / 2.0, pill.y + pill.h / 2.0));
            let beside = Some((pill.x - 20.0, pill.y + pill.h / 2.0));
            app.cursor = if from_pill { on } else { beside };
            let began = app.eyelid.on_pill(app.cursor);
            let pull = Pull::new(Lid::Peek, app.shared.covers(), pill.y, began);
            if locked {
                app.shared.phone_locked();
            }
            app.cursor = on;
            app.let_go_lid(&pull);
            assert_eq!(app.shared.lid(), lid, "locked: {locked}");
        }
    }

    #[test]
    fn space_peeks_first_and_covers_at_once() {
        let space = Key::Named(NamedKey::Space);
        let mut app = with_picture(Lid::Shut);
        for lid in [Lid::Peek, Lid::Open, Lid::Shut] {
            assert!(app.lid_key(&space));
            assert_eq!(app.shared.lid(), lid);
        }
        // A shortcut of the system is not a wish to be seen, and neither is a key with no picture.
        app.modifiers = ModifiersState::CONTROL;
        assert!(!app.lid_key(&space));
        app.modifiers = ModifiersState::empty();
        app.shared.set_frame(None);
        assert!(!app.lid_key(&space));
        assert_eq!(app.shared.lid(), Lid::Shut);
    }

    #[test]
    fn a_lost_picture_says_so_before_the_code_comes_back() {
        let mut app = with_picture(Lid::Peek);
        app.idle();
        paint(&mut app, 960, 540, false);
        app.shared.set_frame(None);
        app.shared.replace_token("new".into());
        paint(&mut app, 960, 540, false);
        assert_eq!(app.idle().slogan, app.text.lid_search);
        app.lost = Instant::now().checked_sub(App::LOOKS);
        assert_ne!(app.idle().slogan, app.text.lid_search);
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
        let v = Version::parse("0.6.0").unwrap();

        let available = UpdateState::Available(v.clone())
            .banner(true, &i18n::EN)
            .unwrap();
        let mut banner = |view| draw_banner(&mut canvas, 8.0, 200.0, 760.0, 1.0, view, None);
        let layout = banner(&available);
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
        let ok_layout = banner(&up_to_date);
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
        let busy = banner(&downloading);
        assert!(busy.primary.is_none());
        assert!(busy.dismiss.is_none());

        // On failure, both Retry and Dismiss buttons hit-test cleanly.
        let failed = UpdateState::Failed {
            version: Some(v),
            reason: "offline".into(),
        }
        .banner(true, &i18n::EN)
        .unwrap();
        let err = banner(&failed);
        let dismiss = err.dismiss.expect("failed banner has a dismiss button");
        assert_eq!(
            err.hit(dismiss.x + dismiss.w / 2.0, dismiss.y + dismiss.h / 2.0),
            Some(BannerHit::Dismiss)
        );
    }
}
