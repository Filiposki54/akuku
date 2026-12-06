use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg::format::Pixel;
use ffmpeg::frame::Video;
use ffmpeg::software::scaling;
use ffmpeg_next as ffmpeg;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

use crate::shared::{Frame, Packet, Shared};
use crate::sink::Sink;

pub type Notify = Box<dyn Fn() + Send>;

const STALE: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_millis(100);
const IDLE_COLOR: u32 = 0x10_12_18;
const MIN_INTERVAL: Duration = Duration::from_millis(12);
const MAX_FRAME_DIM: usize = 4096;

enum Picture {
    Rgb {
        rgb: Vec<u8>,
        width: usize,
        height: usize,
    },
    Yuv {
        frame: Video,
        blend: Option<Video>,
    },
}

#[derive(Default)]
struct Slot {
    picture: Mutex<Option<Picture>>,
    ready: Condvar,
}

impl Slot {
    fn put(&self, picture: Picture) {
        *self.picture.lock().unwrap() = Some(picture);
        self.ready.notify_one();
    }

    fn take(&self, timeout: Duration) -> Option<Picture> {
        let guard = self.picture.lock().unwrap();
        let (mut guard, _) = self
            .ready
            .wait_timeout_while(guard, timeout, |p| p.is_none())
            .unwrap();
        guard.take()
    }
}

fn decode_jpeg(jpeg: &[u8]) -> Result<Picture, String> {
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(MAX_FRAME_DIM)
        .set_max_height(MAX_FRAME_DIM);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    let rgb = decoder.decode().map_err(|e| format!("{e:?}"))?;
    let (width, height) = decoder.dimensions().ok_or("no dimensions")?;
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(3))
        .ok_or("dimensions overflow")?;
    if width == 0
        || height == 0
        || width > MAX_FRAME_DIM
        || height > MAX_FRAME_DIM
        || rgb.len() < expected
    {
        return Err("incomplete frame".into());
    }
    Ok(Picture::Rgb { rgb, width, height })
}

struct H264 {
    decoder: ffmpeg::decoder::Video,
}

impl H264 {
    fn new(large: bool) -> Result<Self, ffmpeg::Error> {
        use ffmpeg::codec::threading::{Config, Type};
        let codec =
            ffmpeg::decoder::find(ffmpeg::codec::Id::H264).ok_or(ffmpeg::Error::DecoderNotFound)?;
        let mut context = ffmpeg::codec::context::Context::new_with_codec(codec);
        if large {
            context.set_threading(Config {
                kind: Type::Frame,
                count: 2,
            });
        } else {
            context.set_flags(ffmpeg::codec::Flags::LOW_DELAY);
            context.set_threading(Config::kind(Type::Slice));
        }
        Ok(H264 {
            decoder: context.decoder().video()?,
        })
    }

    fn decode(&mut self, data: &[u8]) -> Result<Option<Video>, ffmpeg::Error> {
        self.decoder.send_packet(&ffmpeg::Packet::copy(data))?;
        let mut latest = None;
        loop {
            let mut frame = Video::empty();
            if self.decoder.receive_frame(&mut frame).is_err() {
                return Ok(latest);
            }
            if frame.width() > 0
                && frame.height() > 0
                && frame.width() as usize <= MAX_FRAME_DIM
                && frame.height() as usize <= MAX_FRAME_DIM
            {
                latest = Some(frame);
            }
        }
    }
}

fn decode_loop(shared: Arc<Shared>, slot: Arc<Slot>) {
    let mut h264: Option<H264> = None;
    let mut waiting_key = true;
    let mut errors = 0u32;
    let mut last_out = Instant::now();
    let mut skipped: Option<Video> = None;
    loop {
        match shared.take(Duration::from_secs(1)) {
            None => {}
            Some(Packet::Jpeg(jpeg)) => match decode_jpeg(&jpeg) {
                Ok(picture) => {
                    errors = 0;
                    slot.put(picture);
                }
                Err(e) => {
                    errors += 1;
                    if errors == 1 {
                        eprintln!("Damaged frame from the phone: {e}");
                    }
                }
            },
            Some(Packet::Reset) => {
                h264 = None;
                waiting_key = true;
                skipped = None;
            }
            Some(Packet::H264 { data, key }) => {
                if waiting_key && !key {
                    continue;
                }
                waiting_key = false;
                if h264.is_none() {
                    let (w, h) = shared.size();
                    match H264::new(u64::from(w) * u64::from(h) > 1920 * 1080) {
                        Ok(d) => h264 = Some(d),
                        Err(e) => {
                            eprintln!("No H.264 decoder: {e}");
                            continue;
                        }
                    }
                }
                match h264.as_mut().unwrap().decode(&data) {
                    Ok(Some(frame)) => {
                        errors = 0;
                        let now = Instant::now();
                        if now.duration_since(last_out) >= MIN_INTERVAL {
                            last_out = now;
                            slot.put(Picture::Yuv {
                                frame,
                                blend: skipped.take(),
                            });
                        } else {
                            skipped = Some(frame);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        errors += 1;
                        if errors >= 10 {
                            eprintln!("H.264 stream damaged ({e}), waiting for a key frame");
                            h264 = None;
                            waiting_key = true;
                            skipped = None;
                            shared.request_key();
                        }
                    }
                }
            }
        }
    }
}

fn fit_rect(sw: usize, sh: usize, dw: usize, dh: usize) -> (usize, usize, usize, usize) {
    let (tw, th) = if sw * dh > sh * dw {
        (dw, (sh * dw / sw).max(1))
    } else {
        ((sw * dh / sh).max(1), dh)
    };
    let (tw, th) = (tw.min(dw), th.min(dh));
    ((dw - tw) / 2, (dh - th) / 2, tw, th)
}

fn fit_rgb(rgb: &[u8], sw: usize, sh: usize, out: &mut Frame) {
    let (dw, dh) = (out.width as usize, out.height as usize);
    let pixel =
        |i: usize| (rgb[i * 3] as u32) << 16 | (rgb[i * 3 + 1] as u32) << 8 | rgb[i * 3 + 2] as u32;
    if sw == dw && sh == dh {
        for (i, p) in out.pixels.iter_mut().enumerate() {
            *p = pixel(i);
        }
        return;
    }
    let (ox, oy, tw, th) = fit_rect(sw, sh, dw, dh);
    out.pixels.fill(0);
    let xmap: Vec<usize> = (0..tw).map(|x| (x * sw / tw).min(sw - 1)).collect();
    for y in 0..th {
        let src_row = (y * sh / th).min(sh - 1) * sw;
        let row = &mut out.pixels[(oy + y) * dw + ox..][..tw];
        for (p, &sx) in row.iter_mut().zip(&xmap) {
            *p = pixel(src_row + sx);
        }
    }
}

type ScaleKey = (Pixel, u32, u32, u32, u32);

#[derive(Default)]
struct Renderer {
    scaler: Option<(scaling::Context, ScaleKey)>,
    scaled: Option<Video>,
    mixed: Option<Video>,
}

impl Renderer {
    fn mix(&mut self, cur: &Video, prev: &Video) -> bool {
        let planar = matches!(cur.format(), Pixel::YUV420P | Pixel::YUVJ420P);
        if !planar
            || prev.format() != cur.format()
            || prev.width() != cur.width()
            || prev.height() != cur.height()
        {
            return false;
        }
        let mixed = match &mut self.mixed {
            Some(m)
                if m.format() == cur.format()
                    && m.width() == cur.width()
                    && m.height() == cur.height() =>
            {
                m
            }
            slot => slot.insert(Video::new(cur.format(), cur.width(), cur.height())),
        };
        for plane in 0..cur.planes() {
            let (w, h) = (
                cur.plane_width(plane) as usize,
                cur.plane_height(plane) as usize,
            );
            let (sa, sb, so) = (cur.stride(plane), prev.stride(plane), mixed.stride(plane));
            let (a, b) = (cur.data(plane), prev.data(plane));
            let out = mixed.data_mut(plane);
            for y in 0..h {
                let (ra, rb) = (&a[y * sa..][..w], &b[y * sb..][..w]);
                for ((o, &x), &z) in out[y * so..][..w].iter_mut().zip(ra).zip(rb) {
                    *o = ((x as u16 + z as u16 + 1) >> 1) as u8;
                }
            }
        }
        true
    }

    fn render(
        &mut self,
        frame: &Video,
        blend: Option<&Video>,
        out: &mut Frame,
    ) -> Result<(), ffmpeg::Error> {
        let mixed = blend.is_some_and(|prev| self.mix(frame, prev));
        let source = if mixed {
            self.mixed.as_ref().unwrap()
        } else {
            frame
        };
        let (sw, sh) = (source.width(), source.height());
        let (dw, dh) = (out.width as usize, out.height as usize);
        let (ox, oy, tw, th) = fit_rect(sw as usize, sh as usize, dw, dh);
        let key = (source.format(), sw, sh, tw as u32, th as u32);
        if self.scaler.as_ref().is_none_or(|(_, k)| *k != key) {
            let ctx = scaling::Context::get(
                key.0,
                sw,
                sh,
                Pixel::BGRZ,
                key.3,
                key.4,
                scaling::Flags::BILINEAR,
            )?;
            self.scaler = Some((ctx, key));
            self.scaled = None;
            out.pixels.fill(0);
        }
        let (scaler, _) = self.scaler.as_mut().unwrap();
        let scaled = self.scaled.get_or_insert_with(Video::empty);
        scaler.run(source, scaled)?;
        let stride = scaled.stride(0);
        let data = scaled.data(0);
        let parts = if tw * th > 1920 * 1080 { 4 } else { 1 };
        let rows = th.div_ceil(parts);
        let area = &mut out.pixels[oy * dw..(oy + th) * dw];
        let copy = |part: usize, dst: &mut [u32]| {
            for (i, row) in dst.chunks_mut(dw).enumerate() {
                let src = &data[(part * rows + i) * stride..][..tw * 4];
                for (p, px) in row[ox..ox + tw].iter_mut().zip(src.as_chunks::<4>().0) {
                    *p = u32::from_le_bytes(*px) & 0x00ff_ffff;
                }
            }
        };
        if parts == 1 {
            copy(0, area);
        } else {
            thread::scope(|scope| {
                for (part, dst) in area.chunks_mut(rows * dw).enumerate() {
                    scope.spawn(move || copy(part, dst));
                }
            });
        }
        Ok(())
    }
}

struct VideoOut {
    width: u32,
    height: u32,
    frame: Frame,
    renderer: Renderer,
    sink: Sink,
}

impl VideoOut {
    fn new(shared: &Shared, device: Option<String>) -> Self {
        let (width, height) = shared.size();
        VideoOut {
            width,
            height,
            frame: Frame {
                width,
                height,
                pixels: vec![IDLE_COLOR; (width as usize) * (height as usize)],
            },
            renderer: Renderer::default(),
            sink: Sink::new(width, height, device),
        }
    }

    fn sync_size(&mut self, shared: &Shared) {
        let want = shared.size();
        if want != (self.width, self.height) {
            if self.sink.size() != want {
                self.sink.resize(want);
            }
            (self.width, self.height) = want;
            self.frame = Frame {
                width: self.width,
                height: self.height,
                pixels: vec![IDLE_COLOR; (self.width as usize) * (self.height as usize)],
            };
            self.renderer = Renderer::default();
        }
    }
}

pub fn run(shared: Arc<Shared>, device: Option<String>, notify: Notify) {
    run_inner(shared, device, Some(notify));
}

pub fn run_headless(shared: Arc<Shared>, device: Option<String>) {
    run_inner(shared, device, None);
}

fn run_inner(shared: Arc<Shared>, device: Option<String>, notify: Option<Notify>) {
    if let Err(e) = ffmpeg::init() {
        eprintln!("Could not start the video decoder: {e}");
    }
    ffmpeg::util::log::set_level(ffmpeg::util::log::Level::Fatal);
    let slot = Arc::new(Slot::default());
    {
        let (shared, slot) = (shared.clone(), slot.clone());
        thread::Builder::new()
            .name("decoder".into())
            .spawn(move || decode_loop(shared, slot))
            .unwrap();
    }

    let noop = || {};
    let notify_ref: &dyn Fn() = match &notify {
        Some(f) => f.as_ref(),
        None => &noop,
    };
    let mut out = VideoOut::new(&shared, device);
    let mut last_frame: Option<Instant> = None;
    let (mut fps_count, mut fps_since) = (0u32, Instant::now());

    loop {
        out.sync_size(&shared);
        out.sink.poll(&shared, notify_ref);
        out.sync_size(&shared);

        let changed = match slot.take(IDLE_TICK) {
            Some(Picture::Rgb {
                rgb,
                width: w,
                height: h,
            }) => {
                fit_rgb(&rgb, w, h, &mut out.frame);
                true
            }
            Some(Picture::Yuv {
                frame: decoded,
                blend,
            }) => {
                match out
                    .renderer
                    .render(&decoded, blend.as_ref(), &mut out.frame)
                {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("Could not scale the picture: {e}");
                        false
                    }
                }
            }
            None => {
                if last_frame.is_some_and(|t| t.elapsed() > STALE) {
                    last_frame = None;
                    out.frame.pixels.fill(IDLE_COLOR);
                    if notify.is_some() {
                        shared.set_frame(None);
                    }
                    shared.set_camera(None);
                    notify_ref();
                }
                false
            }
        };

        if changed {
            last_frame = Some(Instant::now());
            fps_count += 1;
            if let Some(notify) = &notify {
                shared.set_frame(Some(Arc::new(Frame {
                    width: out.width,
                    height: out.height,
                    pixels: out.frame.pixels.clone(),
                })));
                notify();
            }
        }
        if fps_since.elapsed() >= Duration::from_secs(1) {
            shared.set_fps(fps_count);
            fps_count = 0;
            fps_since = Instant::now();
        }
        if !changed && last_frame.is_some_and(|t| t.elapsed() < IDLE_TICK) {
            continue;
        }
        if shared.size() == (out.width, out.height) && out.sink.size() == (out.width, out.height) {
            out.sink.write(&out.frame.pixels, &shared, notify_ref);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_handles_exact_letterbox_pillarbox_and_extreme_aspect() {
        assert_eq!(fit_rect(1280, 720, 1280, 720), (0, 0, 1280, 720));
        assert_eq!(fit_rect(1600, 800, 800, 800), (0, 200, 800, 400));
        assert_eq!(fit_rect(800, 1600, 800, 800), (200, 0, 400, 800));
        let (_, _, tw, th) = fit_rect(4096, 1, 100, 100);
        assert!(tw >= 1 && th >= 1);
    }

    #[test]
    fn fit_rgb_exact_and_scaled() {
        let rgb = vec![0x11, 0x22, 0x33, 0xaa, 0xbb, 0xcc];
        let mut exact = Frame {
            width: 2,
            height: 1,
            pixels: vec![0; 2],
        };
        fit_rgb(&rgb, 2, 1, &mut exact);
        assert_eq!(exact.pixels, vec![0x0011_2233, 0x00aa_bbcc]);

        let mut scaled = Frame {
            width: 2,
            height: 2,
            pixels: vec![0xffff_ffff; 4],
        };
        fit_rgb(&rgb, 2, 1, &mut scaled);
        assert_eq!(scaled.pixels, vec![0x0011_2233, 0x00aa_bbcc, 0, 0]);
    }

    #[test]
    fn decode_jpeg_rejects_invalid_and_oversized_dimensions() {
        assert!(decode_jpeg(b"not a jpeg").is_err());

        // Minimal 1x1 baseline grayscale/color-convertible JPEG (SOI, APP0, DQT, SOF0 1x1, DHT, SOS, data, EOI)
        #[rustfmt::skip]
        const JPEG_1X1: &[u8] = &[
            0xff, 0xd8,
            0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
            0xff, 0xdb, 0x00, 0x43, 0x00,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
            0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00,
            0xff, 0xc4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3f, 0x00, 0x3f,
            0xff, 0xd9,
        ];
        match decode_jpeg(JPEG_1X1) {
            Ok(Picture::Rgb { rgb, width, height }) => {
                assert_eq!((width, height), (1, 1));
                assert_eq!(rgb.len(), 3);
            }
            Ok(Picture::Yuv { .. }) => panic!("expected RGB picture"),
            Err(e) => panic!("expected 1x1 JPEG to decode: {e}"),
        }

        // Same header with SOF0 dimensions set to 5000x5000 (0x1388 x 0x1388), exceeding MAX_JPEG_DIM (4096)
        let mut oversized = JPEG_1X1.to_vec();
        let sof = oversized
            .windows(2)
            .position(|w| w == [0xff, 0xc0])
            .unwrap();
        oversized[sof + 5..sof + 9].copy_from_slice(&[0x13, 0x88, 0x13, 0x88]);
        assert!(decode_jpeg(&oversized).is_err());
    }
}
