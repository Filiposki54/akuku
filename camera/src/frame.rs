use std::sync::atomic::{AtomicU32, Ordering, fence};
use std::time::{Duration, Instant};

use crate::picture::Fit;

pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;
const MAGIC: u32 = u32::from_le_bytes(*b"AKC1");
const HEADER: usize = 64;
const STALE: Duration = Duration::from_secs(2);
const SLOT_SIZE: usize = HEADER + (MAX_WIDTH as usize) * (MAX_HEIGHT as usize) * 2;
const MAX_WORDS: usize = (MAX_WIDTH as usize / 2) * (MAX_HEIGHT as usize);

#[repr(C)]
struct Header {
    magic: AtomicU32,
    seq: AtomicU32,
    width: AtomicU32,
    height: AtomicU32,
}

const _: () = assert!(std::mem::size_of::<Header>() <= HEADER);
const _: () = assert!(HEADER.is_multiple_of(std::mem::align_of::<AtomicU32>()));

#[derive(Debug, PartialEq, Eq)]
pub enum Read {
    Frame { seq: u32 },
    Torn,
    Empty,
}

/// Writable view of the shared YUY2 frame slot owned by Akuku (the single writer).
/// Payload words are written as 4-byte `AtomicU32`s between seqlock barriers so concurrent
/// 32-bit and 64-bit readers never observe mixed-size or non-atomic data races.
pub struct WriterSlot {
    base: *mut u8,
}

unsafe impl Send for WriterSlot {}

impl WriterSlot {
    pub const SIZE: usize = SLOT_SIZE;

    /// # Safety
    /// `base` points to `WriterSlot::SIZE` writable bytes, aligned to 8, that stay mapped
    /// while the slot lives, and no other writer mutates this region concurrently.
    pub unsafe fn from_raw(base: *mut u8) -> WriterSlot {
        assert!(!base.is_null() && base.addr().is_multiple_of(8));
        WriterSlot { base }
    }

    fn header(&self) -> &Header {
        unsafe { &*(self.base as *const Header) }
    }

    fn payload(&self, words: usize) -> &[AtomicU32] {
        assert!(words <= MAX_WORDS);
        unsafe { std::slice::from_raw_parts(self.base.add(HEADER).cast::<AtomicU32>(), words) }
    }

    pub fn publish(&mut self, width: u32, height: u32, yuyv: &[u8]) {
        assert!(
            width >= 2
                && height >= 1
                && width <= MAX_WIDTH
                && height <= MAX_HEIGHT
                && width.is_multiple_of(2)
                && yuyv.len() == (width as usize) * (height as usize) * 2
        );
        let h = self.header();
        let seq = h.seq.load(Ordering::Relaxed) & !1;
        h.seq.store(seq.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        h.width.store(width, Ordering::Relaxed);
        h.height.store(height, Ordering::Relaxed);
        let (chunks, tail) = yuyv.as_chunks::<4>();
        debug_assert!(tail.is_empty());
        for (dst, &src) in self.payload(chunks.len()).iter().zip(chunks) {
            dst.store(u32::from_ne_bytes(src), Ordering::Relaxed);
        }
        h.seq.store(seq.wrapping_add(2), Ordering::Release);
        h.magic.store(MAGIC, Ordering::Release);
    }
}

/// Read-only view of the shared YUY2 frame slot used by video apps that opened the camera.
/// Checks `seq` (odd while a frame is being written) and reads payload words atomically so
/// readers never use a half-written frame or create non-atomic `&[u8]` references over
/// concurrently written memory.
pub struct ReaderSlot {
    base: *const u8,
}

unsafe impl Send for ReaderSlot {}
unsafe impl Sync for ReaderSlot {}

impl ReaderSlot {
    pub const SIZE: usize = SLOT_SIZE;

    /// # Safety
    /// `base` points to `ReaderSlot::SIZE` readable bytes, aligned to 8, that stay mapped
    /// while the slot lives.
    pub unsafe fn from_raw(base: *const u8) -> ReaderSlot {
        assert!(!base.is_null() && base.addr().is_multiple_of(8));
        ReaderSlot { base }
    }

    fn header(&self) -> &Header {
        unsafe { &*(self.base as *const Header) }
    }

    fn payload(&self, words: usize) -> &[AtomicU32] {
        assert!(words <= MAX_WORDS);
        unsafe { std::slice::from_raw_parts(self.base.add(HEADER).cast::<AtomicU32>(), words) }
    }

    /// Fits the current frame into `out`, a YUY2 picture of `width`×`height`.
    pub fn read(&self, out: &mut [u8], width: usize, height: usize) -> Read {
        if width < 2 || height < 1 || !width.is_multiple_of(2) {
            return Read::Empty;
        }
        let Some(out_len) = width.checked_mul(height).and_then(|n| n.checked_mul(2)) else {
            return Read::Empty;
        };
        if out.len() < out_len {
            return Read::Empty;
        }
        let h = self.header();
        if h.magic.load(Ordering::Acquire) != MAGIC {
            return Read::Empty;
        }
        let seq = h.seq.load(Ordering::Acquire);
        if seq & 1 == 1 {
            return Read::Torn;
        }
        let (sw, sh) = (
            h.width.load(Ordering::Relaxed),
            h.height.load(Ordering::Relaxed),
        );
        if sw < 2 || sh < 1 || sw > MAX_WIDTH || sh > MAX_HEIGHT || !sw.is_multiple_of(2) {
            fence(Ordering::Acquire);
            return if h.seq.load(Ordering::Relaxed) != seq {
                Read::Torn
            } else {
                Read::Empty
            };
        }
        let (sw, sh) = (sw as usize, sh as usize);
        let src = self.payload((sw / 2) * sh);
        Self::copy_scaled(src, sw, sh, &mut out[..out_len], width, height);
        fence(Ordering::Acquire);
        if h.seq.load(Ordering::Relaxed) != seq {
            return Read::Torn;
        }
        Read::Frame { seq }
    }

    fn copy_scaled(src: &[AtomicU32], sw: usize, sh: usize, out: &mut [u8], dw: usize, dh: usize) {
        if (sw, sh) == (dw, dh) {
            for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(src) {
                *dst = word.load(Ordering::Relaxed).to_ne_bytes();
            }
            return;
        }
        let (x, y, w, h) = Fit::area(sw, sh, dw, dh);
        if (w, h) != (dw, dh) {
            Yuy2::fill_black(out);
        }
        let sw_words = sw / 2;
        let xmap: Vec<usize> = (0..w / 2).map(|i| (i * 2 * sw / w) / 2).collect();
        for (row, line) in out.chunks_exact_mut(dw * 2).skip(y).take(h).enumerate() {
            let src_row = &src[(row * sh / h) * sw_words..][..sw_words];
            let line = &mut line[x * 2..(x + w) * 2];
            for (px, &sx_word) in line.as_chunks_mut::<4>().0.iter_mut().zip(&xmap) {
                *px = src_row[sx_word].load(Ordering::Relaxed).to_ne_bytes();
            }
        }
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
}

/// Tells a reader whether Akuku still sends frames. Akuku publishes at least every
/// 100 ms while it runs, so a sequence number that stops changing means it quit.
pub struct Liveness {
    seq: Option<u32>,
    changed: Instant,
}

impl Liveness {
    pub fn new(now: Instant) -> Self {
        Liveness {
            seq: None,
            changed: now,
        }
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
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64};

    use super::*;

    fn memory() -> Vec<AtomicU64> {
        (0..WriterSlot::SIZE / 8 + 1)
            .map(|_| AtomicU64::new(0))
            .collect()
    }

    fn slots(mem: &[AtomicU64]) -> (WriterSlot, ReaderSlot) {
        let ptr = mem.as_ptr().cast::<u8>();
        (unsafe { WriterSlot::from_raw(ptr.cast_mut()) }, unsafe {
            ReaderSlot::from_raw(ptr)
        })
    }

    fn picture(w: usize, h: usize) -> Vec<u8> {
        (0..w * h * 2).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn empty_slot_reads_as_empty() {
        let mem = memory();
        let (_, reader) = slots(&mem);
        let mut out = vec![0u8; 8 * 2 * 2];
        assert_eq!(reader.read(&mut out, 8, 2), Read::Empty);
    }

    #[test]
    fn published_frame_reads_back_at_the_same_size() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        let pic = picture(64, 36);
        writer.publish(64, 36, &pic);
        let mut out = vec![0u8; pic.len()];
        assert_eq!(reader.read(&mut out, 64, 36), Read::Frame { seq: 2 });
        assert_eq!(out, pic);
        writer.publish(64, 36, &pic);
        assert_eq!(reader.read(&mut out, 64, 36), Read::Frame { seq: 4 });
    }

    #[test]
    fn frame_being_written_reads_as_torn() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        writer.publish(4, 2, &picture(4, 2));
        writer.header().seq.store(5, Ordering::Relaxed);
        let mut out = vec![0u8; 16];
        assert_eq!(reader.read(&mut out, 4, 2), Read::Torn);
    }

    #[test]
    fn a_reader_scales_a_1080p_frame_to_720p() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        let mut pic = vec![0u8; 1920 * 1080 * 2];
        Yuy2::fill_black(&mut pic);
        writer.publish(1920, 1080, &pic);
        let mut out = vec![1u8; 1280 * 720 * 2];
        assert!(matches!(
            reader.read(&mut out, 1280, 720),
            Read::Frame { .. }
        ));
        assert!(out.as_chunks::<4>().0.iter().all(|px| *px == Yuy2::BLACK));
    }

    #[test]
    fn aspect_ratio_scaling_matches_fit_scale() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        for ((sw, sh), (dw, dh)) in [((1280, 720), (640, 480)), ((720, 1280), (1280, 720))] {
            let pic = picture(sw, sh);
            writer.publish(sw as u32, sh as u32, &pic);
            let mut got = vec![0u8; dw * dh * 2];
            let mut want = vec![0u8; dw * dh * 2];
            assert!(matches!(reader.read(&mut got, dw, dh), Read::Frame { .. }));
            Fit::scale(&pic, sw, sh, &mut want, dw, dh);
            assert_eq!(got, want, "{sw}x{sh} -> {dw}x{dh}");
        }
    }

    #[test]
    fn sequence_number_wraps_across_u32_max() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        let pic = picture(4, 2);
        writer.publish(4, 2, &pic);
        writer.header().seq.store(u32::MAX - 1, Ordering::Relaxed);
        writer.publish(4, 2, &pic);
        let mut out = vec![0u8; pic.len()];
        assert_eq!(reader.read(&mut out, 4, 2), Read::Frame { seq: 0 });
        assert_eq!(out, pic);
    }

    #[test]
    fn invalid_header_dimensions_read_as_empty_or_torn() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        writer.publish(4, 2, &picture(4, 2));
        let mut out = vec![0u8; 16];
        for (w, h) in [
            (0, 2),
            (1, 2),
            (3, 2),
            (MAX_WIDTH + 2, 2),
            (u32::MAX, 2),
            (4, 0),
            (4, MAX_HEIGHT + 1),
        ] {
            writer.header().width.store(w, Ordering::Relaxed);
            writer.header().height.store(h, Ordering::Relaxed);
            assert_eq!(reader.read(&mut out, 4, 2), Read::Empty, "dims {w}x{h}");
        }
        writer.header().seq.store(3, Ordering::Relaxed);
        assert_eq!(reader.read(&mut out, 4, 2), Read::Torn);
    }

    #[test]
    fn invalid_output_dimensions_or_short_buffer_read_as_empty() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        writer.publish(4, 2, &picture(4, 2));
        let mut out = vec![0u8; 16];
        assert_eq!(reader.read(&mut out, 0, 2), Read::Empty);
        assert_eq!(reader.read(&mut out, 1, 2), Read::Empty);
        assert_eq!(reader.read(&mut out, 3, 2), Read::Empty);
        assert_eq!(reader.read(&mut out, 4, 0), Read::Empty);
        assert_eq!(reader.read(&mut out, usize::MAX - 1, 2), Read::Empty);
        assert_eq!(reader.read(&mut out[..15], 4, 2), Read::Empty);
    }

    #[test]
    fn minimum_frame_size_round_trips_and_upscales() {
        let mem = memory();
        let (mut writer, reader) = slots(&mem);
        let pic = [16u8, 128, 235, 128];
        writer.publish(2, 1, &pic);
        let mut same = [0u8; 4];
        assert_eq!(reader.read(&mut same, 2, 1), Read::Frame { seq: 2 });
        assert_eq!(same, pic);
        let mut up = [0u8; 16];
        assert_eq!(reader.read(&mut up, 4, 2), Read::Frame { seq: 2 });
        for chunk in up.as_chunks::<4>().0 {
            assert_eq!(*chunk, pic);
        }
    }

    #[test]
    #[should_panic]
    fn publish_rejects_odd_width() {
        let mem = memory();
        let (mut writer, _) = slots(&mem);
        writer.publish(3, 2, &[0u8; 12]);
    }

    #[test]
    #[should_panic]
    fn publish_rejects_zero_width() {
        let mem = memory();
        let (mut writer, _) = slots(&mem);
        writer.publish(0, 2, &[]);
    }

    #[test]
    #[should_panic]
    fn publish_rejects_oversized_width() {
        let mem = memory();
        let (mut writer, _) = slots(&mem);
        writer.publish(MAX_WIDTH + 2, 1, &[]);
    }

    #[test]
    #[should_panic]
    fn publish_rejects_mismatched_len() {
        let mem = memory();
        let (mut writer, _) = slots(&mem);
        writer.publish(4, 2, &[0u8; 12]);
    }

    #[test]
    fn concurrent_seqlock_never_returns_torn_frame() {
        let mem = Arc::new(memory());
        let done = Arc::new(AtomicBool::new(false));
        let frame_a = vec![0xAAu8; 64 * 36 * 2];
        let frame_b = vec![0x55u8; 32 * 18 * 2];

        std::thread::scope(|s| {
            let mem_w = mem.clone();
            let done_w = done.clone();
            s.spawn(move || {
                let mut writer =
                    unsafe { WriterSlot::from_raw(mem_w.as_ptr().cast::<u8>().cast_mut()) };
                for i in 0..4000u32 {
                    if i % 2 == 0 {
                        writer.publish(64, 36, &frame_a);
                    } else {
                        writer.publish(32, 18, &frame_b);
                    }
                }
                done_w.store(true, Ordering::Release);
            });

            for _ in 0..2 {
                let mem_r = mem.clone();
                let done_r = done.clone();
                s.spawn(move || {
                    let reader = unsafe { ReaderSlot::from_raw(mem_r.as_ptr().cast::<u8>()) };
                    let mut out = vec![0u8; 64 * 36 * 2];
                    let mut last_seq = 0u32;
                    let mut seen = 0u32;
                    while !done_r.load(Ordering::Acquire) || seen == 0 {
                        if let Read::Frame { seq } = reader.read(&mut out, 64, 36) {
                            assert_eq!(seq & 1, 0, "odd seq returned as complete frame");
                            assert!(seq >= last_seq, "seq went backwards: {seq} < {last_seq}");
                            last_seq = seq;
                            let first = out[0];
                            assert!(first == 0xAA || first == 0x55, "unexpected byte {first:#x}");
                            assert!(
                                out.iter().all(|&b| b == first),
                                "torn frame detected at seq {seq}"
                            );
                            seen += 1;
                        }
                    }
                });
            }
        });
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
