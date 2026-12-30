//! The window is the eye of the Akuku icon under its lid, and one move runs it: pull the lid up or
//! down.
//!
//! - "A…": the lid is shut and nobody sees the picture.
//! - "A ku…": the whole picture others would get, with the eye on it. Only you see it.
//! - "A kuku!": the picture fills the window and others see it.
//!
//! What others get follows [`Lid`] in `Shared`, never the animation. Opening waits until the lid is
//! let go; covering happens at once.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ab_glyph::Font as _;

use super::idle::{Idle, Mood};
use super::{
    BannerHit, BannerLayout, Buttons, CameraAction, Glyph, INK, PUPIL, Palette, Qr, RED, Rect,
    Shell, ThemeButton, WHITE,
};
use crate::draw::{self, Canvas};
use crate::i18n::Text;
use crate::shared::{Frame, Lid};
use crate::update::BannerView;

const OFF_DOT: u32 = 0x8a_8a_8a;

impl Lid {
    /// How far the lid is pulled up: 0 shut, 1 open.
    fn pull(self) -> f32 {
        match self {
            Lid::Shut => 0.0,
            Lid::Peek => 0.5,
            Lid::Open => 1.0,
        }
    }

    fn nearest(pull: f32) -> Lid {
        if pull < 0.25 {
            Lid::Shut
        } else if pull <= 0.75 {
            Lid::Peek
        } else {
            Lid::Open
        }
    }

    pub(super) fn step(self, up: bool) -> Lid {
        Self::nearest(self.pull() + if up { 0.5 } else { -0.5 })
    }

    /// What Space or a click on the pill does. Showing yourself takes two presses, covering one.
    pub(super) fn pressed(self) -> Lid {
        match self {
            Lid::Open => Lid::Shut,
            lid => lid.step(true),
        }
    }
}

pub(super) fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 0 below `from`, 1 above `to`, smooth in between.
fn ramp(v: f32, from: f32, to: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// One step of a spring from `at` toward `to`. Returns whether it still moves.
fn spring(
    (at, v): (&mut f32, &mut f32),
    to: f32,
    (stiff, damp, rest): (f32, f32, f32),
    dt: f32,
) -> bool {
    *v += ((to - *at) * stiff - *v * damp * 2.0 * stiff.sqrt()) * dt;
    *at += *v * dt;
    if (to - *at).abs() < rest && v.abs() < rest * 20.0 {
        (*at, *v) = (to, 0.0);
        return false;
    }
    true
}

/// Blends two pixels, two channels at a time; `f` is 0 to 256.
#[inline(always)]
pub(super) fn lerp(a: u32, b: u32, f: u32) -> u32 {
    let part = |mask: u32| {
        let (a, b) = (a & mask, b & mask);
        ((a << 8).wrapping_add(b.wrapping_sub(a).wrapping_mul(f)) >> 8) & mask
    };
    part(0xff_00_ff) | part(0x00_ff_00)
}

/// `lerp` for one channel. Over a whole row the compiler does many channels at once.
#[inline(always)]
fn lane(a: u8, b: u8, f: u16) -> u8 {
    ((u16::from(a) * (256 - f) + u16::from(b) * f) >> 8) as u8
}

#[inline(always)]
fn half(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xfe_fe_fe) >> 1)
}

#[inline(always)]
fn cover(p: &mut u32, color: u32, a: f32) {
    *p = lerp(*p, color, (a.clamp(0.0, 1.0) * 256.0) as u32);
}

/// The colors of the lid and of what is painted on it.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Skin {
    pub(super) lid: u32,
    /// Text on the lid.
    pub(super) text: u32,
    /// The eye socket under the lid, and text on it.
    pub(super) socket: u32,
    pub(super) socket_text: u32,
    /// The big word on the ink pill.
    word: u32,
}

impl Skin {
    pub(super) fn new(colors: &Palette) -> Skin {
        let reads = |on: u32| Palette::contrast(on, INK) >= Palette::contrast(on, WHITE);
        Skin {
            lid: colors.lid,
            text: colors.lid_text,
            socket: colors.socket,
            socket_text: if reads(colors.socket) { INK } else { WHITE },
            word: if Palette::contrast(colors.lid, INK) >= 4.5 {
                colors.lid
            } else {
                WHITE
            },
        }
    }

    /// The two-color picture around the eye: ink in the shadows, a pale lid in the lights.
    fn tones(&self) -> [u32; 256] {
        let (dark, light) = (lerp(self.socket, INK, 205), lerp(self.lid, WHITE, 150));
        std::array::from_fn(|i| lerp(dark, light, i as u32 + 1))
    }
}

/// Which controls fit around the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tools {
    None,
    /// In a line under the picture, in a tall window.
    Row,
    /// In the columns beside it, icons only.
    Narrow,
    Wide,
}

/// The window left of the camera panel, and the shape of the picture in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stage {
    pub(super) w: f32,
    /// The width of the whole window, and how much of the camera panel is out, 0 to 1.
    full: f32,
    panel: f32,
    pub(super) h: f32,
    pub(super) scale: f32,
    /// The picture's width by its height.
    aspect: f32,
    tools: Tools,
}

impl Stage {
    pub(super) fn new(full: f32, h: f32, scale: f32, aspect: f32, panel: f32) -> Stage {
        let tools = if h < 350.0 * scale || full < 340.0 * scale {
            Tools::None
        } else if h > full * 0.95 {
            Tools::Row
        } else if full < 420.0 * scale {
            Tools::None
        } else if full < 700.0 * scale {
            Tools::Narrow
        } else {
            Tools::Wide
        };
        Stage {
            w: Self::beside(full, scale, panel),
            full,
            panel,
            h,
            scale,
            aspect,
            tools,
        }
    }

    fn beside(full: f32, scale: f32, panel: f32) -> f32 {
        full - (Shell::sidebar_width(scale) * panel).round()
    }

    /// The same window once the panel is out or away.
    fn resting(&self, out: bool) -> Stage {
        let panel = f32::from(u8::from(out));
        Stage {
            w: Self::beside(self.full, self.scale, panel),
            panel,
            tools: if out { Tools::None } else { self.tools },
            ..*self
        }
    }

    /// Something that shows only in some widths, 0 to 1, so it fades as the panel moves.
    fn fades(&self, shows: impl Fn(f32) -> bool) -> f32 {
        let at = |out| f32::from(u8::from(shows(self.resting(out).w)));
        mix(at(false), at(true), self.panel)
    }

    fn same_window(&self, (w, h, scale): (f32, f32, f32)) -> bool {
        (self.full, self.h, self.scale) == (w, h, scale)
    }

    /// How much lower the middle of the lid hangs than its ends.
    fn bend(&self) -> f32 {
        0.16 * self.w.min(self.h)
    }

    /// The edge of a lid whose lowest point is `lid`, at `x`.
    pub(super) fn edge(&self, lid: f32, x: f32) -> f32 {
        let t = x / self.w - 0.5;
        lid - 4.0 * self.bend() * t * t
    }
}

/// Where the lid, the picture and the eye are, in pixels: the lowest point of the lid, the middle
/// of the picture and of the eye on it, the height of the picture, the radius of the eye, and how
/// open the iris is (0 a pupil, 1 the picture fills the eye).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Pose {
    lid: f32,
    cy: f32,
    size: f32,
    r: f32,
    iris: f32,
}

impl Pose {
    /// The picture is just big enough to fill the eye.
    fn eye(s: &Stage, lid: f32, cy: f32, r: f32) -> Pose {
        Pose {
            lid,
            cy,
            size: 2.0 * r / s.aspect.min(1.0),
            r,
            iris: 0.0,
        }
    }

    fn shut(s: &Stage) -> Pose {
        let r = (0.2 * s.h).min(0.3 * s.w);
        let lid = 0.8 * s.h;
        Self::eye(s, lid, lid - r + (0.03 * s.h).min(14.0), r)
    }

    /// How far down the lid throws its shadow.
    fn shadow(s: &Stage) -> f32 {
        (18.0 * s.scale).min(0.035 * s.h)
    }

    /// The whole picture below the lid and its shadow, down to its corners.
    fn peek(s: &Stage) -> Pose {
        let lid = (0.235 * s.h).min(190.0 * s.scale);
        let (side, foot) = match s.tools {
            Tools::None => (12.0, 0.0),
            Tools::Row => (16.0, 106.0),
            Tools::Narrow => (76.0, 0.0),
            Tools::Wide => (119.0, 0.0),
        };
        let top = lid + Self::shadow(s);
        let bottom = s.h - (14.0 * s.scale).min(0.04 * s.h) - foot * s.scale;
        let room = (bottom - top).max(1.0);
        let size = room.min((s.w - 2.0 * side * s.scale).max(1.0) / s.aspect);
        Pose {
            lid,
            cy: top + room / 2.0,
            size,
            r: size * s.aspect.min(1.0) / 2.0,
            iris: 1.0,
        }
    }

    /// The picture fills the window when that costs at most a sliver of its edges. Otherwise all of
    /// it shows, with the socket around it.
    fn open(s: &Stage) -> Pose {
        let (fit, fill) = (s.h.min(s.w / s.aspect), s.h.max(s.w / s.aspect));
        let size = if fill <= fit * 1.12 { fill } else { fit };
        Pose {
            lid: 0.095 * s.h,
            cy: 0.5 * s.h,
            size,
            r: size.hypot(size * s.aspect) * 0.51,
            iris: 1.0,
        }
    }

    fn mix(&self, to: &Pose, t: f32) -> Pose {
        Pose {
            lid: mix(self.lid, to.lid, t),
            cy: mix(self.cy, to.cy, t),
            size: mix(self.size, to.size, t),
            r: mix(self.r, to.r, t),
            iris: mix(self.iris, to.iris, t),
        }
    }

    fn at(pull: f32, s: &Stage) -> Pose {
        let rest = |out| {
            let s = &s.resting(out);
            let mut pose = if pull < 0.5 {
                Self::shut(s).mix(&Self::peek(s), pull * 2.0)
            } else {
                Self::peek(s).mix(&Self::open(s), pull * 2.0 - 1.0)
            };
            pose.iris = if pull > 0.06 { 1.0 } else { 0.0 };
            pose
        };
        // Between its two places the panel takes the picture along.
        rest(false).mix(&rest(true), s.panel)
    }

    /// Goes along when the place it belongs in moves, and stays as far from it as it was.
    fn follow(&mut self, from: &Pose, to: &Pose) {
        self.lid += to.lid - from.lid;
        self.cy += to.cy - from.cy;
        self.size += to.size - from.size;
        self.r += to.r - from.r;
    }

    /// Without a picture: a shut lid to read, over a small eye that looks around.
    /// In a small window the help needs the whole lid, so it comes down as far as it goes.
    pub(super) fn idle(s: &Stage, mood: Mood, help: bool) -> Pose {
        let small = |r: f32| (r * s.h).min(0.3 * s.w);
        let (lid, r, low) = match (mood, Shape::of(s)) {
            (Mood::Wait, _) => (0.57, small(0.2), 0.42),
            (Mood::Scan, Shape::Side) if help => (0.97, small(0.13), 0.33),
            (Mood::Scan, Shape::Tall) if help => (0.96, small(0.095), 0.33),
            (Mood::Scan, Shape::Wide) => (0.71, small(0.2), 0.33),
            (Mood::Scan, Shape::Side) => (0.82, small(0.13), 0.33),
            (Mood::Scan, Shape::Tall) => (0.87, small(0.095), 0.33),
        };
        Self::eye(s, lid * s.h, lid * s.h + low * r, r)
    }

    pub(super) fn lid(&self) -> f32 {
        self.lid
    }

    /// The pull that this lid height stands for, so labels follow the lid and not the target.
    fn pulled(&self, stage: &Stage) -> f32 {
        let (s, p, o) = (
            Self::shut(stage).lid,
            Self::peek(stage).lid,
            Self::open(stage).lid,
        );
        if self.lid > p {
            0.5 * (s - self.lid) / (s - p)
        } else {
            0.5 + 0.5 * (p - self.lid) / (p - o)
        }
        .clamp(0.0, 1.0)
    }

    /// Where the picture lies in the window.
    fn picture(&self, s: &Stage) -> Rect {
        let w = self.size * s.aspect;
        Rect::new((s.w - w) / 2.0, self.cy - self.size / 2.0, w, self.size)
    }

    /// One step of a spring toward `to`. Returns whether it still moves.
    fn spring(&mut self, speed: &mut Pose, to: &Pose, dt: f32, held: bool) -> bool {
        let mut moving = false;
        for (at, v, to, stiff, damp, rest) in [
            (&mut self.lid, &mut speed.lid, to.lid, 150.0, 0.72, 0.2),
            (&mut self.cy, &mut speed.cy, to.cy, 150.0, 0.86, 0.2),
            (&mut self.size, &mut speed.size, to.size, 150.0, 0.86, 0.2),
            (&mut self.r, &mut speed.r, to.r, 150.0, 0.86, 0.2),
            (&mut self.iris, &mut speed.iris, to.iris, 120.0, 1.0, 0.002),
        ] {
            let stiff: f32 = if held && rest > 0.1 { 900.0 } else { stiff };
            moving |= spring((at, v), to, (stiff, damp, rest), dt);
        }
        moving
    }
}

/// How the waiting screen lays out: the code between two columns, beside one, or above it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Shape {
    Wide,
    Side,
    Tall,
}

impl Shape {
    pub(super) fn of(s: &Stage) -> Shape {
        // The whole window counts, so the screen does not rearrange while the panel leaves.
        if s.full < s.h * 1.15 {
            Shape::Tall
        } else if s.full < 760.0 * s.scale {
            Shape::Side
        } else {
            Shape::Wide
        }
    }
}

/// The picture scaled into its place.
struct Photo<'a> {
    frame: &'a Frame,
    /// The window columns and rows it covers.
    x: (usize, usize),
    y: (usize, usize),
    /// Source pixels per window pixel, and the source row under window row 0.
    zoom: f32,
    top: f32,
    /// For every covered column, the source column and how much of the next one goes in.
    columns: Vec<(u32, u32)>,
    parts: Vec<[u16; 4]>,
    /// How much of the two-color picture shows around the eye.
    around: f32,
    tones: [u32; 256],
}

/// Lines a thread keeps between rows. A source line that several window rows share is widened once.
#[derive(Default)]
struct Scratch {
    wide: [(usize, Vec<[u8; 4]>); 2],
    pair: Vec<[u8; 4]>,
    line: Vec<u32>,
    soft: Vec<u32>,
}

impl Photo<'_> {
    fn new<'a>(s: &Stage, place: Rect, frame: &'a Frame, around: f32, skin: &Skin) -> Photo<'a> {
        let zoom = frame.height as f32 / place.h;
        let back = if zoom >= 1.5 { 1.0 } else { 0.5 };
        let edge = |v: f32, end: f32| v.round().clamp(0.0, end) as usize;
        let x = (edge(place.x, s.w), edge(place.right(), s.w));
        let last = frame.width.saturating_sub(1) as f32;
        let columns = (x.0..x.1).map(|x| {
            let at = ((x as f32 + 0.5 - place.x) * zoom - back).clamp(0.0, last);
            (at as u32, (at.fract() * 256.0) as u32)
        });
        let columns: Vec<_> = columns.collect();
        Photo {
            frame,
            x,
            y: (edge(place.y, s.h), edge(place.bottom(), s.h)),
            zoom,
            top: (0.5 - place.y) * zoom - back,
            parts: columns.iter().map(|&(_, f)| [f as u16; 4]).collect(),
            columns,
            around,
            tones: skin.tones(),
        }
    }

    /// The picture's pixels in the window row `y`.
    #[inline(always)]
    fn line(&self, y: usize, out: &mut [u32], s: &mut Scratch) {
        let (fw, fh) = (self.frame.width as usize, self.frame.height as usize);
        let at = (self.top + y as f32 * self.zoom).clamp(0.0, (fh - 1) as f32);
        let (n, f) = (at as usize, (at.fract() * 256.0) as u32);
        let source = |i: usize| &self.frame.pixels[i.min(fh - 1) * fw..][..fw];
        if self.zoom >= 1.5 {
            // Averages wider, against shimmer.
            let three = source(n).iter().zip(source(n + 1)).zip(source(n + 2));
            s.soft.clear();
            s.soft
                .extend(three.map(|((&a, &b), &c)| half(lerp(a, c, f), b)));
            for (p, &(n, f)) in out.iter_mut().zip(&self.columns) {
                let get = |i: usize| s.soft[(n as usize + i).min(fw - 1)];
                *p = lerp(half(get(0), get(1)), half(get(1), get(2)), f);
            }
            return;
        }
        for i in [n, (n + 1).min(fh - 1)] {
            let (kept, wide) = &mut s.wide[i % 2];
            if wide.len() == self.columns.len() && *kept == i {
                continue;
            }
            *kept = i;
            let line = source(i);
            let pixels = |step: usize| {
                let pick = move |&(n, _): &(u32, u32)| line[(n as usize + step).min(fw - 1)];
                self.columns.iter().map(pick).map(u32::to_ne_bytes)
            };
            s.pair.clear();
            s.pair.extend(pixels(1));
            wide.clear();
            wide.extend(pixels(0));
            let parts = self.parts.as_flattened().iter();
            let pair = s.pair.as_flattened().iter();
            for ((a, &b), &f) in wide.as_flattened_mut().iter_mut().zip(pair).zip(parts) {
                *a = lane(*a, b, f);
            }
        }
        let (a, b) = (&s.wide[n % 2].1, &s.wide[(n + 1).min(fh - 1) % 2].1);
        s.pair.resize(a.len(), [0; 4]);
        let rows = a.as_flattened().iter().zip(b.as_flattened());
        for (p, (&a, &b)) in s.pair.as_flattened_mut().iter_mut().zip(rows) {
            *p = lane(a, b, f as u16);
        }
        for (p, &mixed) in out.iter_mut().zip(&s.pair) {
            *p = u32::from_ne_bytes(mixed);
        }
    }

    #[inline(always)]
    fn tone(&self, p: u32) -> u32 {
        let (r, g, b) = (p >> 16 & 0xff, p >> 8 & 0xff, p & 0xff);
        self.tones[((77 * r + 150 * g + 29 * b) >> 8) as usize & 0xff]
    }
}

/// Everything behind the text and the buttons. Each row is drawn on its own, so a very large window
/// can share the rows between threads.
struct Scene<'a> {
    w: f32,
    skin: Skin,
    lid: f32,
    bend: f32,
    eye: (f32, f32, f32),
    pupil: (f32, f32, f32),
    glint: (f32, f32, f32),
    iris: f32,
    /// The circle the picture shows its colors in, and its opacity.
    window: (f32, f32, f32),
    fade: f32,
    photo: Option<Photo<'a>>,
    ring: f32,
    shadow: f32,
}

impl Scene<'_> {
    fn new<'a>(
        pose: &Pose,
        s: &Stage,
        look: (f32, f32),
        frame: Option<&'a Frame>,
        skin: &Skin,
    ) -> Scene<'a> {
        let (cx, r) = (s.w / 2.0, pose.r);
        let iris = if frame.is_some() {
            pose.iris.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let wide = ramp(iris, 0.0, 1.0);
        let pupil = (
            cx + look.0 * r * 0.42,
            pose.cy + r * (0.12 + look.1 * 0.26),
            r * 0.38,
        );
        let pulled = pose.pulled(s);
        let around = ramp(pulled, 0.3, 0.48) * (1.0 - ramp(pulled, 0.85, 1.0));
        Scene {
            w: s.w,
            skin: *skin,
            lid: pose.lid,
            bend: s.bend(),
            eye: (cx, pose.cy, r),
            pupil,
            glint: (pupil.0 + r * 0.28, pupil.1 - r * 0.18, r * 0.13),
            iris,
            window: (
                mix(pupil.0, cx, wide),
                mix(pupil.1, pose.cy, wide),
                mix(pupil.2, r, wide),
            ),
            fade: (iris * 4.0).min(1.0),
            photo: frame
                .filter(|f| f.width > 0 && f.height > 0 && iris > 0.0)
                .map(|f| Photo::new(s, pose.picture(s), f, around, skin)),
            ring: 3.0 * s.scale,
            shadow: Pose::shadow(s),
        }
    }

    /// The columns of a row where the lid reaches below `y`.
    fn lid_span(&self, y: f32) -> (usize, usize) {
        let v = (y - (self.lid - self.bend)) / (4.0 * self.bend);
        if v >= 0.25 {
            return (0, 0);
        }
        let reach = (0.25 - v).sqrt().min(0.5);
        let at = |t: f32| (t * self.w).round().clamp(0.0, self.w) as usize;
        (at(0.5 - reach), at(0.5 + reach))
    }

    fn lid_at(&self, x: usize) -> f32 {
        let t = (x as f32 + 0.5) / self.w - 0.5;
        self.lid - 4.0 * self.bend * t * t
    }

    /// The columns of a circle in the row at `y`: those it touches, and those it covers fully.
    fn circle(&self, (cx, cy, r): (f32, f32, f32), y: f32) -> Option<[usize; 4]> {
        let dy = (y - cy).abs();
        let out = (r + 0.5).powi(2) - dy * dy;
        if out <= 0.0 {
            return None;
        }
        let out = out.sqrt();
        let inner = ((r - 0.5).max(0.0).powi(2) - dy * dy).max(0.0).sqrt();
        let at = |x: f32| x.clamp(0.0, self.w) as usize;
        let (x0, x3) = (at((cx - out).floor()), at((cx + out).ceil()));
        let (x1, x2) = (at((cx - inner).ceil()), at((cx + inner).floor()));
        Some(if inner > 0.0 && x1 < x2 {
            [x0, x1, x2, x3]
        } else {
            [x0, x3, x3, x3]
        })
    }

    fn rim((cx, cy, r): (f32, f32, f32), x: usize, y: f32) -> f32 {
        (r + 0.5 - (x as f32 + 0.5 - cx).hypot(y - cy)).clamp(0.0, 1.0)
    }

    #[inline(always)]
    fn disc(&self, row: &mut [u32], y: f32, c: (f32, f32, f32), color: u32, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let Some([x0, x1, x2, x3]) = self.circle(c, y) else {
            return;
        };
        for x in (x0..x1).chain(x2..x3) {
            cover(&mut row[x], color, Self::rim(c, x, y) * alpha);
        }
        if alpha >= 1.0 {
            row[x1..x2].fill(color);
        } else {
            for p in &mut row[x1..x2] {
                cover(p, color, alpha);
            }
        }
    }

    /// The columns where the picture shows in full color, once nothing else shows through it.
    fn clear(&self, photo: &Photo, index: usize) -> Option<(usize, usize)> {
        let [_, x1, x2, _] = self.circle(self.window, index as f32 + 0.5)?;
        let inside = (photo.y.0..photo.y.1).contains(&index);
        (inside && self.fade >= 1.0 && x1 <= photo.x.0 && x2 >= photo.x.1).then_some(photo.x)
    }

    /// The picture: in two colors around the eye, and as it is inside it.
    #[inline(always)]
    fn picture(&self, photo: &Photo, index: usize, row: &mut [u32], s: &mut Scratch) {
        let y = index as f32 + 0.5;
        let (px0, px1) = photo.x;
        if px0 >= px1 || !(photo.y.0..photo.y.1).contains(&index) {
            return self.disc(row, y, self.around_eye(), self.skin.lid, photo.around);
        }
        let mut line = std::mem::take(&mut s.line);
        line.resize(px1 - px0, 0);
        photo.line(index, &mut line, s);
        if photo.around > 0.0 {
            // Not where the colors cover it again below.
            let [_, x1, x2, _] = match self.circle(self.window, y) {
                Some(columns) if self.fade >= 1.0 => columns.map(|x| x.clamp(px0, px1)),
                _ => [px1; 4],
            };
            for x in (px0..x1).chain(x2..px1) {
                cover(&mut row[x], photo.tone(line[x - px0]), photo.around);
            }
            self.disc(row, y, self.around_eye(), self.skin.lid, photo.around);
        }
        if let Some(columns) = self.circle(self.window, y) {
            let [x0, x1, x2, x3] = columns.map(|x| x.clamp(px0, px1));
            for x in (x0..x1).chain(x2..x3) {
                let a = Self::rim(self.window, x, y) * self.fade;
                cover(&mut row[x], line[x - px0], a);
            }
            if self.fade >= 1.0 {
                row[x1..x2].copy_from_slice(&line[x1 - px0..x2 - px0]);
            } else {
                for x in x1..x2 {
                    cover(&mut row[x], line[x - px0], self.fade);
                }
            }
        }
        s.line = line;
    }

    fn around_eye(&self) -> (f32, f32, f32) {
        let (x, y, r) = self.window;
        (x, y, r + self.ring)
    }

    #[inline(always)]
    fn row(&self, index: usize, row: &mut [u32], s: &mut Scratch) {
        let y = index as f32 + 0.5;
        let width = row.len();
        // The columns the lid covers fully, touches, and shades.
        let (in0, in1) = self.lid_span(y + 0.5);
        if (in0, in1) == (0, width) {
            return row.fill(self.skin.lid);
        }
        let clear = self.photo.as_ref().and_then(|p| self.clear(p, index));
        if clear != Some((0, width)) {
            row.fill(self.skin.socket);
        }
        if self.iris < 1.0 {
            self.disc(row, y, self.eye, INK, 1.0);
            self.disc(row, y, self.pupil, PUPIL, 1.0);
        }
        match (&self.photo, clear) {
            (Some(photo), Some((x0, x1))) => photo.line(index, &mut row[x0..x1], s),
            (Some(photo), None) => self.picture(photo, index, row, s),
            (None, _) => {}
        }
        if self.iris < 1.0 {
            self.disc(row, y, self.glint, WHITE, (1.0 - self.iris * 1.4).max(0.0));
        }
        let (sh0, sh1) = self.lid_span(y - self.shadow);
        for x in (sh0..in0.max(sh0)).chain(in1.max(sh0)..sh1) {
            let below = y - self.lid_at(x);
            let dark = (1.0 - below.max(0.0) / self.shadow).max(0.0);
            cover(&mut row[x], INK, 0.3 * dark * dark);
            cover(&mut row[x], self.skin.lid, 0.5 - below);
        }
        row[in0..in1].fill(self.skin.lid);
    }

    fn rows(&self, first: usize, chunk: &mut [u32], w: usize) {
        let mut s = Scratch::default();
        for (i, row) in chunk.chunks_exact_mut(w).enumerate() {
            self.row(first + i, &mut row[..self.w as usize], &mut s);
        }
    }

    fn draw(&self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        let parts = (w * h / 2_200_000 + 1).min(4);
        if parts == 1 {
            return self.rows(0, &mut c.buf[..w * h], w);
        }
        let rows = h.div_ceil(parts);
        std::thread::scope(|scope| {
            for (part, chunk) in c.buf[..w * h].chunks_mut(rows * w).enumerate() {
                scope.spawn(move || self.rows(part * rows, chunk, w));
            }
        });
    }
}

/// A shape or a line of text drawn once and tinted into every frame.
struct Mask {
    w: usize,
    h: usize,
    a: Vec<u8>,
}

impl Mask {
    /// Text with its baseline at `Self::base(size)`.
    fn text(font: &ab_glyph::FontRef<'static>, size: f32, text: &str) -> Mask {
        let px = Self::px(font, size);
        let w = draw::measure(font, px, text).ceil() as usize + 4;
        let h = (size * 1.5).ceil() as usize;
        let mut buf = vec![0; w * h];
        let mut c = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        c.text(font, px, 2.0, Self::base(size), (0xff, 1.0), text);
        let a = buf.iter().map(|&p| p as u8).collect();
        Mask { w, h, a }
    }

    /// `ab_glyph` sizes a font by its line height. The design sizes it by its em.
    fn px(font: &ab_glyph::FontRef<'static>, size: f32) -> f32 {
        size * font.height_unscaled() / font.units_per_em().unwrap_or(1000.0)
    }

    fn base(size: f32) -> f32 {
        (size * 1.1).round()
    }

    fn sample(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (x - 0.5, y - 0.5);
        let (fx, fy) = (x.floor(), y.floor());
        let get = |x: f32, y: f32| {
            if x < 0.0 || y < 0.0 || x >= self.w as f32 || y >= self.h as f32 {
                return 0.0;
            }
            f32::from(self.a[y as usize * self.w + x as usize])
        };
        let (tx, ty) = (x - fx, y - fy);
        mix(
            mix(get(fx, fy), get(fx + 1.0, fy), tx),
            mix(get(fx, fy + 1.0), get(fx + 1.0, fy + 1.0), tx),
            ty,
        )
    }

    /// Text bent along the lid. The middle of its baseline is at `(w / 2, Self::arc_base)`.
    fn arc(
        font: &ab_glyph::FontRef<'static>,
        size: f32,
        text: &str,
        width: f32,
        bend: f32,
    ) -> Mask {
        const FINE: f32 = 3.0;
        let flat = Mask::text(font, size * FINE, text);
        let length = flat.w as f32 / FINE;
        let k = 4.0 * bend / (width * width);
        let (w, h) = (
            (length + 4.0).ceil() as usize,
            (size * 1.6 + k * length * length / 4.0).ceil() as usize,
        );
        let base = Self::arc_base(size, h);
        let mut a = vec![0; w * h];
        for (i, out) in a.iter_mut().enumerate() {
            let mut sum = 0.0;
            for (ox, oy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                let x = (i % w) as f32 + ox - w as f32 / 2.0;
                let above = (i / w) as f32 + oy - (base - k * x * x);
                let slope = -2.0 * k * x;
                let long = 1.0 + slope * slope;
                let foot = x + above * slope / long;
                let along = foot * (1.0 + (2.0 * k * foot).powi(2) / 6.0);
                sum += flat.sample(
                    (along + length / 2.0) * FINE,
                    Self::base(size * FINE) + above / long.sqrt() * FINE,
                );
            }
            *out = (sum / 4.0) as u8;
        }
        Mask { w, h, a }
    }

    fn arc_base(size: f32, h: usize) -> f32 {
        h as f32 - size * 0.45
    }

    /// A shape from its signed distance, negative inside.
    fn shape(w: f32, h: f32, distance: impl Fn(f32, f32) -> f32) -> Mask {
        let (w, h) = (w.ceil() as usize, h.ceil() as usize);
        let a = (0..w * h)
            .map(|i| distance((i % w) as f32 + 0.5, (i / w) as f32 + 0.5))
            .map(|d| ((0.5 - d).clamp(0.0, 1.0) * 255.0) as u8)
            .collect();
        Mask { w, h, a }
    }

    fn pill_distance(x: f32, y: f32, w: f32, h: f32) -> f32 {
        let r = h / 2.0;
        (x - x.clamp(r, (w - r).max(r))).hypot(y - r) - r
    }

    fn pill(w: f32, h: f32) -> Mask {
        Self::shape(w, h, |x, y| Self::pill_distance(x, y, w, h))
    }

    /// The soft shadow of a pill, `blur` wider on every side.
    fn pill_shadow(w: f32, h: f32, blur: f32) -> Mask {
        Self::shape(w + 2.0 * blur, h + 2.0 * blur, |x, y| {
            let d = Self::pill_distance(x - blur, y - blur, w, h);
            let t = (1.0 - (d + blur * 0.5) / (blur * 1.5)).clamp(0.0, 1.0);
            0.5 - t * t
        })
    }

    /// Paints the mask with its top-left corner at `x, y`. The height is exact, so text that rides
    /// on the lid does not jump between rows. `color` picks the paint for a column.
    fn paint(&self, c: &mut Canvas, x: f32, y: f32, alpha: f32, color: impl Fn(usize) -> u32) {
        if alpha <= 0.004 {
            return;
        }
        let x = x.round() as i32;
        let top = y.floor();
        let part = ((y - top) * 256.0) as u32;
        let alpha = (alpha.min(1.0) * 256.0) as u32;
        let (from, to) = (
            (-x).clamp(0, self.w as i32) as usize,
            (c.w as i32 - x).clamp(0, self.w as i32) as usize,
        );
        if from >= to {
            return;
        }
        let line = |i: i32| {
            (0..self.h as i32)
                .contains(&i)
                .then(|| &self.a[i as usize * self.w..][..self.w])
        };
        for i in 0..self.h as i32 + i32::from(part > 0) {
            let y = top as i32 + i;
            if y < 0 || y >= c.h as i32 {
                continue;
            }
            let row = &mut c.buf[y as usize * c.w..][..c.w];
            let (now, above) = (line(i), line(i - 1));
            for col in from..to {
                let get = |l: Option<&[u8]>| l.map_or(0, |l| u32::from(l[col]));
                let a = if part == 0 {
                    get(now)
                } else {
                    (get(now) * (256 - part) + get(above) * part) >> 8
                };
                if a > 0 {
                    let p = &mut row[(x + col as i32) as usize];
                    *p = lerp(*p, color(col), ((a + (a >> 7)) * alpha) >> 8);
                }
            }
        }
    }
}

/// A control beside the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Lens,
    Framing,
    Blur,
    Mirror,
    Light,
    Zoom,
    Mic,
}

impl Tool {
    /// The distance from the line between two points.
    fn stroke(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let (dx, dy) = (bx - ax, by - ay);
        let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        (x - ax - t * dx).hypot(y - ay - t * dy)
    }

    /// Whether its name always shows, because the icon alone does not say enough.
    fn needs_name(self) -> bool {
        matches!(self, Tool::Lens | Tool::Framing | Tool::Blur)
    }

    /// The glyph in a 24-unit box, as the distance from its strokes.
    fn icon(self, muted: bool, x: f32, y: f32) -> f32 {
        let ring = |cx: f32, cy: f32, r: f32| ((x - cx).hypot(y - cy) - r).abs();
        let seg = |ax: f32, ay: f32, bx: f32, by: f32| Self::stroke(x, y, ax, ay, bx, by);
        let line = |points: &[(f32, f32)]| {
            points
                .windows(2)
                .map(|p| seg(p[0].0, p[0].1, p[1].0, p[1].1))
                .fold(f32::MAX, f32::min)
        };
        let d = match self {
            // A camera between two arrows: the next one, please.
            Tool::Lens => {
                // The other half of the drawing is the same one upside down.
                let half = |x: f32, y: f32| {
                    let seg =
                        |ax: f32, ay: f32, bx: f32, by: f32| Self::stroke(x, y, ax, ay, bx, by);
                    seg(12.5, 5.0, 20.5, 5.0)
                        .min(seg(23.0, 7.5, 23.0, 16.0))
                        .min(seg(20.5, 5.0, 23.0, 7.5))
                        .min(seg(8.5, 5.0, 5.5, 2.0))
                        .min(seg(8.5, 5.0, 5.5, 8.0))
                        .min(seg(8.5, 5.0, 1.0, 5.0))
                };
                half(x, y)
                    .min(half(24.0 - x, 24.0 - y))
                    .min(ring(12.0, 12.0, 2.8))
            }
            // A face in a frame.
            Tool::Framing => {
                let (u, v) = ((x - 12.0).abs(), (y - 12.0).abs());
                let corner = Self::stroke(u, v, 5.5, 9.5, 8.0, 9.5)
                    .min(Self::stroke(u, v, 9.5, 5.5, 9.5, 8.0))
                    .min(Self::stroke(u, v, 8.0, 9.5, 9.5, 8.0));
                let eye = (u - 3.0).hypot(y - 9.5) - 0.4;
                let smile = if y > 13.5 {
                    ring(12.0, 11.6, 4.4)
                } else {
                    (u - 3.97).hypot(y - 13.5)
                };
                corner.min(eye).min(smile)
            }
            // A person, and the background in dots.
            Tool::Blur => {
                let u = (x - 12.0).abs();
                let shoulders = if y < 20.0 {
                    ring(12.0, 20.0, 6.0)
                } else {
                    (u - 6.0).hypot(y - 20.0)
                };
                let dot = |du: f32, dy: f32, r: f32| (u - du).hypot(y - dy) - r;
                ring(12.0, 8.0, 3.2)
                    .min(shoulders)
                    .min(dot(9.5, 13.5, 0.2))
                    .min(dot(9.5, 8.0, 0.4))
                    .min(dot(8.0, 3.0, 0.2))
            }
            Tool::Mirror => line(&[(12.0, 3.0), (12.0, 21.0)])
                .min(line(&[(8.0, 7.0), (3.0, 17.0), (8.0, 17.0), (8.0, 7.0)]))
                .min(line(&[
                    (16.0, 7.0),
                    (21.0, 17.0),
                    (16.0, 17.0),
                    (16.0, 7.0),
                ])),
            Tool::Light => {
                let (dx, dy) = (x - 12.0, y - 12.0);
                let turn = std::f32::consts::FRAC_PI_4;
                let near = (dy.atan2(dx) / turn).round() * turn;
                let (c, s) = (near.cos(), near.sin());
                ring(12.0, 12.0, 4.0).min(seg(
                    12.0 + 8.0 * c,
                    12.0 + 8.0 * s,
                    12.0 + 10.0 * c,
                    12.0 + 10.0 * s,
                ))
            }
            Tool::Zoom => ring(10.5, 10.5, 6.5)
                .min(line(&[(20.0, 20.0), (15.2, 15.2)]))
                .min(line(&[(8.0, 10.5), (13.0, 10.5)]))
                .min(line(&[(10.5, 8.0), (10.5, 13.0)])),
            Tool::Mic => {
                let body = ((x - 12.0).hypot(y - y.clamp(6.0, 11.0)) - 3.0).abs();
                let cup = if y > 11.0 {
                    ring(12.0, 11.0, 7.0)
                } else {
                    (x - 5.0).hypot(y - 11.0).min((x - 19.0).hypot(y - 11.0))
                };
                let d = body.min(cup).min(line(&[(12.0, 18.0), (12.0, 21.0)]));
                if muted {
                    d.min(line(&[(4.0, 4.0), (20.0, 20.0)]))
                } else {
                    d
                }
            }
        };
        d - 1.0
    }
}

/// One control as it shows now. Each one is something the camera panel does too.
pub(super) struct Knob {
    pub(super) tool: Tool,
    pub(super) label: String,
    pub(super) on: bool,
    pub(super) action: Option<Action>,
}

pub(super) enum Action {
    Click(CameraAction),
    /// The phone's session, the setting it slides, and where it is, 0 to 1.
    Slide(u64, &'static str, f32),
}

/// What the window shows with a picture.
pub(super) struct Facts {
    pub(super) camera: bool,
    pub(super) mic: bool,
    pub(super) stalled: bool,
    pub(super) knobs: Vec<Knob>,
    pub(super) headline: &'static str,
    pub(super) detail: String,
    /// The picture size and the frame rate, for a window too small for the header.
    pub(super) technical: String,
}

/// Everything one drawing needs to know.
pub(super) struct Now<'a> {
    pub(super) text: &'static Text,
    pub(super) skin: Skin,
    pub(super) lid: Lid,
    /// The picture, unless none is coming.
    pub(super) live: Option<(&'a Frame, &'a Facts)>,
    /// What waits without a picture, or what waited until just now, and the code it shows.
    pub(super) idle: Option<(&'a Idle, Option<&'a Qr>)>,
    /// The update notice, also while it leaves, and whether it is still wanted.
    pub(super) banner: Option<(&'a BannerView, bool)>,
    pub(super) banner_hover: Option<BannerHit>,
    /// The buttons at the top, if the window has room for them.
    pub(super) header: bool,
    pub(super) fullscreen: bool,
    pub(super) panel_open: bool,
    pub(super) theme: ThemeButton,
    pub(super) hover: Option<&'a CameraAction>,
    /// The slider being dragged and its place, 0 to 1.
    pub(super) drag: Option<(&'static str, f32)>,
    pub(super) cursor: Option<(f32, f32)>,
    /// When the mouse or the keys were last used: the controls over an open picture hide without them.
    pub(super) activity: Instant,
}

/// The hand on the lid.
pub(super) struct Pull {
    /// `Shared::covers` when the hand took the lid.
    pub(super) covers: u32,
    from: f32,
    y: f32,
    at: f32,
    pub(super) moved: bool,
    /// The press began on the pill, so letting go there is a click.
    pub(super) on_pill: bool,
    /// Pixels a second, up is positive.
    speed: f32,
    seen: (f32, Instant),
}

impl Pull {
    const FLICK: f32 = 260.0;

    pub(super) fn new(lid: Lid, covers: u32, y: f32, on_pill: bool) -> Pull {
        Pull {
            covers,
            from: lid.pull(),
            y,
            at: lid.pull(),
            moved: false,
            on_pill,
            speed: 0.0,
            seen: (y, Instant::now()),
        }
    }

    /// Follows the mouse in a window `height` tall. Returns whether the lid is being moved.
    pub(super) fn follow(&mut self, y: f32, height: f32, scale: f32) -> bool {
        let gone = self.seen.1.elapsed().as_secs_f32();
        if gone > 0.008 {
            let speed = (self.seen.0 - y) / gone;
            self.speed = self.speed * 0.5 + speed * 0.5;
            self.seen = (y, Instant::now());
        }
        let up = self.y - y;
        self.moved |= up.abs() > 5.0 * scale;
        if self.moved {
            self.at = (self.from + up / (height * 0.62)).clamp(0.0, 1.0);
        }
        self.moved
    }

    /// The state the lid is nearest to now.
    pub(super) fn over(&self) -> Lid {
        Lid::nearest(self.at)
    }

    /// Where a lid that is let go comes to rest. A flick carries it one step.
    pub(super) fn let_go(&self, scale: f32) -> Lid {
        let to = self.over();
        let still = self.seen.1.elapsed() > Duration::from_millis(80);
        if !still && self.speed.abs() > Self::FLICK * scale && to.pull() == self.from {
            return to.step(self.speed > 0.0);
        }
        to
    }
}

#[derive(Clone, Copy)]
enum Face {
    /// Dela Gothic One, the voice of the lid.
    Display,
    Bold,
    Regular,
    /// DM Mono, for measured numbers.
    Mono,
}

pub(crate) struct Eyelid {
    pub(super) pull: Option<Pull>,
    pose: Option<Pose>,
    speed: Pose,
    last: Instant,
    /// Seconds since the frame before.
    dt: f32,
    stage: Option<Stage>,
    masks: HashMap<String, Rc<Mask>>,
    /// The pill, which is the handle of the lid.
    pub(super) tab: Rect,
    tab_width: f32,
    /// How much of the controls shows.
    tools: f32,
    /// How much of the camera panel is out and how fast it moves, and how much of the update notice.
    /// The first drawing of a window starts where they belong.
    panel: Option<f32>,
    panel_speed: f32,
    notice: Option<f32>,
    /// How much of the help shows, and how much of the theme's name beside its icon.
    help: Option<f32>,
    theme_name: f32,
    /// The control under the mouse, and how much of its name shows.
    named: Option<Tool>,
    name: f32,
    /// How much of the waiting screen shows, and since when it waits for the phone.
    idle: f32,
    waits: Option<Instant>,
    look: (f32, f32),
    pub(super) buttons: Buttons,
    pub(super) theme: Option<Rect>,
    /// Where the picture lies.
    pub(super) picture: Rect,
}

impl Eyelid {
    const REST: Duration = Duration::from_millis(2600);
    /// How long the eye looks around for the phone, so a forgotten window does not draw all day.
    const SEARCH: Duration = Duration::from_secs(20);
    const PILL: f32 = 46.0;
    /// The word on the lid that others see.
    const WORD: &str = "A…";

    pub(super) fn on_pill(&self, at: Option<(f32, f32)>) -> bool {
        at.is_some_and(|(x, y)| self.tab.contains(x, y))
    }

    pub(super) fn new() -> Eyelid {
        let nowhere = Rect::new(0.0, 0.0, 0.0, 0.0);
        Eyelid {
            pull: None,
            pose: None,
            speed: Pose::default(),
            last: Instant::now(),
            dt: 0.0,
            stage: None,
            masks: HashMap::new(),
            tab: nowhere,
            tab_width: 0.0,
            tools: 0.0,
            panel: None,
            panel_speed: 0.0,
            notice: None,
            help: None,
            theme_name: 0.0,
            named: None,
            name: 0.0,
            idle: 1.0,
            waits: None,
            look: (0.0, 0.0),
            buttons: Buttons::default(),
            theme: None,
            picture: nowhere,
        }
    }

    /// The shut lid as a still picture, for others to see instead of the phone. It is the same
    /// everywhere: Akuku's own colors, whatever theme, language or phone this computer has.
    pub(crate) fn still(w: usize, h: usize) -> Vec<u32> {
        let mut buf = vec![0; w * h];
        let mut c = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        let skin = Skin::new(&Palette::akuku(false));
        let (width, height) = (w as f32, h as f32);
        let side = width.min(height);
        let stage = Stage::new(width, height, side / 540.0, 1.0, 0.0);
        // No pill hangs in front of the eye here, so a little more of it shows.
        let mut pose = Pose::shut(&stage);
        pose.cy = pose.lid - pose.r + 0.09 * side;
        Scene::new(&pose, &stage, (0.0, 0.0), None, &skin).draw(&mut c);
        let size = 0.3 * side;
        let word = Mask::text(Self::font(Face::Display, Self::WORD), size, Self::WORD);
        let y = 0.44 * height - Mask::base(size);
        word.paint(&mut c, (width - word.w as f32) / 2.0, y, 1.0, |_| skin.text);
        buf
    }

    /// Starts from a window where nothing moves.
    #[cfg(test)]
    pub(super) fn rest(&mut self, idle: bool) {
        self.idle = f32::from(u8::from(idle));
        self.tools = 1.0;
    }

    /// Moves the camera panel out or away with the spring of the lid, from wherever it is now.
    /// Returns how much of it is out, 0 to 1.
    pub(super) fn slide(&mut self, out: bool, window: (f32, f32, f32)) -> f32 {
        let to = f32::from(u8::from(out));
        if !self.stage.is_some_and(|s| s.same_window(window)) {
            // A new size is not a move of the panel.
            (self.panel, self.panel_speed) = (None, 0.0);
        }
        let mut at = self.panel.unwrap_or(to);
        let dt = self.last.elapsed().as_secs_f32().min(0.034);
        let steps = (dt * 480.0).ceil().max(1.0);
        for _ in 0..steps as usize {
            let speed = &mut self.panel_speed;
            spring((&mut at, speed), to, (150.0, 0.86, 0.001), dt / steps);
            // It has nowhere further to go.
            if !(0.0..=1.0).contains(&at) {
                at = at.clamp(0.0, 1.0);
                self.panel_speed = 0.0;
            }
        }
        self.panel = Some(at);
        at
    }

    pub(super) fn since_drawn(&self) -> Duration {
        self.last.elapsed()
    }

    /// How far right the lid reaches, which is where the camera panel begins.
    pub(super) fn stage_width(&self) -> f32 {
        self.stage.map_or(0.0, |s| s.w)
    }

    /// Pretends that the last drawing was `ms` ago.
    #[cfg(test)]
    pub(super) fn wait(&mut self, ms: u64) {
        self.last = Instant::now()
            .checked_sub(Duration::from_millis(ms))
            .unwrap();
    }

    /// How far right of its open place the camera panel is now.
    pub(super) fn panel_away(&self) -> f32 {
        self.stage.map_or(0.0, |s| s.w - s.resting(true).w)
    }

    /// Whether the last screen without a picture is still sliding away.
    pub(super) fn leaves_idle(&self) -> bool {
        self.idle > 0.0
    }

    fn mask(&mut self, key: String, make: impl FnOnce() -> Mask) -> Rc<Mask> {
        if self.masks.len() > 200 {
            self.masks.clear();
        }
        self.masks
            .entry(key)
            .or_insert_with(|| Rc::new(make()))
            .clone()
    }

    fn font(face: Face, text: &str) -> &'static ab_glyph::FontRef<'static> {
        let f = draw::fonts();
        match face {
            Face::Display => f.display_for(text),
            Face::Bold => &f.bold,
            Face::Regular => &f.regular,
            Face::Mono => &f.mono,
        }
    }

    fn text(&mut self, face: Face, size: f32, text: &str) -> Rc<Mask> {
        self.mask(format!("t{}{size}{text}", face as u8), || {
            Mask::text(Self::font(face, text), size, text)
        })
    }

    fn fitted(face: Face, size: f32, text: &str, room: f32) -> String {
        let font = Self::font(face, text);
        draw::ellipsize(font, Mask::px(font, size), text, room)
    }

    /// Takes the time from now on. The still pictures in the tests do not move at all.
    pub(super) fn ease(at: &mut f32, to: f32, amount: f32) -> bool {
        *at += (to - *at) * amount;
        if (to - *at).abs() < 0.01 {
            *at = to;
        }
        *at != to
    }

    /// How much of the way something quick goes in the time of this drawing.
    pub(super) fn soon(&self) -> f32 {
        1.0 - (-self.dt * 12.0).exp()
    }

    /// Moves everything to now. `before` is the stage of the last drawing, if the camera panel has
    /// moved since then. Returns whether anything still moves.
    fn step(&mut self, stage: &Stage, before: Option<Stage>, now: &Now) -> bool {
        let at = Instant::now();
        let dt = at.duration_since(self.last).as_secs_f32().min(0.034);
        (self.last, self.dt) = (at, dt);
        let held = self.pull.as_ref().is_some_and(|p| p.moved);
        let pull = match &self.pull {
            Some(p) if p.moved => p.at,
            _ => now.lid.pull(),
        };
        let mood = now.idle.map_or(Mood::Scan, |(idle, _)| idle.mood);
        let help = now.idle.is_some_and(|(idle, _)| idle.help);
        let place = |s: &Stage| match now.live {
            Some(_) => Pose::at(pull, s),
            None => Pose::idle(s, mood, help),
        };
        let to = place(stage);
        let mut pose = self.pose.unwrap_or(to);
        if let Some(before) = before {
            pose.follow(&place(&before), &to);
        }
        let mut moving = false;
        let steps = (dt * 480.0).ceil().max(1.0);
        for _ in 0..steps as usize {
            moving = pose.spring(&mut self.speed, &to, dt / steps, held);
        }
        self.pose = Some(pose);

        let soon = self.soon();
        let resting = now.lid == Lid::Open && !held && now.activity.elapsed() > Self::REST;
        let shown = pull >= 0.25 && !resting;
        let want = f32::from(u8::from(shown || now.drag.is_some()));
        moving |= Self::ease(&mut self.tools, want, soon);
        let idle = f32::from(u8::from(now.live.is_none()));
        moving |= Self::ease(&mut self.idle, idle, 1.0 - (-dt * 9.0).exp());
        let notice = f32::from(u8::from(now.banner.is_some_and(|(_, wanted)| wanted)));
        moving |= Self::ease(self.notice.get_or_insert(notice), notice, soon);
        let help = f32::from(u8::from(help));
        moving |= Self::ease(self.help.get_or_insert(help), help, soon);
        let named = f32::from(u8::from(now.theme.hover));
        moving |= Self::ease(&mut self.theme_name, named, soon);

        // The pupil follows the mouse, and looks around while the phone is on its way.
        if now.live.is_some() || mood != Mood::Wait {
            self.waits = None;
        } else if self.waits.is_none() {
            self.waits = Some(at);
        }
        let searching = self.waits.filter(|t| t.elapsed() < Self::SEARCH);
        let look = match (now.live, searching, now.cursor) {
            (Some(_), _, _) => (0.0, 0.0),
            (_, Some(since), _) => {
                let t = since.elapsed().as_secs_f32();
                ((t * 2.1).sin(), 0.1 + 0.25 * (t * 4.2).sin())
            }
            (_, None, Some((x, y))) => {
                let (dx, dy) = (x - stage.w / 2.0, y - pose.cy);
                let far = dx.hypot(dy).max(1.0);
                let reach = (far / (0.35 * stage.h)).min(1.0);
                (dx / far * reach, dy / far * reach)
            }
            _ => (0.0, 0.0),
        };
        moving |= Self::ease(&mut self.look.0, look.0, soon);
        moving |= Self::ease(&mut self.look.1, look.1, soon);
        moving || searching.is_some() && now.live.is_none()
    }

    /// Draws the window left of the camera panel. Returns whether anything still moves, and where
    /// the update notice landed.
    pub(super) fn draw(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        now: &Now,
    ) -> (bool, BannerLayout) {
        let window = (stage.full, stage.h, stage.scale);
        let before = self.stage.replace(*stage);
        if !before.is_some_and(|s| s.same_window(window)) {
            // A new size is not a move of the lid. The shape of the waiting eye's picture is moot.
            self.masks.clear();
            self.speed = Pose::default();
            self.pose = None;
        }
        let before = before.filter(|s| s.panel != stage.panel && s.aspect == stage.aspect);
        let mut moving = self.step(stage, before, now);
        let pose = self.pose.unwrap_or_default();
        let frame = now.live.map(|(frame, _)| frame);
        Scene::new(&pose, stage, self.look, frame, &now.skin).draw(c);
        self.picture = pose.picture(stage);
        self.buttons.0.clear();
        self.theme = None;
        self.tab = Rect::new(0.0, 0.0, 0.0, 0.0);

        let mut banner = BannerLayout::default();
        if self.idle > 0.0
            && let Some((idle, qr)) = now.idle
        {
            // The whole screen is painted on the lid, so it leaves and comes back with it.
            let lift = (self.idle - 1.0) * stage.h;
            let shows = self.notice.unwrap_or(0.0);
            let notice = now.banner.filter(|_| shows > 0.0);
            banner = idle.draw(
                c,
                stage,
                &now.skin,
                lift,
                qr,
                notice.map(|(view, _)| (view, now.banner_hover, shows)),
                self.help.unwrap_or(0.0),
            );
            if !notice.is_some_and(|(_, wanted)| wanted) {
                // Nobody answers a notice that is already leaving.
                banner = BannerLayout::default();
            }
        }
        let pulled = pose.pulled(stage);
        // The pill shrinks with a very small window, so it never covers the whole eye.
        let u = stage.scale
            * (stage.h / (330.0 * stage.scale))
                .min(stage.w / (420.0 * stage.scale))
                .clamp(0.55, 1.0);
        self.words(c, stage, u, &pose, pulled, now);
        if let Some((_, facts)) = now.live {
            if pulled > 0.0 {
                self.corners(c, stage, pulled, now.skin.socket_text);
            }
            moving |= self.knobs(c, stage, &pose, pulled, facts, now);
            moving |= self.handle(c, stage, u, &pose, pulled, facts, now);
        }
        self.header(c, stage, pulled, now);
        (moving, banner)
    }

    /// The words painted on the lid. They ride on it, and fade between the states.
    fn words(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        u: f32,
        pose: &Pose,
        pulled: f32,
        now: &Now,
    ) {
        let (t, ink) = (now.text, now.skin.text);
        let (w, h, scale) = (stage.w, stage.h, stage.scale);
        let on = 1.0 - self.idle;
        let shut = on * (1.0 - ramp(pulled, 0.06, 0.26));
        let peek = on * ramp(pulled, 0.22, 0.42) * (1.0 - ramp(pulled, 0.6, 0.86));
        let mood = now.idle.map(|(idle, _)| idle.mood);
        let shape = Shape::of(stage);
        let slogan = now.idle.map_or("", |(idle, _)| {
            // Beside a message the code stands low, and leaves no room for the line.
            let crowded = shape == Shape::Side && !idle.alone();
            if idle.mood == Mood::Scan && crowded {
                ""
            } else {
                idle.slogan
            }
        });
        // Where the help takes the place of the code, there is nothing to scan.
        let scan = if shape == Shape::Wide {
            1.0
        } else {
            1.0 - self.help.unwrap_or(0.0)
        };
        let size = (h * 0.062).clamp(15.0 * scale, 28.0 * scale);
        // In "A ku…" the pill sits on the lid, above the whole picture, and the words above the pill.
        let above = mix(
            size * 0.75,
            (Self::PILL - 7.0) * u + size * 0.35,
            ramp(pulled, 0.0, 0.5),
        );
        for (text, alpha, rise) in [
            (t.lid_nobody, shut, above),
            (t.lid_only_you, peek, above),
            (slogan, self.idle * scan, size * 0.75),
        ] {
            let bottom = pose.lid - rise;
            if alpha <= 0.0 || text.is_empty() || bottom < size * 0.9 {
                continue;
            }
            let arc = self.mask(format!("a{w} {text}"), || {
                let font = Self::font(Face::Display, text);
                let long = draw::measure(font, Mask::px(font, size), text);
                let size = size * (w * 0.86 / long).min(1.0);
                Mask::arc(font, size, text, w, stage.bend())
            });
            let y = bottom - Mask::arc_base(size, arc.h);
            arc.paint(c, (w - arc.w as f32) / 2.0, y, alpha, |_| ink);
        }
        let waits = if mood == Some(Mood::Wait) {
            self.idle
        } else {
            0.0
        };
        let ride = pose.lid - Pose::shut(stage).lid;
        let note = match now.live {
            Some((_, facts)) if facts.mic => t.lid_mic_note,
            _ => t.lid_mic_off,
        };
        let size = (h * 0.17).min(w * 0.17).round();
        for (text, alpha, base) in [
            (t.lid_shut_word, shut, 0.331 * h + ride),
            (
                t.lid_ask_word,
                waits,
                Idle::WORD * h + (self.idle - 1.0) * h,
            ),
        ] {
            if alpha > 0.0 {
                let word = self.text(Face::Display, size, text);
                let y = base - Mask::base(size);
                word.paint(c, (w - word.w as f32) / 2.0, y, alpha, |_| ink);
            }
        }
        if shut <= 0.0 {
            return;
        }
        let size = (14.0 * scale).min(h * 0.055);
        let note = Self::fitted(Face::Bold, size, note, w - 16.0 * scale);
        let note = self.text(Face::Bold, size, &note);
        let y = 0.391 * h + size + ride - Mask::base(size);
        note.paint(c, (w - note.w as f32) / 2.0, y, shut, |_| ink);
    }

    /// The corner marks of the picture others would get, so its edges are plain to see.
    fn corners(&mut self, c: &mut Canvas, stage: &Stage, pulled: f32, color: u32) {
        let alpha = ramp(pulled, 0.42, 0.5) * (1.0 - ramp(pulled, 0.5, 0.62));
        if alpha <= 0.0 {
            return;
        }
        let (r, s) = (self.picture, stage.scale);
        let (gap, line) = (3.0 * s, 2.5 * s);
        let arm = (20.0 * s).min(r.h * 0.12);
        for right in [false, true] {
            for low in [false, true] {
                let at = |far: bool, from: f32, to: f32, long: f32| {
                    if far {
                        to + gap + line - long
                    } else {
                        from - gap - line
                    }
                };
                let x = |long| at(right, r.x, r.right(), long);
                let y = |long| at(low, r.y, r.bottom(), long);
                c.round_rect(x(arm), y(line), arm, line, 1.0, (color, alpha));
                c.round_rect(x(line), y(arm), line, arm, 1.0, (color, alpha));
            }
        }
    }

    /// The pill at the lowest point of the lid: the grip, and the one line that says who sees you.
    #[allow(
        clippy::too_many_arguments,
        reason = "each part of the pill comes from another place"
    )]
    fn handle(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        u: f32,
        pose: &Pose,
        pulled: f32,
        facts: &Facts,
        now: &Now,
    ) -> bool {
        let (w, h, t) = (stage.w, stage.h, now.text);
        let held = self.pull.as_ref().filter(|p| p.moved).map(|p| p.at);
        let open = now.lid == Lid::Open;
        let live = open && facts.camera && !facts.stalled;
        let (word, label) = match Lid::nearest(held.unwrap_or(now.lid.pull())) {
            Lid::Shut => (t.lid_shut_word, t.lid_covered),
            Lid::Peek => (t.lid_peek_word, t.lid_you),
            Lid::Open if !facts.camera => (t.lid_open_word, t.lid_no_camera),
            // Others see nothing until the lid is let go, so the pill must not say they do.
            Lid::Open if !open => (t.lid_open_word, t.lid_release),
            Lid::Open if facts.stalled => (t.lid_ask_word, t.lid_stalled),
            Lid::Open => (t.lid_open_word, t.lid_seen),
        };
        let word = self.text(Face::Display, 17.0 * u, word);
        let label = self.text(Face::Bold, 13.0 * u, label);
        // The lid covers only the picture, and people forget that.
        let heard = (!open && facts.mic).then(|| self.text(Face::Bold, 13.0 * u, t.lid_heard));
        let dot = 9.0 * u;
        let mic = 15.0 * u;
        let plain = dot + 18.0 * u + word.w as f32 + label.w as f32;
        let long = |m: &Rc<Mask>| mic + 19.0 * u + m.w as f32;
        let heard = heard.filter(|m| plain + long(m) + 44.0 * u < w);
        let content = plain + heard.as_ref().map_or(0.0, long);
        let to = (content + 32.0 * u).max(148.0 * u);
        if self.tab_width == 0.0 {
            self.tab_width = to;
        }
        self.tab_width += (to - self.tab_width) * (1.0 - (-self.dt * 16.0).exp());
        let settled = (to - self.tab_width).abs() < 0.6;
        if settled {
            self.tab_width = to;
        }
        let (tw, th) = (self.tab_width.round(), (Self::PILL * u).round());
        let lift = if pulled < 0.5 {
            mix(7.0, Self::PILL - 7.0, pulled * 2.0)
        } else {
            mix(Self::PILL - 7.0, 19.0, pulled * 2.0 - 1.0)
        } * u;
        let x = ((w - tw) / 2.0).round();
        let y = (pose.lid - lift).clamp(4.0 * u, (h - 54.0 * u).max(4.0 * u));
        self.tab = Rect::new(x, y, tw, th);
        let blur = 14.0 * u;
        let shadow = self.mask(format!("s{tw} {th}"), || Mask::pill_shadow(tw, th, blur));
        shadow.paint(c, x - blur, y - blur + 5.0 * u, 0.42, |_| 0);
        let pill = self.mask(format!("p{tw} {th}"), || Mask::pill(tw, th));
        pill.paint(c, x, y, 1.0, |_| INK);
        let mid = y + th / 2.0;
        let mut at = x + (tw - content) / 2.0 - 2.0 * u;
        let spot = self.mask(format!("d{live}{dot}"), || {
            Mask::shape(dot + 2.0, dot + 2.0, |px, py| {
                let r = dot / 2.0;
                let d = (px - r - 1.0).hypot(py - r - 1.0) - r;
                if live { d } else { d.max(-d - 2.0 * u) }
            })
        });
        let color = if live { RED } else { OFF_DOT };
        spot.paint(c, at - 1.0, mid - dot / 2.0 - 1.0, 1.0, |_| color);
        at += dot + 9.0 * u;
        // While the pill still grows, text wider than it waits outside its ends.
        let end = self.tab.right() - 6.0 * u;
        let mut put = |m: &Mask, at: f32, size: f32, color: u32| {
            if at + m.w as f32 <= end {
                let y = mid + size * 0.36 - Mask::base(size);
                m.paint(c, at, y, 1.0, |_| color);
            }
        };
        put(&word, at, 17.0 * u, now.skin.word);
        at += word.w as f32 + 9.0 * u;
        put(&label, at, 13.0 * u, WHITE);
        at += label.w as f32 + 12.0 * u;
        if let Some(heard) = &heard {
            put(heard, at + mic + 7.0 * u, 13.0 * u, now.skin.word);
            if at + mic <= end {
                let icon = self.icon(Tool::Mic, false, mic);
                let color = now.skin.word;
                icon.paint(c, at - 1.0, mid - mic / 2.0 - 1.0, 1.0, |_| color);
            }
        }
        !settled
    }

    fn icon(&mut self, tool: Tool, muted: bool, side: f32) -> Rc<Mask> {
        self.mask(format!("i{tool:?}{muted}{side}"), || {
            Mask::shape(side + 2.0, side + 2.0, |px, py| {
                let k = 24.0 / side;
                tool.icon(muted, (px - 1.0) * k, (py - 1.0) * k) / k
            })
        })
    }

    /// The controls: small ones beside the whole picture, with their names under them, and wider
    /// ones with the name inside over the picture that fills the window. Without room for names, the
    /// clear icons say theirs only under the mouse. Returns whether a name still comes or goes.
    fn knobs(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        pose: &Pose,
        pulled: f32,
        facts: &Facts,
        now: &Now,
    ) -> bool {
        // The camera panel holds them all, so they make way for it before the picture moves over.
        let away = ramp(stage.panel, 0.0, 0.3);
        if self.tools <= 0.0 || stage.tools == Tools::None || away >= 1.0 {
            return false;
        }
        let s = stage.scale;
        let alpha = self.tools * ramp(pulled, 0.1, 0.4) * (1.0 - self.idle) * (1.0 - away);
        let full = ((pulled - 0.5) * 2.0).clamp(0.0, 1.0);
        let kh = Self::PILL * s;
        let slides = |k: &Knob| matches!(k.action, Some(Action::Slide(..)));
        let mut places = Vec::new();
        if stage.tools == Tools::Row {
            let room = stage.w - 24.0 * s;
            let gap = 8.0 * s;
            let mut shown: Vec<&Knob> = facts.knobs.iter().collect();
            let long = |shown: &[&Knob], slider: f32| {
                let wide = |k: &&Knob| match k {
                    k if slides(k) => slider,
                    k if k.tool.needs_name() => 64.0 * s,
                    _ => kh,
                };
                let widths: Vec<f32> = shown.iter().map(wide).collect();
                (widths.iter().map(|w| w + gap).sum::<f32>() - gap, widths)
            };
            // The sliders give way first, one by one.
            let spare = loop {
                let sliders = shown.iter().filter(|k| slides(k)).count().max(1) as f32;
                let spare = (room - long(&shown, 0.0).0) / sliders;
                match shown.iter().position(|k| slides(k)) {
                    Some(first) if spare < 70.0 * s => shown.remove(first),
                    _ => break spare,
                };
            };
            let (length, widths) = long(&shown, spare.min(92.0 * s).floor());
            let mut x = (stage.w - length) / 2.0;
            // Under them their names, and in the corner the picture size.
            let foot = kh + 54.0 * s;
            let y = (pose.cy + pose.size / 2.0 + 18.0 * s).min(stage.h - foot);
            for (knob, wide) in shown.into_iter().zip(widths) {
                places.push((knob, Rect::new(x.round(), y.round(), wide, kh)));
                x += wide + gap;
            }
        } else {
            let wide = stage.tools == Tools::Wide;
            let rest = stage.resting(false);
            let peek = Pose::peek(&rest);
            let column = (rest.w - peek.picture(&rest).w) / 2.0;
            let gap = if wide { mix(78.0, 64.0, full) } else { 64.0 } * s;
            let middle = mix(peek.cy, 0.55 * stage.h, full);
            // In a low window the names of the last row still fit under it.
            let gap = gap.min((stage.h - middle - 42.0 * s) / 1.5);
            for left in [true, false] {
                let side: Vec<&Knob> = facts
                    .knobs
                    .iter()
                    .filter(|k| left != matches!(k.tool, Tool::Light | Tool::Zoom | Tool::Mic))
                    .collect();
                for (i, &knob) in side.iter().enumerate() {
                    let small = if !wide {
                        kh
                    } else if slides(knob) {
                        (100.0 * s).min(column - 14.0 * s)
                    } else {
                        64.0 * s
                    };
                    let kw = if wide {
                        mix(small, 142.0 * s, full)
                    } else {
                        kh
                    };
                    let inset = mix((column - small) / 2.0, 16.0 * s, full);
                    let x = if left { inset } else { stage.w - inset - kw };
                    let row = i as f32 - (side.len() as f32 - 1.0) / 2.0;
                    let y = middle - kh / 2.0 + row * gap;
                    places.push((knob, Rect::new(x.round(), y.round(), kw.round(), kh)));
                }
            }
        }
        let mut moving = false;
        if stage.tools != Tools::Wide {
            let under = |(_, r): &&(&Knob, Rect)| now.cursor.is_some_and(|(x, y)| r.contains(x, y));
            let over = places.iter().find(under).map(|(k, _)| k.tool);
            if over.is_some() && over != self.named {
                (self.named, self.name) = (over, 0.0);
            }
            let to = f32::from(u8::from(over.is_some()));
            let soon = self.soon();
            moving = Self::ease(&mut self.name, to, soon);
        }
        for (knob, r) in places {
            self.knob(c, stage, r, knob, alpha, full, now);
            if stage.tools != Tools::Wide {
                self.name(c, stage, &r, knob, alpha, full, now);
            }
        }
        moving
    }

    /// The name under a control that has no room for it inside.
    #[allow(
        clippy::too_many_arguments,
        reason = "the place, the knob and the state it is in"
    )]
    fn name(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        r: &Rect,
        knob: &Knob,
        alpha: f32,
        full: f32,
        now: &Now,
    ) {
        let s = stage.scale;
        // Its neighbor's name may stand right beside it.
        let room = match (stage.tools, knob.tool) {
            (Tools::Narrow, _) => 64.0,
            (_, Tool::Lens | Tool::Framing | Tool::Blur) => 68.0,
            (_, Tool::Mirror) => 54.0,
            _ => 92.0,
        } * s;
        let font = Self::font(Face::Bold, &knob.label);
        let long = draw::measure(font, Mask::px(font, 11.5 * s), &knob.label);
        let size = 11.5 * s * (room / long.max(1.0)).clamp(0.78, 1.0);
        let text = Self::fitted(Face::Bold, size, &knob.label, room + 1.0);
        let text = self.text(Face::Bold, size, &text);
        let w = text.w as f32;
        let x = (r.x + (r.w - w) / 2.0).clamp(4.0 * s, stage.w - w - 4.0 * s);
        let y = r.bottom() + 2.0 * s;
        // An open picture may reach under the name.
        let open = Pose::open(stage).picture(stage);
        let covered = open.bottom() > y && open.x < x + w && open.right() > x;
        let dark = if covered { full } else { 0.0 };
        // Over the picture a name shows only when somebody asks for it.
        let asked = if self.named == Some(knob.tool) {
            self.name
        } else {
            0.0
        };
        let always = if knob.tool.needs_name() {
            1.0 - dark
        } else {
            0.0
        };
        let shows = alpha * asked.max(always);
        if shows <= 0.0 {
            return;
        }
        if dark > 0.0 {
            let h = 18.0 * s;
            let ground = (INK, 0.72 * dark * shows);
            c.round_rect(x - 4.0 * s, y, w + 8.0 * s, h, h / 2.0, ground);
        }
        let ink = lerp(now.skin.socket_text, WHITE, (dark * 256.0) as u32);
        let y = y + 13.0 * s - Mask::base(size);
        text.paint(c, x, y, shows, |_| ink);
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the place, the knob and the state it is in"
    )]
    fn knob(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        r: Rect,
        knob: &Knob,
        alpha: f32,
        full: f32,
        now: &Now,
    ) {
        let s = stage.scale;
        let wide = stage.tools == Tools::Wide;
        let action = match &knob.action {
            Some(Action::Click(action)) => Some(action.clone()),
            Some(Action::Slide(id, key, _)) => Some(CameraAction::Slide(*id, key, r.x, r.w)),
            None => None,
        };
        let hover = action.is_some() && action.as_ref() == now.hover;
        let fill = match &knob.action {
            Some(Action::Slide(_, key, at)) => {
                Some(now.drag.filter(|(k, _)| k == key).map_or(*at, |(_, at)| at))
            }
            _ => None,
        };
        let split = fill.map_or(0, |f| (f * r.w) as usize);
        let ground = if hover { 0x33_33_33 } else { INK };
        let slid = lerp(now.skin.lid, INK, 155);
        let pill = self.mask(format!("k{}", r.w), || Mask::pill(r.w, r.h));
        pill.paint(c, r.x, r.y, mix(1.0, 0.82, full) * alpha, |col| {
            if col < split { slid } else { ground }
        });
        let lit = matches!(knob.tool, Tool::Framing | Tool::Blur | Tool::Mirror) && knob.on;
        let color = if lit { now.skin.word } else { WHITE };
        let side = if knob.tool.needs_name() { 23.0 } else { 20.0 } * s;
        let inside = if wide { full } else { 0.0 };
        let icon = self.icon(knob.tool, !knob.on, side);
        let x = r.x + mix((r.w - side) / 2.0, 13.0 * s, inside) - 1.0;
        icon.paint(c, x, r.y + (r.h - side) / 2.0 - 1.0, alpha, |_| color);
        if wide {
            let size = 13.0 * s;
            let label = Self::fitted(Face::Bold, size, &knob.label, 94.0 * s);
            let label = self.text(Face::Bold, size, &label);
            let y = r.y + r.h / 2.0 + size * 0.36 - Mask::base(size);
            let shows = alpha * ramp(full, 0.6, 1.0);
            label.paint(c, r.x + 40.0 * s, y, shows, |_| color);
            let size = 11.5 * s;
            let under = Self::fitted(Face::Bold, size, &knob.label, 112.0 * s);
            let under = self.text(Face::Bold, size, &under);
            let x = r.x + (r.w - under.w as f32) / 2.0;
            let shows = alpha * (1.0 - ramp(full, 0.0, 0.3));
            let color = now.skin.socket_text;
            under.paint(c, x, r.bottom() + 2.0 * s, shows, |_| color);
        }
        if alpha > 0.5
            && let Some(action) = action
        {
            self.buttons.0.push((r, action));
        }
    }

    /// What the title bar used to hold: the state and the connection on the left, the theme, the
    /// small preview, full screen and the camera panel on the right. On the lid it is painted on;
    /// over the open picture it turns into dark pills, which hide with the other controls.
    fn header(&mut self, c: &mut Canvas, stage: &Stage, pulled: f32, now: &Now) {
        let s = stage.scale;
        let live = now.live.map(|(_, facts)| facts);
        // A lid too short to hold the buttons gets the pills as well.
        let short = Pose::peek(stage).lid - stage.bend() * 0.9 < 42.0 * s && pulled > 0.25;
        let full = ((pulled - 0.5) * 2.0).clamp(0.0, 1.0);
        let dark = live.is_some() && (short || full > 0.5);
        let alpha = match live {
            None => 1.0,
            Some(_) if short => mix(1.0, self.tools, full),
            Some(_) if dark => (full * 2.0 - 1.0) * self.tools,
            Some(_) => 1.0 - full * 2.0,
        };
        let (ink, ground) = if dark {
            (WHITE, INK)
        } else {
            (now.skin.text, now.skin.text)
        };
        let ground = |hover: bool| {
            (
                ground,
                alpha
                    * match (dark, hover) {
                        (true, false) => 0.72,
                        (true, true) => 0.9,
                        (false, false) => 0.08,
                        (false, true) => 0.18,
                    },
            )
        };
        if alpha <= 0.0 {
            return;
        }
        if !now.header && live.is_some() {
            // No room for buttons, yet the picture size and the frame rate still show.
            let text = live.map_or("", |facts| facts.technical.as_str());
            if stage.w >= 300.0 * s && pulled > 0.25 {
                let size = 11.0 * s;
                let text = self.text(Face::Mono, size, text);
                let shows = self.tools * (1.0 - self.idle);
                let (w, h) = (text.w as f32 + 18.0 * s, 22.0 * s);
                let r = Rect::new(8.0 * s, stage.h - h - 8.0 * s, w, h);
                c.round_rect(r.x, r.y, r.w, r.h, h / 2.0, (INK, 0.72 * shows));
                let y = r.y + h / 2.0 + size * 0.36 - Mask::base(size);
                text.paint(c, r.x + 9.0 * s, y, shows, |_| WHITE);
            }
            return;
        }
        let side = 34.0 * s;
        let mut right = stage.w - 14.0 * s;
        let size = 13.0 * s;
        let icon = 15.0 * s;
        let name = self.text(Face::Bold, size, &now.theme.name);
        let long = name.w as f32 + icon + 28.0 * s;
        let shape = Shape::of(stage);
        // Beside the open camera panel only the symbol fits. Without a picture the name waits for the
        // mouse, and a long one would run into the code, the help or the notice.
        let named = match live {
            Some(_) => stage.fades(|w| w >= 740.0 * s),
            None if long > (0.4 * stage.w).min(200.0 * s) => 0.0,
            None if shape == Shape::Side && long > 0.24 * stage.w => 0.0,
            None => self.theme_name,
        };
        let width = mix(side, long, named);
        let r = Rect::new(right - width, 9.0 * s, width, side);
        if live.is_some() || now.theme.hover {
            c.round_rect(r.x, r.y, r.w, r.h, r.h * 0.3, ground(now.theme.hover));
        }
        let inset = mix((side - icon) / 2.0, 11.0 * s, named);
        let (cx, cy) = (r.x + inset + icon / 2.0, r.y + r.h / 2.0);
        c.contrast(cx, cy, icon / 2.0, 1.6 * s, (ink, alpha));
        let y = cy + size * 0.36 - Mask::base(size);
        let shows = alpha * ramp(named, 0.7, 1.0);
        name.paint(c, r.x + 17.0 * s + icon, y, shows, |_| ink);
        if alpha > 0.5 {
            self.theme = Some(r);
        }
        right = r.x - 6.0 * s;
        if live.is_some() {
            for (action, glyph) in [
                (CameraAction::Toggle, Glyph::Tune),
                (CameraAction::Fullscreen, Glyph::Fullscreen),
                (CameraAction::Mini, Glyph::Mini),
            ] {
                if now.fullscreen && action != CameraAction::Fullscreen {
                    continue;
                }
                let r = Rect::new(right - side, 9.0 * s, side, side);
                let on = action == CameraAction::Toggle && now.panel_open;
                let hover = now.hover == Some(&action);
                c.round_rect(
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    r.h * 0.3,
                    if on { (INK, alpha) } else { ground(hover) },
                );
                glyph.draw(c, &r, (if on { now.skin.word } else { ink }, alpha));
                if alpha > 0.5 {
                    self.buttons.0.push((r, action));
                }
                right = r.x - 6.0 * s;
            }
        }
        let mut left = if dark { 24.0 } else { 18.0 } * s;
        if live.is_none()
            && let Some((idle, _)) = now.idle
            && idle.mood == Mood::Scan
        {
            let label = self.text(Face::Bold, size, now.text.help);
            let long = label.w as f32 + 24.0 * s;
            // Beside a message in a small window the code stands at the left.
            let x = if shape == Shape::Side && !idle.alone() {
                right - long
            } else {
                14.0 * s
            };
            let r = Rect::new(x, 9.0 * s, long, side);
            let hover = now.hover == Some(&CameraAction::Help);
            let (paint, ink) = if idle.help {
                ((INK, 1.0), now.skin.word)
            } else {
                (ground(hover), ink)
            };
            c.round_rect(r.x, r.y, r.w, r.h, r.h * 0.3, paint);
            let y = r.y + r.h / 2.0 + size * 0.36 - Mask::base(size);
            label.paint(c, r.x + 12.0 * s, y, 1.0, |_| ink);
            left = r.right() + 12.0 * s;
            self.buttons.0.push((r, CameraAction::Help));
        }
        self.status(c, stage, (left, right), dark, alpha, now);
    }

    /// The two lines at the top left.
    fn status(
        &mut self,
        c: &mut Canvas,
        stage: &Stage,
        (left, right): (f32, f32),
        dark: bool,
        alpha: f32,
        now: &Now,
    ) {
        let s = stage.scale;
        let ink = if dark { WHITE } else { now.skin.text };
        let lines = match (now.live, now.idle) {
            (Some((_, facts)), _) => [facts.headline, facts.detail.as_str()],
            (None, Some((idle, _))) if Shape::of(stage) != Shape::Side => [idle.status, ""],
            (None, _) => return,
        };
        if lines[0].is_empty() {
            return;
        }
        // The middle belongs to the pill and the words above it.
        let middle = if now.live.is_some() { 150.0 } else { 0.0 };
        let room = |w: f32| (w - (stage.w - right)).min(w / 2.0 - middle * s) - left;
        let least = if now.live.is_some() { 200.0 } else { 90.0 } * s;
        let alpha = alpha * ramp(stage.fades(|w| room(w) >= least), 0.5, 1.0);
        let room = room(stage.w);
        if alpha <= 0.0 || room < 40.0 * s {
            return;
        }
        let size = 13.0 * s;
        let first = Self::fitted(Face::Bold, size, lines[0], room);
        let second = Self::fitted(Face::Regular, 12.0 * s, lines[1], room);
        let first = self.text(Face::Bold, size, &first);
        let second = self.text(Face::Regular, 12.0 * s, &second);
        if dark {
            let w = first.w.max(second.w) as f32 + 20.0 * s;
            c.round_rect(
                14.0 * s,
                9.0 * s,
                w,
                38.0 * s,
                11.0 * s,
                (INK, 0.72 * alpha),
            );
        }
        // A line on its own stands in the middle of the header, beside the buttons.
        let y = if now.live.is_some() { 24.0 } else { 30.7 };
        first.paint(c, left, y * s - Mask::base(size), alpha, |_| ink);
        second.paint(
            c,
            left,
            40.0 * s - Mask::base(12.0 * s),
            0.85 * alpha,
            |_| ink,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: u32 = 0xff_00_ff;
    const EDGE: u32 = 0x00_ff_00;

    fn skin() -> Skin {
        Skin::new(&Palette::akuku(false))
    }

    /// Draws one resting state over a picture.
    fn scene(pull: f32, w: usize, h: usize, frame: &Frame) -> (Stage, Vec<u32>) {
        let aspect = frame.width as f32 / frame.height as f32;
        let stage = Stage::new(w as f32, h as f32, 1.0, aspect, 0.0);
        let mut buf = vec![0; w * h];
        let mut c = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        let pose = Pose::at(pull, &stage);
        Scene::new(&pose, &stage, (0.0, 0.0), Some(frame), &skin()).draw(&mut c);
        assert!(!buf.contains(&0), "every pixel is painted at {w}x{h}");
        (stage, buf)
    }

    #[test]
    fn only_a_raised_lid_shows_the_picture() {
        let frame = Frame {
            width: 1280,
            height: 720,
            pixels: vec![PICTURE; 1280 * 720],
        };
        let other = Frame {
            pixels: vec![!PICTURE & 0xFF_FFFF; 1280 * 720],
            ..frame
        };
        let count = |pull, w, h| {
            let (_, buf) = scene(pull, w, h, &frame);
            buf.iter().filter(|&&p| p == PICTURE).count()
        };
        for (w, h) in [(960, 560), (1920, 1080), (384, 216), (500, 1000), (1, 1)] {
            let all = w * h;
            // Not even a shaded edge of it: another picture gives the same window.
            assert!(
                scene(0.0, w, h, &frame).1 == scene(0.0, w, h, &other).1,
                "shut at {w}x{h}"
            );
            if all == 1 {
                continue;
            }
            let peek = count(0.5, w, h);
            assert!(
                (all / 30..all / 2).contains(&peek),
                "peek at {w}x{h}: {peek}"
            );
            let open = count(1.0, w, h);
            // In a tall window the picture is as wide as the window, with the socket around it.
            let least = all.min(w * w * 9 / 16) * 3 / 4;
            assert!(open > least, "open at {w}x{h}: {open}");
        }
    }

    #[test]
    fn peeking_shows_the_picture_to_its_very_edges() {
        for (fw, fh) in [(1280, 720), (720, 1280), (640, 480)] {
            let edge = |i: usize| {
                let (x, y) = (i % fw, i / fw);
                x < 40 || y < 40 || x >= fw - 40 || y >= fh - 40
            };
            let frame = Frame {
                width: fw as u32,
                height: fh as u32,
                pixels: (0..fw * fh)
                    .map(|i| if edge(i) { EDGE } else { PICTURE })
                    .collect(),
            };
            // Around the eye the picture has two colors, so look for the tone of its edge.
            let tone = {
                let p = Photo::new(
                    &Stage::new(9.0, 9.0, 1.0, 1.0, 0.0),
                    Rect::new(0.0, 0.0, 9.0, 9.0),
                    &frame,
                    1.0,
                    &skin(),
                );
                p.tone(EDGE)
            };
            for (w, h) in [
                (960, 540),
                (1920, 1080),
                (620, 540),
                (500, 1000),
                (384, 216),
            ] {
                let (stage, buf) = scene(0.5, w, h, &frame);
                let r = Pose::peek(&stage).picture(&stage);
                let at = |x: f32, y: f32| buf[y as usize * w + x as usize];
                let (l, t, r, b) = (r.x + 2.0, r.y + 2.0, r.right() - 2.0, r.bottom() - 2.0);
                for (x, y) in [(l, t), (r, t), (l, b), (r, b)] {
                    assert_eq!(at(x, y), tone, "{fw}x{fh} at {w}x{h}: corner {x},{y}");
                }
            }
        }
    }

    #[test]
    fn mixing_keeps_the_ends_and_the_channels() {
        let (a, b) = (0x12_80_ff, 0xf0_01_00);
        assert_eq!((lerp(a, b, 0), lerp(a, b, 256)), (a, b));
        assert_eq!(lerp(a, b, 128), 0x81_40_7f);
    }

    #[test]
    fn a_step_never_skips_the_private_state() {
        assert_eq!(Lid::Shut.step(true), Lid::Peek);
        assert_eq!(Lid::Peek.step(true), Lid::Open);
        assert_eq!(Lid::Open.step(false), Lid::Peek);
        assert_eq!(Lid::Shut.step(false), Lid::Shut);
        assert_eq!(Lid::nearest(0.75), Lid::Peek);
        assert_eq!(Lid::Shut.pressed(), Lid::Peek);
        assert_eq!(Lid::Peek.pressed(), Lid::Open);
        assert_eq!(
            Lid::Open.pressed(),
            Lid::Shut,
            "covering never waits for a second press"
        );
    }
}
