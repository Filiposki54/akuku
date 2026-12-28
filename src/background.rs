//! Background blur: the person stays sharp and everything behind them is blurred.
//!
//! The model (`segment.rs`) runs on its own thread. The output thread waits for it only while there
//! is time before the next frame; otherwise the newest finished mask is fitted to the picture's
//! edges, so a slow computer gets a rougher edge and never a late picture. Everything but the last
//! step happens on the model's 256 x 256 grid.
//!
//! What is not surely the person is blurred: with no mask for this picture (the first frames,
//! another lens, a failed model) the whole picture is. While the switch is off there is no thread
//! and no model in memory.

use std::mem::take;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame::Video;

use crate::output::Scaler;
use crate::segment::{SIDE, Segmenter};
use crate::shared::Orientation;

const CELLS: usize = SIDE * SIDE;
/// The shortest time between two masks, so 60 fps asks for one every other frame.
const EVERY: f32 = 0.025;
/// The share of one processor core the model may take. A slow computer gets fewer masks.
const MODEL_SHARE: f32 = 0.65;
/// A mask older than this no longer says where the person is.
const STALE: Duration = Duration::from_millis(500);
/// A cell that changed by the first since its mask was made is less surely the person, and by the
/// second not at all: what a lowered arm uncovers is blurred at once, before the next mask.
const CHANGED: (f32, f32) = (0.10, 0.20);
/// A cell that looks like a part of the person this many cells away is that part, which moved.
const MOVE: usize = 3;
/// The exposure does not settle by more than this between a mask and the picture it is used for.
const EXPOSURE: f32 = 0.1;
/// The longest the output waits for the mask of the frame it is showing.
const MAX_WAIT: Duration = Duration::from_millis(25);
/// The share of the time between two frames that waiting and blurring may take together.
const SHARE: f32 = 0.75;
/// The matte is stretched between these, so faint leftovers of the background go to nothing.
const LOW: f32 = 0.3;
const HIGH: f32 = 0.8;
/// Blur radius of each of the three passes, in grid cells along the longer side.
const BLUR: usize = 4;
/// Edge filter radius, and how little contrast already counts as an edge.
const EDGE_RADIUS: usize = 3;
const EDGE_EPS: f32 = 6e-3;
/// Colour is squeezed into a narrower range than brightness; this evens them out for the edges.
const COLOUR: f32 = 2.0;
/// A smaller share of the picture than this is not a person.
const MIN_PERSON: f32 = 0.004;

/// Which picture a mask was made for. Another stream or turn makes it useless.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shot {
    pub stream: u32,
    pub orient: Orientation,
}

/// Why the blur does not work as it should, for the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The computer cannot keep up at this quality.
    Slow,
    /// There is no mask at all, so the whole picture is blurred.
    Failed,
}

/// The shot, the size, and how many times the picture was interrupted.
type Key = (Shot, u32, u32, u32);

/// The picture on the grid: Y, U and V in 0..1.
#[derive(Clone)]
struct Small {
    planes: [Vec<f32>; 3],
    full_range: bool,
}

impl Small {
    fn new() -> Self {
        Small {
            planes: std::array::from_fn(|_| vec![0.0; CELLS]),
            full_range: false,
        }
    }

    /// Averages 3 x 3 samples spread over each cell, which costs the same at every picture size.
    fn shrink(&mut self, src: &Video) {
        self.full_range = src.format() == Pixel::YUVJ420P;
        for (p, small) in self.planes.iter_mut().enumerate() {
            let (w, h) = (src.plane_width(p) as usize, src.plane_height(p) as usize);
            let (stride, data) = (src.stride(p), src.data(p));
            let at = |i: usize, size: usize| (2 * i + 1) * size / (6 * SIDE);
            let xs: [[usize; 3]; SIDE] =
                std::array::from_fn(|x| std::array::from_fn(|i| at(3 * x + i, w)));
            for (y, row) in small.as_chunks_mut::<SIDE>().0.iter_mut().enumerate() {
                let rows: [&[u8]; 3] =
                    std::array::from_fn(|i| &data[at(3 * y + i, h) * stride..][..w]);
                for (o, x) in row.iter_mut().zip(&xs) {
                    let mut sum = 0u32;
                    for r in rows {
                        sum += u32::from(r[x[0]]) + u32::from(r[x[1]]) + u32::from(r[x[2]]);
                    }
                    *o = sum as f32 * (1.0 / (9.0 * 255.0));
                }
            }
        }
    }

    /// BT.709, which only the model sees.
    fn rgb(&self, out: &mut [f32]) {
        let (floor, luma, chroma) = if self.full_range {
            (0.0, 1.0, 1.0)
        } else {
            (16.0 / 255.0, 255.0 / 219.0, 255.0 / 224.0)
        };
        let [y, u, v] = &self.planes;
        for (((o, y), u), v) in out.as_chunks_mut::<3>().0.iter_mut().zip(y).zip(u).zip(v) {
            let l = (y - floor) * luma;
            let (cb, cr) = ((u - 0.502) * chroma, (v - 0.502) * chroma);
            o[0] = (l + 1.5748 * cr).clamp(0.0, 1.0);
            o[1] = (l - 0.1873 * cb - 0.4681 * cr).clamp(0.0, 1.0);
            o[2] = (l + 1.8556 * cb).clamp(0.0, 1.0);
        }
    }

    /// How much one cell changed between two pictures.
    fn change(&self, other: &Small, i: usize) -> f32 {
        let d = |p: usize| (self.planes[p][i] - other.planes[p][i]).abs();
        d(0) + COLOUR * (d(1) + d(2))
    }
}

/// A picture for the model, and after it the mask that came out. The buffers go back and forth
/// between the two threads.
struct Job {
    key: Key,
    taken: Instant,
    small: Small,
    /// How surely each cell is the person, 0..1.
    mask: Vec<f32>,
    /// How long the mask took.
    took: Duration,
}

/// What passes between the output thread and the mask thread.
#[derive(Default)]
struct Post {
    input: Option<Job>,
    done: Option<Job>,
    spare: Option<Job>,
    busy: bool,
    failed: bool,
    stop: bool,
    count: u32,
}

#[derive(Default)]
struct Mailbox {
    post: Mutex<Post>,
    wake: Condvar,
    ready: Condvar,
}

/// The mask thread. Dropping it stops the thread, which frees the model once it is done with its
/// current picture; the output does not wait for that.
struct Masker {
    mailbox: Arc<Mailbox>,
    thread: Option<JoinHandle<()>>,
}

impl Masker {
    fn start() -> Self {
        let mailbox = Arc::new(Mailbox::default());
        let inbox = mailbox.clone();
        let thread = thread::Builder::new()
            .name("background".into())
            .spawn(move || Self::run(&inbox))
            .map_err(|e| eprintln!("Background blur: could not start: {e}"))
            .ok();
        Masker { mailbox, thread }
    }

    fn run(mailbox: &Mailbox) {
        let model = match Segmenter::load() {
            Ok(model) => model,
            Err(e) => {
                eprintln!("Background blur: the model did not load: {e}");
                return;
            }
        };
        let mut rgb = vec![0.0; CELLS * 3];
        let mut mask = Mask::new();
        let mut told = false;
        loop {
            let mut job = {
                let post = mailbox.post.lock().unwrap();
                let mut post = mailbox
                    .wake
                    .wait_while(post, |p| p.input.is_none() && !p.stop)
                    .unwrap();
                if post.stop {
                    return;
                }
                post.busy = true;
                post.input.take().unwrap()
            };
            let started = Instant::now();
            job.small.rgb(&mut rgb);
            let result = model.run(&rgb, &mut job.mask);
            if result.is_ok() {
                mask.settle(&mut job);
            }
            job.took = started.elapsed();
            let mut post = mailbox.post.lock().unwrap();
            post.busy = false;
            post.failed = result.is_err();
            match result {
                Ok(()) => {
                    post.count += 1;
                    if let Some(old) = post.done.replace(job) {
                        post.spare = Some(old);
                    }
                }
                Err(e) => {
                    post.spare = Some(job);
                    if !told {
                        eprintln!("Background blur: the model failed: {e}");
                        told = true;
                    }
                }
            }
            drop(post);
            mailbox.ready.notify_one();
        }
    }

    fn idle(&self) -> bool {
        let post = self.mailbox.post.lock().unwrap();
        post.input.is_none() && !post.busy
    }

    /// Whether masks have stopped coming: the model does not load, fails, or its thread is gone.
    fn failed(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
            || self.mailbox.post.lock().unwrap().failed
    }

    fn give(&self, key: Key, small: &Small) {
        let mut post = self.mailbox.post.lock().unwrap();
        let mut job = post.spare.take().unwrap_or_else(|| Job {
            key,
            taken: Instant::now(),
            small: Small::new(),
            mask: vec![0.0; CELLS],
            took: Duration::ZERO,
        });
        (job.key, job.taken) = (key, Instant::now());
        for (to, from) in job.small.planes.iter_mut().zip(&small.planes) {
            to.copy_from_slice(from);
        }
        job.small.full_range = small.full_range;
        post.input = Some(job);
        drop(post);
        self.mailbox.wake.notify_one();
    }

    /// The newest mask, if there is one since the last call; waits up to `wait` for the one being
    /// made. It goes to `job`, whose old buffers are used again. Returns how long it took.
    fn take(&self, wait: Duration, job: &mut Option<Job>) -> Option<Duration> {
        let post = self.mailbox.post.lock().unwrap();
        let (mut post, _) = self
            .mailbox
            .ready
            .wait_timeout_while(post, wait, |p| p.input.is_some() || p.busy)
            .unwrap();
        let done = post.done.take()?;
        let took = done.took;
        if let Some(old) = job.replace(done) {
            post.spare = Some(old);
        }
        Some(took)
    }

    /// How many masks were made since the last call.
    fn count(&self) -> u32 {
        take(&mut self.mailbox.post.lock().unwrap().count)
    }
}

impl Drop for Masker {
    fn drop(&mut self) {
        self.mailbox
            .post
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.mailbox.wake.notify_one();
    }
}

/// Four planes side by side, so one pass of a filter does four of them.
type Quad = [f32; 4];

struct Filter;

impl Filter {
    /// Grid radii that are the same distance both ways in a `w x h` picture.
    fn radii(r: usize, w: usize, h: usize) -> (usize, usize) {
        let long = |a: usize, b: usize| (r * a + b / 2) / b.max(1);
        if w >= h {
            (r, long(w, h).min(SIDE / 4))
        } else {
            (long(h, w).min(SIDE / 4), r)
        }
    }

    /// The mean over a box of `rx`, `ry` cells each way. The cost does not depend on the radius.
    fn mean(data: &mut [Quad], tmp: &mut [Quad], (rx, ry): (usize, usize)) {
        let add = |s: &mut Quad, a: &Quad, b: &Quad| {
            for i in 0..4 {
                s[i] += a[i] - b[i];
            }
        };
        let scaled = |s: &Quad, k: f32| -> Quad { std::array::from_fn(|i| s[i] * k) };
        let k = 1.0 / (2 * rx + 1) as f32;
        let rows = data.as_chunks::<SIDE>().0.iter();
        for (row, out) in rows.zip(tmp.as_chunks_mut::<SIDE>().0) {
            let mut sum = scaled(&row[0], (rx + 1) as f32);
            for cell in &row[1..=rx] {
                add(&mut sum, cell, &[0.0; 4]);
            }
            for x in 0..SIDE {
                out[x] = scaled(&sum, k);
                add(
                    &mut sum,
                    &row[(x + rx + 1).min(SIDE - 1)],
                    &row[x.saturating_sub(rx)],
                );
            }
        }
        let k = 1.0 / (2 * ry + 1) as f32;
        let row = |y: usize| &tmp[y * SIDE..][..SIDE];
        let mut sum = [[0.0; 4]; SIDE];
        for (s, first) in sum.iter_mut().zip(row(0)) {
            *s = scaled(first, (ry + 1) as f32);
        }
        for y in 1..=ry {
            for (s, cell) in sum.iter_mut().zip(row(y)) {
                add(s, cell, &[0.0; 4]);
            }
        }
        for (y, out) in data.as_chunks_mut::<SIDE>().0.iter_mut().enumerate() {
            let (new, old) = (row((y + ry + 1).min(SIDE - 1)), row(y.saturating_sub(ry)));
            for x in 0..SIDE {
                out[x] = scaled(&sum[x], k);
                add(&mut sum[x], &new[x], &old[x]);
            }
        }
    }
}

/// Makes the model's answers steady: fills gaps inside the person and smooths over time.
struct Mask {
    before: Option<(Key, Small)>,
    mask: Vec<f32>,
    around: Vec<Quad>,
    tmp: Vec<Quad>,
}

impl Mask {
    fn new() -> Self {
        Mask {
            before: None,
            mask: vec![0.0; CELLS],
            around: vec![[0.0; 4]; CELLS],
            tmp: vec![[0.0; 4]; CELLS],
        }
    }

    fn settle(&mut self, job: &mut Job) {
        let (_, w, h, _) = job.key;
        if !self.fill(&mut job.mask, w as usize, h as usize) {
            // They left: nothing of the old mask may linger.
            self.before = None;
            return;
        }
        match &mut self.before {
            Some((key, small)) if *key == job.key => {
                for i in 0..CELLS {
                    // Where the picture stands still the mask changes slowly, and slower towards
                    // the background than towards the person, so dark clothes do not flicker.
                    // Where it moves the new mask counts at once, and a waving hand has no trail.
                    let diff = job.mask[i] - self.mask[i];
                    let moved = (job.small.change(small, i) * 10.0 - 0.3).clamp(0.0, 1.0);
                    let sure = (diff.abs() * 2.5 - 1.0).clamp(0.0, 1.0);
                    let still = if diff > 0.0 { 0.3 } else { 0.12 };
                    self.mask[i] += diff * (still + (1.0 - still) * moved.max(sure));
                }
                for (to, from) in small.planes.iter_mut().zip(&job.small.planes) {
                    to.copy_from_slice(from);
                }
            }
            before => {
                self.mask.copy_from_slice(&job.mask);
                *before = Some((job.key, job.small.clone()));
            }
        }
        job.mask.copy_from_slice(&self.mask);
    }

    /// The model is unsure of dark clothes in poor light. A cell it does not rule out, with the
    /// person all around it, is the person. A few stray cells are nobody: false.
    fn fill(&mut self, mask: &mut [f32], w: usize, h: usize) -> bool {
        let person = mask.iter().filter(|&&p| p > 0.5).count();
        if (person as f32) < MIN_PERSON * CELLS as f32 {
            mask.fill(0.0);
            return false;
        }
        for (a, &p) in self.around.iter_mut().zip(mask.iter()) {
            *a = [p, 0.0, 0.0, 0.0];
        }
        Filter::mean(&mut self.around, &mut self.tmp, Filter::radii(9, w, h));
        for (p, around) in mask.iter_mut().zip(&self.around) {
            if *p > 0.15 {
                *p = p.max(((around[0] - 0.72) / 0.13).clamp(0.0, 1.0));
            }
        }
        true
    }
}

/// One axis of bilinear enlargement: output pixels `from..to` lie between grid cells `a` and `b`.
struct Span {
    from: usize,
    to: usize,
    a: usize,
    b: usize,
    /// Position of `from` between the cells, and the step per pixel.
    start: f32,
    step: f32,
}

impl Span {
    fn axis(out: usize) -> Vec<Span> {
        let step = SIDE as f32 / out as f32;
        let mut spans: Vec<Span> = Vec::with_capacity(SIDE + 1);
        for x in 0..out {
            let at = ((x as f32 + 0.5) * step - 0.5).clamp(0.0, (SIDE - 1) as f32);
            let a = (at as usize).min(SIDE - 2);
            match spans.last_mut() {
                // The clamped ends do not move with the pixels, so they get spans of their own.
                Some(s)
                    if s.a == a
                        && (s.start + (x - s.from) as f32 * s.step - (at - a as f32)).abs()
                            < 1e-3 =>
                {
                    s.to = x + 1;
                }
                _ => {
                    let edge = at == 0.0 || at == (SIDE - 1) as f32;
                    spans.push(Span {
                        from: x,
                        to: x + 1,
                        a,
                        b: a + 1,
                        start: at - a as f32,
                        step: if edge { 0.0 } else { step },
                    });
                }
            }
        }
        spans
    }

    /// Enlarges one grid row for the pixels of this span.
    fn stretch(&self, row: &[f32], out: &mut [f32]) {
        let (a, d) = (row[self.a], row[self.b] - row[self.a]);
        for (i, o) in out[self.from..self.to].iter_mut().enumerate() {
            *o = a + d * (self.start + i as f32 * self.step);
        }
    }
}

struct Axes {
    x: Vec<Span>,
    y: Vec<Span>,
}

impl Axes {
    fn new(w: u32, h: u32) -> Self {
        Axes {
            x: Span::axis(w as usize),
            y: Span::axis(h as usize),
        }
    }
}

const BACK: u8 = 0;
const EDGE: u8 = 1;
const PERSON: u8 = 2;

/// The matte and the blurred picture on the grid, for the last step.
struct Layers {
    /// The matte at full size is `c[0] * Y + c[1] * U + c[2] * V + c[3]`.
    fit: [Vec<f32>; 4],
    kind: Vec<u8>,
    blurred: [Vec<f32>; 3],
}

impl Layers {
    fn new() -> Self {
        Layers {
            fit: std::array::from_fn(|_| vec![0.0; CELLS]),
            kind: vec![BACK; CELLS],
            blurred: std::array::from_fn(|_| vec![0.0; CELLS]),
        }
    }

    /// Draws rows `from..` of plane `p` into `out`. Runs that are all person are copied and runs
    /// that are all background only enlarge the blurred picture.
    fn rows(&self, axes: &Axes, src: &Video, p: usize, from: usize, out: &mut [u8], stride: usize) {
        let w = src.plane_width(p) as usize;
        let to = from + out.len().div_ceil(stride);
        let line = || vec![0.0f32; w];
        let (mut top, mut bottom) = (line(), line());
        let mut fit: [[Vec<f32>; 2]; 4] = std::array::from_fn(|_| [line(), line()]);
        let (mut guide, mut matte) = (line(), line());
        let mut runs: Vec<(u8, usize, usize)> = Vec::new();
        for sy in axes.y.iter().filter(|s| s.to > from && s.from < to) {
            runs.clear();
            let (ka, kb) = (&self.kind[sy.a * SIDE..], &self.kind[sy.b * SIDE..]);
            for (i, s) in axes.x.iter().enumerate() {
                let k = ka[s.a];
                let same = k == ka[s.b] && k == kb[s.a] && k == kb[s.b];
                let kind = if same { k } else { EDGE };
                match runs.last_mut() {
                    Some(run) if run.0 == kind => run.2 = i + 1,
                    _ => runs.push((kind, i, i + 1)),
                }
            }
            for &(kind, a, b) in &runs {
                if kind == PERSON {
                    continue;
                }
                for s in &axes.x[a..b] {
                    s.stretch(&self.blurred[p][sy.a * SIDE..], &mut top);
                    s.stretch(&self.blurred[p][sy.b * SIDE..], &mut bottom);
                    if kind == EDGE {
                        for (plane, [t, b]) in self.fit.iter().zip(&mut fit) {
                            s.stretch(&plane[sy.a * SIDE..], t);
                            s.stretch(&plane[sy.b * SIDE..], b);
                        }
                    }
                }
            }
            for y in sy.from.max(from)..sy.to.min(to) {
                let f = sy.start + (y - sy.from) as f32 * sy.step;
                let row = &src.data(p)[y * src.stride(p)..][..w];
                let out = &mut out[(y - from) * stride..][..w];
                for &(kind, a, b) in &runs {
                    let (a, b) = (axes.x[a].from, axes.x[b - 1].to);
                    match kind {
                        PERSON => out[a..b].copy_from_slice(&row[a..b]),
                        BACK => {
                            let lines = top[a..b].iter().zip(&bottom[a..b]);
                            for (o, (t, b)) in out[a..b].iter_mut().zip(lines) {
                                *o = Self::byte(t + (b - t) * f);
                            }
                        }
                        _ => {
                            // One coefficient at a time, in loops the compiler can vectorise.
                            matte[a..b].fill(0.0);
                            for (q, [t, d]) in fit.iter().enumerate() {
                                let lines = t[a..b].iter().zip(&d[a..b]);
                                let matte = matte[a..b].iter_mut().zip(lines);
                                if q == 3 {
                                    matte.for_each(|(m, (t, d))| *m += t + (d - t) * f);
                                } else {
                                    Self::guide(src, p, q, y, a, &mut guide[a..b]);
                                    matte
                                        .zip(&guide[a..b])
                                        .for_each(|((m, (t, d)), g)| *m += (t + (d - t) * f) * g);
                                }
                            }
                            let lines = top[a..b].iter().zip(&bottom[a..b]).zip(&matte[a..b]);
                            for ((o, i), ((t, d), m)) in
                                out[a..b].iter_mut().zip(&row[a..b]).zip(lines)
                            {
                                let m = ((m - LOW) * (1.0 / (HIGH - LOW))).clamp(0.0, 1.0);
                                let back = t + (d - t) * f;
                                *o = Self::byte(back + (f32::from(*i) - back) * m);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Rounds a value in 0..=255. In a float this large the lowest bits are the whole number, which
    /// the compiler can do for many pixels at once, unlike a saturating cast.
    fn byte(value: f32) -> u8 {
        (value + 12_582_912.0).to_bits() as u8
    }

    /// Plane `q` of the picture under the pixels of plane `p` from `a` on in row `y`.
    fn guide(src: &Video, p: usize, q: usize, y: usize, a: usize, out: &mut [f32]) {
        let (w, h) = (src.plane_width(q) as usize, src.plane_height(q) as usize);
        // From luma to chroma, from a chroma row to luma, or the same size.
        let (halve, double) = (p == 0 && q > 0, p > 0 && q == 0);
        let at = |i: usize| (i << usize::from(double)) >> usize::from(halve);
        let row = &src.data(q)[at(y).min(h - 1) * src.stride(q)..][..w];
        let k = if q == 0 { 1.0 } else { COLOUR } / 255.0;
        if halve || double {
            for (i, o) in out.iter_mut().enumerate() {
                *o = f32::from(row[at(a + i).min(w - 1)]) * k;
            }
        } else {
            for (o, i) in out.iter_mut().zip(&row[a..]) {
                *o = f32::from(*i) * k;
            }
        }
    }
}

/// The time between frames and what the blur may take of it.
struct Pace {
    last: Option<Instant>,
    gap: f32,
    work: f32,
    model: f32,
}

impl Pace {
    fn new() -> Self {
        Pace {
            last: None,
            gap: 0.033,
            work: 0.010,
            model: 0.015,
        }
    }

    /// Notes the time of a picture. False after a gap no frame rate explains: the phone closes one
    /// lens before it opens another, so the picture may show another scene.
    fn arrived(&mut self, now: Instant) -> bool {
        let Some(last) = self.last.replace(now) else {
            return true;
        };
        let gap = (now - last).as_secs_f32();
        let steady = gap < 0.2;
        if steady {
            self.gap += (gap - self.gap) * 0.1;
        }
        steady
    }

    /// The time from one mask to the next.
    fn every(&self) -> Duration {
        Duration::from_secs_f32(EVERY.max(self.model / MODEL_SHARE))
    }

    /// How long this frame can wait for its own mask. When the model could not make it in that
    /// time, waiting would only cost, so then it is nothing.
    fn wait(&self) -> Duration {
        let room = (self.gap * SHARE - self.work).min(MAX_WAIT.as_secs_f32());
        if self.model < room {
            Duration::from_secs_f32(room)
        } else {
            Duration::ZERO
        }
    }
}

/// The blur, owned by the output thread.
pub struct Background {
    masker: Option<Masker>,
    to_420: Scaler,
    small: Small,
    /// The newest mask, with the picture it was made from.
    job: Option<Job>,
    asked: Option<Instant>,
    breaks: u32,
    /// How surely each cell of the picture being drawn is the person.
    mask: Vec<f32>,
    pace: Pace,
    sizes: (u32, u32),
    axes: [Axes; 2],
    layers: Layers,
    quads: [Vec<Quad>; 5],
    out: Option<Video>,
    /// What the log said last: the person's share of the picture, or None for a whole blur.
    told: Option<Option<u32>>,
    /// Pictures blurred in this second.
    shown: u32,
    bad: u32,
    trouble: Option<Trouble>,
}

impl Background {
    pub fn new() -> Self {
        Background {
            masker: None,
            to_420: Scaler::default(),
            small: Small::new(),
            job: None,
            asked: None,
            breaks: 0,
            mask: Vec::new(),
            pace: Pace::new(),
            sizes: (0, 0),
            axes: [Axes::new(0, 0), Axes::new(0, 0)],
            layers: Layers::new(),
            quads: std::array::from_fn(|_| Vec::new()),
            out: None,
            told: None,
            shown: 0,
            bad: 0,
            trouble: None,
        }
    }

    /// Starts or stops the blur with the switch. Off ends its thread and frees the model.
    pub fn sync(&mut self, on: bool) {
        if on == self.masker.is_some() {
            return;
        }
        *self = Self::new();
        if on {
            self.masker = Some(Masker::start());
            for quad in &mut self.quads {
                quad.resize(CELLS, [0.0; 4]);
            }
            self.mask.resize(CELLS, 0.0);
        }
        println!("Background blur: {}", if on { "on" } else { "off" });
    }

    pub fn on(&self) -> bool {
        self.masker.is_some()
    }

    /// The next picture may show another scene, as after a pause: masks made so far are not for it.
    pub fn interrupted(&mut self) {
        self.breaks = self.breaks.wrapping_add(1);
    }

    /// The picture with its background blurred, or the picture itself while the blur is off.
    pub fn apply<'a>(
        &'a mut self,
        source: &'a Video,
        shot: Shot,
    ) -> Result<&'a Video, ffmpeg::Error> {
        let Some(masker) = &self.masker else {
            return Ok(source);
        };
        let now = Instant::now();
        self.breaks += u32::from(!self.pace.arrived(now));
        let (w, h) = (source.width(), source.height());
        let source = match source.format() {
            Pixel::YUV420P | Pixel::YUVJ420P => source,
            Pixel::YUVJ422P | Pixel::YUVJ444P | Pixel::GRAY8 => {
                self.to_420.run(source, Pixel::YUVJ420P, w, h)?.0
            }
            _ => self.to_420.run(source, Pixel::YUV420P, w, h)?.0,
        };
        if self.sizes != (w, h) {
            self.sizes = (w, h);
            self.axes = [0, 1].map(|p| Axes::new(source.plane_width(p), source.plane_height(p)));
            self.out = None;
        }
        let key = (shot, w, h, self.breaks);
        self.small.shrink(source);
        let mut waited = Duration::ZERO;
        let mut took = masker.take(Duration::ZERO, &mut self.job);
        if masker.idle() && self.asked.is_none_or(|t| now - t >= self.pace.every()) {
            self.asked = Some(now);
            masker.give(key, &self.small);
            let from = Instant::now();
            took = masker.take(self.pace.wait(), &mut self.job).or(took);
            waited = from.elapsed();
        }
        if let Some(took) = took {
            self.pace.model += (took.as_secs_f32() - self.pace.model) * 0.1;
        }
        let job = self
            .job
            .as_ref()
            .filter(|_| !masker.failed())
            .filter(|job| job.key == key && now.saturating_duration_since(job.taken) < STALE)
            .filter(|job| Self::track(job, &self.small, &mut self.mask));
        let person = job.map(|_| {
            let sum: f32 = self.mask.iter().sum();
            (sum / CELLS as f32 * 100.0).round() as u32
        });
        let mask = job.map(|_| &self.mask[..]);
        Self::refine(&self.small, mask, (w, h), &mut self.quads, &mut self.layers);
        Self::blur(&self.small, mask, (w, h), &mut self.quads, &mut self.layers);
        let format = source.format();
        if self.out.as_ref().is_none_or(|o| o.format() != format) {
            self.out = Some(Video::new(format, w, h));
        }
        let out = self.out.as_mut().unwrap();
        Self::compose(&self.layers, &self.axes, source, out);
        let work = (now.elapsed() - waited).as_secs_f32();
        self.pace.work += (work - self.pace.work) * 0.1;
        self.shown += 1;
        self.tell(person);
        Ok(self.out.as_ref().unwrap())
    }

    /// Fits the mask to a picture newer than the one it was made from: a cell that changed since,
    /// and does not look like the person did right there, is not surely the person any more.
    /// Returns false when most of the person changed, as after a switch to another lens. The
    /// overall brightness may change, as when the exposure settles.
    fn track(job: &Job, small: &Small, mask: &mut [f32]) -> bool {
        let (now, then) = (&small.planes, &job.small.planes);
        let person = || (0..CELLS).filter(|&i| job.mask[i] > 0.5);
        let count = person().count().max(1) as f32;
        let shift = person().map(|i| now[0][i] - then[0][i]).sum::<f32>() / count;
        let shift = shift.clamp(-EXPOSURE, EXPOSURE);
        let change = |i: usize, j: usize| {
            let colour = |p: usize| (now[p][i] - then[p][j]).abs();
            (now[0][i] - then[0][j] - shift).abs() + colour(1) + colour(2)
        };
        let mut other = 0u32;
        for (i, out) in mask.iter_mut().enumerate() {
            *out = job.mask[i];
            if *out < LOW || change(i, i) <= CHANGED.0 {
                continue;
            }
            other += u32::from(*out > 0.5);
            let around = |at: usize| at.saturating_sub(MOVE)..(at + MOVE + 1).min(SIDE);
            let least = around(i / SIDE)
                .flat_map(|y| around(i % SIDE).map(move |x| y * SIDE + x))
                .filter(|&j| job.mask[j] > 0.5)
                .map(|j| change(i, j))
                .fold(f32::MAX, f32::min);
            *out *= ((CHANGED.1 - least) / (CHANGED.1 - CHANGED.0)).clamp(0.0, 1.0);
        }
        other as f32 <= 0.45 * count
    }

    /// Fits the mask to the edges of the picture with a guided filter that looks at colour as well
    /// as brightness. It brings back hair and fingers that the grid cannot hold.
    fn refine(
        small: &Small,
        mask: Option<&[f32]>,
        (w, h): (u32, u32),
        quads: &mut [Vec<Quad>; 5],
        layers: &mut Layers,
    ) {
        let Some(mask) = mask else {
            layers.kind.fill(BACK);
            return;
        };
        let radii = Filter::radii(EDGE_RADIUS, w as usize, h as usize);
        let [a, b, c, d, tmp] = quads;
        let [y, u, v] = &small.planes;
        for i in 0..CELLS {
            let (y, u, v, p) = (y[i], u[i] * COLOUR, v[i] * COLOUR, mask[i]);
            a[i] = [y, u, v, p];
            b[i] = [y * p, u * p, v * p, y * y];
            c[i] = [y * u, y * v, u * u, u * v];
            d[i] = [v * v, 0.0, 0.0, 0.0];
        }
        for quad in [&mut *a, &mut *b, &mut *c, &mut *d] {
            Filter::mean(quad, tmp, radii);
        }
        for i in 0..CELLS {
            let [y, u, v, p] = a[i];
            if !(0.1..=0.9).contains(&p) {
                a[i] = [0.0, 0.0, 0.0, p];
                continue;
            }
            let [yp, up, vp, yy] = b[i];
            let [yu, yv, uu, uv] = c[i];
            let (cy, cu, cv) = (yp - y * p, up - u * p, vp - v * p);
            let (yy, uu, vv) = (
                yy - y * y + EDGE_EPS,
                uu - u * u + EDGE_EPS,
                d[i][0] - v * v + EDGE_EPS,
            );
            let (yu, yv, uv) = (yu - y * u, yv - y * v, uv - u * v);
            // The inverse of the symmetric 3 x 3 covariance, by cofactors.
            let (i00, i01, i02) = (uu * vv - uv * uv, yv * uv - yu * vv, yu * uv - yv * uu);
            let (i11, i12, i22) = (yy * vv - yv * yv, yv * yu - yy * uv, yy * uu - yu * yu);
            let k = 1.0 / (yy * i00 + yu * i01 + yv * i02);
            let gy = (i00 * cy + i01 * cu + i02 * cv) * k;
            let gu = (i01 * cy + i11 * cu + i12 * cv) * k;
            let gv = (i02 * cy + i12 * cu + i22 * cv) * k;
            a[i] = [gy, gu, gv, p - gy * y - gu * u - gv * v];
        }
        Filter::mean(
            a,
            tmp,
            Filter::radii(EDGE_RADIUS - 1, w as usize, h as usize),
        );
        for (i, fit) in a.iter().enumerate() {
            for (plane, value) in layers.fit.iter_mut().zip(fit) {
                plane[i] = *value;
            }
            // The furthest the picture's colours can move the matte from the constant part.
            let reach = [fit[0], fit[1] * COLOUR, fit[2] * COLOUR];
            let low = fit[3] + reach.iter().map(|r| r.min(0.0)).sum::<f32>();
            let high = fit[3] + reach.iter().map(|r| r.max(0.0)).sum::<f32>();
            layers.kind[i] = if low >= HIGH {
                PERSON
            } else if high <= LOW {
                BACK
            } else {
                EDGE
            };
        }
    }

    /// Blurs the picture without the person: a cell counts as much as it is background, so the
    /// person's colours do not glow around them.
    fn blur(
        small: &Small,
        mask: Option<&[f32]>,
        (w, h): (u32, u32),
        quads: &mut [Vec<Quad>; 5],
        layers: &mut Layers,
    ) {
        let [a, _, _, _, tmp] = quads;
        let [y, u, v] = &small.planes;
        for i in 0..CELLS {
            let person = mask.map_or(0.0, |m| (m[i] * 2.0).min(1.0));
            let k = 1.001 - person;
            a[i] = [y[i] * k, u[i] * k, v[i] * k, k];
        }
        for _ in 0..3 {
            Filter::mean(a, tmp, Filter::radii(BLUR, w as usize, h as usize));
        }
        for (i, cell) in a.iter().enumerate() {
            let k = 255.0 / cell[3];
            for (plane, value) in layers.blurred.iter_mut().zip(cell) {
                plane[i] = value * k;
            }
        }
    }

    fn compose(layers: &Layers, axes: &[Axes; 2], src: &Video, out: &mut Video) {
        // 720p takes one thread, 1080p two and larger pictures four.
        let parts = (src.width() * src.height() / (1280 * 720)).clamp(1, 4) as usize;
        for p in 0..3 {
            let axes = &axes[p.min(1)];
            let (h, stride) = (out.plane_height(p) as usize, out.stride(p));
            let data = &mut out.data_mut(p)[..h * stride];
            if parts == 1 {
                layers.rows(axes, src, p, 0, data, stride);
                continue;
            }
            let rows = h.div_ceil(parts);
            thread::scope(|scope| {
                for (part, data) in data.chunks_mut(rows * stride).enumerate() {
                    scope.spawn(move || layers.rows(axes, src, p, part * rows, data, stride));
                }
            });
        }
    }

    /// Says in the log when somebody comes, leaves or the whole picture is blurred.
    fn tell(&mut self, person: Option<u32>) {
        let person = person.filter(|&share| share > 0);
        if self
            .told
            .is_none_or(|told| told.is_some() != person.is_some())
        {
            self.told = Some(person);
            match person {
                Some(share) => println!("Background blur: a person fills {share}% of the picture"),
                None => println!("Background blur: no person, the whole picture is blurred"),
            }
        }
    }

    /// Judges the last second, given how many pictures were lost because the output was still
    /// busy. Two bad seconds in a row are trouble, five good ones clear it.
    pub fn second(&mut self, lost: u32) -> Option<Trouble> {
        let shown = take(&mut self.shown);
        let masker = self.masker.as_ref()?;
        let masks = masker.count();
        if masker.failed() {
            self.trouble = Some(Trouble::Failed);
            self.bad = 0;
            return self.trouble;
        }
        if self.trouble == Some(Trouble::Failed) {
            self.trouble = None;
        }
        // Paused, or nobody sees the picture.
        if shown == 0 {
            return self.trouble;
        }
        // Pictures that come in bursts over Wi-Fi are lost too, but not because of the blur, which
        // then needs only a small part of the second for all the pictures that came.
        let busy = self.pace.work * (shown + lost) as f32 > 0.5;
        // A camera in the dark sends few pictures. Few masks mean nothing while the model loads.
        let few = masks < 8.min(shown / 2) && self.job.is_some();
        let slow = (busy && lost * 10 > shown + lost) || few;
        if slow == self.trouble.is_some() {
            self.bad = 0;
        } else {
            self.bad += 1;
            if self.bad >= if slow { 2 } else { 5 } {
                self.trouble = slow.then_some(Trouble::Slow);
                self.bad = 0;
            }
        }
        self.trouble
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 640;
    const H: usize = 360;

    /// Fine vertical stripes, which any blur wipes out, with the public portrait in the middle.
    fn scene(portrait: bool) -> Video {
        let pgm = include_bytes!("../.agents/skills/verify-akuku/face.pgm");
        let face = &pgm[pgm.len() - 256 * 256..];
        let mut frame = Video::new(Pixel::YUV420P, W as u32, H as u32);
        frame.data_mut(1).fill(128);
        frame.data_mut(2).fill(128);
        let stride = frame.stride(0);
        for (y, row) in frame.data_mut(0).chunks_mut(stride).take(H).enumerate() {
            for (x, pixel) in row[..W].iter_mut().enumerate() {
                let inside = portrait && (192..448).contains(&x) && y >= H - 256;
                *pixel = if inside {
                    face[(y + 256 - H) * 256 + x - 192]
                } else {
                    [60, 180][x / 2 % 2]
                };
            }
        }
        frame
    }

    /// The mean step between neighbouring pixels, which is what a blur takes away.
    fn detail(frame: &Video, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> f32 {
        let (stride, data) = (frame.stride(0), frame.data(0));
        let mut sum = 0u32;
        for y in ys.clone() {
            for x in xs.clone() {
                sum += u32::from(data[y * stride + x].abs_diff(data[y * stride + x + 1]));
            }
        }
        sum as f32 / (xs.len() * ys.len()) as f32
    }

    /// Shows `frame` until its mask is there. The model gets as long as it needs.
    fn with_mask(blur: &mut Background, frame: &Video) {
        (blur.asked, blur.pace.last) = (None, None);
        blur.apply(frame, Shot::default()).unwrap();
        let masker = blur.masker.as_ref().unwrap();
        masker.take(Duration::from_secs(60), &mut blur.job);
        let job = blur.job.as_mut().expect("no mask");
        assert_eq!(job.key.3, blur.breaks, "the mask is an old one");
        job.taken = Instant::now();
        blur.pace.last = Some(job.taken);
        // No new mask, so the next frame shows this one.
        blur.asked = Some(Instant::now() + Duration::from_secs(60));
    }

    #[test]
    fn blur_keeps_the_person_sharp_and_hides_the_rest() {
        let frame = scene(true);
        let mut blur = Background::new();
        blur.sync(true);
        with_mask(&mut blur, &frame);
        let shown = blur.apply(&frame, Shot::default()).unwrap();
        let face = (280..360, 150..260);
        let (before, after) = (
            detail(&frame, face.0.clone(), face.1.clone()),
            detail(shown, face.0, face.1),
        );
        assert!(after > before * 0.95, "face {before} -> {after}");
        for xs in [0..120, 520..639] {
            let left = detail(shown, xs.clone(), 0..H);
            assert!(left < 2.0, "background {xs:?}: {left}");
        }
    }

    #[test]
    fn blur_hides_everything_without_a_mask_for_this_picture() {
        let whole = |shown: &Video, when: &str| {
            // The face alone, too: it is smooth and small next to the whole picture.
            for (xs, ys) in [(0..W - 1, 0..H), (280..360, 150..260)] {
                let left = detail(shown, xs, ys);
                assert!(left < 2.0, "{when}: {left}");
            }
        };
        let frame = scene(true);
        let mut blur = Background::new();
        blur.sync(true);
        // The model is still loading.
        whole(blur.apply(&frame, Shot::default()).unwrap(), "first frame");
        with_mask(&mut blur, &frame);
        let (mut other, mut turned) = (Shot::default(), Shot::default());
        other.stream += 1;
        turned.orient.quarter += 2;
        whole(blur.apply(&frame, other).unwrap(), "another stream");
        whole(blur.apply(&frame, turned).unwrap(), "turned around");
        // The same size from another lens, which nothing announces.
        whole(
            blur.apply(&scene(false), Shot::default()).unwrap(),
            "another lens",
        );
        let mut bright = frame.clone();
        for pixel in bright.data_mut(0) {
            *pixel = pixel.saturating_add(70);
        }
        whole(
            blur.apply(&bright, Shot::default()).unwrap(),
            "another lens, much brighter",
        );
        let failed = |blur: &Background, failed| {
            blur.masker
                .as_ref()
                .unwrap()
                .mailbox
                .post
                .lock()
                .unwrap()
                .failed = failed;
        };
        failed(&blur, true);
        whole(
            blur.apply(&frame, Shot::default()).unwrap(),
            "the model fails",
        );
        failed(&blur, false);
        blur.job.as_mut().unwrap().taken -= STALE;
        whole(
            blur.apply(&frame, Shot::default()).unwrap(),
            "the model hangs",
        );
        with_mask(&mut blur, &frame);
        blur.interrupted();
        whole(
            blur.apply(&frame, Shot::default()).unwrap(),
            "after a pause",
        );
        with_mask(&mut blur, &frame);
        blur.pace.last = Instant::now().checked_sub(Duration::from_millis(300));
        whole(
            blur.apply(&frame, Shot::default()).unwrap(),
            "after a gap, as when the lens changes",
        );
        with_mask(&mut blur, &frame);
        with_mask(&mut blur, &scene(false));
        let mask = &blur.job.as_ref().unwrap().mask;
        assert!(mask.iter().all(|&p| p == 0.0), "they left");
    }

    #[test]
    fn blur_hides_what_the_person_uncovers_before_the_next_mask() {
        let frame = scene(true);
        let mut blur = Background::new();
        blur.sync(true);
        with_mask(&mut blur, &frame);
        // The lower part of the person moves away and shows blue stripes; the mask is the old one.
        let (mut moved, behind) = (frame.clone(), scene(false));
        let (from, blue) = (280 * frame.stride(0), 140 * frame.stride(1));
        moved.data_mut(0)[from..].copy_from_slice(&behind.data(0)[from..]);
        moved.data_mut(1)[blue..].fill(200);
        let shown = blur.apply(&moved, Shot::default()).unwrap();
        let left = detail(shown, 250..390, 300..H);
        assert!(left < 10.0, "uncovered: {left}");
        let face = detail(shown, 280..360, 150..240);
        let before = detail(&frame, 280..360, 150..240);
        assert!(face > before * 0.9, "face {before} -> {face}");
    }

    #[test]
    fn blur_that_cannot_keep_up_says_so() {
        let mut blur = Background::new();
        blur.shown = 30;
        assert_eq!(blur.second(30), None, "off");
        blur.sync(true);
        for _ in 0..3 {
            blur.shown = 30;
            assert_eq!(blur.second(0), None, "still loading");
        }
        with_mask(&mut blur, &scene(true));
        blur.pace.work = 0.008;
        for _ in 0..3 {
            blur.shown = 20;
            blur.masker
                .as_ref()
                .unwrap()
                .mailbox
                .post
                .lock()
                .unwrap()
                .count = 20;
            assert_eq!(blur.second(10), None, "bursts over Wi-Fi");
        }
        blur.pace.work = 0.025;
        let mut second = |shown, lost, masks| {
            let mailbox = &blur.masker.as_ref().unwrap().mailbox;
            mailbox.post.lock().unwrap().count = masks;
            blur.shown = shown;
            blur.second(lost)
        };
        assert_eq!(second(30, 0, 30), None);
        assert_eq!(second(20, 10, 20), None, "one bad second");
        assert_eq!(second(20, 10, 20), Some(Trouble::Slow), "lost pictures");
        for _ in 0..4 {
            assert_eq!(second(30, 0, 30), Some(Trouble::Slow));
        }
        assert_eq!(second(30, 0, 30), None, "five good seconds");
        assert_eq!(second(0, 0, 0), None, "paused");
        second(30, 0, 3);
        assert_eq!(second(30, 0, 3), Some(Trouble::Slow), "few masks");
        for _ in 0..4 {
            second(8, 0, 8);
        }
        assert_eq!(second(8, 0, 8), None, "a dark room at 8 fps");
        blur.masker.as_mut().unwrap().thread = None;
        assert_eq!(blur.second(0), Some(Trouble::Failed), "no thread");
    }
}
