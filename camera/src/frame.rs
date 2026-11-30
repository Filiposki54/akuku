use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::time::{Duration, Instant};

pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;
const MAGIC: u32 = u32::from_le_bytes(*b"AKC1");
const HEADER: usize = 64;
const STALE: Duration = Duration::from_secs(2);

#[repr(C)]
struct Header {
    magic: AtomicU32,
    seq: AtomicU32,
    width: AtomicU32,
    height: AtomicU32,
}

const _: () = assert!(std::mem::size_of::<Header>() <= HEADER);

/// One YUY2 frame in memory that Akuku shares with every app that opened the camera.
/// Akuku is the only writer. Readers in other processes check `seq`, which is odd while
/// a frame is being written, so they never use a half-written frame.
pub struct Slot {
    base: *mut u8,
}

unsafe impl Send for Slot {}
unsafe impl Sync for Slot {}

#[derive(Debug, PartialEq, Eq)]
pub enum Read {
    Frame { seq: u32 },
    Torn,
    Empty,
}

impl Slot {
    pub const SIZE: usize = HEADER + (MAX_WIDTH * MAX_HEIGHT * 2) as usize;

    /// # Safety
    /// `base` points to `Slot::SIZE` bytes, aligned to 8, that stay mapped while the slot lives.
    /// Only `publish` needs them writable.
    pub unsafe fn from_raw(base: *mut u8) -> Slot {
        Slot { base }
    }

    fn header(&self) -> &Header {
        unsafe { &*(self.base as *const Header) }
    }

    pub fn publish(&self, width: u32, height: u32, yuyv: &[u8]) {
        assert!(width <= MAX_WIDTH && height <= MAX_HEIGHT && yuyv.len() == (width * height * 2) as usize);
        let h = self.header();
        let seq = h.seq.load(Ordering::Relaxed) & !1;
        h.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        h.width.store(width, Ordering::Relaxed);
        h.height.store(height, Ordering::Relaxed);
        unsafe { std::ptr::copy_nonoverlapping(yuyv.as_ptr(), self.base.add(HEADER), yuyv.len()) };
        h.seq.store(seq.wrapping_add(2), Ordering::Release);
        h.magic.store(MAGIC, Ordering::Release);
    }

    /// Scales the current frame into `out`, a YUY2 picture of `width`×`height`.
    pub fn read(&self, out: &mut [u8], width: usize, height: usize) -> Read {
        let h = self.header();
        if h.magic.load(Ordering::Acquire) != MAGIC {
            return Read::Empty;
        }
        let seq = h.seq.load(Ordering::Acquire);
        if seq & 1 == 1 {
            return Read::Torn;
        }
        let (sw, sh) = (h.width.load(Ordering::Relaxed), h.height.load(Ordering::Relaxed));
        if sw < 2 || sh < 1 || sw > MAX_WIDTH || sh > MAX_HEIGHT || sw % 2 == 1 {
            return Read::Empty;
        }
        let src = unsafe { std::slice::from_raw_parts(self.base.add(HEADER), (sw * sh * 2) as usize) };
        Yuy2::scale(src, sw as usize, sh as usize, out, width, height);
        fence(Ordering::Acquire);
        if h.seq.load(Ordering::Relaxed) != seq {
            return Read::Torn;
        }
        Read::Frame { seq }
    }
}

pub struct Yuy2;

impl Yuy2 {
    pub const BLACK: [u8; 4] = [16, 128, 16, 128];

    pub fn fill_black(out: &mut [u8]) {
        for px in out.as_chunks_mut::<4>().0 {
            *px = Self::BLACK;
        }
    }

    pub fn scale(src: &[u8], sw: usize, sh: usize, out: &mut [u8], dw: usize, dh: usize) {
        let out = &mut out[..dw * dh * 2];
        if (sw, sh) == (dw, dh) {
            out.copy_from_slice(&src[..dw * dh * 2]);
            return;
        }
        let xmap: Vec<usize> = (0..dw / 2).map(|i| (i * 2 * sw / dw) & !1).collect();
        for (y, row) in out.chunks_exact_mut(dw * 2).enumerate() {
            let src_row = &src[(y * sh / dh) * sw * 2..][..sw * 2];
            for (px, &sx) in row.as_chunks_mut::<4>().0.iter_mut().zip(&xmap) {
                px.copy_from_slice(&src_row[sx * 2..sx * 2 + 4]);
            }
        }
    }
}

/// Tells a reader whether Akuku still sends frames. Akuku publishes at least every
/// 100 ms while it runs, so a sequence number that stops changing means it quit.
pub struct Liveness {
    seq: Option<u32>,
    changed: Instant,
}

impl Liveness {
    pub fn new(now: Instant) -> Self {
        Liveness { seq: None, changed: now }
    }

    pub fn is_live(&mut self, seq: u32, now: Instant) -> bool {
        if self.seq != Some(seq) {
            self.seq = Some(seq);
            self.changed = now;
        }
        now.duration_since(self.changed) < STALE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Vec<u64> {
        vec![0u64; Slot::SIZE / 8 + 1]
    }

    fn picture(w: usize, h: usize) -> Vec<u8> {
        (0..w * h * 2).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn empty_slot_reads_as_empty() {
        let mut mem = memory();
        let slot = unsafe { Slot::from_raw(mem.as_mut_ptr().cast()) };
        let mut out = vec![0u8; 8 * 2 * 2];
        assert_eq!(slot.read(&mut out, 8, 2), Read::Empty);
    }

    #[test]
    fn published_frame_reads_back_at_the_same_size() {
        let mut mem = memory();
        let slot = unsafe { Slot::from_raw(mem.as_mut_ptr().cast()) };
        let pic = picture(64, 36);
        slot.publish(64, 36, &pic);
        let mut out = vec![0u8; pic.len()];
        assert_eq!(slot.read(&mut out, 64, 36), Read::Frame { seq: 2 });
        assert_eq!(out, pic);
        slot.publish(64, 36, &pic);
        assert_eq!(slot.read(&mut out, 64, 36), Read::Frame { seq: 4 });
    }

    #[test]
    fn frame_being_written_reads_as_torn() {
        let mut mem = memory();
        let slot = unsafe { Slot::from_raw(mem.as_mut_ptr().cast()) };
        slot.publish(4, 2, &picture(4, 2));
        slot.header().seq.store(5, Ordering::Relaxed);
        let mut out = vec![0u8; 16];
        assert_eq!(slot.read(&mut out, 4, 2), Read::Torn);
    }

    #[test]
    fn scaling_keeps_whole_pixel_pairs() {
        let src: Vec<u8> = (0..4u8).flat_map(|p| [p * 10, p * 10 + 1, p * 10 + 2, p * 10 + 3]).collect();
        let mut out = vec![0u8; 4 * 2];
        Yuy2::scale(&src, 8, 1, &mut out, 4, 1);
        assert_eq!(out, [0, 1, 2, 3, 20, 21, 22, 23]);
        let mut up = vec![0u8; 16 * 2 * 2];
        Yuy2::scale(&src, 8, 1, &mut up, 16, 2);
        assert_eq!(&up[..8], &[0, 1, 2, 3, 0, 1, 2, 3]);
        assert_eq!(&up[32..40], &[0, 1, 2, 3, 0, 1, 2, 3]);
    }

    #[test]
    fn a_reader_scales_a_1080p_frame_to_720p() {
        let mut mem = memory();
        let slot = unsafe { Slot::from_raw(mem.as_mut_ptr().cast()) };
        let mut pic = vec![0u8; 1920 * 1080 * 2];
        Yuy2::fill_black(&mut pic);
        slot.publish(1920, 1080, &pic);
        let mut out = vec![1u8; 1280 * 720 * 2];
        assert!(matches!(slot.read(&mut out, 1280, 720), Read::Frame { .. }));
        assert!(out.as_chunks::<4>().0.iter().all(|px| *px == Yuy2::BLACK));
    }

    #[test]
    fn liveness_ends_two_seconds_after_the_last_new_frame() {
        let t = Instant::now();
        let mut live = Liveness::new(t);
        assert!(live.is_live(2, t));
        assert!(live.is_live(2, t + Duration::from_millis(1900)));
        assert!(!live.is_live(2, t + Duration::from_millis(2100)));
        assert!(live.is_live(4, t + Duration::from_millis(2200)));
    }
}
