//! Proof of concept: the user's nick on a pixel-style sign above their head, drawn into the
//! virtual camera and the preview alike. A worker thread finds faces a few times a second on a
//! small copy of the picture; the output thread eases the sign towards the face on every frame.
//!
//! Without a remembered face the sign goes over the largest face. With one (the owner
//! experiment), it goes only over the face whose embedding matches, and never over anyone else.
//! The embedding stays in the state directory and "Forget my face" deletes it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame::Video;

use crate::face::{DIM, Detector, Embedder, Embedding, Face, Rgb};
use crate::output::Scaler;
use crate::shared::Shared;

/// Width of the picture copy the faces are looked for in.
pub const LOOK_WIDTH: u32 = 640;
/// The worker gets at most this many pictures a second.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// The sign stays this long after its face was last seen, so a missed detection does not blink.
const HOLD: Duration = Duration::from_millis(700);
const FADE_SECS: f32 = 0.3;
/// Time constant of the easing towards the face.
const FOLLOW_SECS: f32 = 0.12;
/// A face moving less than this (in picture heights) does not move the sign: it hides the few
/// pixels the detector wobbles between frames.
const DEAD_ZONE: f32 = 0.008;
/// The sign turns to the next quarter only when the head points this many degrees away from
/// its current one, so tilting the head does not flip it.
const TURN_AFTER: f32 = 55.0;
/// Cosine similarity from which a face is the owner's. Measured on public-domain portraits:
/// same person p5 0.62, different people max 0.30.
pub const MATCH: f32 = 0.45;
/// Faces averaged into the remembered embedding.
pub const SAMPLES: usize = 5;
const STEADY: Duration = Duration::from_secs(2);
/// A tracked face is embedded again after this long, in case someone else took its place.
const RECHECK: Duration = Duration::from_millis(500);
const MAX_NICK: usize = 24;
/// Learning gives up after this long without enough faces.
const LEARN_FOR: Duration = Duration::from_secs(60);

/// Proof-of-concept measurements, off unless `AKUKU_TAG_TIMING` is set: average times per
/// step to stderr every 5 s, and with `AKUKU_TAG_TIMING=pos` the sign's corner on every frame.
/// `AKUKU_TAG_LEARN=1` starts learning the face at launch, for runs with no one to click.
pub struct Timing;

impl Timing {
    const LOOK: usize = 0;
    pub const OVERLAY: usize = 1;
    const DETECT: usize = 2;
    const EMBED: usize = 3;
    const NAMES: [&str; 4] = [
        "look (copy+scale to 640)",
        "overlay (step+draw)",
        "detect",
        "embed/face",
    ];

    fn mode() -> Option<&'static str> {
        static MODE: OnceLock<Option<String>> = OnceLock::new();
        MODE.get_or_init(|| std::env::var("AKUKU_TAG_TIMING").ok())
            .as_deref()
    }

    /// CPU time of the calling thread, so a busy computer does not inflate the numbers.
    fn cpu() -> f64 {
        #[cfg(target_os = "linux")]
        {
            let mut t = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // SAFETY: clock_gettime writes one timespec through a valid pointer.
            unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
            t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9
        }
        #[cfg(not(target_os = "linux"))]
        {
            static ZERO: OnceLock<Instant> = OnceLock::new();
            ZERO.get_or_init(Instant::now).elapsed().as_secs_f64()
        }
    }

    pub fn start() -> Option<f64> {
        Self::mode().map(|_| Self::cpu())
    }

    pub fn add(kind: usize, start: Option<f64>, count: usize) {
        let Some(start) = start else {
            return;
        };
        /// Seconds and counts per step, since when.
        type Sums = ([(f64, usize); 4], Option<Instant>);
        static SUMS: Mutex<Sums> = Mutex::new(([(0.0, 0); 4], None));
        let mut sums = SUMS.lock().unwrap();
        sums.0[kind].0 += Self::cpu() - start;
        sums.0[kind].1 += count;
        let since = *sums.1.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(5) {
            let line: Vec<String> = sums
                .0
                .iter()
                .zip(Self::NAMES)
                .map(|((t, n), name)| {
                    format!("{name} {:.2} ms x{n}", t * 1000.0 / (*n).max(1) as f64)
                })
                .collect();
            eprintln!("tag-timing (thread CPU) {}", line.join(" | "));
            *sums = ([(0.0, 0); 4], Some(Instant::now()));
        }
    }

    fn likeness(value: f32) {
        if Self::mode() == Some("pos") {
            eprintln!("tag-like {value:.3}");
        }
    }

    fn position(x: usize, y: usize) {
        if Self::mode() == Some("pos") {
            eprintln!("tag-pos {x} {y}");
        }
    }
}

/// The first turn and tilt choose their own direction, even on a mirrored preview.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scan {
    started: Instant,
    pub step: usize,
    pub faces: usize,
    pub retry: bool,
    direction: f32,
    since: Option<Instant>,
    last: Instant,
}

impl Scan {
    fn new(now: Instant) -> Self {
        Self {
            started: now,
            step: 0,
            faces: 1,
            retry: false,
            direction: 0.,
            since: None,
            last: now,
        }
    }

    pub fn countdown(&self) -> Option<u64> {
        self.since.map(|start| {
            STEADY
                .as_secs()
                .saturating_sub((self.last - start).as_secs())
        })
    }

    /// In preview coordinates, point away from the first turn or tilt.
    pub fn arrow(&self) -> i8 {
        if matches!(self.step, 2 | 4) {
            -self.direction as i8
        } else {
            0
        }
    }

    fn observe(&mut self, faces: &[Face], now: Instant) -> bool {
        // A brief detector dropout can pause the hold. Never capture on an
        // empty frame, or carry a hold across a second person entering.
        let gap = now - self.last;
        if faces.is_empty() && gap <= Duration::from_millis(300) {
            return false;
        }
        if gap > Duration::from_millis(400) {
            self.since = None;
        }
        self.last = now;
        self.faces = faces.len();
        let [face] = faces else {
            self.since = None;
            return false;
        };
        let [(lx, ly), (rx, ry), (nx, ny), _] = face.points;
        let (dx, dy) = (rx - lx, ry - ly);
        // Project the nose onto the eye line in eye spacings. Rolling the
        // head alone should not count as turning it.
        let yaw = ((nx - lx) * dx + (ny - ly) * dy) / (dx * dx + dy * dy) - 0.5;
        let roll = dy.atan2(dx).to_degrees();
        let value = if self.step <= 2 { yaw } else { roll };
        let in_pose = match self.step {
            0 => yaw.abs() < 0.12 && roll.abs() < 8.,
            1 | 2 => yaw.abs() >= 0.20 && roll.abs() < 12.,
            _ => yaw.abs() < 0.18 && (15.0..45.0).contains(&roll.abs()),
        };
        let first = matches!(self.step, 1 | 3);
        if !in_pose || (!first && self.step != 0 && value * self.direction >= 0.) {
            self.since = None;
            self.retry = false;
            return false;
        }
        if first && self.direction != value.signum() {
            self.direction = value.signum();
            self.since = None;
        }
        if self.retry {
            return false;
        }
        now - *self.since.get_or_insert(now) >= STEADY
    }
}

/// What the user set, shared between the window, the output thread and the worker.
#[derive(Clone, Default, PartialEq)]
pub struct TagState {
    pub nick: String,
    pub on: bool,
    pub owner: Option<Embedding>,
    /// Faces collected so far while learning the owner's face.
    pub learning: Option<Scan>,
}

#[derive(Default)]
pub struct Tag {
    state: Mutex<TagState>,
    dir: Mutex<Option<PathBuf>>,
}

impl Tag {
    const NICK_FILE: &str = "name-tag";
    const FACE_FILE: &str = "owner-face";

    pub fn load(&self, dir: &Path) {
        *self.dir.lock().unwrap() = Some(dir.to_path_buf());
        let mut s = self.state.lock().unwrap();
        if let Ok(text) = fs::read_to_string(dir.join(Self::NICK_FILE)) {
            let (on, nick) = text.split_once('\n').unwrap_or((&text, ""));
            s.on = on == "on";
            s.nick = nick.trim_end_matches('\n').chars().take(MAX_NICK).collect();
        }
        if std::env::var_os("AKUKU_TAG_LEARN").is_some() {
            s.learning = Some(Scan::new(Instant::now()));
        }
        s.owner = fs::read(dir.join(Self::FACE_FILE))
            .ok()
            .filter(|b| b.len() == DIM * 4)
            .map(|b| {
                let mut e = [0.0; DIM];
                for (v, c) in e.iter_mut().zip(b.as_chunks::<4>().0) {
                    *v = f32::from_le_bytes(*c);
                }
                e
            });
    }

    pub fn get(&self) -> TagState {
        let mut state = self.state.lock().unwrap();
        if state
            .learning
            .is_some_and(|scan| scan.started.elapsed() >= LEARN_FOR)
        {
            state.learning = None;
        }
        state.clone()
    }

    fn dir(&self) -> Option<PathBuf> {
        self.dir.lock().unwrap().clone()
    }

    /// Called with the state lock released, so the disk never holds up the output thread.
    fn save_nick(&self, s: &TagState) {
        if let Some(dir) = self.dir() {
            let text = format!("{}\n{}\n", if s.on { "on" } else { "off" }, s.nick);
            if let Err(e) = crate::setup::write_private_file(&dir, Self::NICK_FILE, text.as_bytes())
            {
                eprintln!("Could not save the name tag: {e}");
            }
        }
    }

    pub fn set_nick(&self, nick: &str) {
        let s = {
            let mut s = self.state.lock().unwrap();
            s.nick = nick
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_NICK)
                .collect();
            s.clone()
        };
        self.save_nick(&s);
    }

    /// Turning the tag off also stops learning the face.
    pub fn set_on(&self, on: bool) {
        let s = {
            let mut s = self.state.lock().unwrap();
            s.on = on;
            if !on {
                s.learning = None;
            }
            s.clone()
        };
        self.save_nick(&s);
    }

    /// Starts collecting the owner's face. The worker fills it in from the next frames.
    pub fn learn(&self) {
        self.state.lock().unwrap().learning = Some(Scan::new(Instant::now()));
    }

    fn set_owner(&self, scan: Scan, owner: Embedding) {
        {
            let mut s = self.state.lock().unwrap();
            if s.learning != Some(scan) || scan.started.elapsed() >= LEARN_FOR {
                return;
            }
            s.owner = Some(owner);
            s.learning = None;
        }
        if let Some(dir) = self.dir() {
            let bytes: Vec<u8> = owner.iter().flat_map(|v| v.to_le_bytes()).collect();
            if let Err(e) = crate::setup::write_private_file(&dir, Self::FACE_FILE, &bytes) {
                eprintln!("Could not save the remembered face: {e}");
            }
        }
    }

    /// Deletes the remembered face, from disk and then from memory. When the file cannot be
    /// deleted the face stays remembered, so the window never says it is gone while it is not.
    pub fn forget(&self) -> io::Result<()> {
        if let Some(dir) = self.dir() {
            match fs::remove_file(dir.join(Self::FACE_FILE)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        let mut s = self.state.lock().unwrap();
        s.owner = None;
        s.learning = None;
        Ok(())
    }

    pub fn stop_learning(&self) {
        self.state.lock().unwrap().learning = None;
    }

    fn progress(&self, previous: Scan, scan: Scan) {
        let mut state = self.state.lock().unwrap();
        if state.learning == Some(previous) {
            state.learning = Some(scan);
        }
    }
}

/// The face the sign belongs to, in units of the picture: its centre (x of the width, y of the
/// height), its size (of the height) and where the top of the head points, in degrees clockwise
/// from straight up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub angle: f32,
}

impl Spot {
    fn over(face: &Face, w: f32, h: f32) -> Spot {
        // Up is from the mouth to between the eyes, which holds however the camera is turned.
        let [eye_a, eye_b, _, mouth] = face.points;
        let up = (
            (eye_a.0 + eye_b.0) / 2.0 - mouth.0,
            (eye_a.1 + eye_b.1) / 2.0 - mouth.1,
        );
        Spot {
            x: (face.x + face.w / 2.0) / w,
            y: (face.y + face.h / 2.0) / h,
            size: face.w.max(face.h) / h,
            angle: up.0.atan2(-up.1).to_degrees(),
        }
    }
}

struct Seen {
    at: Instant,
    spot: Option<Spot>,
}

#[derive(Default)]
struct Inbox {
    picture: Mutex<Option<Video>>,
    ready: Condvar,
    seen: Mutex<Option<Seen>>,
    stop: AtomicBool,
}

/// A face followed from one detection to the next, with how much it looks like the owner.
struct Track {
    face: Face,
    likeness: Option<f32>,
    checked: Instant,
}

struct Worker {
    inbox: Arc<Inbox>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Under the lock, so the worker cannot miss the wake-up between its check and its wait.
        let _picture = self.inbox.picture.lock().unwrap();
        self.inbox.stop.store(true, Ordering::Relaxed);
        self.inbox.ready.notify_one();
    }
}

impl Worker {
    fn start(shared: Arc<Shared>) -> Worker {
        let inbox = Arc::new(Inbox::default());
        let theirs = inbox.clone();
        thread::Builder::new()
            .name("faces".into())
            .spawn(move || Self::run(&theirs, &shared))
            .expect("could not start the face thread");
        Worker { inbox }
    }

    fn idle(&self) -> bool {
        self.inbox.picture.lock().unwrap().is_none()
    }

    fn run(inbox: &Inbox, shared: &Shared) {
        let detector = match Detector::load() {
            Ok(d) => d,
            Err(e) => {
                eprintln!("Could not load the face finder: {e}");
                return;
            }
        };
        let mut embedder: Option<Embedder> = None;
        let mut tracks: Vec<Track> = Vec::new();
        let mut samples: Vec<Embedding> = Vec::new();
        let mut session = None;
        let mut scaler = Scaler::default();
        loop {
            let picture = {
                let guard = inbox.picture.lock().unwrap();
                let mut guard = inbox
                    .ready
                    .wait_while(guard, |p| {
                        p.is_none() && !inbox.stop.load(Ordering::Relaxed)
                    })
                    .unwrap();
                if inbox.stop.load(Ordering::Relaxed) {
                    return;
                }
                guard.take().unwrap()
            };
            let timed = Timing::start();
            let Some(picture) = Self::look(&mut scaler, &picture) else {
                continue;
            };
            Timing::add(Timing::LOOK, timed, 1);
            let timed = Timing::start();
            let faces = match detector.detect(&picture) {
                Ok(faces) => faces,
                Err(e) => {
                    eprintln!("Face finder failed: {e}");
                    Vec::new()
                }
            };
            Timing::add(Timing::DETECT, timed, 1);
            let tag = shared.tag.get();
            let needs_embedder = tag.owner.is_some() || tag.learning.is_some();
            if needs_embedder && embedder.is_none() {
                embedder = Embedder::load()
                    .inspect_err(|e| eprintln!("Could not load the face embedder: {e}"))
                    .ok();
            } else if !needs_embedder {
                embedder = None;
            }
            let started = tag.learning.map(|scan| scan.started);
            if session != started {
                samples.clear();
                session = started;
            }
            let largest = faces.iter().max_by(|a, b| a.area().total_cmp(&b.area()));
            let mut chosen = largest.copied();
            if let Some(embedder) = &embedder {
                if let Some(previous) = tag.learning {
                    let mut scan = previous;
                    if scan.observe(&faces, Instant::now()) {
                        scan.since = None;
                        if let Ok(result) = embedder.embed(&picture, &faces)
                            && let [sample] = result.as_slice()
                            && samples
                                .first()
                                .is_none_or(|first| Embedder::similarity(first, sample) >= MATCH)
                        {
                            samples.push(*sample);
                            scan.step += 1;
                        } else {
                            scan.retry = true;
                            scan.direction = previous.direction;
                        }
                    }
                    if scan.step == SAMPLES {
                        let mut mean = [0.0; DIM];
                        for s in samples.drain(..) {
                            mean.iter_mut().zip(s).for_each(|(m, v)| *m += v);
                        }
                        shared.tag.set_owner(previous, Embedder::normalized(mean));
                    } else {
                        shared.tag.progress(previous, scan);
                    }
                }
                if let Some(owner) = tag.owner {
                    tracks = Self::follow(tracks, &faces);
                    Self::check(&mut tracks, embedder, &picture, &owner);
                    chosen = tracks
                        .iter()
                        .filter(|t| t.checked.elapsed() <= RECHECK * 3)
                        .filter(|t| t.likeness.is_some_and(|l| l >= MATCH))
                        .max_by(|a, b| {
                            a.likeness
                                .unwrap_or(0.0)
                                .total_cmp(&b.likeness.unwrap_or(0.0))
                        })
                        .map(|t| t.face);
                }
            } else {
                tracks.clear();
                // A remembered face that cannot be checked must not put the nick on a stranger.
                if tag.owner.is_some() {
                    chosen = None;
                }
            }
            *inbox.seen.lock().unwrap() = Some(Seen {
                at: Instant::now(),
                spot: chosen.map(|f| Spot::over(&f, picture.w as f32, picture.h as f32)),
            });
        }
    }

    /// The picture shrunk to `LOOK_WIDTH` wide, as packed RGB.
    fn look(scaler: &mut Scaler, frame: &Video) -> Option<Rgb> {
        let w = (LOOK_WIDTH.min(frame.width()) & !1).max(2);
        let h = ((u64::from(frame.height()) * u64::from(w) / u64::from(frame.width())) as u32 & !1)
            .max(2);
        let (scaled, _) = scaler.run(frame, Pixel::RGB24, w, h).ok()?;
        let (stride, data) = (scaled.stride(0), scaled.data(0));
        let (w, h) = (w as usize, h as usize);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            rgb.extend_from_slice(&data[y * stride..][..w * 3]);
        }
        Some(Rgb { w, h, data: rgb })
    }

    /// Pairs each new face with the track it overlaps most, so a face keeps its likeness. Only
    /// a close match of place and size counts: someone leaning into the owner's spot must not
    /// inherit the owner's likeness.
    fn follow(old: Vec<Track>, faces: &[Face]) -> Vec<Track> {
        let mut old: Vec<Option<Track>> = old.into_iter().map(Some).collect();
        faces
            .iter()
            .map(|face| {
                let best = old
                    .iter()
                    .enumerate()
                    .filter_map(|(i, t)| t.as_ref().map(|t| (i, t.face.iou(face), t.face.w)))
                    .filter(|&(_, iou, w)| iou > 0.5 && (0.8..1.25).contains(&(face.w / w)))
                    .map(|(i, iou, _)| (i, iou))
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                match best.and_then(|(i, _)| old[i].take()) {
                    Some(t) => Track { face: *face, ..t },
                    None => Track {
                        face: *face,
                        likeness: None,
                        checked: Instant::now(),
                    },
                }
            })
            .collect()
    }

    /// Embeds at most two faces per detection: the new ones first, then the longest unchecked.
    fn check(tracks: &mut [Track], embedder: &Embedder, picture: &Rgb, owner: &Embedding) {
        let mut due: Vec<usize> = (0..tracks.len())
            .filter(|&i| tracks[i].likeness.is_none() || tracks[i].checked.elapsed() >= RECHECK)
            .collect();
        due.sort_by_key(|&i| (tracks[i].likeness.is_some(), tracks[i].checked));
        due.truncate(2);
        let faces: Vec<Face> = due.iter().map(|&i| tracks[i].face).collect();
        let timed = Timing::start();
        if let Ok(embeddings) = embedder.embed(picture, &faces) {
            Timing::add(Timing::EMBED, timed, faces.len());
            for (&i, e) in due.iter().zip(&embeddings) {
                let likeness = Embedder::similarity(owner, e);
                Timing::likeness(likeness);
                tracks[i].likeness = Some(likeness);
                tracks[i].checked = Instant::now();
            }
        }
    }
}

/// A small pixel font drawn for the name tag: 7 rows from the cap line to the baseline, two
/// below it for descenders, and room above for Polish accents. Each line is a character and its
/// rows; `#` is ink. Letters with accents are built from their base letter.
const GLYPHS: &str = "
A .###. #...# #...# ##### #...# #...# #...#
B ####. #...# #...# ####. #...# #...# ####.
C .###. #...# #.... #.... #.... #...# .###.
D ####. #...# #...# #...# #...# #...# ####.
E ##### #.... #.... ####. #.... #.... #####
F ##### #.... #.... ####. #.... #.... #....
G .#### #.... #.... #..## #...# #...# .###.
H #...# #...# #...# ##### #...# #...# #...#
I ### .#. .#. .#. .#. .#. ###
J ....# ....# ....# ....# #...# #...# .###.
K #...# #..#. #.#.. ##... #.#.. #..#. #...#
L #.... #.... #.... #.... #.... #.... #####
Ł #.... #.... #.#.. ##... #.... #.... #####
M #...# ##.## #.#.# #...# #...# #...# #...#
N #...# ##..# #.#.# #..## #...# #...# #...#
O .###. #...# #...# #...# #...# #...# .###.
P ####. #...# #...# ####. #.... #.... #....
Q .###. #...# #...# #...# #.#.# #..#. .##.#
R ####. #...# #...# ####. #.#.. #..#. #...#
S .#### #.... #.... .###. ....# ....# ####.
T ##### ..#.. ..#.. ..#.. ..#.. ..#.. ..#..
U #...# #...# #...# #...# #...# #...# .###.
V #...# #...# #...# #...# .#.#. .#.#. ..#..
W #...# #...# #...# #.#.# #.#.# ##.## #...#
X #...# #...# .#.#. ..#.. .#.#. #...# #...#
Y #...# #...# .#.#. ..#.. ..#.. ..#.. ..#..
Z ##### ....# ...#. ..#.. .#... #.... #####
a ..... ..... .###. ....# .#### #...# .####
b #.... #.... #.##. ##..# #...# #...# ####.
c ..... ..... .###. #.... #.... #...# .###.
d ....# ....# .##.# #..## #...# #...# .####
e ..... ..... .###. #...# ##### #.... .####
f ..## .#.. #### .#.. .#.. .#.. .#..
g ..... ..... .#### #...# #...# .#### ....# ....# ####.
h #.... #.... #.##. ##..# #...# #...# #...#
i # . # # # # #
j ...# .... ..## ...# ...# ...# ...# #..# .##.
k #... #... #..# #.#. ##.. #.#. #..#
l #. #. #. #. #. #. .#
ł .#. .#. .## ##. .#. .#. .#.
m ..... ..... ##.#. #.#.# #.#.# #...# #...#
n ..... ..... #.##. ##..# #...# #...# #...#
o ..... ..... .###. #...# #...# #...# .###.
p ..... ..... #.##. ##..# #...# #...# ####. #.... #....
q ..... ..... .##.# #..## #...# #...# .#### ....# ....#
r ..... ..... #.##. ##..# #.... #.... #....
s ..... ..... .#### #.... .###. ....# ####.
t .#.. .#.. #### .#.. .#.. .#.. ..##
u ..... ..... #...# #...# #...# #...# .####
v ..... ..... #...# #...# #...# .#.#. ..#..
w ..... ..... #...# #...# #.#.# #.#.# .#.#.
x ..... ..... #...# .#.#. ..#.. .#.#. #...#
y ..... ..... #...# #...# #...# #...# .#### ....# ####.
z ..... ..... ##### ...#. ..#.. .#... #####
0 .###. #...# #..## #.#.# ##..# #...# .###.
1 ..#.. .##.. ..#.. ..#.. ..#.. ..#.. .###.
2 .###. #...# ....# ..##. .#... #.... #####
3 .###. #...# ....# ..##. ....# #...# .###.
4 ...#. ..##. .#.#. #..#. ##### ...#. ...#.
5 ##### #.... ####. ....# ....# #...# .###.
6 ..##. .#... #.... ####. #...# #...# .###.
7 ##### ....# ...#. ..#.. .#... .#... .#...
8 .###. #...# #...# .###. #...# #...# .###.
9 .###. #...# #...# .#### ....# ...#. .##..
. . . . . . . #
, . . . . . # #
! # # # # # . #
? .###. #...# ....# ...#. ..#.. ..... ..#..
- .... .... .... #### .... .... ....
_ ..... ..... ..... ..... ..... ..... #####
' # # . . . . .
: . . # . . . #
( ..# .#. #.. #.. #.. .#. ..#
) #.. .#. ..# ..# ..# .#. #..
+ ..... ..#.. ..#.. ##### ..#.. ..#.. .....
/ ....# ...#. ...#. ..#.. .#... .#... #....
# .#.#. .#.#. ##### .#.#. ##### .#.#. .#.#.
";

/// What an accented letter adds to its base letter.
enum Mark {
    Acute,
    Dot,
    Hook,
}

/// Renders text with `GLYPHS`: one cell per font pixel, one empty column between letters.
struct PixelFont;

impl PixelFont {
    /// Rows above the cap line, for the accents of capitals.
    const ABOVE: usize = 3;
    /// Accents, 7 rows from the cap line to the baseline, 2 rows of descenders.
    const ROWS: usize = Self::ABOVE + 9;

    fn split(c: char) -> (char, Option<Mark>) {
        match c {
            'Ą' => ('A', Some(Mark::Hook)),
            'Ę' => ('E', Some(Mark::Hook)),
            'ą' => ('a', Some(Mark::Hook)),
            'ę' => ('e', Some(Mark::Hook)),
            'Ć' => ('C', Some(Mark::Acute)),
            'Ń' => ('N', Some(Mark::Acute)),
            'Ó' => ('O', Some(Mark::Acute)),
            'Ś' => ('S', Some(Mark::Acute)),
            'Ź' => ('Z', Some(Mark::Acute)),
            'ć' => ('c', Some(Mark::Acute)),
            'ń' => ('n', Some(Mark::Acute)),
            'ó' => ('o', Some(Mark::Acute)),
            'ś' => ('s', Some(Mark::Acute)),
            'ź' => ('z', Some(Mark::Acute)),
            'Ż' => ('Z', Some(Mark::Dot)),
            'ż' => ('z', Some(Mark::Dot)),
            _ => (c, None),
        }
    }

    /// One character, `ROWS` high, with its width; None when the font does not have it.
    fn glyph(c: char) -> Option<(usize, Vec<bool>)> {
        if c == ' ' {
            return Some((3, vec![false; 3 * Self::ROWS]));
        }
        let (base, mark) = Self::split(c);
        let rows: Vec<&str> = GLYPHS
            .lines()
            .find_map(|line| line.strip_prefix(base)?.strip_prefix(' '))?
            .split_whitespace()
            .collect();
        let w = rows[0].chars().count();
        let mut cells = vec![false; w * Self::ROWS];
        for (y, row) in rows.iter().enumerate() {
            for (x, ink) in row.chars().enumerate() {
                cells[(Self::ABOVE + y) * w + x] = ink == '#';
            }
        }
        // Accents sit one empty row above the letter: capitals in the rows above the cap line,
        // small letters in the ascender rows.
        let top = if base.is_uppercase() {
            0
        } else {
            Self::ABOVE - 1
        };
        let mid = w / 2;
        match mark {
            Some(Mark::Acute) => {
                cells[top * w + mid + 1] = true;
                cells[(top + 1) * w + mid] = true;
            }
            Some(Mark::Dot) => cells[(top + 1) * w + mid] = true,
            Some(Mark::Hook) => {
                cells[(Self::ABOVE + 7) * w + w - 2] = true;
                cells[(Self::ABOVE + 8) * w + w - 1] = true;
            }
            None => {}
        }
        Some((w, cells))
    }

    /// The text as cells, cut to the rows it uses. A character the font lacks shows as `?`.
    fn render(text: &str) -> (usize, usize, Vec<bool>) {
        let glyphs: Vec<(usize, Vec<bool>)> = text
            .chars()
            .filter_map(|c| Self::glyph(c).or_else(|| Self::glyph('?')))
            .collect();
        let w = glyphs
            .iter()
            .map(|(gw, _)| gw + 1)
            .sum::<usize>()
            .saturating_sub(1)
            .max(1);
        let mut cells = vec![false; w * Self::ROWS];
        let mut x0 = 0;
        for (gw, g) in &glyphs {
            for y in 0..Self::ROWS {
                for x in 0..*gw {
                    cells[y * w + x0 + x] |= g[y * gw + x];
                }
            }
            x0 += gw + 1;
        }
        let used = |y: usize| cells[y * w..][..w].iter().any(|&c| c);
        // Always keep the cap line to the baseline, so every nick has the same height of letters.
        let first = (0..Self::ABOVE).find(|&y| used(y)).unwrap_or(Self::ABOVE);
        let last = (Self::ABOVE + 7..Self::ROWS)
            .rev()
            .find(|&y| used(y))
            .unwrap_or(Self::ABOVE + 6);
        let h = last + 1 - first;
        (w, h, cells[first * w..(last + 1) * w].to_vec())
    }
}

/// The sign, drawn once per nick and size: white pixel letters on a see-through dark box, the
/// way games label players.
struct Sprite {
    key: (String, usize, u8),
    /// Width and height in cells, before scaling and turning.
    cols: usize,
    rows: usize,
    w: usize,
    h: usize,
    /// 0x00RRGGBB with an alpha byte on top; alpha 0 is see-through.
    argb: Vec<u32>,
    /// Y, U, V and alpha, for the virtual camera.
    yuva: Vec<[u8; 4]>,
}

impl Sprite {
    const TEXT: u32 = 0xff_ff_ff;
    /// The box darkens what is behind it by this much (of 255).
    const BACKDROP: u8 = 100;

    /// `turn` is in quarters clockwise, so the letters stand the way the head does.
    fn new(nick: &str, unit: usize, turn: u8) -> Sprite {
        let (tw, th, text) = PixelFont::render(nick);
        // One cell of box around the letters.
        let (cw, ch) = (tw + 2, th + 2);
        let mut cells = vec![(0u32, Self::BACKDROP); cw * ch];
        for y in 0..th {
            for x in 0..tw {
                if text[y * tw + x] {
                    cells[(y + 1) * cw + x + 1] = (Self::TEXT, 255);
                }
            }
        }
        let (gw, gh) = if turn % 2 == 1 { (ch, cw) } else { (cw, ch) };
        let cell = |gx: usize, gy: usize| {
            let (sx, sy) = match turn {
                0 => (gx, gy),
                1 => (gy, ch - 1 - gx),
                2 => (cw - 1 - gx, ch - 1 - gy),
                _ => (cw - 1 - gy, gx),
            };
            cells[sy * cw + sx]
        };
        let (w, h) = (gw * unit, gh * unit);
        let mut argb = vec![0u32; w * h];
        for (i, px) in argb.iter_mut().enumerate() {
            let (color, alpha) = cell((i % w) / unit, i / w / unit);
            *px = (u32::from(alpha) << 24) | color;
        }
        let yuva = argb
            .iter()
            .map(|&p| {
                let (r, g, b) = (
                    ((p >> 16) & 0xff) as f32,
                    ((p >> 8) & 0xff) as f32,
                    (p & 0xff) as f32,
                );
                [
                    (16.0 + 0.257 * r + 0.504 * g + 0.098 * b) as u8,
                    (128.0 - 0.148 * r - 0.291 * g + 0.439 * b) as u8,
                    (128.0 + 0.439 * r - 0.368 * g - 0.071 * b) as u8,
                    (p >> 24) as u8,
                ]
            })
            .collect();
        Sprite {
            key: (nick.to_owned(), unit, turn),
            cols: cw,
            rows: ch,
            w,
            h,
            argb,
            yuva,
        }
    }
}

/// The output thread's side: hands pictures to the worker, eases and fades the sign, draws it.
#[derive(Default)]
pub struct Overlay {
    worker: Option<Worker>,
    sent: Option<Instant>,
    /// Where the sign is aimed; only moves when the face moves more than the dead zone.
    aim: Option<Spot>,
    /// Where the sign is drawn this frame.
    pos: Option<Spot>,
    alpha: f32,
    stepped: Option<Instant>,
    sprite: Option<Sprite>,
    nick: String,
    /// Quarter turns clockwise of the sign, following the head.
    turn: u8,
}

/// Where the picture went in an output buffer. Under an auto-framing crop only part of it is
/// shown, and the whole picture reaches past the part of the buffer it covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The whole picture's left, top, width and height in the buffer.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The part of the buffer the picture covers, as `fit_rect` returns it.
    pub ox: usize,
    pub oy: usize,
    pub tw: usize,
    pub th: usize,
}

impl Placement {
    /// The whole picture in the `(ox, oy, tw, th)` part of the buffer.
    pub fn whole((ox, oy, tw, th): (usize, usize, usize, usize)) -> Placement {
        Placement {
            x: ox as f32,
            y: oy as f32,
            w: tw as f32,
            h: th as f32,
            ox,
            oy,
            tw,
            th,
        }
    }
}

impl Overlay {
    /// Starts or stops the worker to match the setting. Off frees both models.
    pub fn sync(&mut self, shared: &Arc<Shared>) -> bool {
        let tag = shared.tag.get();
        let on = (tag.on && !tag.nick.is_empty()) || tag.learning.is_some();
        if on && self.worker.is_none() {
            self.worker = Some(Worker::start(shared.clone()));
        } else if !on && self.worker.is_some() {
            *self = Overlay::default();
        }
        self.nick = if tag.on { tag.nick } else { String::new() };
        on
    }

    /// Whether the worker wants a new picture now.
    pub fn wants_picture(&self) -> bool {
        self.worker.as_ref().is_some_and(Worker::idle)
            && self.sent.is_none_or(|t| t.elapsed() >= LOOK_EVERY)
    }

    /// Hands the worker a copy of the frame; it shrinks it on its own thread.
    pub fn offer(&mut self, picture: Video) {
        if let Some(worker) = &self.worker {
            *worker.inbox.picture.lock().unwrap() = Some(picture);
            worker.inbox.ready.notify_one();
            self.sent = Some(Instant::now());
        }
    }

    /// Moves the sign one frame on: towards the face the worker last saw, fading in or out.
    pub fn step(&mut self, now: Instant) {
        let seen = self.worker.as_ref().and_then(|w| {
            let seen = w.inbox.seen.lock().unwrap();
            seen.as_ref()
                .filter(|s| now.duration_since(s.at) <= HOLD)
                .and_then(|s| s.spot)
        });
        self.follow(now, seen);
    }

    fn follow(&mut self, now: Instant, seen: Option<Spot>) {
        let dt = self
            .stepped
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32().min(0.2));
        self.stepped = Some(now);
        // Each axis has its own dead zone, so walking sideways does not make the sign bob.
        if let Some(target) = seen {
            let aim = self.aim.get_or_insert(target);
            if (aim.x - target.x).abs() > DEAD_ZONE * 0.6 {
                aim.x = target.x;
            }
            if (aim.y - target.y).abs() > DEAD_ZONE {
                aim.y = target.y;
            }
            if (aim.size - target.size).abs() > DEAD_ZONE {
                aim.size = target.size;
            }
            // The sign turns a quarter at a time with the camera, not with every tilt of the head.
            let off =
                (target.angle - f32::from(self.turn) * 90.0 + 540.0).rem_euclid(360.0) - 180.0;
            if self.pos.is_none() || off.abs() > TURN_AFTER {
                self.turn = ((target.angle / 90.0).round() as i32).rem_euclid(4) as u8;
            }
        }
        let visible = seen.is_some() && !self.nick.is_empty();
        self.alpha = (self.alpha + if visible { dt } else { -dt } / FADE_SECS).clamp(0.0, 1.0);
        if visible && self.pos.is_none() {
            // A new face: the sign appears where it is, it does not slide in from elsewhere.
            self.pos = self.aim;
        } else if let (Some(pos), Some(aim)) = (self.pos.as_mut(), self.aim) {
            let k = 1.0 - (-dt / FOLLOW_SECS).exp();
            pos.x += (aim.x - pos.x) * k;
            pos.y += (aim.y - pos.y) * k;
            pos.size += (aim.size - pos.size) * k;
        }
        if self.alpha == 0.0 && !visible {
            self.pos = None;
            self.aim = None;
        }
    }

    /// Where the sign's top-left corner goes in a buffer: beyond the top of the head, inside the
    /// picture and never over the face. In a close-up with no room above the head the sign gets
    /// smaller, down to half, and then goes rather than cover the face.
    pub fn corner(&mut self, height: usize, at: Placement) -> Option<(usize, usize)> {
        let pos = self.pos?;
        if self.alpha <= 0.0 || self.nick.is_empty() {
            return None;
        }
        let (cols, rows) = match &self.sprite {
            Some(s) if s.key.0 == self.nick => (s.cols, s.rows),
            _ => {
                let (w, h, _) = PixelFont::render(&self.nick);
                (w + 2, h + 2)
            }
        };
        let (ox, oy, tw, th) = (at.ox as f32, at.oy as f32, at.tw as f32, at.th as f32);
        let (cx, cy, size) = (at.x + pos.x * at.w, at.y + pos.y * at.h, pos.size * at.h);
        // A face the crop leaves out gets no sign at the edge of the picture.
        if !(ox..ox + tw).contains(&cx) || !(oy..oy + th).contains(&cy) {
            return None;
        }
        // From the face's edge on the side of the top of the head to the picture's edge, and how
        // much picture there is across.
        let (room, across) = match self.turn {
            0 => (cy - size / 2.0 - oy, tw),
            1 => (ox + tw - cx - size / 2.0, th),
            2 => (oy + th - cy - size / 2.0, tw),
            _ => (cx - size / 2.0 - ox, th),
        };
        // The gap leaves the hair free; the least of it still keeps the sign off the forehead.
        let (gap, least) = (size * 0.55, size * 0.1);
        // 8 px cells at 1080p.
        let full = (height / 135).max(2);
        let unit = full
            .min(((room - least) / rows as f32).max(0.0) as usize)
            .min(across as usize / cols);
        if unit < (full / 2).max(2) {
            return None;
        }
        let key = (self.nick.clone(), unit, self.turn);
        if self.sprite.as_ref().is_none_or(|s| s.key != key) {
            self.sprite = Some(Sprite::new(&self.nick, unit, self.turn));
        }
        let s = self.sprite.as_ref()?;
        let (w, h) = (s.w as f32, s.h as f32);
        let depth = (rows * unit) as f32;
        let base = gap.min(room - depth);
        let (x, y) = match self.turn {
            0 => (cx - w / 2.0, cy - size / 2.0 - base - depth),
            1 => (cx + size / 2.0 + base, cy - h / 2.0),
            2 => (cx - w / 2.0, cy + size / 2.0 + base),
            _ => (cx - size / 2.0 - base - depth, cy - h / 2.0),
        };
        let x = x.clamp(ox, ox + tw - w).round() as usize;
        let y = y.clamp(oy, oy + th - h).round() as usize;
        Timing::position(x, y);
        Some((x, y))
    }

    /// Draws the sign with its top-left corner at `corner`, as `corner` gave it.
    pub fn draw_bgrz(&self, buf: &mut [u32], width: usize, (x0, y0): (usize, usize)) {
        let (s, fade) = (self.sprite.as_ref().unwrap(), self.alpha);
        for y in 0..s.h {
            let row = &mut buf[(y0 + y) * width + x0..][..s.w];
            for (dst, &src) in row.iter_mut().zip(&s.argb[y * s.w..][..s.w]) {
                let a = (src >> 24) as f32 / 255.0 * fade;
                if a > 0.0 {
                    let mix = |shift: u32| {
                        let (d, c) = ((*dst >> shift) & 0xff, (src >> shift) & 0xff);
                        ((d as f32 + (c as f32 - d as f32) * a) as u32) << shift
                    };
                    *dst = mix(16) | mix(8) | mix(0);
                }
            }
        }
    }

    pub fn draw_yuyv(&self, buf: &mut [u8], width: usize, (x0, y0): (usize, usize)) {
        let (s, fade) = (self.sprite.as_ref().unwrap(), self.alpha);
        let x0 = x0 & !1;
        let blend = |d: &mut u8, c: u8, a: f32| *d = (*d as f32 + (c as f32 - *d as f32) * a) as u8;
        for y in 0..s.h {
            let row = &mut buf[((y0 + y) * width + x0) * 2..][..s.w.div_ceil(2) * 4];
            let src = &s.yuva[y * s.w..][..s.w];
            for (i, mp) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let p0 = src[2 * i];
                let p1 = src.get(2 * i + 1).copied().unwrap_or([0; 4]);
                let (a0, a1) = (p0[3] as f32 / 255.0 * fade, p1[3] as f32 / 255.0 * fade);
                blend(&mut mp[0], p0[0], a0);
                blend(&mut mp[2], p1[0], a1);
                let a = (a0 + a1) / 2.0;
                if a > 0.0 {
                    let pick = if a0 >= a1 { p0 } else { p1 };
                    blend(&mut mp[1], pick[1], a);
                    blend(&mut mp[3], pick[2], a);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_font_has_every_polish_letter_and_digit() {
        for c in "AĄBCĆDEĘFGHIJKLŁMNŃOÓPQRSŚTUVWXYZŹŻaąbcćdeęfghijklłmnńoóprsśtuvwxyzźż0123456789"
            .chars()
        {
            assert!(PixelFont::glyph(c).is_some(), "no glyph for {c}");
        }
        let (_, plain, _) = PixelFont::render("Ala");
        let (_, accented, _) = PixelFont::render("Ćma");
        assert!(
            accented > plain,
            "a capital accent needs rows above the letters"
        );
    }

    #[test]
    fn sign_fits_the_nick_and_scales_by_whole_cells() {
        let small = Sprite::new("Ala", 2, 0);
        let big = Sprite::new("Ala", 5, 0);
        assert_eq!((big.w * 2, big.h * 2), (small.w * 5, small.h * 5));
        assert!(Sprite::new("Grzegorz Brzęczyszczykiewicz", 2, 0).w > small.w);
        let turned = Sprite::new("Ala", 2, 1);
        assert_eq!((turned.w, turned.h), (small.h, small.w));
        // A quarter clockwise: the sign's top-left corner goes to the top right.
        assert_eq!(turned.argb[turned.w - 1], small.argb[0]);
        assert_eq!(turned.argb[0], small.argb[(small.h - 1) * small.w]);
    }

    #[test]
    fn scan_requires_distinct_held_poses() {
        let start = Instant::now();
        let mut now = start;
        let mut scan = Scan::new(start);
        let pose = |yaw: f32, roll: f32| Face {
            score: 1.,
            x: 0.,
            y: 0.,
            w: 100.,
            h: 100.,
            points: [
                (0., 0.),
                (40., roll),
                (20. + yaw - roll * 0.6, 24. + roll * 0.5),
                (20., 45.),
            ],
        };
        let front = pose(0., 0.);
        let turn = pose(12., 0.);
        let tilt = pose(0., 16.);
        let mut feed = |scan: &mut Scan, faces: &[Face]| {
            now += Duration::from_millis(250);
            scan.observe(faces, now)
        };
        for missing in [&[][..], &[front, front][..]] {
            for _ in 0..8 {
                assert!(!feed(&mut scan, &[front]));
            }
            assert_eq!(scan.countdown(), Some(1));
            if missing.is_empty() {
                assert!(!feed(&mut scan, missing));
                assert_eq!(scan.countdown(), Some(1));
            }
            assert!(!feed(&mut scan, missing));
            assert_eq!(scan.countdown(), None);
        }
        for face in [front, turn, pose(-12., 0.), tilt, pose(0., -16.)] {
            for _ in 0..8 {
                assert!(!feed(&mut scan, &[face]));
            }
            assert!(feed(&mut scan, &[face]));
            scan.step += 1;
            scan.since = None;
            if scan.step < SAMPLES {
                for _ in 0..16 {
                    assert!(!feed(&mut scan, &[face]));
                }
            }
        }
        assert_eq!(scan.step, SAMPLES);

        let tag = Tag::default();
        tag.learn();
        let old = tag.get().learning.unwrap();
        tag.stop_learning();
        tag.learn();
        tag.set_owner(old, [0.5; DIM]);
        assert!(tag.get().owner.is_none());
        assert_eq!(tag.get().learning.unwrap().step, 0);
        tag.state.lock().unwrap().learning = Some(Scan::new(start - LEARN_FOR));
        assert!(tag.get().learning.is_none());
    }

    #[test]
    fn forgetting_deletes_the_face_and_keeps_it_when_it_cannot() {
        let dir = std::env::temp_dir().join(format!("akuku-tag-test-{}", std::process::id()));
        let tag = Tag::default();
        tag.load(&dir);
        tag.learn();
        tag.set_owner(tag.get().learning.unwrap(), [0.5; DIM]);
        let file = dir.join(Tag::FACE_FILE);
        assert_eq!(fs::read(&file).unwrap().len(), DIM * 4);
        tag.forget().unwrap();
        assert!(!file.exists() && tag.get().owner.is_none());
        // A face file that cannot be removed: the window must keep saying it is remembered.
        tag.learn();
        tag.set_owner(tag.get().learning.unwrap(), [0.5; DIM]);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(tag.forget().is_err());
        assert!(tag.get().owner.is_some());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The sign's corner and size for one face, as the first frame after it appears.
    fn placed(x: f32, y: f32, size: f32, angle: f32) -> Option<(usize, usize, usize, usize)> {
        placed_at(Placement::whole((0, 0, 1920, 1080)), x, y, size, angle)
    }

    fn placed_at(
        at: Placement,
        x: f32,
        y: f32,
        size: f32,
        angle: f32,
    ) -> Option<(usize, usize, usize, usize)> {
        let mut o = Overlay {
            nick: "Ala".into(),
            ..Overlay::default()
        };
        o.follow(Instant::now(), Some(Spot { x, y, size, angle }));
        o.alpha = 1.0;
        let (cx, cy) = o.corner(1080, at)?;
        let s = o.sprite.as_ref().unwrap();
        Some((cx, cy, s.w, s.h))
    }

    #[test]
    fn sign_stays_off_the_face_and_turns_with_the_camera() {
        // Room above the head: a full-size sign wholly above the face (its top edge at y 432).
        let (_, y, w, h) = placed(0.5, 0.5, 0.2, 0.0).unwrap();
        assert!(w > h && y + h <= 432, "above the face, got y {y} h {h}");
        let full = h;
        // Little room: a smaller sign, still off the face (its top edge at y 108).
        let (_, y, _, h) = placed(0.5, 0.4, 0.6, 0.0).unwrap();
        assert!(
            h < full && y + h <= 108,
            "smaller above the face, got y {y} h {h}"
        );
        // A close-up with no room above the head: no sign rather than one on the face.
        assert_eq!(placed(0.5, 0.35, 0.6, 0.0), None);
        // The camera turned a quarter: the top of the head points right, so does the sign.
        let (x, _, w, h) = placed(0.5, 0.5, 0.2, 85.0).unwrap();
        assert!(h > w && x >= 960 + 108, "beside the head, got x {x}");
        // A tilt of the head does not turn the sign; a turn of the camera does.
        let mut o = Overlay {
            nick: "Ala".into(),
            ..Overlay::default()
        };
        let t0 = Instant::now();
        for (i, (angle, turn)) in [(0.0, 0), (40.0, 0), (-50.0, 0), (80.0, 1), (40.0, 1)]
            .into_iter()
            .enumerate()
        {
            let spot = Spot {
                x: 0.5,
                y: 0.5,
                size: 0.2,
                angle,
            };
            o.follow(t0 + Duration::from_millis(33 * i as u64), Some(spot));
            assert_eq!(o.turn, turn, "at {angle} degrees");
        }
    }

    #[test]
    fn sign_follows_the_face_under_an_auto_framing_crop() {
        // A 2x crop of the middle of a 1080p picture fills the 1080p output.
        let crop = Placement {
            x: -960.0,
            y: -540.0,
            w: 3840.0,
            h: 2160.0,
            ..Placement::whole((0, 0, 1920, 1080))
        };
        // A face a little left of the middle is twice as far from the middle in the output, and
        // twice as big: its top edge at y 540 - 0.15 * 2160 / 2 = 378.
        let (x, y, w, h) = placed_at(crop, 0.4, 0.5, 0.15, 0.0).unwrap();
        let centre = x + w / 2;
        assert!(centre.abs_diff(960 - 384) <= 1, "centre x {centre}");
        assert!(y + h <= 378, "above the face, got y {y} h {h}");
        // A face the crop leaves out gets no sign at the edge of the output.
        assert_eq!(placed_at(crop, 0.1, 0.5, 0.15, 0.0), None);
    }

    #[test]
    fn sign_holds_still_in_the_dead_zone_follows_a_move_and_fades() {
        let mut o = Overlay {
            nick: "Ala".into(),
            ..Overlay::default()
        };
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let spot = |x: f32| {
            Some(Spot {
                x,
                y: 0.2,
                size: 0.2,
                angle: 0.0,
            })
        };
        o.follow(at(0), spot(0.5));
        assert_eq!(o.pos, spot(0.5), "a new face gets the sign where it is");
        // Detector wobble smaller than the dead zone does not move the sign at all.
        for (i, x) in [0.502, 0.498, 0.503, 0.5].into_iter().enumerate() {
            o.follow(at(33 * (i as u64 + 1)), spot(x));
        }
        assert_eq!(o.pos, spot(0.5));
        // A real move is followed, smoothly: part way after one frame, there after a second.
        o.follow(at(200), spot(0.7));
        let x = o.pos.unwrap().x;
        assert!(x > 0.5 && x < 0.7, "eases, got {x}");
        for i in 0..30 {
            o.follow(at(233 + 33 * i), spot(0.7));
        }
        assert!((o.pos.unwrap().x - 0.7).abs() < 0.001);
        assert_eq!(o.alpha, 1.0);
        // No face: the sign fades out, then forgets where it was.
        o.follow(at(1300), None);
        assert!(o.alpha > 0.0 && o.alpha < 1.0);
        o.follow(at(1500), None);
        o.follow(at(1700), None);
        assert_eq!((o.alpha, o.pos), (0.0, None));
    }
}
