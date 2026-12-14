//! The name tag: the user's nick on a pixel sign above their head, the way games label players,
//! drawn into the virtual camera and the preview alike, so everyone in the call reads it.
//!
//! The faces come from auto-framing's face finder (`framing.rs`), which runs while either feature
//! is on. The sign eases after the largest face, through the crop when auto-framing zooms in,
//! never covers the face, and fades out when nobody is there.
//!
//! With a remembered face ("Remember me"), the sign goes only over the face that matches it, and
//! never over anyone else: `Recognizer` embeds the faces on its own thread (`face.rs`). The face
//! stays in the state directory and "Forget me" deletes it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame::Video;

use crate::face::{DIM, Embedder, Embedding, Points, Rgb};
use crate::framing::{Face, Faces, Rect};
use crate::output::Scaler;

/// The longest nick, in characters.
pub const MAX_NICK: usize = 24;
/// The sign stays this long after its face was last seen, so a missed find does not blink it.
const HOLD: Duration = Duration::from_millis(700);
const FADE_SECS: f32 = 0.3;
/// Time constant of the easing towards the face.
const FOLLOW_SECS: f32 = 0.12;
/// A face moving less than this (in picture heights) does not move the sign: it hides the few
/// pixels the finder wobbles between finds.
const DEAD_ZONE: f32 = 0.012;

/// What the user set: the nick and whether the sign is shown. Kept in the state directory.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NameTag {
    pub on: bool,
    pub nick: String,
}

impl NameTag {
    /// Whether the sign can show this character; the nick field takes no other.
    pub fn takes(c: char) -> bool {
        c == ' ' || PixelFont::glyph(c).is_some()
    }

    /// The nick as kept: only characters the sign shows, no spaces around them, at most
    /// `MAX_NICK` long.
    pub fn new(on: bool, nick: &str) -> NameTag {
        let nick: String = nick.chars().filter(|&c| Self::takes(c)).collect();
        NameTag {
            on,
            nick: nick.trim().chars().take(MAX_NICK).collect(),
        }
    }

    pub fn shown(&self) -> bool {
        self.on && !self.nick.is_empty()
    }

    /// The saved form: `on` or `off`, then the nick, a line each.
    pub fn parse(text: &str) -> NameTag {
        let (on, nick) = text.split_once('\n').unwrap_or((text, ""));
        NameTag::new(on.trim() == "on", nick.lines().next().unwrap_or(""))
    }

    pub fn encode(&self) -> String {
        format!("{}\n{}\n", if self.on { "on" } else { "off" }, self.nick)
    }
}

/// Cosine similarity from which a face is the owner's. Measured on public-domain portraits: same
/// person p5 0.62, different people max 0.30.
pub const MATCH: f32 = 0.45;
/// Faces averaged into the remembered face.
pub const SAMPLES: u8 = 8;
/// One face is taken this often while learning, and learning gives up after `LEARN_FOR`.
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
const LEARN_FOR: Duration = Duration::from_secs(15);
/// The faces are embedded again this often, in case someone else took the owner's place. Without
/// an answer for three times as long, the owner counts as gone.
const RECHECK: Duration = Duration::from_millis(500);
/// At most this many faces are embedded at a time; with more, each check takes the next ones.
const MOST_FACES: usize = 4;
/// Width of the picture copy faces are embedded from.
const EMBED_WIDTH: u32 = 640;

/// The remembered face, shared between the window and the output thread.
#[derive(Default)]
pub struct Owner {
    state: Arc<Mutex<OwnerState>>,
    dir: OnceLock<PathBuf>,
    /// Held across saving and deleting the face file. Saving runs on its own thread, so the
    /// picture never waits for the disk.
    disk: Arc<Mutex<()>>,
}

#[derive(Default)]
struct OwnerState {
    face: Option<Embedding>,
    /// Bumped by "Forget me" and "Remember me", so a save started before them does not bring back
    /// the face they dropped.
    generation: u64,
    /// A face file that is there but could not be read: the sign then goes over nobody rather than
    /// over the largest face, until the face is learned again or forgotten.
    unreadable: bool,
    learning: Option<Learning>,
}

struct Learning {
    samples: Vec<Embedding>,
    since: Instant,
}

/// What the owner's face is, for the recognizer.
#[derive(Clone, Debug, PartialEq)]
enum Remembered {
    Nothing,
    Face(Box<Embedding>),
    Unreadable,
}

impl Owner {
    const FILE: &str = "owner-face";

    pub fn load(&self, dir: &Path) {
        let _ = self.dir.set(dir.to_path_buf());
        let mut s = self.state.lock().unwrap();
        match fs::read(dir.join(Self::FILE)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            read => {
                s.face = read.ok().and_then(|b| Self::decode(&b));
                s.unreadable = s.face.is_none();
                if s.unreadable {
                    eprintln!("Name tag: the remembered face could not be read");
                }
            }
        }
    }

    fn decode(bytes: &[u8]) -> Option<Embedding> {
        if bytes.len() != DIM * 4 {
            return None;
        }
        let mut e = [0.0; DIM];
        for (v, c) in e.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *v = f32::from_le_bytes(*c);
        }
        e.iter().all(|v| v.is_finite()).then_some(e)
    }

    /// Whether a face is remembered, also one whose file could not be read.
    pub fn known(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.face.is_some() || s.unreadable
    }

    fn remembered(&self) -> Remembered {
        let s = self.state.lock().unwrap();
        match s.face {
            Some(face) => Remembered::Face(Box::new(face)),
            None if s.unreadable => Remembered::Unreadable,
            None => Remembered::Nothing,
        }
    }

    /// Faces collected so far while learning, or None when not learning. Learning gives up after
    /// `LEARN_FOR`.
    pub fn learning(&self) -> Option<u8> {
        let expired = self
            .state
            .lock()
            .unwrap()
            .learning
            .as_ref()
            .is_some_and(|l| l.since.elapsed() >= LEARN_FOR);
        if expired {
            self.stop_learning();
        }
        let s = self.state.lock().unwrap();
        s.learning.as_ref().map(|l| l.samples.len() as u8)
    }

    /// Starts collecting the owner's face from the next pictures with one face in them.
    pub fn learn(&self) {
        // Every change of generation holds the disk, so none falls inside a save.
        let _disk = self.disk.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        s.generation += 1;
        s.learning = Some(Learning {
            samples: Vec::new(),
            since: Instant::now(),
        });
    }

    /// Stops learning, also a save of what was learned that has not finished.
    pub fn stop_learning(&self) {
        let _disk = self.disk.lock().unwrap();
        let mut s = self.state.lock().unwrap();
        if s.learning.take().is_some() {
            s.generation += 1;
        }
    }

    /// Adds one look at the face; with `SAMPLES` looks at the same person, their mean is saved
    /// and then remembered, on a thread of its own, whose handle comes back. A look unlike the ones
    /// before (someone else took the seat) starts the collection again from it, so two people are
    /// never averaged into one.
    fn add(&self, sample: Embedding) -> Option<thread::JoinHandle<()>> {
        let (mean, generation) = {
            let mut s = self.state.lock().unwrap();
            let generation = s.generation;
            let learning = s.learning.as_mut()?;
            if learning.samples.len() >= usize::from(SAMPLES) {
                // Being saved.
                return None;
            }
            if !learning.samples.is_empty()
                && Embedder::similarity(&Self::mean(&learning.samples), &sample) < MATCH
            {
                learning.samples.clear();
            }
            learning.samples.push(sample);
            if learning.samples.len() < usize::from(SAMPLES) {
                return None;
            }
            (Self::mean(&learning.samples), generation)
        };
        let (state, disk, dir) = (
            self.state.clone(),
            self.disk.clone(),
            self.dir.get().cloned(),
        );
        let save = move || {
            let _disk = disk.lock().unwrap();
            if state.lock().unwrap().generation != generation {
                return;
            }
            let bytes: Vec<u8> = mean.iter().flat_map(|v| v.to_le_bytes()).collect();
            let saved = dir.map_or(Ok(()), |dir| {
                crate::setup::write_private_file(&dir, Self::FILE, &bytes)
            });
            let mut s = state.lock().unwrap();
            if s.generation != generation {
                return;
            }
            s.learning = None;
            match saved {
                Ok(()) => {
                    s.face = Some(mean);
                    s.unreadable = false;
                    println!("Name tag: face remembered");
                }
                // Not remembered at all, so the window does not say it is when it is gone next time.
                Err(e) => {
                    eprintln!("Name tag: could not save the face, so it is not remembered: {e}")
                }
            }
        };
        let saving = thread::Builder::new()
            .name("owner-save".into())
            .spawn(save)
            .inspect_err(|e| eprintln!("Name tag: could not save the face: {e}"))
            .ok();
        if saving.is_none() {
            self.state.lock().unwrap().learning = None;
        }
        saving
    }

    fn mean(samples: &[Embedding]) -> Embedding {
        let mut mean = [0.0; DIM];
        for e in samples {
            mean.iter_mut().zip(e).for_each(|(m, v)| *m += v);
        }
        Embedder::normalized(mean)
    }

    /// Deletes the remembered face, from disk and then from memory. When the file cannot be
    /// deleted the face stays remembered, so the window never says it is gone while it is not.
    pub fn forget(&self) -> io::Result<()> {
        let _disk = self.disk.lock().unwrap();
        if let Some(dir) = self.dir.get() {
            match fs::remove_file(dir.join(Self::FILE)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        let mut s = self.state.lock().unwrap();
        s.generation += 1;
        s.face = None;
        s.unreadable = false;
        s.learning = None;
        println!("Name tag: face forgotten");
        Ok(())
    }
}

/// Which face gets the sign.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Whose {
    /// The largest face: no face is remembered.
    Largest,
    /// The owner's face in the latest find, or None when it was not found in it.
    Owner(Option<Rect>),
    /// No face: the last check found nobody like the owner, or the remembered face is unreadable.
    /// The sign goes at once, so it does not linger over someone else.
    Nobody,
}

/// Faces of one picture to embed, and the embeddings that come back.
struct Check {
    faces: Vec<Face>,
    embedded: Vec<Embedding>,
    /// When the faces were found, and which `Recognizer::epoch` they belong to.
    at: Instant,
    epoch: u64,
    /// Whether these are all the faces of that find.
    complete: bool,
}

/// What passes between the output thread and the embedding thread.
#[derive(Default)]
struct Desk {
    job: Option<(Video, Check)>,
    answer: Option<Check>,
    busy: bool,
    stop: bool,
}

#[derive(Default)]
struct Mailbox {
    desk: Mutex<Desk>,
    wake: Condvar,
}

/// The embedding thread. Dropping it tells the thread to stop and free the model; the output
/// thread does not wait for it.
struct Worker {
    mailbox: Arc<Mailbox>,
}

impl Worker {
    fn start() -> Worker {
        let mailbox = Arc::new(Mailbox::default());
        let theirs = mailbox.clone();
        if let Err(e) = thread::Builder::new()
            .name("owner-face".into())
            .spawn(move || Self::run(&theirs))
        {
            eprintln!("Name tag: could not start the face check: {e}");
        }
        Worker { mailbox }
    }

    fn run(mailbox: &Mailbox) {
        let embedder = match Embedder::load() {
            Ok(e) => e,
            Err(e) => {
                eprintln!("Name tag: the face model did not load: {e}");
                return;
            }
        };
        let mut scaler = Scaler::default();
        loop {
            let (picture, mut check) = {
                let desk = mailbox.desk.lock().unwrap();
                let mut desk = mailbox
                    .wake
                    .wait_while(desk, |d| d.job.is_none() && !d.stop)
                    .unwrap();
                if desk.stop {
                    return;
                }
                desk.busy = true;
                desk.job.take().unwrap()
            };
            let embedded = Self::shrink(&mut scaler, &picture).and_then(|(rgb, kx, ky)| {
                let points: Vec<Points> = check
                    .faces
                    .iter()
                    .map(|f| f.points.map(|(x, y)| (x * kx, y * ky)))
                    .collect();
                embedder
                    .embed(&rgb, &points)
                    .inspect_err(|e| eprintln!("Name tag: the face check failed: {e}"))
                    .ok()
            });
            let mut desk = mailbox.desk.lock().unwrap();
            desk.busy = false;
            desk.answer = embedded.map(|e| {
                check.embedded = e;
                check
            });
        }
    }

    /// The picture shrunk to `EMBED_WIDTH` wide as packed RGB, and the scales it was shrunk by.
    fn shrink(scaler: &mut Scaler, frame: &Video) -> Option<(Rgb, f32, f32)> {
        let w = (EMBED_WIDTH.min(frame.width()) & !1).max(2);
        let h = ((u64::from(frame.height()) * u64::from(w) / u64::from(frame.width())) as u32 & !1)
            .max(2);
        let (scaled, _) = scaler.run(frame, Pixel::RGB24, w, h).ok()?;
        let (stride, data) = (scaled.stride(0), scaled.data(0));
        let (kx, ky) = (
            w as f32 / frame.width() as f32,
            h as f32 / frame.height() as f32,
        );
        let (w, h) = (w as usize, h as usize);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            rgb.extend_from_slice(&data[y * stride..][..w * 3]);
        }
        Some((Rgb { w, h, data: rgb }, kx, ky))
    }

    fn idle(&self) -> bool {
        let desk = self.mailbox.desk.lock().unwrap();
        desk.job.is_none() && !desk.busy
    }

    fn give(&self, picture: Video, check: Check) {
        self.mailbox.desk.lock().unwrap().job = Some((picture, check));
        self.mailbox.wake.notify_one();
    }

    fn take(&self) -> Option<Check> {
        self.mailbox.desk.lock().unwrap().answer.take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.mailbox
            .desk
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.mailbox.wake.notify_one();
    }
}

/// The output thread's side of the owner's face: sends the faces of a find, with the picture they
/// were found in, to be embedded now and then, and in between follows the owner's face from find to
/// find.
#[derive(Default)]
pub struct Recognizer {
    worker: Option<Worker>,
    /// The owner's face in the last find, and when a check last said so.
    owner: Option<(Rect, Instant)>,
    /// The last check of every face found nobody like the owner.
    rejected: bool,
    /// When the last find was followed, and when faces were last sent.
    seen: Option<Instant>,
    sent: Option<Instant>,
    /// Bumped by `restart`, so a check of the last phone's picture is not taken for this one.
    epoch: u64,
    /// Which faces the next check starts from, when a find has more than `MOST_FACES`.
    round: usize,
    /// The size of the picture the owner was found in.
    src: (u32, u32),
}

impl Recognizer {
    /// Whether the name tag needs the pictures of the finds: while a face is remembered or learned.
    pub fn wants_pictures(owner: &Owner, active: bool) -> bool {
        active && (matches!(owner.remembered(), Remembered::Face(_)) || owner.learning().is_some())
    }

    /// Whose face gets the sign in a picture of `src` pixels, given the faces the finder last saw
    /// and, when it is new, the picture they were found in. `active` is whether the sign is shown or
    /// a face is being learned; without either, the thread stops.
    pub fn pick(
        &mut self,
        owner: &Owner,
        active: bool,
        faces: Option<&Faces>,
        picture: Option<Video>,
        src: (u32, u32),
        now: Instant,
    ) -> Whose {
        let learning = owner.learning().is_some();
        let remembered = owner.remembered();
        if !active || (remembered == Remembered::Nothing && !learning) {
            *self = Recognizer::default();
            return Whose::Largest;
        }
        if remembered == Remembered::Unreadable && !learning {
            *self = Recognizer::default();
            return Whose::Nobody;
        }
        if self.src != src {
            // The phone turned or changed lens: where the owner was is not in this picture.
            self.restart();
            self.src = src;
        }
        let worker = self.worker.get_or_insert_with(Worker::start);
        if let Some(check) = worker.take() {
            self.judge(check, owner, now);
        }
        if let Some(faces) = faces.filter(|f| f.src == src)
            && self.seen.is_none_or(|t| faces.at > t)
        {
            self.seen = Some(faces.at);
            self.owner = self
                .owner
                .and_then(|(r, at)| Self::follow(&r, &faces.found).map(|r| (r, at)));
            let (due, every) = if learning {
                (faces.found.len() == 1, SAMPLE_EVERY)
            } else {
                (!faces.found.is_empty(), RECHECK)
            };
            if due
                && self.worker.as_ref().is_some_and(Worker::idle)
                && self.sent.is_none_or(|t| now.duration_since(t) >= every)
                && let Some(picture) = picture
            {
                let check = self.next_check(faces);
                if let Some(worker) = &self.worker {
                    worker.give(picture, check);
                }
                self.sent = Some(now);
            }
        }
        if learning {
            return Whose::Largest;
        }
        self.owner = self
            .owner
            .filter(|(_, at)| now.duration_since(*at) <= RECHECK * 3);
        match self.owner {
            None if self.rejected => Whose::Nobody,
            owner => Whose::Owner(owner.map(|(r, _)| r)),
        }
    }

    /// The faces of a find to embed: all of them, or with more than `MOST_FACES` the next few, so
    /// over a few checks every face gets its turn.
    fn next_check(&mut self, faces: &Faces) -> Check {
        let mut found = faces.found.clone();
        found.sort_by(|a, b| (b.rect.w * b.rect.h).total_cmp(&(a.rect.w * a.rect.h)));
        let complete = found.len() <= MOST_FACES;
        if !complete {
            let from = self.round * MOST_FACES % found.len();
            found.rotate_left(from);
            found.truncate(MOST_FACES);
            self.round += 1;
        }
        Check {
            faces: found,
            embedded: Vec::new(),
            at: faces.at,
            epoch: self.epoch,
            complete,
        }
    }

    /// Takes a check's answer: a look at the face while learning, or where the owner is.
    fn judge(&mut self, check: Check, owner: &Owner, now: Instant) {
        if check.epoch != self.epoch {
            return;
        }
        if owner.learning().is_some() {
            // Only a picture with one face in it, so nobody else gets averaged in.
            if let [e] = check.embedded.as_slice()
                && check.faces.len() == 1
            {
                let _saving = owner.add(*e);
            }
            return;
        }
        let Remembered::Face(face) = owner.remembered() else {
            return;
        };
        match Self::best(&check.faces, &check.embedded, &face) {
            Some(rect) => {
                self.owner = Some((rect, now));
                self.rejected = false;
                // The check is of an older find: follow the owner from it into the newer ones.
                self.seen = Some(check.at);
            }
            None if check.complete => {
                self.owner = None;
                self.rejected = true;
            }
            None => {}
        }
    }

    /// The face most like the owner's, if any is like it enough.
    fn best(faces: &[Face], embedded: &[Embedding], owner: &Embedding) -> Option<Rect> {
        faces
            .iter()
            .zip(embedded)
            .map(|(f, e)| (f.rect, Embedder::similarity(owner, e)))
            .filter(|&(_, likeness)| likeness >= MATCH)
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(r, _)| r)
    }

    /// The face in a new find that is the same as `was`: close in place and size, so someone
    /// leaning into the owner's place does not take the sign before the next check.
    fn follow(was: &Rect, found: &[Face]) -> Option<Rect> {
        found
            .iter()
            .map(|f| f.rect)
            .filter(|r| r.overlap(was) > 0.3 && (0.8..1.25).contains(&(r.w / was.w)))
            .max_by(|a, b| a.overlap(was).total_cmp(&b.overlap(was)))
    }

    /// Forgets where the owner was, as for a new phone; a check still running is not taken.
    pub fn restart(&mut self) {
        self.owner = None;
        self.rejected = false;
        self.seen = None;
        self.epoch += 1;
    }
}

/// A face, in units of its picture: its centre (x of the width, y of the height) and its size (of
/// the height).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    x: f32,
    y: f32,
    size: f32,
}

impl Spot {
    fn of(face: &Rect, src: (u32, u32)) -> Spot {
        let (w, h) = (src.0 as f32, src.1 as f32);
        Spot {
            x: (face.x + face.w / 2.0) / w,
            y: (face.y + face.h / 2.0) / h,
            size: face.w.max(face.h) / h,
        }
    }
}

/// Where the picture lies in an output buffer: the whole picture, which reaches past the buffer
/// when auto-framing zooms in, and the part of the buffer the renderer drew it into.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    picture: Rect,
    clip: Rect,
}

impl Placement {
    /// The `part` (x, y, w, h) of a picture of `src` pixels that the renderer drew into `place`
    /// (x, y, w, h) of the output.
    pub fn new(
        part: (usize, usize, usize, usize),
        place: (usize, usize, usize, usize),
        src: (u32, u32),
    ) -> Placement {
        let (x, y, w, h) = part;
        let (ox, oy, tw, th) = place;
        let (kx, ky) = (tw as f32 / w.max(1) as f32, th as f32 / h.max(1) as f32);
        Placement {
            picture: Rect {
                x: ox as f32 - x as f32 * kx,
                y: oy as f32 - y as f32 * ky,
                w: src.0 as f32 * kx,
                h: src.1 as f32 * ky,
            },
            clip: Rect {
                x: ox as f32,
                y: oy as f32,
                w: tw as f32,
                h: th as f32,
            },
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
            'Á' => ('A', Some(Mark::Acute)),
            'É' => ('E', Some(Mark::Acute)),
            'Í' => ('I', Some(Mark::Acute)),
            'Ú' => ('U', Some(Mark::Acute)),
            'á' => ('a', Some(Mark::Acute)),
            'é' => ('e', Some(Mark::Acute)),
            'ú' => ('u', Some(Mark::Acute)),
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

/// The sign, drawn once per nick and size: white pixel letters on a see-through dark box.
struct Sprite {
    key: (String, usize),
    /// Width and height in cells, before scaling.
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

    fn new(nick: &str, unit: usize) -> Sprite {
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
        let (w, h) = (cw * unit, ch * unit);
        let argb: Vec<u32> = (0..w * h)
            .map(|i| {
                let (color, alpha) = cells[(i / w / unit) * cw + (i % w) / unit];
                (u32::from(alpha) << 24) | color
            })
            .collect();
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
            key: (nick.to_owned(), unit),
            cols: cw,
            rows: ch,
            w,
            h,
            argb,
            yuva,
        }
    }
}

/// The output thread's side: follows the largest face, eases and fades the sign, draws it.
#[derive(Default)]
pub struct Overlay {
    nick: String,
    /// The size of the picture the positions are for.
    src: (u32, u32),
    /// The last face found and when, so a missed find does not blink the sign.
    last: Option<(Spot, Instant)>,
    /// Where the sign is aimed; it only moves when the face moves more than the dead zone.
    aim: Option<Spot>,
    /// Where the sign is drawn this frame.
    pos: Option<Spot>,
    alpha: f32,
    stepped: Option<Instant>,
    sprite: Option<Sprite>,
    /// Whether the log last said the sign is over a face, and where across.
    said: Option<f32>,
}

impl Overlay {
    /// Moves the sign one frame on, towards the face the finder last saw in this picture of `src`
    /// pixels: the largest, or the owner's.
    pub fn step(
        &mut self,
        tag: &NameTag,
        faces: Option<&Faces>,
        whose: Whose,
        src: (u32, u32),
        now: Instant,
    ) {
        if !tag.shown() {
            if !self.nick.is_empty() {
                println!("Name tag: off");
                *self = Overlay::default();
            }
            return;
        }
        if self.nick != tag.nick {
            if self.nick.is_empty() {
                println!("Name tag: on");
            }
            self.nick.clone_from(&tag.nick);
        }
        if src != self.src {
            // Another phone, lens or turn: what was seen is not in this picture.
            self.restart();
            self.src = src;
        }
        if whose == Whose::Nobody {
            // Nobody here is the owner: the sign goes at once instead of fading over someone else.
            self.restart();
            self.follow(now, None);
            return;
        }
        if let Some(faces) = faces.filter(|f| f.src == src)
            && let Some(face) = match whose {
                Whose::Largest => faces
                    .found
                    .iter()
                    .map(|f| f.rect)
                    .max_by(|a, b| (a.w * a.h).total_cmp(&(b.w * b.h))),
                Whose::Owner(face) => face,
                Whose::Nobody => None,
            }
        {
            let spot = Spot::of(&face, src);
            // A new find, or a check that put the owner on another face of the same find.
            let corrected = matches!(whose, Whose::Owner(_))
                && self.last.is_some_and(|(s, at)| at == faces.at && s != spot);
            if corrected || self.last.is_none_or(|(_, at)| faces.at > at) {
                self.last = Some((spot, faces.at));
            }
        }
        let seen = self
            .last
            .filter(|(_, at)| now.duration_since(*at) <= HOLD)
            .map(|(spot, _)| spot);
        self.follow(now, seen);
    }

    /// Forgets the face, as for a new phone; the sign appears again where the next face is.
    pub fn restart(&mut self) {
        self.last = None;
        self.aim = None;
        self.pos = None;
        self.alpha = 0.0;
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
        }
        self.say(seen.and(self.aim));
        self.alpha =
            (self.alpha + if seen.is_some() { dt } else { -dt } / FADE_SECS).clamp(0.0, 1.0);
        if seen.is_some() && self.pos.is_none() {
            // A new face: the sign appears where it is, it does not slide in from elsewhere.
            self.pos = self.aim;
        } else if let (Some(pos), Some(aim)) = (self.pos.as_mut(), self.aim) {
            let k = 1.0 - (-dt / FOLLOW_SECS).exp();
            pos.x += (aim.x - pos.x) * k;
            pos.y += (aim.y - pos.y) * k;
            pos.size += (aim.size - pos.size) * k;
        }
        if self.alpha == 0.0 && seen.is_none() {
            self.pos = None;
            self.aim = None;
        }
    }

    /// Logs when the sign finds a face, moves a tenth of the picture across, or loses it.
    fn say(&mut self, aim: Option<Spot>) {
        match (aim, self.said) {
            (Some(a), said) if said.is_none_or(|x| (a.x - x).abs() > 0.1) => {
                println!(
                    "Name tag: over a face at {:.0}% {:.0}% of the picture",
                    a.x * 100.0,
                    a.y * 100.0
                );
                self.said = Some(a.x);
            }
            (None, Some(_)) => {
                println!("Name tag: no face");
                self.said = None;
            }
            _ => {}
        }
    }

    /// Where the sign's top-left corner goes in a buffer `height` pixels high: above the head,
    /// inside the picture and never over the face. With no room above the head, as in a close-up,
    /// the sign gets smaller, down to half, and then goes rather than cover the face.
    fn corner(&mut self, height: usize, at: &Placement) -> Option<(usize, usize)> {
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
        let (p, clip) = (at.picture, at.clip);
        let (cx, size) = (p.x + pos.x * p.w, pos.size * p.h);
        // The eased sign may lag a head moving up: its bottom also stays above where the face
        // was last found.
        let top_of = |s: Spot| p.y + s.y * p.h - s.size * p.h / 2.0;
        let top = top_of(pos).min(self.aim.map_or(f32::MAX, top_of));
        // The gap leaves the hair free; the least of it still keeps the sign off the forehead.
        let (gap, least) = (size * 0.55, size * 0.1);
        let room = top - clip.y;
        // A face the crop leaves out gets no sign at the edge of the picture.
        if cx < clip.x || cx > clip.x + clip.w {
            return None;
        }
        // 8 px cells at 1080p.
        let full = (height / 135).max(2);
        let unit = full
            .min(((room - least) / rows as f32).max(0.0) as usize)
            .min(clip.w as usize / cols);
        if unit < (full / 2).max(2) {
            return None;
        }
        if self
            .sprite
            .as_ref()
            .is_none_or(|s| s.key != (self.nick.clone(), unit))
        {
            self.sprite = Some(Sprite::new(&self.nick, unit));
        }
        let s = self.sprite.as_ref()?;
        let (w, h) = (s.w as f32, s.h as f32);
        let x = (cx - w / 2.0).clamp(clip.x, clip.x + (clip.w - w).max(0.0));
        let y = top - gap.min(room - h) - h;
        Some((x.round().max(0.0) as usize, y.round().max(0.0) as usize))
    }

    pub fn draw_bgrz(&mut self, buf: &mut [u32], width: usize, height: usize, at: &Placement) {
        let Some((x0, y0)) = self.corner(height, at) else {
            return;
        };
        let (s, fade) = (self.sprite.as_ref().unwrap(), self.alpha);
        if x0 + s.w > width || y0 + s.h > height {
            return;
        }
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

    /// The same into a YUYV buffer: two pixels share their U and V, taken from the more opaque.
    pub fn draw_yuyv(&mut self, buf: &mut [u8], width: usize, height: usize, at: &Placement) {
        let Some((x0, y0)) = self.corner(height, at) else {
            return;
        };
        let (s, fade) = (self.sprite.as_ref().unwrap(), self.alpha);
        let x0 = x0 & !1;
        if x0 + s.w.div_ceil(2) * 2 > width || y0 + s.h > height {
            return;
        }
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

    fn spot(x: f32, y: f32, size: f32) -> Spot {
        Spot { x, y, size }
    }

    /// An overlay showing `nick` fully over a face at `at`, as after its fade-in.
    fn showing(at: Spot) -> Overlay {
        Overlay {
            nick: "Ala".into(),
            pos: Some(at),
            aim: Some(at),
            alpha: 1.0,
            ..Overlay::default()
        }
    }

    const SRC: (u32, u32) = (1920, 1080);

    /// A found face with this box; the eyes, nose and mouth do not matter to the sign.
    fn face_at(rect: Rect) -> Face {
        Face {
            rect,
            points: [(0.0, 0.0); 4],
        }
    }

    /// One look at a face along `axis` while learning, waiting for the save it may start.
    fn look(owner: &Owner, axis: usize) {
        if let Some(saving) = owner.add(embedding(axis)) {
            saving.join().unwrap();
        }
    }

    /// A unit embedding pointing mostly along `axis`.
    fn embedding(axis: usize) -> Embedding {
        let mut e = [0.01; DIM];
        e[axis] = 1.0;
        Embedder::normalized(e)
    }

    #[test]
    fn owner_face_is_learned_from_samples_saved_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("akuku-owner-test-{}", std::process::id()));
        let owner = Owner::default();
        owner.load(&dir);
        // A look at a face outside learning is not kept.
        look(&owner, 0);
        assert!(!owner.known());
        owner.learn();
        for n in 0..SAMPLES {
            assert_eq!(owner.learning(), Some(n));
            look(&owner, 0);
        }
        assert!(owner.known() && owner.learning().is_none());
        let file = dir.join(Owner::FILE);
        assert_eq!(fs::read(&file).unwrap().len(), DIM * 4);
        let again = Owner::default();
        again.load(&dir);
        let Remembered::Face(face) = again.remembered() else {
            panic!("the saved face reads back");
        };
        let like = Embedder::similarity(&face, &embedding(0));
        assert!(like > 0.99, "the saved face reads back: {like}");
        owner.forget().unwrap();
        assert!(!file.exists() && !owner.known());
        // A face file that cannot be removed: the window must keep saying it is remembered.
        owner.learn();
        (0..SAMPLES).for_each(|_| look(&owner, 0));
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(owner.forget().is_err());
        assert!(owner.known());
        fs::remove_dir_all(&dir).unwrap();
        // A face that cannot be saved is not remembered, so the window does not say it is.
        let unsaved = Owner::default();
        unsaved.load(&dir);
        fs::write(&dir, b"not a directory").unwrap();
        unsaved.learn();
        (0..SAMPLES).for_each(|_| look(&unsaved, 0));
        assert!(!unsaved.known() && unsaved.learning().is_none());
        fs::remove_file(&dir).unwrap();
    }

    #[test]
    fn learning_never_averages_two_people_and_a_bad_file_keeps_the_sign_off() {
        let dir = std::env::temp_dir().join(format!("akuku-owner-two-{}", std::process::id()));
        let owner = Owner::default();
        owner.load(&dir);
        owner.learn();
        (0..4).for_each(|_| look(&owner, 0));
        // Someone else sits down halfway: learning starts again from them.
        look(&owner, 1);
        assert_eq!(owner.learning(), Some(1));
        (1..SAMPLES).for_each(|_| look(&owner, 1));
        let Remembered::Face(face) = owner.remembered() else {
            panic!("a face is remembered");
        };
        assert!(Embedder::similarity(&face, &embedding(0)) < MATCH);
        // A face file that cannot be read counts as remembered, so the sign goes over nobody.
        fs::write(dir.join(Owner::FILE), b"broken").unwrap();
        let broken = Owner::default();
        broken.load(&dir);
        assert!(broken.known());
        assert_eq!(broken.remembered(), Remembered::Unreadable);
        let mut r = Recognizer::default();
        let picked = r.pick(&broken, true, None, None, SRC, Instant::now());
        assert_eq!(picked, Whose::Nobody);
        broken.forget().unwrap();
        assert!(!broken.known());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_check_says_nobody_only_when_it_saw_every_face_of_this_phone() {
        let dir = std::env::temp_dir().join(format!("akuku-owner-check-{}", std::process::id()));
        let owner = Owner::default();
        owner.load(&dir);
        owner.learn();
        (0..SAMPLES).for_each(|_| look(&owner, 0));
        let rect = |x: f32| Rect {
            x,
            y: 300.0,
            w: 150.0,
            h: 150.0,
        };
        let now = Instant::now();
        let check =
            |faces: Vec<Face>, embedded: Vec<Embedding>, complete: bool, epoch: u64| Check {
                faces,
                embedded,
                at: now,
                epoch,
                complete,
            };
        let mut r = Recognizer::default();
        let me = face_at(rect(1200.0));
        r.judge(check(vec![me], vec![embedding(0)], true, 0), &owner, now);
        assert_eq!(r.owner.map(|o| o.0), Some(me.rect));
        // A check of only some of the faces that finds nobody leaves the owner where they are...
        let other = face_at(rect(100.0));
        r.judge(
            check(vec![other], vec![embedding(1)], false, 0),
            &owner,
            now,
        );
        assert_eq!(r.owner.map(|o| o.0), Some(me.rect));
        // ...a check of all of them that finds nobody takes the sign away.
        r.judge(check(vec![other], vec![embedding(1)], true, 0), &owner, now);
        assert!(r.owner.is_none() && r.rejected);
        // A check from before a new phone is not taken.
        r.restart();
        r.judge(check(vec![me], vec![embedding(0)], true, 0), &owner, now);
        assert!(r.owner.is_none());
        // With more faces than one check takes, every face gets its turn.
        let many = Faces {
            found: (0..6).map(|i| face_at(rect(i as f32 * 300.0))).collect(),
            src: SRC,
            at: now,
        };
        let mut checked: Vec<f32> = (0..2)
            .flat_map(|_| r.next_check(&many).faces)
            .map(|f| f.rect.x)
            .collect();
        checked.sort_by(f32::total_cmp);
        checked.dedup();
        assert_eq!(checked.len(), 6);
        // Nobody: the sign goes at once, without fading over someone else.
        let mut o = showing(spot(0.5, 0.4, 0.2));
        o.src = SRC;
        o.nick = "Ala".into();
        o.step(
            &NameTag::new(true, "Ala"),
            Some(&many),
            Whose::Nobody,
            SRC,
            now,
        );
        assert_eq!((o.pos, o.alpha), (None, 0.0));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sign_goes_only_over_the_owner_and_follows_them_between_checks() {
        let rect = |x: f32, side: f32| Rect {
            x,
            y: 300.0,
            w: side,
            h: side,
        };
        let (me, stranger) = (face_at(rect(1200.0, 150.0)), face_at(rect(200.0, 400.0)));
        let faces = [stranger, me];
        // The owner is the face like the remembered one, though smaller than the stranger.
        let found = Recognizer::best(&faces, &[embedding(1), embedding(0)], &embedding(0));
        assert_eq!(found, Some(me.rect));
        // Nobody like it: no face gets the sign.
        let none = Recognizer::best(&faces, &[embedding(1), embedding(2)], &embedding(0));
        assert_eq!(none, None);
        // Between checks the owner is followed to the same face, moved a little...
        let moved = face_at(rect(1230.0, 155.0));
        assert_eq!(
            Recognizer::follow(&me.rect, &[stranger, moved]),
            Some(moved.rect)
        );
        // ...but not to a face of another size leaning into the same place.
        let leaning = face_at(rect(1180.0, 260.0));
        assert_eq!(Recognizer::follow(&me.rect, &[leaning]), None);
        // With the owner not in the picture the sign stays away, even over a large face.
        let tag = NameTag::new(true, "Ala");
        let mut o = Overlay::default();
        let now = Instant::now();
        let seen = Faces {
            found: vec![stranger],
            src: SRC,
            at: now,
        };
        o.step(&tag, Some(&seen), Whose::Owner(None), SRC, now);
        assert_eq!((o.pos, o.alpha), (None, 0.0));
        o.step(&tag, Some(&seen), Whose::Owner(Some(me.rect)), SRC, now);
        assert_eq!(o.pos.map(|p| p.x), Some(1275.0 / 1920.0));
        // A check that puts the owner on another face of the same find moves the sign there.
        o.step(
            &tag,
            Some(&seen),
            Whose::Owner(Some(stranger.rect)),
            SRC,
            now,
        );
        assert_eq!(o.aim.map(|p| p.x), Some(400.0 / 1920.0));
    }

    #[test]
    fn name_tag_keeps_a_clean_nick_and_reads_back() {
        let tag = NameTag::new(true, "  Mi\u{7}kołaj✨ ");
        assert_eq!(tag.nick, "Mikołaj", "only what the sign can show");
        assert_eq!(NameTag::parse(&tag.encode()), tag);
        let off = NameTag::new(false, "Ala");
        assert_eq!(NameTag::parse(&off.encode()), off);
        assert!(!off.shown() && !NameTag::new(true, " ").shown());
        assert_eq!(NameTag::new(true, &"x".repeat(40)).nick.len(), MAX_NICK);
        assert_eq!(NameTag::parse("garbage"), NameTag::default());
    }

    #[test]
    fn pixel_font_has_every_polish_letter_and_digit() {
        for c in
            "AĄBCĆDEĘFGHIJKLŁMNŃOÓPQRSŚTUVWXYZŹŻaąbcćdeęfghijklłmnńoóprsśtuvwxyzźż0123456789ÁÉÍÚáéú"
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
        let small = Sprite::new("Ala", 2);
        let big = Sprite::new("Ala", 5);
        assert_eq!((big.w * 2, big.h * 2), (small.w * 5, small.h * 5));
        assert!(Sprite::new("Grzegorz Brzęczyszczykiewicz", 2).w > small.w);
    }

    #[test]
    fn sign_goes_over_the_largest_face_and_holds_through_a_missed_find() {
        let tag = NameTag::new(true, "Ala");
        let mut o = Overlay::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let face = |x: f32, side: f32| Rect {
            x,
            y: 300.0,
            w: side,
            h: side,
        };
        let faces = |ms: u64, found: Vec<Rect>| Faces {
            found: found.into_iter().map(face_at).collect(),
            src: SRC,
            at: at(ms),
        };
        let seen = faces(0, vec![face(100.0, 100.0), face(1200.0, 300.0)]);
        o.step(&tag, Some(&seen), Whose::Largest, SRC, at(0));
        assert_eq!(o.pos.map(|p| p.x), Some(1350.0 / 1920.0), "the larger face");
        // A find with nobody in it does not hide the sign at once...
        let missed = faces(125, Vec::new());
        o.step(&tag, Some(&missed), Whose::Largest, SRC, at(400));
        assert!(o.alpha > 0.0);
        // ...but after the hold it fades. Faces from a picture of another size do not count.
        let other = Faces {
            src: (1280, 720),
            ..faces(900, vec![face(500.0, 200.0)])
        };
        for ms in [800, 1000, 1200, 1400] {
            o.step(&tag, Some(&other), Whose::Largest, SRC, at(ms));
        }
        assert_eq!((o.alpha, o.pos), (0.0, None));
        // Off hides it straight away.
        o.step(
            &tag,
            Some(&faces(1500, vec![face(500.0, 200.0)])),
            Whose::Largest,
            SRC,
            at(1500),
        );
        o.step(
            &NameTag::new(false, "Ala"),
            None,
            Whose::Largest,
            SRC,
            at(1533),
        );
        assert_eq!((o.alpha, o.pos), (0.0, None));
    }

    #[test]
    fn sign_holds_still_in_the_dead_zone_follows_a_move_and_fades() {
        let mut o = Overlay {
            nick: "Ala".into(),
            ..Overlay::default()
        };
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let face = |x: f32| Some(spot(x, 0.4, 0.2));
        o.follow(at(0), face(0.5));
        assert_eq!(o.pos, face(0.5), "a new face gets the sign where it is");
        // Finder wobble smaller than the dead zone does not move the sign at all.
        for (i, x) in [0.505, 0.495, 0.506, 0.5].into_iter().enumerate() {
            o.follow(at(33 * (i as u64 + 1)), face(x));
        }
        assert_eq!(o.pos, face(0.5));
        // A real move is followed, smoothly: part way after one frame, there after a second.
        o.follow(at(200), face(0.7));
        let x = o.pos.unwrap().x;
        assert!(x > 0.5 && x < 0.7, "eases, got {x}");
        for i in 0..30 {
            o.follow(at(233 + 33 * i), face(0.7));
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

    #[test]
    fn sign_stays_above_the_face_through_the_crop() {
        let whole = Placement::new((0, 0, 1920, 1080), (0, 0, 1920, 1080), SRC);
        // Room above the head: a full-size sign (8 px cells at 1080p), centred, wholly above the
        // face, whose top edge is at y 432.
        let mut o = showing(spot(0.5, 0.5, 0.2));
        let (x, y) = o.corner(1080, &whole).unwrap();
        let s = o.sprite.as_ref().unwrap();
        assert_eq!(s.key.1, 8);
        assert!(y + s.h <= 432, "above the face, got y {y} h {}", s.h);
        assert!((x + s.w / 2).abs_diff(960) <= 1);
        // Auto-framing zooms in twice on the middle: the same face is twice as big in the output,
        // its top edge at y 324; the sign stays above it, off the forehead, and keeps its size.
        let zoomed = Placement::new((480, 270, 960, 540), (0, 0, 1920, 1080), SRC);
        let (x, y) = o.corner(1080, &zoomed).unwrap();
        let s = o.sprite.as_ref().unwrap();
        assert_eq!(s.key.1, 8);
        assert!(y + s.h <= 324 - 43, "above the zoomed face, got y {y}");
        assert!((x + s.w / 2).abs_diff(960) <= 1);
        // A face the crop leaves out gets no sign.
        assert_eq!(showing(spot(0.1, 0.5, 0.1)).corner(1080, &zoomed), None);
        // A head moving up faster than the sign eases: the sign still clears where the face
        // was last found (top edge at y 216), not only where the eased sign thinks it is.
        let mut o = showing(spot(0.5, 0.5, 0.2));
        o.aim = Some(spot(0.5, 0.3, 0.2));
        let (_, y) = o.corner(1080, &whole).unwrap();
        assert!(
            y + o.sprite.as_ref().unwrap().h <= 216,
            "over the moved face, y {y}"
        );
        // Little room above the head: a smaller sign, still off the face (top edge at y 108).
        let mut o = showing(spot(0.5, 0.4, 0.6));
        let (_, y) = o.corner(1080, &whole).unwrap();
        let s = o.sprite.as_ref().unwrap();
        assert!(
            s.key.1 < 8 && y + s.h <= 108,
            "smaller, got unit {} y {y}",
            s.key.1
        );
        // A close-up with no room at all: no sign rather than one on the face.
        assert_eq!(showing(spot(0.5, 0.35, 0.6)).corner(1080, &whole), None);
        // A portrait phone pillarboxed in a landscape output, with a nick that fills its width:
        // the sign fits the picture and nothing panics.
        let portrait = Placement::new((0, 0, 480, 640), (370, 0, 540, 720), (480, 640));
        let mut o = Overlay {
            nick: "AAAAAAAAAAAAAAAAk".into(),
            ..showing(spot(0.5, 0.6, 0.3))
        };
        let (x, _) = o.corner(720, &portrait).unwrap();
        let s = o.sprite.as_ref().unwrap();
        assert!(
            x >= 370 && x + s.w <= 910,
            "inside the picture, x {x} w {}",
            s.w
        );
    }

    #[test]
    fn sign_forgets_the_face_when_the_picture_changes() {
        let tag = NameTag::new(true, "Ala");
        let mut o = Overlay::default();
        let now = Instant::now();
        let faces = Faces {
            found: vec![face_at(Rect {
                x: 800.0,
                y: 400.0,
                w: 200.0,
                h: 200.0,
            })],
            src: SRC,
            at: now,
        };
        o.step(&tag, Some(&faces), Whose::Largest, SRC, now);
        assert!(o.pos.is_some());
        // The phone turned: the old face is not drawn on the new picture, even within the hold.
        o.step(
            &tag,
            Some(&faces),
            Whose::Largest,
            (1080, 1920),
            now + Duration::from_millis(33),
        );
        assert_eq!((o.pos, o.alpha), (None, 0.0));
    }

    #[test]
    fn sign_is_drawn_into_the_virtual_camera() {
        let (w, h) = (320usize, 180usize);
        let grey = [128u8, 128, 128, 128];
        let mut yuyv: Vec<u8> = grey.repeat(w * h / 2);
        let at = Placement::new((0, 0, w, h), (0, 0, w, h), (w as u32, h as u32));
        let mut o = showing(spot(0.5, 0.6, 0.3));
        o.draw_yuyv(&mut yuyv, w, h, &at);
        let (x0, y0) = o.corner(h, &at).unwrap();
        let x0 = x0 & !1;
        let s = o.sprite.as_ref().unwrap();
        let luma = |x: usize, y: usize| yuyv[(y * w + x) * 2];
        // Every pixel of the sign, in both halves of each YUYV pair: the letters white, the box
        // darker than the picture. Nothing outside it is touched.
        for y in 0..s.h {
            for x in 0..s.w {
                let (v, letter) = (luma(x0 + x, y0 + y), s.argb[y * s.w + x] >> 24 == 255);
                assert!(
                    if letter { v > 220 } else { v < 100 },
                    "pixel {x},{y} of the sign: luma {v}, letter {letter}"
                );
            }
        }
        assert_eq!(luma(x0.saturating_sub(4), y0 + s.h + 2), 128);
        assert_eq!(luma(w - 1, h - 1), 128);
    }
}
