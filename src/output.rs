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
const BLACK_YUYV: [u8; 4] = [16, 128, 16, 128];
const MIN_INTERVAL: Duration = Duration::from_millis(12);
const MAX_FRAME_DIM: usize = 4096;

struct Decoded {
    frame: Video,
    blend: Option<Video>,
}

#[derive(Default)]
struct Slot {
    picture: Mutex<Option<Decoded>>,
    ready: Condvar,
}

impl Slot {
    fn put(&self, picture: Decoded) {
        *self.picture.lock().unwrap() = Some(picture);
        self.ready.notify_one();
    }

    fn take(&self, timeout: Duration) -> Option<Decoded> {
        let guard = self.picture.lock().unwrap();
        let (mut guard, _) = self
            .ready
            .wait_timeout_while(guard, timeout, |p| p.is_none())
            .unwrap();
        guard.take()
    }
}

fn decode_jpeg(jpeg: &[u8]) -> Result<Video, String> {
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
    let mut frame = Video::new(Pixel::RGB24, width as u32, height as u32);
    let stride = frame.stride(0);
    let row_bytes = width * 3;
    let dst = frame.data_mut(0);
    for (y, src_row) in rgb[..expected].chunks_exact(row_bytes).enumerate() {
        dst[y * stride..y * stride + row_bytes].copy_from_slice(src_row);
    }
    Ok(frame)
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
                Ok(frame) => {
                    errors = 0;
                    slot.put(Decoded { frame, blend: None });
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
                            slot.put(Decoded {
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
    let tw = if dw >= 2 {
        (tw.min(dw) & !1).max(2)
    } else {
        tw.min(dw).max(1)
    };
    let th = th.min(dh);
    let ox = ((dw - tw) / 2) & !1;
    (ox, (dh - th) / 2, tw, th)
}

type ScaleKey = (Pixel, u32, u32, u32, u32);

#[derive(Default)]
struct Scaler {
    ctx: Option<(scaling::Context, ScaleKey)>,
    scaled: Option<Video>,
}

impl Scaler {
    fn run(
        &mut self,
        source: &Video,
        dst_fmt: Pixel,
        tw: u32,
        th: u32,
    ) -> Result<(&Video, bool), ffmpeg::Error> {
        let key = (source.format(), source.width(), source.height(), tw, th);
        let mut resized = false;
        if self.ctx.as_ref().is_none_or(|(_, k)| *k != key) {
            let ctx = scaling::Context::get(
                key.0,
                key.1,
                key.2,
                dst_fmt,
                tw,
                th,
                scaling::Flags::BILINEAR,
            )?;
            self.ctx = Some((ctx, key));
            self.scaled = None;
            resized = true;
        }
        let (scaler, _) = self.ctx.as_mut().unwrap();
        let scaled = self.scaled.get_or_insert_with(Video::empty);
        if let Err(e) = scaler.run(source, scaled) {
            self.ctx = None;
            return Err(e);
        }
        Ok((scaled, resized))
    }
}

struct YuyvOut<'a> {
    width: u32,
    height: u32,
    buf: &'a mut [u8],
}

#[derive(Default)]
struct Renderer {
    bgrz: Scaler,
    yuyv: Scaler,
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
        bgrz: Option<&mut Frame>,
        yuyv: Option<YuyvOut<'_>>,
    ) -> Result<(), ffmpeg::Error> {
        let mixed = blend.is_some_and(|prev| self.mix(frame, prev));
        let source = if mixed {
            self.mixed.as_ref().unwrap()
        } else {
            frame
        };
        if let Some(out) = bgrz {
            Self::render_bgrz(&mut self.bgrz, source, out)?;
        }
        if let Some(out) = yuyv {
            Self::render_yuyv(&mut self.yuyv, source, out)?;
        }
        Ok(())
    }

    fn render_bgrz(
        scaler: &mut Scaler,
        source: &Video,
        out: &mut Frame,
    ) -> Result<(), ffmpeg::Error> {
        let (dw, dh) = (out.width as usize, out.height as usize);
        let (ox, oy, tw, th) = fit_rect(source.width() as usize, source.height() as usize, dw, dh);
        let (scaled, resized) = scaler.run(source, Pixel::BGRZ, tw as u32, th as u32)?;
        if resized {
            out.pixels.fill(0);
        }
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

    fn render_yuyv(
        scaler: &mut Scaler,
        source: &Video,
        out: YuyvOut<'_>,
    ) -> Result<(), ffmpeg::Error> {
        let (dw, dh) = (out.width as usize, out.height as usize);
        if dw < 2 || dh == 0 || out.buf.len() < dw * dh * 2 {
            return Ok(());
        }
        let (ox, oy, tw, th) = fit_rect(source.width() as usize, source.height() as usize, dw, dh);
        let (scaled, resized) = scaler.run(source, Pixel::YUYV422, tw as u32, th as u32)?;
        if resized {
            crate::sink::fill_yuyv(out.buf, BLACK_YUYV);
        }
        let stride = scaled.stride(0);
        let data = scaled.data(0);
        let row_bytes = tw * 2;
        let dst_stride = dw * 2;
        for y in 0..th {
            let src = &data[y * stride..][..row_bytes];
            let dst = &mut out.buf[(oy + y) * dst_stride + ox * 2..][..row_bytes];
            dst.copy_from_slice(src);
        }
        Ok(())
    }
}

struct VideoOut {
    width: u32,
    height: u32,
    frame: Option<Frame>,
    renderer: Renderer,
    sink: Sink,
}

impl VideoOut {
    fn idle_frame(width: u32, height: u32) -> Frame {
        Frame {
            width,
            height,
            pixels: vec![IDLE_COLOR; (width as usize) * (height as usize)],
        }
    }

    fn new(shared: &Shared, device: Option<String>, preview: bool) -> Self {
        let (width, height) = shared.size();
        VideoOut {
            width,
            height,
            frame: preview.then(|| Self::idle_frame(width, height)),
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
            if let Some(frame) = &mut self.frame {
                *frame = Self::idle_frame(self.width, self.height);
            }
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
    let mut out = VideoOut::new(&shared, device, notify.is_some());
    let mut last_frame: Option<Instant> = None;
    let (mut fps_count, mut fps_since) = (0u32, Instant::now());

    loop {
        out.sync_size(&shared);
        out.sink.poll(&shared, notify_ref);
        out.sync_size(&shared);

        let changed = match slot.take(IDLE_TICK) {
            Some(Decoded {
                frame: decoded,
                blend,
            }) => {
                let yuyv = out.sink.yuyv_mut().map(|buf| YuyvOut {
                    width: out.width,
                    height: out.height,
                    buf,
                });
                match out
                    .renderer
                    .render(&decoded, blend.as_ref(), out.frame.as_mut(), yuyv)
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
                    if let Some(frame) = &mut out.frame {
                        frame.pixels.fill(IDLE_COLOR);
                        shared.set_frame(None);
                    }
                    out.sink.fill_idle();
                    out.renderer = Renderer::default();
                    shared.set_camera(None);
                    notify_ref();
                }
                false
            }
        };

        if changed {
            last_frame = Some(Instant::now());
            fps_count += 1;
            if let (Some(notify), Some(frame)) = (&notify, &out.frame) {
                shared.set_frame(Some(Arc::new(Frame {
                    width: out.width,
                    height: out.height,
                    pixels: frame.pixels.clone(),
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
            out.sink.write(&shared, notify_ref);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgb(width: u32, height: u32, rgb: [u8; 3]) -> Video {
        let mut frame = Video::new(Pixel::RGB24, width, height);
        let stride = frame.stride(0);
        let dst = frame.data_mut(0);
        for y in 0..height as usize {
            for x in 0..width as usize {
                dst[y * stride + x * 3..y * stride + x * 3 + 3].copy_from_slice(&rgb);
            }
        }
        frame
    }

    #[test]
    fn fit_rect_handles_exact_letterbox_pillarbox_and_extreme_aspect() {
        assert_eq!(fit_rect(1280, 720, 1280, 720), (0, 0, 1280, 720));
        assert_eq!(fit_rect(1600, 800, 800, 800), (0, 200, 800, 400));
        assert_eq!(fit_rect(800, 1600, 800, 800), (200, 0, 400, 800));
        let (ox, _, tw, th) = fit_rect(4096, 1, 100, 100);
        assert!(tw >= 2 && th >= 1 && tw.is_multiple_of(2) && ox.is_multiple_of(2));
        let (ox, _, tw, th) = fit_rect(9, 16, 1280, 720);
        assert!(tw >= 2 && th == 720 && tw.is_multiple_of(2) && ox.is_multiple_of(2));
    }

    #[test]
    fn renders_letterboxed_primary_colors_to_yuyv() {
        let mut renderer = Renderer::default();
        let (dw, dh) = (16u32, 16u32);
        let mut yuyv = vec![0u8; (dw * dh * 2) as usize];
        let cases = [
            ([0, 0, 0], [16u8, 128, 16, 128]),
            ([255, 255, 255], [235, 128, 235, 128]),
            ([255, 0, 0], [82, 90, 82, 240]),
            ([0, 255, 0], [144, 54, 144, 34]),
            ([0, 0, 255], [41, 240, 41, 110]),
        ];
        // 8x4 into 16x16 letterboxes to ox=0, oy=4, tw=16, th=8.
        for (rgb, want) in cases {
            let src = solid_rgb(8, 4, rgb);
            renderer
                .render(
                    &src,
                    None,
                    None,
                    Some(YuyvOut {
                        width: dw,
                        height: dh,
                        buf: &mut yuyv,
                    }),
                )
                .unwrap();
            // Top and bottom letterbox bars stay BT.601 black.
            assert_eq!(&yuyv[0..4], &BLACK_YUYV);
            assert_eq!(&yuyv[15 * 32..15 * 32 + 4], &BLACK_YUYV);
            // Center of the picture matches expected BT.601 studio-range YUYV within ±1.
            let mid = 8 * 32 + 8;
            for i in 0..4 {
                assert!(
                    yuyv[mid + i].abs_diff(want[i]) <= 1,
                    "rgb {rgb:?} lane {i}: got {}, want {}",
                    yuyv[mid + i],
                    want[i]
                );
            }
        }
        // Pillarboxed 4x8 into 16x16 aligns ox and tw to even macropixels with black side bars.
        let src = solid_rgb(4, 8, [255, 0, 0]);
        renderer
            .render(
                &src,
                None,
                None,
                Some(YuyvOut {
                    width: dw,
                    height: dh,
                    buf: &mut yuyv,
                }),
            )
            .unwrap();
        assert_eq!(&yuyv[0..4], &BLACK_YUYV);
        assert_eq!(&yuyv[28..32], &BLACK_YUYV);
        let mid = 8 * 32 + 8;
        for (i, want) in [82u8, 90, 82, 240].into_iter().enumerate() {
            assert!(
                yuyv[mid + i].abs_diff(want) <= 1,
                "pillarbox lane {i}: got {}, want {want}",
                yuyv[mid + i]
            );
        }
        // YUV420P (the H.264 path) scales straight to YUYV422 and restores black bars after idle.
        crate::sink::fill_yuyv(&mut yuyv, crate::sink::IDLE_YUYV);
        renderer = Renderer::default();
        let mut yuv = Video::new(Pixel::YUV420P, 8, 4);
        yuv.data_mut(0).fill(82);
        yuv.data_mut(1).fill(90);
        yuv.data_mut(2).fill(240);
        renderer
            .render(
                &yuv,
                None,
                None,
                Some(YuyvOut {
                    width: dw,
                    height: dh,
                    buf: &mut yuyv,
                }),
            )
            .unwrap();
        assert_eq!(&yuyv[0..4], &BLACK_YUYV);
        for (i, want) in [82u8, 90, 82, 240].into_iter().enumerate() {
            assert!(
                yuyv[mid + i].abs_diff(want) <= 1,
                "yuv420p lane {i}: got {}, want {want}",
                yuyv[mid + i]
            );
        }
    }

    #[test]
    fn idle_yuyv_matches_idle_color() {
        let mut renderer = Renderer::default();
        let rgb = [
            ((IDLE_COLOR >> 16) & 0xff) as u8,
            ((IDLE_COLOR >> 8) & 0xff) as u8,
            (IDLE_COLOR & 0xff) as u8,
        ];
        let src = solid_rgb(4, 4, rgb);
        let mut yuyv = vec![0u8; 4 * 4 * 2];
        renderer
            .render(
                &src,
                None,
                None,
                Some(YuyvOut {
                    width: 4,
                    height: 4,
                    buf: &mut yuyv,
                }),
            )
            .unwrap();
        for (i, want) in crate::sink::IDLE_YUYV.into_iter().enumerate() {
            assert!(
                yuyv[i].abs_diff(want) <= 1,
                "idle lane {i}: got {}, want {want}",
                yuyv[i]
            );
        }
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
        let frame = decode_jpeg(JPEG_1X1).expect("expected 1x1 JPEG to decode");
        assert_eq!(frame.format(), Pixel::RGB24);
        assert_eq!((frame.width(), frame.height()), (1, 1));
        assert!(frame.data(0).len() >= 3);

        // Same header with SOF0 dimensions set to 5000x5000 (0x1388 x 0x1388), exceeding MAX_FRAME_DIM (4096)
        let mut oversized = JPEG_1X1.to_vec();
        let sof = oversized
            .windows(2)
            .position(|w| w == [0xff, 0xc0])
            .unwrap();
        oversized[sof + 5..sof + 9].copy_from_slice(&[0x13, 0x88, 0x13, 0x88]);
        assert!(decode_jpeg(&oversized).is_err());
    }
}
