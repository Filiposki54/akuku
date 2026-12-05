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

use crate::draw::{self, Canvas, Paint};
use crate::shared::{Fast, Link, Shared, UsbState};
use crate::tray::{self, Step, Tray};
use crate::update::UpdateCheck;

// The brand palette: ink, white, concrete, graphite and yellow, nothing else.
const INK: u32 = 0x11_11_11;
const WHITE: u32 = 0xff_ff_ff;
const CONCRETE: u32 = 0xed_ed_eb;
const GRAPHITE: u32 = 0x5c_5c_5c;
const YELLOW: u32 = 0xff_c9_00;
const TILE_DOT: u32 = 0xe0_af_00;
/// Warnings are ink on a pale yellow chip, never red.
const NOTICE: u32 = 0xff_f4_cc;

// The live overlay keeps the colours it had; the picture is not part of the shell.
const TEXT: u32 = 0xe6_e4_ee;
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

    /// The card side at most `side` pixels that still holds whole modules.
    fn fitted(&self, side: usize) -> usize {
        (side / (self.size + 8)).max(1) * (self.size + 8)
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
    let side = qr.fitted(side);
    let module = side / (qr.size + 8);
    c.round_rect(x as f32, y as f32, side as f32, side as f32, (module * 2) as f32, (WHITE, 1.0));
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
                row[px..px + module].fill(INK);
            }
        }
    }
}

#[derive(Clone, Copy)]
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
}

/// The frame every screen shares: black header, yellow tile strip, dark preview area and a
/// white sidebar on the right. Narrow windows drop the sidebar and keep the whole width dark.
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
    const STRIP: f32 = 8.0;
    const SIDEBAR: f32 = 340.0;
    /// Narrower than this and the sidebar has no room, so its content moves under the code.
    const WIDE_ENOUGH: f32 = 720.0;

    fn new(width: f32, height: f32, scale: f32) -> Shell {
        let sidebar = if width >= Self::WIDE_ENOUGH * scale { Self::SIDEBAR * scale } else { 0.0 };
        Shell { scale, width, height, top: (Self::HEADER + Self::STRIP) * scale, sidebar }
    }

    fn wide(&self) -> bool {
        self.sidebar > 0.0
    }

    /// The dark area that holds the code card, or the picture.
    fn preview(&self) -> Rect {
        Rect::new(0.0, self.top, self.width - self.sidebar, self.height - self.top)
    }

    /// The white column on the right, inside its margins.
    fn panel(&self) -> Rect {
        let pad = 24.0 * self.scale;
        Rect::new(self.width - self.sidebar + pad, self.top + pad, self.sidebar - 2.0 * pad, self.height - self.top - 2.0 * pad)
    }

    fn draw(&self, c: &mut Canvas) {
        let s = self.scale;
        let header = Self::HEADER * s;
        c.round_rect(0.0, 0.0, self.width, header, 0.0, (INK, 1.0));

        let mark = 26.0 * s;
        let (x, y) = (14.0 * s, (header - mark) / 2.0);
        Self::icon(c, x, y, mark);
        let fonts = draw::fonts();
        let text_x = x + mark + 10.0 * s;
        let jp = 18.0 * s;
        // The horizontal lockup: アクク, then AKUKU on the same baseline.
        let baseline = header / 2.0 + jp * 0.36;
        let wide = c.text_spaced(&fonts.display, jp, text_x, baseline, (WHITE, 1.0), "アクク", 0.04 * jp);
        let latin = 12.0 * s;
        c.text_spaced(&fonts.extra_bold, latin, text_x + wide + 10.0 * s, baseline, (YELLOW, 1.0), "AKUKU", 0.25 * latin);

        let strip = Self::STRIP * s;
        c.round_rect(0.0, header, self.width, strip, 0.0, (YELLOW, 1.0));
        let step = 8.0 * s;
        let mut dot = step / 2.0;
        while dot < self.width {
            c.circle(dot, header + strip / 2.0, step * 0.1, (TILE_DOT, 1.0));
            dot += step;
        }

        if self.wide() {
            c.round_rect(self.width - self.sidebar, self.top, self.sidebar, self.height - self.top, 0.0, (WHITE, 1.0));
        }
    }

    /// The small app icon without the lens pupil, as on the 32px asset: yellow tile, dark lens,
    /// yellow eyelid over it.
    fn icon(c: &mut Canvas, x: f32, y: f32, size: f32) {
        let u = size / 1024.0;
        c.round_rect(x, y, size, size, 232.0 * u, (YELLOW, 1.0));
        c.circle(x + 512.0 * u, y + 590.0 * u, 340.0 * u, (INK, 1.0));
        c.ellipse(x + 512.0 * u, y + 300.0 * u, 480.0 * u, 150.0 * u, (YELLOW, 1.0));
    }
}

/// One of the fonts the program embeds.
#[derive(Clone, Copy)]
enum Font {
    Regular,
    Bold,
    ExtraBold,
}

impl Font {
    fn get(self) -> &'static FontRef<'static> {
        let fonts = draw::fonts();
        match self {
            Font::Regular => &fonts.regular,
            Font::Bold => &fonts.bold,
            Font::ExtraBold => &fonts.extra_bold,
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
    Text { font: Font, size: f32, x: f32, y: f32, tracking: f32, color: Paint, text: String },
    Rect { x: f32, y: f32, w: f32, h: f32, r: f32, paint: Paint },
    Disc { x: f32, y: f32, r: f32, paint: Paint },
}

impl Op {
    fn draw(&self, c: &mut Canvas, dx: f32, dy: f32) {
        match self {
            Op::Text { font, size, x, y, tracking, color, text } => {
                if *tracking == 0.0 {
                    c.text(font.get(), *size, x + dx, y + dy, *color, text);
                } else {
                    c.text_spaced(font.get(), *size, x + dx, y + dy, *color, text, *tracking);
                }
            }
            Op::Rect { x, y, w, h, r, paint } => c.round_rect(x + dx, y + dy, *w, *h, *r, *paint),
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
    dark: bool,
    y: f32,
}

impl Board {
    fn new(scale: f32, width: f32, dark: bool) -> Board {
        Board { ops: Vec::new(), scale, width, dark, y: 0.0 }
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
        if self.dark { (WHITE, 1.0) } else { (INK, 1.0) }
    }

    fn muted(&self) -> Paint {
        if self.dark { (CONCRETE, 0.66) } else { (GRAPHITE, 1.0) }
    }

    fn faint(&self) -> Paint {
        if self.dark { (CONCRETE, 0.55) } else { (GRAPHITE, 1.0) }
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
            self.ops.push(Op::Text { font, size, x, y: self.y + size, tracking: 0.0, color, text });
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
        let paint = if index == 0 { (YELLOW, 1.0) } else { (CONCRETE, 1.0) };
        self.ops.push(Op::Disc { x: radius, y: center, r: radius, paint });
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
        self.text(Font::Regular, note_size, note_color, Align::Left, indent, note);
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

    /// A concrete pill with a yellow dot and its text.
    fn chip(&mut self, text: &str) {
        let s = self.scale;
        let size = 12.5 * s;
        let (pad, dot, gap, height) = (12.0 * s, 3.5 * s, 8.0 * s, 26.0 * s);
        let text = draw::ellipsize(Font::Bold.get(), size, text, (self.width - 2.0 * (pad + dot) - gap).max(size * 4.0));
        let width = (2.0 * pad + 2.0 * dot + gap + Font::Bold.measure(size, 0.0, &text)).min(self.width);
        self.ops.push(Op::Rect { x: 0.0, y: self.y, w: width, h: height, r: height / 2.0, paint: (CONCRETE, 1.0) });
        self.ops.push(Op::Disc { x: pad + dot, y: self.y + height / 2.0, r: dot, paint: (YELLOW, 1.0) });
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
        let lines = draw::wrap(Font::Regular.get(), size, text, (self.width - 2.0 * pad_x).max(size * 4.0));
        let height = lines.len() as f32 * line + 2.0 * pad_y;
        self.ops.push(Op::Rect { x: 0.0, y: self.y, w: self.width, h: height, r: 10.0 * s, paint: (NOTICE, 1.0) });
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

/// How much of the waiting screen a small window still has room for.
#[derive(Clone, Copy)]
struct Detail {
    captions: bool,
    other: bool,
    device: bool,
}

impl Detail {
    const FULL: Detail = Detail { captions: true, other: true, device: true };
    const PLAIN: Detail = Detail { captions: true, other: false, device: true };
    const SPARE: Detail = Detail { captions: true, other: false, device: false };
    const LEAST: Detail = Detail { captions: false, other: false, device: false };
    const LADDER: [Detail; 4] = [Detail::FULL, Detail::PLAIN, Detail::SPARE, Detail::LEAST];
}

/// The sidebar: what to do at the top, the status at the foot.
struct Panel {
    top: Board,
    foot: Board,
    gap: f32,
}

impl Panel {
    fn new(idle: &Idle, scale: f32, dark: bool, width: f32, detail: Detail) -> Panel {
        let mut top = Board::new(scale, width, dark);
        if idle.steps {
            top.label("NEXT STOP");
            top.gap(10.0 * scale);
            for (i, (title, note)) in Idle::STEPS.iter().enumerate() {
                if i > 0 {
                    top.gap(14.0 * scale);
                }
                top.step(i, title, note);
            }
        } else {
            let color = top.title();
            top.text(Font::Bold, 20.0 * scale, color, Align::Left, 0.0, &idle.title);
            if let Some(note) = &idle.note {
                top.gap(10.0 * scale);
                if idle.warn {
                    top.notice(note);
                } else {
                    let color = top.muted();
                    top.text(Font::Regular, 13.5 * scale, color, Align::Left, 0.0, note);
                }
            }
        }
        if idle.other && detail.other {
            top.gap(22.0 * scale);
            top.label("No Wi-Fi? Plug in USB");
            top.gap(9.0 * scale);
            for (i, (label, text)) in Idle::OTHER.iter().enumerate() {
                if i > 0 {
                    top.gap(4.0 * scale);
                }
                top.row(label, text, 46.0 * scale);
            }
        }

        let mut foot = Board::new(scale, width, dark);
        if let Some(chip) = idle.chip {
            foot.chip(chip);
            foot.gap(10.0 * scale);
        }
        if detail.device {
            if idle.device_warn {
                foot.notice(&idle.device);
            } else {
                let color = foot.muted();
                foot.text(Font::Regular, 11.5 * scale, color, Align::Left, 0.0, &idle.device);
            }
        }
        Panel { top, foot, gap: 24.0 * scale }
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
    fn fitted(idle: &Idle, scale: f32, dark: bool, width: f32, room: f32, detail: Detail) -> f32 {
        let mut fitting = scale;
        for _ in 0..3 {
            let height = Panel::new(idle, fitting, dark, width, detail).height();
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
    fn new(qr: &'a Qr, scale: f32, want: f32, width: f32, captions: Option<(&str, &str)>) -> Code<'a> {
        let caption = captions.map(|(title, note)| {
            let mut board = Board::new(scale, width, true);
            board.gap(18.0 * scale);
            board.text(Font::Bold, 16.0 * scale, (WHITE, 1.0), Align::Center, 0.0, title);
            board.gap(6.0 * scale);
            board.text(Font::Regular, 13.0 * scale, (CONCRETE, 0.66), Align::Center, 0.0, note);
            board
        });
        Code { qr, side: qr.fitted(want.max(1.0) as usize) as f32, caption }
    }

    /// Fits the card and its lines into `room` pixels of height.
    fn fitted(qr: &'a Qr, scale: f32, width: f32, room: f32, captions: Option<(&str, &str)>) -> Code<'a> {
        let want = (width * 0.62).min(300.0 * scale).min(room - 130.0 * scale);
        let mut code = Code::new(qr, scale, want, width, captions);
        for _ in 0..2 {
            let height = code.height();
            if height <= room {
                break;
            }
            code = Code::new(qr, scale, code.side * room / height, width, captions);
        }
        code
    }

    fn height(&self) -> f32 {
        self.side + self.caption.as_ref().map_or(0.0, |board| board.height())
    }

    fn draw(&self, c: &mut Canvas, area: &Rect, y: f32) {
        let x = area.x + (area.w - self.side) / 2.0;
        draw_qr(self.qr, c, x.max(0.0) as usize, y.max(0.0) as usize, self.side as usize);
        if let Some(caption) = &self.caption {
            caption.draw(c, area.x, y + self.side);
        }
    }
}

/// What the window shows while there is no picture yet.
struct Idle {
    title: String,
    note: Option<String>,
    warn: bool,
    /// Draw the three numbered steps instead of the title.
    steps: bool,
    /// Offer USB and iPhone next to the Wi-Fi code.
    other: bool,
    chip: Option<&'static str>,
    device: String,
    device_warn: bool,
    /// The two lines under the code card, when the code is what the screen asks for.
    scan: Option<(&'static str, &'static str)>,
}

impl Idle {
    const STEPS: [(&'static str, &'static str); 3] = [
        ("Open the camera on your phone", "and aim it at the code."),
        ("Allow camera access", "The browser asks only once."),
        ("Pick “Akuku” in Meet", "or any other video app."),
    ];
    const OTHER: [(&'static str, &'static str); 2] = [
        ("USB", "plug in an Android phone, the camera page opens by itself"),
        ("iPhone", "turn on Personal Hotspot, then plug in a cable"),
    ];
    const WIFI: (&'static str, &'static str) =
        ("Scan the code with your phone.", "Same Wi-Fi network · encrypted connection");
    const HOTSPOT: (&'static str, &'static str) =
        ("Scan the code with the iPhone.", "Personal Hotspot · encrypted connection");
    const WAITING: &'static str = "Waiting for the phone…";

    fn new() -> Idle {
        Idle {
            title: String::new(),
            note: None,
            warn: false,
            steps: false,
            other: false,
            chip: None,
            device: String::new(),
            device_warn: false,
            scan: None,
        }
    }

    /// The code card and the panel, stacked for a narrow window.
    fn stacked<'a>(&self, qr: Option<&'a Qr>, scale: f32, width: f32, detail: Detail) -> (Option<Code<'a>>, Panel) {
        let card = (width * 0.62).min(220.0 * scale);
        let scan = detail.captions.then_some(self.scan).flatten();
        let code = qr.map(|qr| Code::new(qr, scale, card, width, scan));
        (code, Panel::new(self, scale, true, width, detail))
    }

    fn stacked_height(&self, qr: Option<&Qr>, scale: f32, width: f32, detail: Detail) -> f32 {
        let (code, panel) = self.stacked(qr, scale, width, detail);
        code.map_or(0.0, |code| code.height() + 20.0 * scale) + panel.height()
    }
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

    fn idle(&self) -> Idle {
        let s = &self.shared;
        let fast = s.fast();
        let mut idle = Idle::new();
        match (&fast, s.link(), s.usb()) {
            (Fast::Starting | Fast::On, _, _) => idle.title = "Starting the USB camera…".into(),
            (Fast::Failed(e), Link::Usb | Link::Wifi | Link::Cable, _) => {
                idle.title = "Phone connected".into();
                idle.warn = true;
                idle.note = Some(format!("USB camera unavailable: {e}"));
            }
            (_, Link::Usb | Link::Wifi | Link::Cable, _) => {
                idle.title = "Phone connected".into();
                idle.note = Some("Waiting for video. Turn the camera on in the phone page.".into());
            }
            _ if self.iphone.is_some() => {
                idle.title = "iPhone on Personal Hotspot".into();
                idle.note = Some("Scan this code with the iPhone camera.".into());
                idle.scan = Some(Idle::HOTSPOT);
            }
            (_, _, UsbState::NoDebugging) => {
                idle.title = "Phone plugged in".into();
                idle.warn = true;
                idle.note = Some("Enable USB debugging in Developer options.".into());
            }
            (_, _, UsbState::Unauthorized) => {
                idle.title = "Phone plugged in".into();
                idle.warn = true;
                idle.note = Some("Confirm “Allow USB debugging?” on the phone.".into());
            }
            (_, _, UsbState::Ready) => {
                idle.title = "Phone plugged in".into();
                idle.note = Some("Turn the camera on in the page that opened on the phone.".into());
            }
            (Fast::Failed(e), _, _) => {
                idle.title = "Connect your phone".into();
                idle.warn = true;
                idle.note = Some(format!("USB camera unavailable: {e}"));
            }
            _ if self.qr.is_some() => {
                idle.steps = true;
                idle.chip = Some(Idle::WAITING);
                idle.scan = Some(Idle::WIFI);
            }
            _ => idle.title = "Connect your phone".into(),
        }
        idle.other = s.usb() == UsbState::Absent
            && s.link() == Link::None
            && self.iphone.is_none()
            && !matches!(fast, Fast::Starting | Fast::On);
        (idle.device, idle.device_warn) = self.device_line();
        idle
    }

    fn device_line(&self) -> (String, bool) {
        #[cfg(target_os = "linux")]
        return match self.shared.camera_device() {
            Some(dev) => {
                let sys = format!("/sys/class/video4linux/{}/name", dev.trim_start_matches("/dev/"));
                let name = std::fs::read_to_string(sys).map(|n| n.trim().to_string()).unwrap_or_else(|_| "Akuku".into());
                (format!("Camera “{name}”: {dev} · F for full screen"), false)
            }
            None => ("No virtual camera, the picture is only in this window".into(), true),
        };
        #[cfg(windows)]
        return match self.shared.camera_device() {
            Some(name) => (format!("Camera “{name}” · F for full screen"), false),
            None => ("No virtual camera, the picture is only in this window".into(), true),
        };
        #[cfg(not(any(target_os = "linux", windows)))]
        ("F for full screen".into(), false)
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
        let idle = (frame.is_none()).then(|| self.idle());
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
                buffer.fill(INK);
                let qr = self.iphone.as_ref().map(|(_, qr)| qr).or(self.qr.as_ref());
                let mut canvas = Canvas { buf: &mut buffer, w: dw, h: dh };
                if let Some(idle) = &idle {
                    draw_idle(&mut canvas, scale, qr, idle, banner.as_deref());
                }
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

/// A quiet notice centred at the bottom of the preview area. Returns the height it takes,
/// with its margins, so the content above can leave room for it.
fn draw_banner(c: &mut Canvas, area: &Rect, scale: f32, text: &str) -> f32 {
    let fonts = draw::fonts();
    let size = 13.5 * scale;
    let (pad, edge, dot) = (14.0 * scale, 14.0 * scale, 4.0 * scale);
    let height = 30.0 * scale;
    let max_text = area.w - 2.0 * edge - 2.0 * pad - 2.0 * dot - 10.0 * scale;
    if max_text < 40.0 * scale || area.h < 6.0 * height {
        return 0.0;
    }
    let text = draw::ellipsize(&fonts.regular, size, text, max_text);
    let width = 2.0 * pad + 2.0 * dot + 10.0 * scale + draw::measure(&fonts.regular, size, &text);
    let x = area.x + (area.w - width) / 2.0;
    let y = area.bottom() - edge - height;
    c.round_rect(x, y, width, height, height / 2.0, (CONCRETE, 1.0));
    c.circle(x + pad + dot, y + height / 2.0, dot, (YELLOW, 1.0));
    let baseline = y + height / 2.0 + size * 0.36;
    c.text(&fonts.regular, size, x + pad + 2.0 * dot + 10.0 * scale, baseline, (INK, 1.0), &text);
    height + 2.0 * edge
}

fn draw_idle(c: &mut Canvas, scale: f32, qr: Option<&Qr>, idle: &Idle, banner: Option<&str>) {
    let shell = Shell::new(c.w as f32, c.h as f32, scale);
    shell.draw(c);
    let preview = shell.preview();
    let reserved = banner.map_or(0.0, |text| draw_banner(c, &preview, scale, text));
    let room = (preview.h - reserved).max(0.0);

    if shell.wide() {
        let panel = shell.panel();
        let fitting = Panel::fitted(idle, scale, false, panel.w, panel.h, Detail::FULL);
        Panel::new(idle, fitting, false, panel.w, Detail::FULL).draw_pinned(c, panel.x, panel.y, panel.bottom());
        if let Some(qr) = qr {
            let code = Code::fitted(qr, scale, preview.w, room, idle.scan);
            let top = preview.y + ((room - code.height()) / 2.0).max(0.0);
            code.draw(c, &preview, top);
        }
        return;
    }

    // A narrow window keeps everything on the dark area, under the code. The richest version
    // that still fits when shrunk to a readable size wins; only below that does it shrink more.
    const FLOOR: f32 = 0.65;
    let margin = 20.0 * scale;
    let width = (shell.width - 2.0 * margin).min(520.0 * scale).max(160.0 * scale);
    let column = Rect::new((shell.width - width) / 2.0, preview.y, width, room);
    let mut detail = Detail::LEAST;
    for step in Detail::LADDER {
        if idle.stacked_height(qr, scale * FLOOR, width, step) <= room {
            detail = step;
            break;
        }
    }
    let mut fitting = scale;
    for _ in 0..4 {
        let needed = idle.stacked_height(qr, fitting, width, detail);
        if needed <= room || fitting <= 0.4 * scale {
            break;
        }
        fitting *= (room / needed).min(0.99);
    }
    let (code, panel) = idle.stacked(qr, fitting, width, detail);
    let total = code.as_ref().map_or(0.0, |code| code.height() + 20.0 * fitting) + panel.height();
    let mut y = preview.y + ((room - total) / 2.0).max(0.0);
    if let Some(code) = &code {
        code.draw(c, &column, y);
        y += code.height() + 20.0 * fitting;
    }
    panel.draw(c, column.x, y);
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
        let shot = |app: &App, banner: Option<&str>, w: usize, h: usize| -> Vec<u32> {
            let mut buf = vec![INK; w * h];
            let qr = app.iphone.as_ref().map(|(_, qr)| qr).or(app.qr.as_ref());
            draw_idle(&mut Canvas { buf: &mut buf, w, h }, 1.0, qr, &app.idle(), banner);
            buf
        };
        for (name, usb, w, h) in [
            ("idle-wide", UsbState::Absent, 960, 540),
            ("idle-tall", UsbState::Absent, 917, 1032),
            ("idle-small", UsbState::Absent, 480, 360),
            ("idle-half", UsbState::Absent, 700, 620),
            ("usb-ready", UsbState::Ready, 960, 540),
            ("usb-no-debugging", UsbState::NoDebugging, 960, 540),
            ("usb-unauthorized", UsbState::Unauthorized, 960, 540),
        ] {
            shared.set_usb(usb, None);
            save(name, &shot(&app, None, w, h), w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        let banner = UpdateCheck::banner("0.6.0");
        for (name, w, h) in [("update-wide", 960, 540), ("update-tall", 917, 1032), ("update-small", 480, 360)] {
            save(name, &shot(&app, Some(&banner), w, h), w, h);
        }
        shared.set_usb(UsbState::Absent, None);
        shared.set_iphone_url(Some("https://filiposki54.github.io/akuku/cam/#t=code&d=hotspot".into()));
        app.sync_iphone();
        let (w, h) = (960, 540);
        save("iphone-hotspot", &shot(&app, None, w, h), w, h);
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
