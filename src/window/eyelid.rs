//! The eyelid window (`--eyelid`), a proof of concept. The window is the eye of the Akuku icon under
//! a yellow lid, and one move runs it: pull the lid up or down.
//!
//! - "A…": the lid is shut and nobody sees the picture.
//! - "A ku…": you are inside the eye, and only you see it.
//! - "A kuku!": the picture fills the window and others see it.
//!
//! What others get follows [`Lid`] in `Shared`, never the animation. Opening waits until the lid is
//! let go; covering happens at once.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ab_glyph::Font as _;
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::keyboard::{Key, NamedKey};
use winit::window::CursorIcon;

use super::{App, GOLD, INK, PUPIL, RED, Rect, WHITE};
use crate::draw::{self, Canvas};
use crate::shared::{Frame, Lid};

/// The eye socket under the lid.
const SOCKET: u32 = 0xed_b7_00;
const SLIDER: u32 = 0x6a_57_10;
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

    fn step(self, up: bool) -> Lid {
        Self::nearest(self.pull() + if up { 0.5 } else { -0.5 })
    }
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// 0 below `from`, 1 above `to`, smooth in between.
fn ramp(v: f32, from: f32, to: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Blends two pixels, two channels at a time; `f` is 0 to 256.
#[inline(always)]
fn lerp(a: u32, b: u32, f: u32) -> u32 {
    let part = |mask: u32| {
        let (a, b) = (a & mask, b & mask);
        ((a << 8).wrapping_add(b.wrapping_sub(a).wrapping_mul(f)) >> 8) & mask
    };
    part(0xff_00_ff) | part(0x00_ff_00)
}

/// A pixel with its channels far enough apart to mix all three with one multiplication.
const SPREAD: u64 = 0xff_00ff_00ff;

#[inline(always)]
fn spread(p: u32) -> u64 {
    let p = u64::from(p);
    (p | p << 24) & SPREAD
}

#[inline(always)]
fn lerp_spread(a: u64, b: u64, f: u32) -> u32 {
    let mixed = (a << 8).wrapping_add(b.wrapping_sub(a).wrapping_mul(u64::from(f)));
    let mixed = (mixed >> 8) & SPREAD;
    (mixed | mixed >> 24) as u32 & 0xff_ff_ff
}

#[inline(always)]
fn half(a: u32, b: u32) -> u32 {
    (a & b) + (((a ^ b) & 0xfe_fe_fe) >> 1)
}

#[inline(always)]
fn cover(p: &mut u32, color: u32, a: f32) {
    *p = lerp(*p, color, (a.clamp(0.0, 1.0) * 256.0) as u32);
}

/// Where the lid and the eye are, in pixels: the lowest point of the lid, the middle and the radius
/// of the eye, and how open the iris is (0 a pupil, 1 the picture fills the eye).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Pose {
    lid: f32,
    cy: f32,
    r: f32,
    iris: f32,
}

impl Pose {
    fn shut(h: f32, w: f32) -> Pose {
        let r = (0.2 * h).min(0.3 * w);
        Pose {
            lid: 0.8 * h,
            cy: 0.8 * h - r + (0.03 * h).min(14.0),
            r,
            iris: 0.0,
        }
    }

    fn peek(h: f32, w: f32) -> Pose {
        let r = (0.385 * h).min(0.455 * w);
        Pose {
            lid: 0.57 * h - r * 0.76,
            cy: 0.57 * h,
            r,
            iris: 1.0,
        }
    }

    fn open(h: f32, w: f32) -> Pose {
        Pose {
            lid: 0.095 * h,
            cy: 0.5 * h,
            r: w.hypot(h) * 0.52,
            iris: 1.0,
        }
    }

    fn at(pull: f32, w: f32, h: f32) -> Pose {
        let (a, b, t) = if pull < 0.5 {
            (Self::shut(h, w), Self::peek(h, w), pull * 2.0)
        } else {
            (Self::peek(h, w), Self::open(h, w), pull * 2.0 - 1.0)
        };
        Pose {
            lid: mix(a.lid, b.lid, t),
            cy: mix(a.cy, b.cy, t),
            r: mix(a.r, b.r, t),
            iris: if pull > 0.06 { 1.0 } else { 0.0 },
        }
    }

    /// The pull that this lid height stands for, so labels follow the lid and not the target.
    fn pulled(&self, w: f32, h: f32) -> f32 {
        let (s, p, o) = (
            Self::shut(h, w).lid,
            Self::peek(h, w).lid,
            Self::open(h, w).lid,
        );
        if self.lid > p {
            0.5 * (s - self.lid) / (s - p)
        } else {
            0.5 + 0.5 * (p - self.lid) / (p - o)
        }
        .clamp(0.0, 1.0)
    }

    /// One step of a spring toward `to`. Returns whether it still moves.
    fn spring(&mut self, speed: &mut Pose, to: &Pose, dt: f32, held: bool) -> bool {
        let mut moving = false;
        for (at, v, to, stiff, damp, rest) in [
            (&mut self.lid, &mut speed.lid, to.lid, 150.0, 0.72, 0.2),
            (&mut self.cy, &mut speed.cy, to.cy, 150.0, 0.86, 0.2),
            (&mut self.r, &mut speed.r, to.r, 150.0, 0.86, 0.2),
            (&mut self.iris, &mut speed.iris, to.iris, 120.0, 1.0, 0.002),
        ] {
            let stiff: f32 = if held && rest > 0.1 { 900.0 } else { stiff };
            *v += ((to - *at) * stiff - *v * damp * 2.0 * stiff.sqrt()) * dt;
            *at += *v * dt;
            if (to - *at).abs() < rest && v.abs() < rest * 20.0 {
                (*at, *v) = (to, 0.0);
            } else {
                moving = true;
            }
        }
        moving
    }
}

/// Everything behind the text and the buttons. Each row is drawn on its own, so a large window can
/// share the rows between threads.
struct Scene<'a> {
    w: f32,
    lid: f32,
    /// How deep the lid bends below its ends, halved.
    bend: f32,
    eye: (f32, f32, f32),
    pupil: (f32, f32, f32),
    glint: (f32, f32, f32),
    iris: f32,
    /// The circle the picture shows in, its opacity, and the picture.
    window: (f32, f32, f32),
    fade: f32,
    frame: &'a Frame,
    /// Source pixels per window pixel, and the source point under window pixel 0,0.
    zoom: f32,
    origin: (f32, f32),
    /// For every window column, the source column and how much of the next one goes in.
    columns: Vec<(u32, u32)>,
    shadow: f32,
}

#[derive(Default)]
struct Scratch {
    /// The picture line from column `first`.
    line: Vec<u64>,
    first: usize,
    soft: Vec<u32>,
}

impl Scene<'_> {
    fn new<'a>(pose: &Pose, w: f32, h: f32, scale: f32, frame: &'a Frame) -> Scene<'a> {
        let cx = w / 2.0;
        let iris = pose.iris.clamp(0.0, 1.0);
        let (r, wide) = (pose.r, ramp(iris, 0.0, 1.0));
        let pupil = (cx, pose.cy + r * 0.12, r * 0.38);
        let full = ((pose.pulled(w, h) - 0.5) * 2.0).clamp(0.0, 1.0);
        let (fw, fh) = (frame.width as f32, frame.height as f32);
        let k = (w.min(2.0 * r) / fw).max(h.min(2.0 * r) / fh);
        let mid = mix(pose.cy, h / 2.0, full);
        let zoom = 1.0 / k;
        let left = fw / 2.0 - cx * zoom + 0.5 * zoom - if zoom >= 1.5 { 1.0 } else { 0.5 };
        let columns = (0..w as usize).map(|x| {
            let at = (left + x as f32 * zoom).clamp(0.0, fw - 1.0);
            (at as u32, (at.fract() * 256.0) as u32)
        });
        Scene {
            w,
            lid: pose.lid,
            bend: 0.16 * w.min(h),
            eye: (cx, pose.cy, r),
            pupil,
            glint: (cx + r * 0.28, pupil.1 - r * 0.18, r * 0.13),
            iris,
            window: (cx, mix(pupil.1, pose.cy, wide), mix(pupil.2, r, wide)),
            fade: (iris * 4.0).min(1.0),
            frame,
            zoom,
            origin: (fw / 2.0 - cx * zoom, fh / 2.0 - mid * zoom),
            columns: columns.collect(),
            shadow: 18.0 * scale,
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

    /// The part of the picture line under the row at `y` that columns `from..to` need, already mixed
    /// from its neighbours. Above 1.5 source pixels per window pixel it averages wider, against shimmer.
    #[inline(always)]
    fn line(&self, y: f32, from: usize, to: usize, s: &mut Scratch) {
        let (fw, fh) = (self.frame.width as usize, self.frame.height as usize);
        let small = self.small();
        let at = self.origin.1 + y * self.zoom - if small { 1.0 } else { 0.5 };
        let at = at.clamp(0.0, (fh - 1) as f32);
        let (n, f) = (at as usize, (at.fract() * 256.0) as u32);
        let first = self.columns[from].0 as usize;
        let last = (self.columns[to - 1].0 as usize + 3).min(fw);
        let line = |i: usize| &self.frame.pixels[(n + i).min(fh - 1) * fw..][first..last];
        s.line.clear();
        s.first = first;
        if small {
            let three = line(0).iter().zip(line(1)).zip(line(2));
            s.soft.clear();
            s.soft
                .extend(three.map(|((&a, &b), &c)| half(lerp(a, c, f), b)));
            let next = s.soft.iter().skip(1).chain(s.soft.last());
            s.line
                .extend(s.soft.iter().zip(next).map(|(&a, &b)| spread(half(a, b))));
        } else if f == 0 {
            s.line.extend(line(0).iter().map(|&p| spread(p)));
        } else {
            let two = line(0).iter().zip(line(1));
            s.line.extend(two.map(|(&a, &b)| spread(lerp(a, b, f))));
        }
        // The column after the last one, so mixing never looks past the end.
        s.line.extend(s.line.last().copied());
    }

    fn small(&self) -> bool {
        self.zoom >= 1.5
    }

    #[inline(always)]
    fn picture(&self, row: &mut [u32], y: f32, s: &mut Scratch) {
        let Some([x0, x1, x2, x3]) = self.circle(self.window, y) else {
            return;
        };
        if x0 >= x3 {
            return;
        }
        self.line(y, x0, x3, s);
        let line = &s.line[..];
        let pixel = |x: usize| {
            let (n, f) = self.columns[x];
            let n = n as usize - s.first;
            lerp_spread(line[n], line[n + 1], f)
        };
        for x in (x0..x1).chain(x2..x3) {
            cover(
                &mut row[x],
                pixel(x),
                Self::rim(self.window, x, y) * self.fade,
            );
        }
        if self.fade < 1.0 {
            for (x, p) in (x1..x2).zip(&mut row[x1..x2]) {
                cover(p, pixel(x), self.fade);
            }
            return;
        }
        for (p, &(n, f)) in row[x1..x2].iter_mut().zip(&self.columns[x1..x2]) {
            let n = n as usize - s.first;
            *p = lerp_spread(line[n], line[n + 1], f);
        }
    }

    #[inline(always)]
    fn row(&self, index: usize, row: &mut [u32], s: &mut Scratch) {
        let y = index as f32 + 0.5;
        let width = row.len();
        // The columns the lid covers fully, touches, and shades.
        let (in0, in1) = self.lid_span(y + 0.5);
        if (in0, in1) == (0, width) {
            return row.fill(GOLD);
        }
        let eye = self.circle(self.eye, y);
        if !matches!(eye, Some([_, 0, x2, _]) if x2 == width) || self.iris < 1.0 {
            row.fill(SOCKET);
        }
        if self.iris < 1.0 {
            self.disc(row, y, self.eye, INK, 1.0);
            self.disc(row, y, self.pupil, PUPIL, 1.0);
        }
        if self.iris > 0.0 {
            self.picture(row, y, s);
        }
        if self.iris < 1.0 {
            self.disc(row, y, self.glint, WHITE, (1.0 - self.iris * 1.4).max(0.0));
        }
        let (sh0, sh1) = self.lid_span(y - self.shadow);
        for x in (sh0..in0.max(sh0)).chain(in1.max(sh0)..sh1) {
            let below = y - self.lid_at(x);
            let dark = (1.0 - below.max(0.0) / self.shadow).max(0.0);
            cover(&mut row[x], INK, 0.3 * dark * dark);
            cover(&mut row[x], GOLD, 0.5 - below);
        }
        row[in0..in1].fill(GOLD);
    }

    #[inline(always)]
    fn rows(&self, first: usize, chunk: &mut [u32], w: usize) {
        let mut s = Scratch::default();
        for (i, row) in chunk.chunks_exact_mut(w).enumerate() {
            self.row(first + i, row, &mut s);
        }
    }

    fn draw(&self, c: &mut Canvas) {
        let (w, h) = (c.w, c.h);
        let parts = if w * h > 1_200_000 { 4 } else { 1 };
        let rows = h.div_ceil(parts);
        if parts == 1 {
            return self.rows(0, c.buf, w);
        }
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

/// The controls beside the eye. Each one is something Akuku already does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tool {
    Lens,
    Framing,
    Mirror,
    Light(&'static str),
    Zoom,
    Mic,
}

impl Tool {
    /// The glyph in a 24-unit box, as the distance from its strokes.
    fn icon(self, muted: bool, x: f32, y: f32) -> f32 {
        let ring = |cx: f32, cy: f32, r: f32| ((x - cx).hypot(y - cy) - r).abs();
        let seg = |ax: f32, ay: f32, bx: f32, by: f32| {
            let (dx, dy) = (bx - ax, by - ay);
            let t = (((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            (x - ax - t * dx).hypot(y - ay - t * dy)
        };
        let line = |points: &[(f32, f32)]| {
            points
                .windows(2)
                .map(|p| seg(p[0].0, p[0].1, p[1].0, p[1].1))
                .fold(f32::MAX, f32::min)
        };
        let d = match self {
            Tool::Lens => ring(12.0, 12.0, 9.0).min(ring(12.0, 12.0, 3.5)),
            Tool::Framing => {
                let (u, v) = ((x - 12.0).abs(), (y - 12.0).abs());
                let corner = |ax: f32, ay: f32, bx: f32, by: f32| {
                    let t = ((u - ax) * (bx - ax) + (v - ay) * (by - ay)) / 16.0;
                    let t = t.clamp(0.0, 1.0);
                    (u - ax - t * (bx - ax)).hypot(v - ay - t * (by - ay))
                };
                corner(8.0, 4.0, 8.0, 8.0)
                    .min(corner(4.0, 8.0, 8.0, 8.0))
                    .min(ring(12.0, 12.0, 3.0))
            }
            Tool::Mirror => line(&[(12.0, 3.0), (12.0, 21.0)])
                .min(line(&[(8.0, 7.0), (3.0, 17.0), (8.0, 17.0), (8.0, 7.0)]))
                .min(line(&[
                    (16.0, 7.0),
                    (21.0, 17.0),
                    (16.0, 17.0),
                    (16.0, 7.0),
                ])),
            Tool::Light(_) => {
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

/// One control as it shows now.
struct Knob {
    tool: Tool,
    label: String,
    on: bool,
    /// The slider position, 0 to 1.
    fill: Option<f32>,
}

/// What the window knows besides the picture.
struct Facts {
    lid: Lid,
    camera: bool,
    mic: bool,
    knobs: Vec<Knob>,
}

struct Pull {
    from: f32,
    y: f32,
    at: f32,
    moved: bool,
    /// Pixels a second, up is positive.
    speed: f32,
    seen: (f32, Instant),
}

pub(super) struct Eyelid {
    pull: Option<Pull>,
    pose: Option<Pose>,
    speed: Pose,
    last: Instant,
    /// Seconds since the frame before.
    dt: f32,
    size: (usize, usize, f32),
    masks: HashMap<String, Rc<Mask>>,
    tab: Rect,
    tab_width: f32,
    tools: f32,
    hits: Vec<(Rect, Tool)>,
    pressed: Option<(Rect, Tool)>,
    cursor_x: f32,
    /// When the mouse last moved, because the controls over the open picture hide without it.
    awake: Instant,
}

impl Eyelid {
    const REST: Duration = Duration::from_millis(2600);
    const FLICK: f32 = 260.0;
    /// The pill size in the prototype.
    const KNOB: (f32, f32) = (134.0, 46.0);

    pub(super) fn new() -> Eyelid {
        let now = Instant::now();
        Eyelid {
            pull: None,
            pose: None,
            speed: Pose::default(),
            last: now,
            dt: 0.0,
            size: (0, 0, 0.0),
            masks: HashMap::new(),
            tab: Rect::new(0.0, 0.0, 0.0, 0.0),
            tab_width: 0.0,
            tools: 0.0,
            hits: Vec::new(),
            pressed: None,
            cursor_x: 0.0,
            awake: now,
        }
    }

    /// Without a picture the usual window shows, and the next one opens from a shut lid.
    pub(super) fn sleep(&mut self) {
        self.pose = None;
        self.pull = None;
        self.pressed = None;
        self.hits.clear();
        self.tab = Rect::new(0.0, 0.0, 0.0, 0.0);
        self.tools = 0.0;
    }

    fn mask(&mut self, key: String, make: impl FnOnce() -> Mask) -> Rc<Mask> {
        if self.masks.len() > 160 {
            self.masks.clear();
        }
        self.masks
            .entry(key)
            .or_insert_with(|| Rc::new(make()))
            .clone()
    }

    fn text(&mut self, dela: bool, size: f32, text: &str) -> Rc<Mask> {
        self.mask(format!("t{dela}{size}{text}"), || {
            let f = draw::fonts();
            Mask::text(if dela { &f.display } else { &f.bold }, size, text)
        })
    }

    /// Moves everything to now. Returns whether anything still moves.
    fn step(&mut self, lid: Lid, w: f32, h: f32) -> bool {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.034);
        (self.last, self.dt) = (now, dt);
        let held = self.pull.as_ref().is_some_and(|p| p.moved);
        let pull = match &self.pull {
            Some(p) if p.moved => p.at,
            _ => lid.pull(),
        };
        let to = Pose::at(pull, w, h);
        let mut pose = self.pose.unwrap_or_else(|| Pose::shut(h, w));
        let mut moving = false;
        let steps = (dt * 480.0).ceil().max(1.0);
        for _ in 0..steps as usize {
            moving = pose.spring(&mut self.speed, &to, dt / steps, held);
        }
        self.pose = Some(pose);

        let resting = lid == Lid::Open && !held && self.awake.elapsed() > Self::REST;
        let shown = pull >= 0.25 && !resting;
        let want = f32::from(u8::from(shown || self.pressed.is_some()));
        self.tools += (want - self.tools) * (1.0 - (-dt * 12.0).exp());
        if (want - self.tools).abs() < 0.01 {
            self.tools = want;
        } else {
            moving = true;
        }
        moving
    }

    fn draw(&mut self, c: &mut Canvas, scale: f32, frame: &Frame, facts: &Facts) -> bool {
        if self.size != (c.w, c.h, scale) {
            self.size = (c.w, c.h, scale);
            self.masks.clear();
            self.pose = self
                .pose
                .map(|_| Pose::at(facts.lid.pull(), c.w as f32, c.h as f32));
            self.speed = Pose::default();
        }
        let (w, h) = (c.w as f32, c.h as f32);
        let mut moving = self.step(facts.lid, w, h);
        let pose = self.pose.unwrap_or_default();
        let scene = Scene::new(&pose, w, h, scale, frame);
        scene.draw(c);

        let pulled = pose.pulled(w, h);
        self.words(c, scale, &pose, pulled, facts.mic, scene.bend);
        // The pill shrinks with a very small window, so it never covers the whole eye.
        let u = scale
            * (h / (330.0 * scale))
                .min(w / (420.0 * scale))
                .clamp(0.55, 1.0);
        self.knobs(c, scale, pulled, facts);
        moving |= self.handle(c, u, &pose, pulled, facts);
        moving
    }

    /// The words painted on the lid. They ride on it, and fade between the states.
    fn words(
        &mut self,
        c: &mut Canvas,
        scale: f32,
        pose: &Pose,
        pulled: f32,
        mic: bool,
        bend: f32,
    ) {
        let (w, h) = (c.w as f32, c.h as f32);
        let shut = 1.0 - ramp(pulled, 0.06, 0.26);
        let peek = ramp(pulled, 0.22, 0.42) * (1.0 - ramp(pulled, 0.6, 0.86));
        let size = (h * 0.062).clamp(15.0 * scale, 28.0 * scale);
        for (text, alpha) in [("Nikt nie patrzy", shut), ("Widzisz tylko ty", peek)] {
            if alpha <= 0.0 {
                continue;
            }
            let arc = self.mask(format!("a{text}"), || {
                Mask::arc(&draw::fonts().display, size, text, w, bend)
            });
            let y = pose.lid - size * 0.75 - Mask::arc_base(size, arc.h);
            arc.paint(c, (w - arc.w as f32) / 2.0, y, alpha, |_| INK);
        }
        if shut <= 0.0 {
            return;
        }
        let ride = pose.lid - Pose::shut(h, w).lid;
        let size = (h * 0.17).round();
        let word = self.text(true, size, "A…");
        let y = 0.331 * h + ride - Mask::base(size);
        word.paint(c, (w - word.w as f32) / 2.0, y, shut, |_| INK);
        let size = 14.0 * scale;
        let note = self.text(
            false,
            size,
            if mic {
                "Nadal cię słychać."
            } else {
                "Mikrofon też jest wyłączony."
            },
        );
        let y = 0.391 * h + 15.0 * scale + ride - Mask::base(size);
        note.paint(c, (w - note.w as f32) / 2.0, y, shut, |_| INK);
    }

    /// The pill at the lowest point of the lid: the grip, and the one line that says who sees you.
    fn handle(&mut self, c: &mut Canvas, u: f32, pose: &Pose, pulled: f32, facts: &Facts) -> bool {
        let (w, h) = (c.w as f32, c.h as f32);
        let held = self.pull.as_ref().filter(|p| p.moved).map(|p| p.at);
        let live = facts.lid == Lid::Open;
        let (word, label) = match Lid::nearest(held.unwrap_or(facts.lid.pull())) {
            Lid::Shut => ("A…", "Zasłonięte"),
            Lid::Peek => ("A ku…", "Tylko ty"),
            // Others see nothing until the lid is let go, so the pill must not say they do.
            Lid::Open if !live => ("A kuku!", "Puść, a cię zobaczą"),
            Lid::Open if !facts.camera => ("A kuku!", "Brak kamery w systemie"),
            Lid::Open => ("A kuku!", "Widzą cię"),
        };
        let word = self.text(true, 17.0 * u, word);
        let label = self.text(false, 13.0 * u, label);
        let dot = 9.0 * u;
        let content = dot + 18.0 * u + word.w as f32 + label.w as f32;
        let to = (content + 32.0 * u).max(148.0 * u);
        if self.tab_width == 0.0 {
            self.tab_width = to;
        }
        self.tab_width += (to - self.tab_width) * (1.0 - (-self.dt * 16.0).exp());
        let settled = (to - self.tab_width).abs() < 0.6;
        if settled {
            self.tab_width = to;
        }
        let (tw, th) = (self.tab_width.round(), (46.0 * u).round());
        let lift = mix(7.0, 19.0, ((pulled - 0.5) * 2.0).clamp(0.0, 1.0)) * u;
        let x = ((w - tw) / 2.0).round();
        let y = (pose.lid - lift).clamp(4.0 * u, (h - 54.0 * u).max(4.0 * u));
        self.tab = Rect::new(x, y, tw, th);
        let blur = 14.0 * u;
        let shadow = self.mask(format!("s{tw}"), || Mask::pill_shadow(tw, th, blur));
        shadow.paint(c, x - blur, y - blur + 5.0 * u, 0.42, |_| 0);
        let pill = self.mask(format!("p{tw}"), || Mask::pill(tw, th));
        pill.paint(c, x, y, 1.0, |_| INK);
        let mid = y + th / 2.0;
        let mut at = x + (tw - content) / 2.0 - 2.0 * u;
        let spot = self.mask(format!("d{live}"), || {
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
        let fits = |x: f32, m: &Mask| x + m.w as f32 <= self.tab.right() - 6.0 * u;
        if fits(at, &word) {
            let y = mid + 17.0 * u * 0.36 - Mask::base(17.0 * u);
            word.paint(c, at, y, 1.0, |_| GOLD);
        }
        at += word.w as f32 + 9.0 * u;
        if fits(at, &label) {
            let y = mid + 13.0 * u * 0.36 - Mask::base(13.0 * u);
            label.paint(c, at, y, 1.0, |_| WHITE);
        }
        !settled
    }

    fn knobs(&mut self, c: &mut Canvas, scale: f32, pulled: f32, facts: &Facts) {
        self.hits.clear();
        let (w, h) = (c.w as f32, c.h as f32);
        if self.tools <= 0.0 || h < 330.0 * scale || w < 420.0 * scale {
            return;
        }
        let alpha = self.tools * ramp(pulled, 0.1, 0.4);
        let full = ((pulled - 0.5) * 2.0).clamp(0.0, 1.0);
        let small = w < 700.0 * scale;
        let kh = Self::KNOB.1 * scale;
        let kw = if small { kh } else { Self::KNOB.0 * scale };
        let peek =
            ((w / 2.0 - (0.385 * h).min(0.455 * w) - kw) / 2.0 - 4.0 * scale).max(6.0 * scale);
        let edge = mix(peek, 16.0 * scale, full);
        let ink = mix(1.0, 0.82, full) * alpha;
        let pill = self.mask("k".into(), || Mask::pill(kw, kh));
        let gap = if small { 58.0 } else { 64.0 } * scale;
        for left in [true, false] {
            let side: Vec<&Knob> = facts
                .knobs
                .iter()
                .filter(|k| left == matches!(k.tool, Tool::Lens | Tool::Framing | Tool::Mirror))
                .collect();
            for (i, knob) in side.iter().enumerate() {
                let row = i as f32 - (side.len() as f32 - 1.0) / 2.0;
                // The column follows the curve of the eye.
                let bow = if small {
                    0.0
                } else {
                    14.0 * (row.abs() - 0.5) * scale * (1.0 - full)
                };
                let inset = edge + bow;
                let x = if left { inset } else { w - inset - kw }.round();
                let y = (h * 0.57 - kh / 2.0 + row * gap).round();
                let r = Rect::new(x, y, kw, kh);
                let fill = self.slide(knob.tool, &r).or(knob.fill);
                let split = fill.map_or(0, |f| (f * kw) as usize);
                pill.paint(c, x, y, ink, |col| if col < split { SLIDER } else { INK });
                let muted = !knob.on;
                let side = 20.0 * scale;
                let icon = self.mask(format!("i{:?}{muted}", knob.tool), || {
                    Mask::shape(side + 2.0, side + 2.0, |px, py| {
                        let k = 24.0 / side;
                        knob.tool.icon(muted, (px - 1.0) * k, (py - 1.0) * k) / k
                    })
                });
                let lit = matches!(knob.tool, Tool::Framing | Tool::Mirror) && knob.on;
                let color = if lit { GOLD } else { WHITE };
                let ix = if small {
                    (kw - side) / 2.0
                } else {
                    13.0 * scale
                };
                icon.paint(c, x + ix - 1.0, y + (kh - side) / 2.0 - 1.0, alpha, |_| {
                    color
                });
                if !small {
                    let size = 13.0 * scale;
                    let room = kw - 50.0 * scale;
                    let bold = &draw::fonts().bold;
                    let text = draw::ellipsize(bold, Mask::px(bold, size), &knob.label, room);
                    let label = self.text(false, size, &text);
                    let ty = y + kh / 2.0 + size * 0.36 - Mask::base(size);
                    label.paint(c, x + 40.0 * scale, ty, alpha, |_| color);
                }
                if alpha > 0.5 {
                    self.hits.push((r, knob.tool));
                }
            }
        }
    }

    /// The position of a slider that is being dragged.
    fn slide(&self, tool: Tool, r: &Rect) -> Option<f32> {
        let (_, pressed) = self.pressed.as_ref()?;
        (*pressed == tool && matches!(tool, Tool::Light(_) | Tool::Zoom))
            .then(|| ((self.cursor_x - r.x) / r.w).clamp(0.0, 1.0))
    }
}

/// Logs how long drawing takes, once a second, when AKUKU_DRAW_TIMING is set.
pub(super) struct Meter {
    since: Instant,
    took: Vec<f32>,
}

impl Meter {
    pub(super) fn from_env() -> Option<Meter> {
        std::env::var_os("AKUKU_DRAW_TIMING").map(|_| Meter {
            since: Instant::now(),
            took: Vec::new(),
        })
    }

    pub(super) fn add(&mut self, from: Instant) {
        self.took.push(from.elapsed().as_secs_f32() * 1000.0);
        let span = self.since.elapsed().as_secs_f32();
        if span < 1.0 {
            return;
        }
        self.took.sort_by(f32::total_cmp);
        let n = self.took.len();
        println!(
            "draw: {:.1} a second, median {:.2} ms, p95 {:.2} ms, max {:.2} ms",
            n as f32 / span,
            self.took[n / 2],
            self.took[(n * 95 / 100).min(n - 1)],
            self.took[n - 1],
        );
        self.took.clear();
        self.since = Instant::now();
    }
}

impl App {
    /// The setting the phone reported for `key`, and whether the computer may change it.
    fn phone_setting<'a>(controls: &'a str, key: &str) -> Option<(&'a str, bool)> {
        controls.split(';').find_map(|part| {
            let rest = part.strip_prefix(key)?;
            let value = rest.strip_prefix('=').map(|v| (v, true));
            value.or(rest.strip_prefix('~').map(|v| (v, false)))
        })
    }

    fn eyelid_facts(&self, lid: Lid) -> Facts {
        let s = &self.shared;
        let (_, controls) = s.controls();
        let get = |key: &str| Self::phone_setting(&controls, key).filter(|(_, edit)| *edit);
        let place = |key: &str| {
            let at = Self::phone_setting(&controls, &format!("@{key}"))?.0;
            Some(at.parse::<f32>().ok()? / 10000.0)
        };
        let mut knobs = Vec::new();
        let mut add = |tool, label: String, on, fill| {
            knobs.push(Knob {
                tool,
                label,
                on,
                fill,
            });
        };
        if let Some((lens, _)) = get("lens") {
            add(
                Tool::Lens,
                self.text.control_value("lens", lens, true),
                true,
                None,
            );
        }
        add(Tool::Framing, "Śledź twarz".into(), s.framing(), None);
        if let Some((flip, _)) = get("flip") {
            add(Tool::Mirror, "Lustro".into(), flip == "Mirror", None);
        }
        let light = ["exposureCompensation", "brightness"];
        if let Some((key, at)) = light.iter().find_map(|k| Some((*k, place(k)?))) {
            add(Tool::Light(key), "Światło".into(), true, Some(at));
        }
        if let (Some((zoom, _)), Some(at)) = (get("zoom"), place("zoom")) {
            let label = format!("Zoom {}", zoom.replace('.', ","));
            add(Tool::Zoom, label, true, Some(at));
        }
        let mic = s.mic();
        let label = if mic { "Słychać cię" } else { "Wyciszony" };
        add(Tool::Mic, label.into(), mic, None);
        Facts {
            lid,
            camera: self.eyelid_has_camera(),
            mic,
            knobs,
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn eyelid_has_camera(&self) -> bool {
        self.shared.camera_device().is_some()
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    fn eyelid_has_camera(&self) -> bool {
        false
    }

    pub(super) fn draw_eyelid(&mut self, lid: Lid, frame: &Frame) {
        let facts = self.eyelid_facts(lid);
        let Some((window, surface)) = self.window.as_mut() else {
            return;
        };
        let size = window.inner_size();
        let (Some(w), Some(h)) = (
            std::num::NonZeroU32::new(size.width),
            std::num::NonZeroU32::new(size.height),
        ) else {
            return;
        };
        let scale = window.scale_factor() as f32;
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else {
            return;
        };
        let start = Instant::now();
        let mut canvas = Canvas {
            buf: &mut buffer,
            w: size.width as usize,
            h: size.height as usize,
        };
        let moving = self.eyelid.draw(&mut canvas, scale, frame, &facts);
        if let Some(meter) = &mut self.meter {
            meter.add(start);
        }
        // The next redraw waits for the screen, so the animation is smooth and never spins.
        window.pre_present_notify();
        let _ = buffer.present();
        self.shared
            .set_lid_moving(moving || self.eyelid.pull.is_some());
        if moving {
            window.request_redraw();
        }
        self.eyelid_cursor();
    }

    fn eyelid_cursor(&self) {
        let Some((window, _)) = &self.window else {
            return;
        };
        let over = |r: &Rect| self.cursor.is_some_and(|(x, y)| r.contains(x, y));
        window.set_cursor(if self.eyelid.pull.as_ref().is_some_and(|p| p.moved) {
            CursorIcon::Grabbing
        } else if self.eyelid.hits.iter().any(|(r, _)| over(r)) {
            CursorIcon::Pointer
        } else if over(&self.eyelid.tab) {
            CursorIcon::Grab
        } else {
            CursorIcon::Default
        });
    }

    /// Mouse and keys while the eyelid shows a picture. Returns whether the event is used up.
    pub(super) fn eyelid_event(&mut self, event: &WindowEvent) -> bool {
        let Some(lid) = self.shared.lid() else {
            return false;
        };
        if self.eyelid.pose.is_none() {
            return false;
        }
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                self.cursor = Some((x, y));
                self.eyelid.cursor_x = x;
                self.eyelid.awake = Instant::now();
                self.eyelid_drag(lid, y);
                self.eyelid_cursor();
                self.eyelid_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let Some((x, y)) = self.cursor else {
                    return true;
                };
                self.eyelid.cursor_x = x;
                self.eyelid.awake = Instant::now();
                let hit = self.eyelid.hits.iter().find(|(r, _)| r.contains(x, y));
                self.eyelid.pressed = hit.copied();
                if self.eyelid.pressed.is_none() {
                    self.eyelid.pull = Some(Pull {
                        from: lid.pull(),
                        y,
                        at: lid.pull(),
                        moved: false,
                        speed: 0.0,
                        seen: (y, Instant::now()),
                    });
                }
                self.eyelid_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => {
                if let Some(pressed) = self.eyelid.pressed.take() {
                    self.eyelid_tool(pressed);
                } else if let Some(pull) = self.eyelid.pull.take() {
                    self.eyelid_let_go(lid, &pull);
                }
                self.refresh();
            }
            // The mouse or the focus is gone mid-pull: the lid stays with what others see now.
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.eyelid.pull = None;
                self.eyelid.pressed = None;
                self.eyelid_redraw();
                return false;
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        repeat,
                        ..
                    },
                ..
            } if Self::plain_letter(self.modifiers) => {
                let to = match logical_key {
                    Key::Named(NamedKey::Space) if lid == Lid::Shut => Lid::Open,
                    Key::Named(NamedKey::Space) => Lid::Shut,
                    Key::Named(NamedKey::ArrowUp) => lid.step(true),
                    Key::Named(NamedKey::ArrowDown) => lid.step(false),
                    // The panel belongs to the usual window.
                    Key::Character(c) if c.eq_ignore_ascii_case("d") => return true,
                    _ => return false,
                };
                if !repeat {
                    self.eyelid.pull = None;
                    self.shared.set_lid(to);
                    self.refresh();
                }
            }
            _ => return false,
        }
        true
    }

    fn eyelid_redraw(&self) {
        if let Some((window, _)) = &self.window {
            window.request_redraw();
        }
    }

    fn eyelid_drag(&mut self, lid: Lid, y: f32) {
        let Some((window, _)) = &self.window else {
            return;
        };
        let height = window.inner_size().height as f32;
        let slack = 5.0 * window.scale_factor() as f32;
        let Some(pull) = self.eyelid.pull.as_mut() else {
            return;
        };
        let gone = pull.seen.1.elapsed().as_secs_f32();
        if gone > 0.008 {
            let speed = (pull.seen.0 - y) / gone;
            pull.speed = pull.speed * 0.5 + speed * 0.5;
            pull.seen = (y, Instant::now());
        }
        let up = pull.y - y;
        pull.moved |= up.abs() > slack;
        if !pull.moved {
            return;
        }
        pull.at = (pull.from + up / (height * 0.62)).clamp(0.0, 1.0);
        // The picture needs to be there as soon as the lid moves.
        self.shared.set_lid_moving(true);
        // Covering cannot wait for the hand: others lose the picture as the lid comes down.
        if lid == Lid::Open && Lid::nearest(pull.at) != Lid::Open {
            self.shared.set_lid(Lid::Peek);
            self.refresh();
        }
    }

    fn eyelid_let_go(&mut self, lid: Lid, pull: &Pull) {
        if !pull.moved {
            let over = |(x, y): (f32, f32)| self.eyelid.tab.contains(x, y);
            if self.cursor.is_some_and(over) {
                self.shared.set_lid(match lid {
                    Lid::Open => Lid::Shut,
                    lid => lid.step(true),
                });
            }
            return;
        }
        let mut to = Lid::nearest(pull.at);
        let scale = self.window.as_ref().map_or(1.0, |(w, _)| w.scale_factor()) as f32;
        let still = pull.seen.1.elapsed() > Duration::from_millis(80);
        if !still && pull.speed.abs() > Eyelid::FLICK * scale && to.pull() == pull.from {
            to = to.step(pull.speed > 0.0);
        }
        self.shared.set_lid(to);
    }

    fn eyelid_tool(&mut self, (r, tool): (Rect, Tool)) {
        let (id, controls) = self.shared.controls();
        let slid = ((self.eyelid.cursor_x - r.x) / r.w).clamp(0.0, 1.0) * 10000.0;
        if let Tool::Light(_) | Tool::Zoom = tool {
            let key = if let Tool::Light(key) = tool {
                key
            } else {
                "zoom"
            };
            return self
                .shared
                .adjust(id, format!("adjust:{key}:{}", slid.round()));
        }
        if !self.cursor.is_some_and(|(x, y)| r.contains(x, y)) {
            return;
        }
        match tool {
            Tool::Framing => self.set_framing(!self.shared.framing()),
            Tool::Lens => self.shared.adjust(id, "adjust:lens:+".into()),
            Tool::Mirror => {
                let on = Self::phone_setting(&controls, "flip").is_some_and(|f| f.0 == "Mirror");
                let way = if on { "-" } else { "+" };
                self.shared.adjust(id, format!("adjust:flip:{way}"));
            }
            // The computer can only mute. The phone turns the microphone on.
            _ if self.shared.mic() => self.shared.adjust(id, "adjust:mic:+".into()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Draws one resting state over a magenta picture and counts its pixels.
    fn picture_pixels(pull: f32, w: usize, h: usize) -> usize {
        const PICTURE: u32 = 0xff_00_ff;
        let frame = Frame {
            width: 1280,
            height: 720,
            pixels: vec![PICTURE; 1280 * 720],
        };
        let mut buf = vec![0; w * h];
        let mut c = Canvas {
            buf: &mut buf,
            w,
            h,
        };
        let pose = Pose::at(pull, w as f32, h as f32);
        Scene::new(&pose, w as f32, h as f32, 1.0, &frame).draw(&mut c);
        assert!(!buf.contains(&0), "every pixel is painted at {w}x{h}");
        buf.iter().filter(|&&p| p == PICTURE).count()
    }

    #[test]
    fn only_a_raised_lid_shows_the_picture() {
        for (w, h) in [(960, 560), (1920, 1080), (384, 216), (500, 1000), (1, 1)] {
            let all = w * h;
            assert_eq!(picture_pixels(0.0, w, h), 0, "shut at {w}x{h}");
            if all == 1 {
                continue;
            }
            let peek = picture_pixels(0.5, w, h);
            assert!(
                (all / 20..all / 2).contains(&peek),
                "peek at {w}x{h}: {peek}"
            );
            let open = picture_pixels(1.0, w, h);
            assert!(open > all * 3 / 4, "open at {w}x{h}: {open}");
        }
    }

    #[test]
    fn mixing_keeps_the_ends_and_the_channels() {
        let (a, b) = (0x12_80_ff, 0xf0_01_00);
        for mix in [lerp, |a, b, f| lerp_spread(spread(a), spread(b), f)] {
            assert_eq!((mix(a, b, 0), mix(a, b, 256)), (a, b));
            assert_eq!(mix(a, b, 128), 0x81_40_7f);
        }
    }

    #[test]
    fn a_step_never_skips_the_private_state() {
        assert_eq!(Lid::Shut.step(true), Lid::Peek);
        assert_eq!(Lid::Peek.step(true), Lid::Open);
        assert_eq!(Lid::Open.step(false), Lid::Peek);
        assert_eq!(Lid::Shut.step(false), Lid::Shut);
        assert_eq!(Lid::nearest(0.75), Lid::Peek);
    }
}
