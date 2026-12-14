//! Auto-framing: the picture is cropped to follow the faces in it, the way Center Stage does.
//!
//! BlazeFace short range (MediaPipe, Apache 2.0, built into the program) looks for faces a few
//! times a second on its own thread, in a 128 x 128 copy of the picture. The output thread eases the
//! crop towards them, so the virtual camera and the preview show the same framed picture. The name
//! tag (`nametag.rs`) uses the same faces. While neither is on there is no face thread and no model
//! in memory.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame::Video;
use tract_tflite::prelude::*;

use crate::output::{Scaler, fit_rect};

const MODEL: &[u8] = include_bytes!("../assets/models/blaze_face_short_range.tflite");
/// The model looks at a square picture of this many pixels.
const SIDE: usize = 128;
/// How often the picture goes to the face finder: 8 times a second.
const EVERY: Duration = Duration::from_millis(125);
/// How long the crop waits for a lost face before it goes back to the whole picture.
const LOST: Duration = Duration::from_millis(1500);
/// The crop keeps at least half the width of the whole picture, so it is never upscaled more than
/// twice.
const MAX_ZOOM: f32 = 2.0;
/// The dead zone: a new aim moves the crop only when its centre is this share of the crop away…
const DEAD_MOVE: f32 = 0.08;
/// …or when it is this much larger or smaller.
const DEAD_ZOOM: f32 = 0.12;
/// The easing time constant, in seconds: the crop covers 63% of the way to its aim in this time.
const EASE: f32 = 0.4;
const MIN_SCORE: f32 = 0.5;
/// Two finds that overlap more than this (intersection over union) are the same face.
const SAME_FACE: f32 = 0.3;

/// A rectangle of the source picture, in its pixels. A crop has the output's aspect ratio and may
/// reach past the picture's edges; the output shows black there, like the letterbox of the whole
/// picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn centre(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// The whole picture: the smallest rectangle with the output's `aspect` that holds it, centred.
    pub fn full(src: (f32, f32), aspect: f32) -> Rect {
        let (sw, sh) = src;
        let (w, h) = if sw / sh > aspect {
            (sw, sw / aspect)
        } else {
            (sh * aspect, sh)
        };
        Rect {
            x: (sw - w) / 2.0,
            y: (sh - h) / 2.0,
            w,
            h,
        }
    }

    /// The crop for these faces: the head and shoulders of all of them, the faces a little above the
    /// middle, within the zoom limits and the picture.
    fn around(faces: &[Rect], src: (f32, f32), aspect: f32) -> Rect {
        let x0 = faces.iter().map(|f| f.x).fold(f32::MAX, f32::min);
        let y0 = faces.iter().map(|f| f.y).fold(f32::MAX, f32::min);
        let x1 = faces.iter().map(|f| f.x + f.w).fold(f32::MIN, f32::max);
        let y1 = faces.iter().map(|f| f.y + f.h).fold(f32::MIN, f32::max);
        let h = ((y1 - y0) * 3.0).max((x1 - x0) * 2.0 / aspect);
        let w = h * aspect;
        Rect {
            x: (x0 + x1 - w) / 2.0,
            y: (y0 + y1) / 2.0 - 0.4 * h,
            w,
            h,
        }
        .fit(src, aspect)
    }

    /// Keeps a crop between the whole picture and `MAX_ZOOM`, and inside the picture where it fits.
    fn fit(self, src: (f32, f32), aspect: f32) -> Rect {
        let full = Rect::full(src, aspect);
        let w = self.w.clamp(full.w / MAX_ZOOM, full.w);
        let h = w / aspect;
        let (cx, cy) = self.centre();
        Rect {
            x: Self::slide(cx - w / 2.0, w, src.0),
            y: Self::slide(cy - h / 2.0, h, src.1),
            w,
            h,
        }
    }

    /// One axis of `fit`: a crop narrower than the picture stays inside it, a wider one is centred.
    fn slide(at: f32, size: f32, side: f32) -> f32 {
        if size >= side {
            (side - size) / 2.0
        } else {
            at.clamp(0.0, side - size)
        }
    }

    /// The dead zone: whether `other` is close enough that the crop stays where it is.
    fn near(&self, other: &Rect) -> bool {
        let ((ax, ay), (bx, by)) = (self.centre(), other.centre());
        (ax - bx).abs() <= DEAD_MOVE * self.w
            && (ay - by).abs() <= DEAD_MOVE * self.h
            && (other.w / self.w - 1.0).abs() <= DEAD_ZOOM
    }

    /// Moves `dt` seconds of the way to `to`: fast while far, slower as it gets near, never past it.
    fn ease(self, to: Rect, dt: f32) -> Rect {
        let k = 1.0 - (-dt.max(0.0) / EASE).exp();
        let close = [self.x - to.x, self.y - to.y, self.w - to.w, self.h - to.h]
            .iter()
            .all(|d| d.abs() < 0.5);
        if close {
            return to;
        }
        Rect {
            x: self.x + (to.x - self.x) * k,
            y: self.y + (to.y - self.y) * k,
            w: self.w + (to.w - self.w) * k,
            h: self.h + (to.h - self.h) * k,
        }
    }

    pub fn overlap(&self, other: &Rect) -> f32 {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        if w <= 0.0 || h <= 0.0 {
            return 0.0;
        }
        w * h / (self.w * self.h + other.w * other.h - w * h)
    }
}

/// A face the finder saw: its box, and its eyes, nose tip and mouth (the eye on the left of the
/// picture first), in the pixels of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub rect: Rect,
    pub points: [(f32, f32); 4],
}

/// The faces the finder last saw, in the pixels of the picture it looked at.
pub struct Faces {
    pub found: Vec<Face>,
    pub src: (u32, u32),
    pub at: Instant,
}

/// The crop that follows the faces, owned by the output thread.
pub struct Framing {
    finder: Option<Finder>,
    /// Whether the crop is on; the finder may also run only for the name tag.
    crop: bool,
    faces: Option<Faces>,
    /// Whether the name tag needs the picture each find was made from, and that picture: the one
    /// fed to the finder, then the one its faces are in.
    keep: bool,
    fed_picture: Option<Video>,
    picture: Option<Video>,
    /// Bumped by `restart`, so a find of the last phone's picture is not taken for the next one's.
    epoch: u64,
    scaler: Scaler,
    /// What the output shows now, and where it is heading.
    view: Rect,
    aim: Rect,
    /// The picture and output sizes `view` and `aim` are for.
    key: (u32, u32, u32, u32),
    seen: Option<Instant>,
    fed: Instant,
    stepped: Instant,
}

impl Framing {
    pub fn new() -> Self {
        let none = Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
        Framing {
            finder: None,
            crop: false,
            faces: None,
            keep: false,
            fed_picture: None,
            picture: None,
            epoch: 0,
            scaler: Scaler::default(),
            view: none,
            aim: none,
            key: (0, 0, 0, 0),
            seen: None,
            fed: Instant::now(),
            stepped: Instant::now(),
        }
    }

    /// Starts or stops the crop with its switch, and the face finder while the crop or the name tag
    /// (`faces`) needs it. With neither, its thread ends and the model is freed.
    pub fn sync(&mut self, crop: bool, faces: bool) {
        if crop != self.crop {
            self.crop = crop;
            self.key = (0, 0, 0, 0);
            println!("Auto-framing: {}", if crop { "on" } else { "off" });
        }
        let run = crop || faces;
        if run == self.finder.is_some() {
            return;
        }
        if run {
            self.finder = Some(Finder::start());
        } else {
            self.finder = None;
            self.scaler = Scaler::default();
            self.faces = None;
            self.fed_picture = None;
            self.picture = None;
        }
    }

    /// Keeps the picture of each find from now on, for `take_picture`, or stops keeping it.
    pub fn keep_pictures(&mut self, keep: bool) {
        self.keep = keep;
        if !keep {
            self.fed_picture = None;
            self.picture = None;
        }
    }

    /// The picture the last find was made from, once, while `keep_pictures` is on.
    pub fn take_picture(&mut self) -> Option<Video> {
        self.picture.take()
    }

    /// Starts again from the whole picture, as for a new phone after the stream stopped.
    pub fn restart(&mut self) {
        self.key = (0, 0, 0, 0);
        self.faces = None;
        self.fed_picture = None;
        self.picture = None;
        // A find from the last phone's picture is not for the next one, also one still running.
        self.epoch += 1;
    }

    /// The faces the finder last saw, while it runs.
    pub fn faces(&self) -> Option<&Faces> {
        self.faces.as_ref()
    }

    /// Feeds the face finder, and gives the part of `frame` to show in an output of `out` pixels, or
    /// None while auto-framing is off.
    pub fn view(&mut self, frame: &Video, out: (u32, u32)) -> Option<Rect> {
        let finder = self.finder.as_ref()?;
        let src = (frame.width() as f32, frame.height() as f32);
        let aspect = out.0 as f32 / out.1.max(1) as f32;
        let now = Instant::now();
        let found = finder
            .take()
            .filter(|(_, size, epoch)| {
                *size == (frame.width(), frame.height()) && *epoch == self.epoch
            })
            .map(|(faces, size, _)| (faces, size));
        if let Some((faces, size)) = &found {
            self.faces = Some(Faces {
                found: faces.clone(),
                src: *size,
                at: now,
            });
            self.picture = self.fed_picture.take();
        }
        if now - self.fed >= EVERY
            && finder.idle()
            && let Some(input) = Input::new(&mut self.scaler, frame, self.epoch)
        {
            finder.give(input);
            self.fed = now;
            self.fed_picture = self.keep.then(|| frame.clone());
        }
        if !self.crop {
            return None;
        }
        let key = (frame.width(), frame.height(), out.0, out.1);
        if key != self.key {
            // Another lens, turn or output size: start again from the whole picture.
            self.key = key;
            self.view = Rect::full(src, aspect);
            self.aim = self.view;
            self.seen = None;
        }
        if let Some((faces, _)) = found {
            if !faces.is_empty() {
                self.seen = Some(now);
                let rects: Vec<Rect> = faces.iter().map(|f| f.rect).collect();
                let aim = Rect::around(&rects, src, aspect);
                if !self.aim.near(&aim) {
                    self.aim = aim;
                    let (cx, cy) = aim.centre();
                    println!(
                        "Auto-framing: following {} face{}, centre at {:.0}% {:.0}% of the picture, zoom {:.1}x",
                        faces.len(),
                        if faces.len() == 1 { "" } else { "s" },
                        cx / src.0 * 100.0,
                        cy / src.1 * 100.0,
                        Rect::full(src, aspect).w / aim.w,
                    );
                }
            } else if self.seen.is_none_or(|t| now - t >= LOST) {
                let full = Rect::full(src, aspect);
                if self.aim != full {
                    self.aim = full;
                    println!("Auto-framing: no face, back to the whole picture");
                }
            }
        }
        self.view = self.view.ease(self.aim, (now - self.stepped).as_secs_f32());
        self.stepped = now;
        Some(self.view)
    }
}

/// The picture as the model sees it: RGB, fitted into the 128 x 128 square without stretching.
struct Input {
    rgb: Vec<u8>,
    w: usize,
    h: usize,
    /// The size of the picture it was made from, so the finds map back to its pixels.
    src: (u32, u32),
    epoch: u64,
}

impl Input {
    fn new(scaler: &mut Scaler, frame: &Video, epoch: u64) -> Option<Input> {
        let (sw, sh) = (frame.width() as usize, frame.height() as usize);
        let (_, _, w, h) = fit_rect(sw, sh, SIDE, SIDE);
        let (scaled, _) = scaler.run(frame, Pixel::RGB24, w as u32, h as u32).ok()?;
        let stride = scaled.stride(0);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            rgb.extend_from_slice(&scaled.data(0)[y * stride..][..w * 3]);
        }
        Some(Input {
            rgb,
            w,
            h,
            src: (frame.width(), frame.height()),
            epoch,
        })
    }
}

/// What passes between the output thread and the face thread.
#[derive(Default)]
struct Post {
    input: Option<Input>,
    faces: Option<(Vec<Face>, (u32, u32), u64)>,
    busy: bool,
    stop: bool,
}

#[derive(Default)]
struct Mailbox {
    post: Mutex<Post>,
    wake: Condvar,
}

/// The face thread. Dropping it stops the thread, which frees the model.
struct Finder {
    mailbox: Arc<Mailbox>,
    thread: Option<JoinHandle<()>>,
}

impl Finder {
    fn start() -> Self {
        let mailbox = Arc::new(Mailbox::default());
        let inbox = mailbox.clone();
        let thread = thread::Builder::new()
            .name("faces".into())
            .spawn(move || Self::run(&inbox))
            .map_err(|e| eprintln!("Auto-framing: could not start: {e}"))
            .ok();
        Finder { mailbox, thread }
    }

    fn run(mailbox: &Mailbox) {
        let model = match Model::load() {
            Ok(model) => model,
            Err(e) => {
                eprintln!("Auto-framing: the face model did not load: {e}");
                return;
            }
        };
        let mut failed = false;
        loop {
            let input = {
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
            let faces = model.faces(&input).unwrap_or_else(|e| {
                if !failed {
                    eprintln!("Auto-framing: the face model failed: {e}");
                    failed = true;
                }
                Vec::new()
            });
            let mut post = mailbox.post.lock().unwrap();
            post.busy = false;
            post.faces = Some((faces, input.src, input.epoch));
        }
    }

    /// Whether the finder can take a picture: nothing queued, nothing running, and its last find
    /// taken, so the picture kept for a find is always the one it was made from.
    fn idle(&self) -> bool {
        let post = self.mailbox.post.lock().unwrap();
        post.input.is_none() && !post.busy && post.faces.is_none()
    }

    fn give(&self, input: Input) {
        self.mailbox.post.lock().unwrap().input = Some(input);
        self.mailbox.wake.notify_one();
    }

    fn take(&self) -> Option<(Vec<Face>, (u32, u32), u64)> {
        self.mailbox.post.lock().unwrap().faces.take()
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        self.mailbox
            .post
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.mailbox.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// BlazeFace short range: 896 anchors on a 16 x 16 and an 8 x 8 grid, each with a score and a box.
struct Model {
    plan: Arc<TypedSimplePlan>,
    anchors: Vec<(f32, f32)>,
}

impl Model {
    fn load() -> TractResult<Self> {
        let plan = tract_tflite::tflite()
            .model_for_read(&mut &MODEL[..])?
            .into_optimized()?
            .into_runnable()?;
        let mut anchors = Vec::with_capacity(896);
        for (grid, per_cell) in [(16, 2), (8, 6)] {
            for y in 0..grid {
                for x in 0..grid {
                    let at = (
                        (x as f32 + 0.5) / grid as f32,
                        (y as f32 + 0.5) / grid as f32,
                    );
                    anchors.extend(std::iter::repeat_n(at, per_cell));
                }
            }
        }
        Ok(Model { plan, anchors })
    }

    /// The faces in `input`, in the pixels of the picture it was made from.
    fn faces(&self, input: &Input) -> TractResult<Vec<Face>> {
        let (ox, oy) = ((SIDE - input.w) / 2, (SIDE - input.h) / 2);
        let tensor = tract_ndarray::Array4::from_shape_fn((1, SIDE, SIDE, 3), |(_, y, x, c)| {
            if x < ox || y < oy || x >= ox + input.w || y >= oy + input.h {
                return -1.0;
            }
            f32::from(input.rgb[((y - oy) * input.w + x - ox) * 3 + c]) / 127.5 - 1.0
        });
        let out = self.plan.run(tvec!(Tensor::from(tensor).into()))?;
        let boxes = out[0].to_plain_array_view::<f32>()?;
        let scores = out[1].to_plain_array_view::<f32>()?;
        let (sx, sy) = (
            input.src.0 as f32 / input.w as f32,
            input.src.1 as f32 / input.h as f32,
        );
        let side = SIDE as f32;
        let back = |u: f32, v: f32| ((u - ox as f32) * sx, (v - oy as f32) * sy);
        let mut found: Vec<(f32, Face)> = Vec::new();
        for (i, &(ax, ay)) in self.anchors.iter().enumerate() {
            let score = 1.0 / (1.0 + (-scores[[0, i, 0]].clamp(-100.0, 100.0)).exp());
            if score < MIN_SCORE {
                continue;
            }
            let (cx, cy) = (boxes[[0, i, 0]] + ax * side, boxes[[0, i, 1]] + ay * side);
            let (w, h) = (boxes[[0, i, 2]], boxes[[0, i, 3]]);
            let (x, y) = back(cx - w / 2.0, cy - h / 2.0);
            // After the box come the eyes, the nose tip and the mouth, each an offset from the anchor.
            let point = |k: usize| {
                back(
                    boxes[[0, i, 4 + 2 * k]] + ax * side,
                    boxes[[0, i, 5 + 2 * k]] + ay * side,
                )
            };
            found.push((
                score,
                Face {
                    rect: Rect {
                        x,
                        y,
                        w: w * sx,
                        h: h * sy,
                    },
                    points: [point(0), point(1), point(2), point(3)],
                },
            ));
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut faces: Vec<Face> = Vec::new();
        for (_, face) in found {
            if faces
                .iter()
                .all(|kept| kept.rect.overlap(&face.rect) < SAME_FACE)
            {
                faces.push(face);
            }
        }
        Ok(faces)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: (f32, f32) = (1920.0, 1080.0);
    const WIDE: f32 = 16.0 / 9.0;

    fn face(cx: f32, cy: f32, side: f32) -> Rect {
        Rect {
            x: cx - side / 2.0,
            y: cy - side / 2.0,
            w: side,
            h: side,
        }
    }

    #[test]
    fn full_view_letterboxes_like_the_whole_picture() {
        assert_eq!(
            Rect::full(SRC, WIDE),
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0
            }
        );
        // A portrait phone in a landscape output: pillarboxed, centred.
        let r = Rect::full((1080.0, 1920.0), WIDE);
        assert_eq!((r.h, r.y), (1920.0, 0.0));
        assert!((r.w - 1920.0 * WIDE).abs() < 0.01 && (r.centre().0 - 540.0).abs() < 0.01);
    }

    #[test]
    fn crop_follows_faces_within_zoom_limits_and_the_picture() {
        // A small face is shown at most twice enlarged, and the crop keeps the output's aspect.
        let small = Rect::around(&[face(960.0, 400.0, 60.0)], SRC, WIDE);
        assert!((small.w - 1920.0 / MAX_ZOOM).abs() < 0.01, "{small:?}");
        assert!((small.w / small.h - WIDE).abs() < 0.001);
        // The face sits a little above the middle of the crop.
        assert!(small.centre().1 > 400.0);
        // A face near the edge does not pull the crop past the picture.
        let edge = Rect::around(&[face(40.0, 40.0, 120.0)], SRC, WIDE);
        assert_eq!((edge.x, edge.y), (0.0, 0.0));
        // A face that fills the picture means no zoom at all.
        let big = Rect::around(&[face(960.0, 540.0, 900.0)], SRC, WIDE);
        assert_eq!(big, Rect::full(SRC, WIDE));
        // Two people far apart are both in the crop.
        let two = Rect::around(
            &[face(500.0, 500.0, 150.0), face(1400.0, 500.0, 150.0)],
            SRC,
            WIDE,
        );
        assert!(two.x <= 425.0 && two.x + two.w >= 1475.0, "{two:?}");
    }

    #[test]
    fn dead_zone_ignores_small_moves_and_takes_big_ones() {
        let aim = Rect::around(&[face(960.0, 400.0, 200.0)], SRC, WIDE);
        let nudged = Rect::around(&[face(990.0, 410.0, 205.0)], SRC, WIDE);
        assert!(aim.near(&nudged));
        let moved = Rect::around(&[face(1300.0, 400.0, 200.0)], SRC, WIDE);
        assert!(!aim.near(&moved));
        let closer = Rect::around(&[face(960.0, 400.0, 260.0)], SRC, WIDE);
        assert!(!aim.near(&closer));
    }

    #[test]
    fn easing_moves_smoothly_and_settles_on_the_aim() {
        let from = Rect::full(SRC, WIDE);
        let to = Rect::around(&[face(1300.0, 400.0, 200.0)], SRC, WIDE);
        let step = from.ease(to, 1.0 / 30.0);
        // One frame moves only a little of the way, in the right direction.
        assert!(
            step.x > from.x && step.x - from.x < (to.x - from.x) * 0.2,
            "{step:?}"
        );
        assert!(step.w < from.w && step.w > to.w);
        assert!((step.w / step.h - WIDE).abs() < 0.001);
        let mut r = from;
        // Settled within four seconds.
        for _ in 0..120 {
            r = r.ease(to, 1.0 / 30.0);
        }
        assert_eq!(r, to);
    }
}

#[cfg(test)]
mod owner_tests {
    use super::*;
    use crate::face::{Embedder, Rgb};

    /// The public-domain portrait the E2E checks stream (`face.pgm`), drawn twice as large at
    /// `left` into a grey 1280 x 720 RGB picture.
    fn portrait_at(left: usize) -> Vec<u8> {
        let raw: &[u8] = include_bytes!("../.agents/skills/verify-akuku/face.pgm");
        let (w, h) = (256, 256);
        let px = &raw[raw.len() - w * h..];
        let mut rgb = vec![90u8; 1280 * 720 * 3];
        for y in 0..(2 * h).min(720) {
            for x in 0..2 * w {
                let v = px[(y / 2) * w + x / 2];
                let i = (y * 1280 + x + left) * 3;
                rgb[i..i + 3].copy_from_slice(&[v, v, v]);
            }
        }
        rgb
    }

    #[test]
    fn found_eyes_nose_and_mouth_let_the_embedder_know_a_face_anywhere() {
        let (model, embedder) = (Model::load().unwrap(), Embedder::load().unwrap());
        let (sw, sh) = (1280, 720);
        let (_, _, w, h) = fit_rect(sw, sh, SIDE, SIDE);
        let looks: Vec<_> = [50, 700]
            .into_iter()
            .map(|left| {
                let full = portrait_at(left);
                let mut rgb = Vec::with_capacity(w * h * 3);
                for y in 0..h {
                    for x in 0..w {
                        let i = ((y * sh / h) * sw + x * sw / w) * 3;
                        rgb.extend_from_slice(&full[i..i + 3]);
                    }
                }
                let input = Input {
                    rgb,
                    w,
                    h,
                    src: (sw as u32, sh as u32),
                    epoch: 0,
                };
                let face = model.faces(&input).unwrap()[0];
                // The eye on the left of the picture comes first, and the mouth is below the eyes.
                let [a, b, _, mouth] = face.points;
                assert!(a.0 < b.0 && mouth.1 > a.1.max(b.1), "{:?}", face.points);
                let picture = Rgb {
                    w: sw,
                    h: sh,
                    data: full,
                };
                embedder.embed(&picture, &[face.points]).unwrap()[0]
            })
            .collect();
        let like = Embedder::similarity(&looks[0], &looks[1]);
        assert!(
            like >= crate::nametag::MATCH,
            "the same face in two places: {like}"
        );
    }
}
