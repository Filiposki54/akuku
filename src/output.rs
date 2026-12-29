use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use ffmpeg::format::Pixel;
use ffmpeg::frame::Video;
use ffmpeg::software::scaling;
use ffmpeg_next as ffmpeg;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::background::{Background, Shot};
use crate::framing::{Framing, Rect};
use crate::nametag::{self, Overlay, Placement};
use crate::shared::{Flip, Frame, Link, Orientation, Packet, Shared};
use crate::sink::Sink;

pub type Notify = Box<dyn Fn() + Send>;

/// Without a new picture for this long the phone is lost.
const STALE: Duration = Duration::from_secs(2);
const IDLE_TICK: Duration = Duration::from_millis(100);
const IDLE_COLOR: u32 = 0x10_12_18;
const BLACK_YUYV: [u8; 4] = [16, 128, 16, 128];
const MIN_INTERVAL: Duration = Duration::from_millis(12);
const MAX_FRAME_DIM: usize = 4096;

struct Decoded {
    frame: Video,
    blend: Option<Video>,
    shot: Shot,
}

#[derive(Default)]
struct Slot {
    picture: Mutex<Option<Decoded>>,
    ready: Condvar,
    /// Pictures that a newer one replaced before the output took them.
    lost: AtomicU32,
}

impl Slot {
    fn put(&self, picture: Decoded) {
        if self.picture.lock().unwrap().replace(picture).is_some() {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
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

struct Decoder {
    decoder: ffmpeg::decoder::Video,
}

impl Decoder {
    fn new(id: ffmpeg::codec::Id, large: bool) -> Result<Self, ffmpeg::Error> {
        use ffmpeg::codec::threading::{Config, Type};
        let codec = ffmpeg::decoder::find(id).ok_or(ffmpeg::Error::DecoderNotFound)?;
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
        let mut options = ffmpeg::Dictionary::new();
        options.set("max_pixels", &(MAX_FRAME_DIM * MAX_FRAME_DIM).to_string());
        Ok(Decoder {
            decoder: context.decoder().open_as_with(codec, options)?.video()?,
        })
    }

    fn decode(&mut self, data: &[u8], taken: Option<i64>) -> Result<Option<Video>, ffmpeg::Error> {
        let mut packet = ffmpeg::Packet::copy(data);
        packet.set_pts(taken);
        self.decoder.send_packet(&packet)?;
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

/// Decodes the pictures of a phone page that cannot send H.264. The FFmpeg libraries that the Windows
/// package takes from scrcpy have no JPEG decoder (#162), so this one is built into the program.
struct Jpeg;

impl Jpeg {
    fn decode(data: &[u8]) -> Result<Video, String> {
        let options = DecoderOptions::default()
            .set_max_width(MAX_FRAME_DIM)
            .set_max_height(MAX_FRAME_DIM);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
        decoder.decode_headers().map_err(|e| e.to_string())?;
        let (width, height) = decoder.dimensions().ok_or("JPEG without a size")?;
        // The planes below are taken for YCbCr, the only colours a browser writes.
        let colors = decoder.input_colorspace();
        if !matches!(colors, Some(ColorSpace::YCbCr | ColorSpace::Luma)) {
            return Err(format!("unsupported JPEG colours {colors:?}"));
        }
        let mut raw = decoder.raw_output();
        let count = raw.num_components().unwrap_or(0);
        let layout = raw.layout().ok_or("JPEG without a layout")?;
        let layout = &layout[..count];
        // How many luma samples share one chroma sample, across and down.
        let factors = |i: usize| {
            let plane = &layout[i];
            (
                plane.horizontal_sampling_factor,
                plane.vertical_sampling_factor,
            )
        };
        let format = match count {
            1 => Pixel::GRAY8,
            3 if factors(1) == factors(2) => {
                let ((h, v), (ch, cv)) = (factors(0), factors(1));
                match (h / ch, v / cv, h % ch + v % cv) {
                    (2, 2, 0) => Pixel::YUVJ420P,
                    (2, 1, 0) => Pixel::YUVJ422P,
                    (1, 1, 0) => Pixel::YUVJ444P,
                    _ => return Err(format!("unsupported JPEG sampling {h}x{v}, {ch}x{cv}")),
                }
            }
            _ => return Err(format!("unsupported JPEG with {count} components")),
        };
        let mut planes: Vec<_> = layout.iter().map(|p| vec![0; p.byte_size]).collect();
        let mut slices: Vec<_> = planes.iter_mut().map(Vec::as_mut_slice).collect();
        raw.decode_into_planes(&mut slices)
            .map_err(|e| e.to_string())?;
        let mut frame = Video::new(format, width as u32, height as u32);
        for (i, (plane, info)) in planes.iter().zip(layout).enumerate() {
            let stride = frame.stride(i);
            let rows = frame.data_mut(i).chunks_mut(stride);
            for (to, from) in rows.zip(plane.chunks(info.stride)).take(info.height) {
                to[..info.width].copy_from_slice(&from[..info.width]);
            }
        }
        Ok(frame)
    }
}

/// Halves a 120 fps stream. It goes by when the phone took each picture, if the phone says so: they
/// arrive unevenly over the cable, and by arrival one that comes a little early would be dropped.
struct Pace {
    started: Instant,
    last: Option<i64>,
}

impl Pace {
    fn new() -> Self {
        Pace {
            started: Instant::now(),
            last: None,
        }
    }

    fn keep(&mut self, taken: Option<i64>) -> bool {
        let taken = taken.unwrap_or_else(|| self.started.elapsed().as_micros() as i64);
        let keep = self
            .last
            .is_none_or(|last| taken < last || taken - last >= MIN_INTERVAL.as_micros() as i64);
        if keep {
            self.last = Some(taken);
        }
        keep
    }
}

fn decode_loop(shared: Arc<Shared>, slot: Arc<Slot>) {
    let mut h264: Option<Decoder> = None;
    let mut waiting_key = true;
    let mut errors = 0u32;
    let mut pace = Pace::new();
    let mut skipped: Option<Video> = None;
    let mut xform = Transformer::new();
    let mut shot = Shot::default();
    loop {
        match shared.take(Duration::from_secs(1)) {
            None => {}
            Some(Packet::Jpeg(data)) => match Jpeg::decode(&data) {
                Ok(frame) => {
                    errors = 0;
                    shot.orient = shared.orient();
                    if let Some(frame) = turned(&mut xform, shot.orient, frame) {
                        slot.put(Decoded {
                            frame,
                            blend: None,
                            shot,
                        });
                    }
                }
                Err(e) => {
                    errors += 1;
                    if errors == 1 {
                        eprintln!("Damaged frame from the phone: {e}");
                    }
                }
            },
            Some(Packet::Reset) => {
                shot.stream = shot.stream.wrapping_add(1);
                h264 = None;
                waiting_key = true;
                skipped = None;
                pace = Pace::new();
            }
            Some(Packet::H264 { data, key, taken }) => {
                if waiting_key && !key {
                    continue;
                }
                waiting_key = false;
                if h264.is_none() {
                    let (w, h) = shared.size();
                    match Decoder::new(
                        ffmpeg::codec::Id::H264,
                        u64::from(w) * u64::from(h) > 1920 * 1080,
                    ) {
                        Ok(d) => h264 = Some(d),
                        Err(e) => {
                            eprintln!("No H.264 decoder: {e}");
                            continue;
                        }
                    }
                }
                match h264.as_mut().unwrap().decode(&data, taken) {
                    Ok(Some(frame)) => {
                        errors = 0;
                        let taken = frame.pts();
                        shot.orient = shared.orient();
                        let Some(frame) = turned(&mut xform, shot.orient, frame) else {
                            continue;
                        };
                        if pace.keep(taken) {
                            slot.put(Decoded {
                                frame,
                                blend: skipped.take(),
                                shot,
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

pub(crate) fn fit_rect(sw: usize, sh: usize, dw: usize, dh: usize) -> (usize, usize, usize, usize) {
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
pub(crate) struct Scaler {
    ctx: Option<(scaling::Context, ScaleKey)>,
    scaled: Option<Video>,
}

impl Scaler {
    pub(crate) fn run(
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

/// Applies the phone-chosen Orientation to decoded frames, plane by plane, so the preview and
/// the virtual camera both get the turned picture. Planar 8-bit formats are copied directly;
/// anything else goes through the scaler to YUV420P first, because the plane copy needs one
/// byte per sample.
struct Transformer {
    to_420: Scaler,
}

impl Transformer {
    fn new() -> Self {
        Transformer {
            to_420: Scaler::default(),
        }
    }

    /// Maps a pixel (dx, dy) of the turned plane back to its source pixel. The flip is applied
    /// before the rotation, so the mapping undoes the rotation first, then the flip.
    fn map(o: Orientation, dx: usize, dy: usize, dw: usize, dh: usize) -> (usize, usize) {
        // Source (= post-flip) plane dims, in terms of the turned dims.
        let (sw, sh) = if !o.quarter.is_multiple_of(2) {
            (dh, dw)
        } else {
            (dw, dh)
        };
        let (ax, ay) = match o.quarter {
            1 => (dy, dw - 1 - dx),
            2 => (dw - 1 - dx, dh - 1 - dy),
            3 => (dh - 1 - dy, dx),
            _ => (dx, dy),
        };
        let sx = if o.flip == Flip::Mirror {
            sw - 1 - ax
        } else {
            ax
        };
        let sy = if o.flip == Flip::Vertical {
            sh - 1 - ay
        } else {
            ay
        };
        (sx, sy)
    }

    /// Returns None when the orientation is the identity and `src` can be used as is.
    fn apply(&mut self, o: Orientation, src: &Video) -> Result<Option<Video>, ffmpeg::Error> {
        if o == Orientation::default() {
            return Ok(None);
        }
        let src: &Video = match src.format() {
            Pixel::YUV420P | Pixel::YUVJ420P | Pixel::YUV444P | Pixel::YUVJ444P | Pixel::GRAY8 => {
                src
            }
            _ => {
                let (w, h) = (src.width(), src.height());
                let (scaled, _) = self.to_420.run(src, Pixel::YUV420P, w, h)?;
                scaled
            }
        };
        let (sw, sh) = (src.width() as usize, src.height() as usize);
        let (dw, dh) = if !o.quarter.is_multiple_of(2) {
            (sh, sw)
        } else {
            (sw, sh)
        };
        let mut dst = Video::new(src.format(), dw as u32, dh as u32);
        let even = o.quarter.is_multiple_of(2);
        for p in 0..src.planes() {
            let (s_stride, d_stride) = (src.stride(p), dst.stride(p));
            let (dpw, dph) = (dst.plane_width(p) as usize, dst.plane_height(p) as usize);
            // Each source coordinate depends on only one destination axis, so precompute both
            // lookup tables once per plane instead of matching per pixel.
            let sx_tab: Vec<usize> = (0..if even { dpw } else { dph })
                .map(|i| {
                    if even {
                        Self::map(o, i, 0, dpw, dph).0
                    } else {
                        Self::map(o, 0, i, dpw, dph).0
                    }
                })
                .collect();
            let sy_tab: Vec<usize> = (0..if even { dph } else { dpw })
                .map(|i| {
                    if even {
                        Self::map(o, 0, i, dpw, dph).1
                    } else {
                        Self::map(o, i, 0, dpw, dph).1
                    }
                })
                .collect();
            let s = src.data(p);
            let d = dst.data_mut(p);
            let put = |dy: usize, dx: usize, row: &mut [u8]| {
                let (sx, sy) = if even {
                    (sx_tab[dx], sy_tab[dy])
                } else {
                    (sx_tab[dy], sy_tab[dx])
                };
                row[dx] = s[sy * s_stride + sx];
            };
            // Like render_bgrz, large planes are copied by several threads.
            let parts = if dpw * dph > 1920 * 1080 { 4 } else { 1 };
            let rows = dph.div_ceil(parts);
            if parts == 1 {
                for dy in 0..dph {
                    let row = &mut d[dy * d_stride..dy * d_stride + dpw];
                    for dx in 0..dpw {
                        put(dy, dx, row);
                    }
                }
            } else {
                thread::scope(|scope| {
                    for (part, chunk) in d.chunks_mut(rows * d_stride).enumerate() {
                        let dy0 = part * rows;
                        scope.spawn(move || {
                            for (i, row) in chunk.chunks_mut(d_stride).enumerate() {
                                let dy = dy0 + i;
                                for dx in 0..dpw {
                                    put(dy, dx, row);
                                }
                            }
                        });
                    }
                });
            }
        }
        Ok(Some(dst))
    }
}

/// Turns `frame`; None means the frame could not be turned.
fn turned(xform: &mut Transformer, orient: Orientation, frame: Video) -> Option<Video> {
    match xform.apply(orient, &frame) {
        Ok(Some(turned)) => Some(turned),
        Ok(None) => Some(frame),
        Err(e) => {
            eprintln!("Could not turn the picture: {e}");
            None
        }
    }
}

/// What others see instead of the phone: the shut lid of the window as a still picture, built once
/// per frame size and copied into the virtual camera.
struct Cover {
    width: u32,
    height: u32,
    yuyv: Vec<u8>,
}

impl Cover {
    fn new(width: u32, height: u32) -> Self {
        let mut cover = Self::blank(width, height);
        if let Err(e) = cover.paint() {
            // The plain slate still covers the picture.
            eprintln!("Could not draw the cover: {e}");
        }
        cover
    }

    /// The idle slate, which is a cover too.
    fn blank(width: u32, height: u32) -> Self {
        let mut slate = vec![0; (width as usize) * (height as usize) * 2];
        crate::sink::fill_yuyv(&mut slate, crate::sink::IDLE_YUYV);
        Cover {
            width,
            height,
            yuyv: slate,
        }
    }

    /// Draws the lid at the size of the frame itself, so it is sharp at 720p, 1080p and 4K. An error
    /// leaves the slate as it is.
    fn paint(&mut self) -> Result<(), ffmpeg::Error> {
        let (w, h) = (self.width as usize, self.height as usize);
        let pixels = crate::window::eyelid::Eyelid::still(w, h);
        let mut rgba = Video::new(Pixel::RGBA, self.width, self.height);
        let stride = rgba.stride(0);
        for (row, line) in pixels
            .chunks_exact(w)
            .zip(rgba.data_mut(0).chunks_mut(stride))
        {
            for (&rgb, px) in row.iter().zip(line.as_chunks_mut::<4>().0) {
                let [_, r, g, b] = rgb.to_be_bytes();
                *px = [r, g, b, 255];
            }
        }
        let mut scaler = Scaler::default();
        let (yuyv, _) = scaler.run(&rgba, Pixel::YUYV422, self.width, self.height)?;
        let (stride, data) = (yuyv.stride(0), yuyv.data(0));
        for (y, line) in self.yuyv.chunks_exact_mut(w * 2).enumerate() {
            line.copy_from_slice(&data[y * stride..][..w * 2]);
        }
        Ok(())
    }
}

struct YuyvOut<'a> {
    width: u32,
    height: u32,
    buf: &'a mut [u8],
}

type Area = (usize, usize, usize, usize);

#[derive(Default)]
struct Renderer {
    bgrz: Scaler,
    yuyv: Scaler,
    mixed: Option<Video>,
    /// The auto-framing crop of the picture, reused while its size stays.
    cropped: Option<Video>,
    /// Where the picture went in the outputs last time, so the bars around it are cleared when it moves.
    placed: Option<Area>,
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

    /// Draws the picture, or the `view` of it that auto-framing chose, into both outputs, with its
    /// background blurred if that is on. Both outputs have the same size.
    fn render(
        &mut self,
        frame: &Video,
        blend: Option<&Video>,
        (background, shot): (&mut Background, Shot),
        view: Option<Rect>,
        bgrz: Option<&mut Frame>,
        yuyv: Option<YuyvOut<'_>>,
    ) -> Result<(), ffmpeg::Error> {
        let Some((dw, dh)) = bgrz
            .as_ref()
            .map(|f| (f.width as usize, f.height as usize))
            .or(yuyv.as_ref().map(|y| (y.width as usize, y.height as usize)))
        else {
            // Nobody sees the picture. A check without a window or a camera follows the blur's log.
            if nametag::Timing::start().is_some() {
                background.apply(frame, shot)?;
            }
            return Ok(());
        };
        let mixed = blend.is_some_and(|prev| self.mix(frame, prev));
        let mut source = if mixed {
            self.mixed.as_ref().unwrap()
        } else {
            frame
        };
        source = background.apply(source, shot)?;
        let (part, at, _) = Self::layout(source, view, dw, dh);
        if let Some(part) = part {
            source = Self::crop(source, part, &mut self.cropped);
        }
        // Bars need clearing only where the picture does not cover the whole output.
        let moved = self.placed.replace(at) != Some(at) && at != (0, 0, dw, dh);
        if let Some(out) = bgrz {
            Self::render_bgrz(&mut self.bgrz, source, out, at, moved)?;
        }
        if let Some(out) = yuyv {
            Self::render_yuyv(&mut self.yuyv, source, out, at, moved)?;
        }
        Ok(())
    }

    /// Where the picture, or the `view` of it, goes in a `dw x dh` output: the part of the picture
    /// to crop (None for the whole picture), the output area it fills, and for the name tag where
    /// the whole picture lands. A format `crop` cannot cut is shown whole.
    fn layout(
        frame: &Video,
        view: Option<Rect>,
        dw: usize,
        dh: usize,
    ) -> (Option<Area>, Area, Placement) {
        let (sw, sh) = (frame.width() as usize, frame.height() as usize);
        let whole = fit_rect(sw, sh, dw, dh);
        let Some(view) = view else {
            return (None, whole, Placement::whole(whole));
        };
        let (part, place) = Self::place(view, sw, sh, dw, dh);
        if part == (0, 0, sw, sh) {
            (None, place, Placement::whole(place))
        } else if Self::croppable(frame.format()) {
            (Some(part), place, Self::uncropped(part, place, sw, sh))
        } else {
            (None, whole, Placement::whole(whole))
        }
    }

    /// Where the whole `sw x sh` picture lands when its `part` fills the output area `at`.
    fn uncropped(part: Area, at: Area, sw: usize, sh: usize) -> Placement {
        let (kx, ky) = (at.2 as f32 / part.2 as f32, at.3 as f32 / part.3 as f32);
        Placement {
            x: at.0 as f32 - part.0 as f32 * kx,
            y: at.1 as f32 - part.1 as f32 * ky,
            w: sw as f32 * kx,
            h: sh as f32 * ky,
            ..Placement::whole(at)
        }
    }

    /// Lays a view of an `sw x sh` picture into a `dw x dh` output: the part of the picture inside
    /// the view, with an even origin and size so 4:2:0 chroma stays aligned, and the output area it
    /// fills, with an even x and width for YUYV. Where the view reaches past the picture, the output
    /// keeps its black bars.
    fn place(view: Rect, sw: usize, sh: usize, dw: usize, dh: usize) -> (Area, Area) {
        // The length comes from the visible part of the view, not from its rounded ends, so a crop
        // panning at a constant zoom keeps its size and its scalers.
        let axis = |at: f32, size: f32, side: usize| {
            let start = (at.max(0.0) as usize).min(side.saturating_sub(2)) & !1;
            let len = ((at + size).min(side as f32) - at.max(0.0))
                .round()
                .max(0.0) as usize;
            (start, (len & !1).clamp(2.min(side), side - start))
        };
        let (x, w) = axis(view.x, view.w, sw);
        let (y, h) = axis(view.y, view.h, sh);
        let (kx, ky) = (dw as f32 / view.w, dh as f32 / view.h);
        let ox = (((x as f32 - view.x) * kx).max(0.0) as usize).min(dw.saturating_sub(2)) & !1;
        let oy = (((y as f32 - view.y) * ky).max(0.0) as usize).min(dh.saturating_sub(1));
        let tw = ((((w as f32 * kx).round() as usize).min(dw - ox)) & !1).max(2.min(dw));
        let th = ((h as f32 * ky).round() as usize).clamp(1.min(dh), dh - oy);
        ((x, y, w, h), (ox, oy, tw, th))
    }

    /// Whether `crop` can cut this format: planar, one byte per sample.
    fn croppable(format: Pixel) -> bool {
        matches!(
            format,
            Pixel::YUV420P
                | Pixel::YUVJ420P
                | Pixel::YUV422P
                | Pixel::YUVJ422P
                | Pixel::YUV444P
                | Pixel::YUVJ444P
                | Pixel::GRAY8
        )
    }

    /// Copies the `(x, y, w, h)` part of a `croppable` picture into `into`.
    fn crop<'a>(src: &Video, (x, y, w, h): Area, into: &'a mut Option<Video>) -> &'a Video {
        if into.as_ref().is_none_or(|v| {
            v.format() != src.format() || v.width() as usize != w || v.height() as usize != h
        }) {
            *into = Some(Video::new(src.format(), w as u32, h as u32));
        }
        let dst = into.as_mut().unwrap();
        let (sw, sh) = (src.width() as usize, src.height() as usize);
        for p in 0..src.planes() {
            let (px, py) = (
                x * src.plane_width(p) as usize / sw,
                y * src.plane_height(p) as usize / sh,
            );
            let (pw, ph) = (dst.plane_width(p) as usize, dst.plane_height(p) as usize);
            let (ss, ds) = (src.stride(p), dst.stride(p));
            let from = src.data(p);
            let to = dst.data_mut(p);
            for row in 0..ph {
                to[row * ds..][..pw].copy_from_slice(&from[(py + row) * ss + px..][..pw]);
            }
        }
        dst
    }

    fn render_bgrz(
        scaler: &mut Scaler,
        source: &Video,
        out: &mut Frame,
        (ox, oy, tw, th): Area,
        moved: bool,
    ) -> Result<(), ffmpeg::Error> {
        let dw = out.width as usize;
        let (scaled, resized) = scaler.run(source, Pixel::BGRZ, tw as u32, th as u32)?;
        if resized || moved {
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
        (ox, oy, tw, th): Area,
        moved: bool,
    ) -> Result<(), ffmpeg::Error> {
        let (dw, dh) = (out.width as usize, out.height as usize);
        if dw < 2 || dh == 0 || out.buf.len() < dw * dh * 2 {
            return Ok(());
        }
        let (scaled, resized) = scaler.run(source, Pixel::YUYV422, tw as u32, th as u32)?;
        if resized || moved {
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

/// Others never look at a frozen picture: one that stands still gives way to the cover.
#[derive(Default)]
struct Stall {
    since: Option<Instant>,
    /// The last picture before the cover.
    broke: Option<Instant>,
    /// The first of the pictures that keep coming since.
    flows: Option<Instant>,
    /// The last picture so far, so a gap counts even if nobody looked during it.
    seen: Option<Instant>,
}

impl Stall {
    /// Longer than the usual gaps of a busy Wi-Fi, so they pass without the cover.
    const FROZEN: Duration = Duration::from_millis(480);
    /// Enough while the phone page is out of sight, when a pause is no hiccup.
    const AWAY: Duration = Duration::from_millis(240);
    /// The cover stays at least this long, so a stream that comes and goes does not blink.
    const SETTLE: Duration = Duration::from_millis(600);
    /// The pictures must keep coming for this long before others see them again.
    const STEADY: Duration = Duration::from_millis(300);

    /// The longest gap between pictures that is not a break.
    fn limit(shared: &Shared) -> Duration {
        if shared.is_away() {
            Self::AWAY
        } else {
            Self::FROZEN
        }
    }

    /// How long to wait for the next picture, so the cover is not late when none comes.
    fn wait(last: Option<Instant>, now: Instant, limit: Duration) -> Duration {
        let left = last.map(|t| (t + limit).saturating_duration_since(now));
        left.filter(|left| !left.is_zero())
            .map_or(IDLE_TICK, |left| left.min(IDLE_TICK))
    }

    /// Whether the cover hides the picture now, when the last one came at `last`.
    fn covers(&mut self, last: Option<Instant>, now: Instant, limit: Duration) -> bool {
        let Some(last) = last else {
            *self = Self::default();
            return false;
        };
        let before = self.seen.replace(last).unwrap_or(last);
        if now.duration_since(before) >= limit {
            self.since.get_or_insert(now);
            self.broke.get_or_insert(before);
            self.flows = None;
        }
        if let Some(since) = self.since
            && now.duration_since(last) < limit
        {
            let flows = *self.flows.get_or_insert(last);
            if last.duration_since(flows) >= Self::STEADY
                && now.duration_since(since) >= Self::SETTLE
            {
                (self.since, self.broke, self.flows) = (None, None, None);
            }
        }
        self.since.is_some()
    }

    /// Whether the pictures have been away too long for a hiccup. A few that slip through meanwhile,
    /// as from a locked phone, do not count.
    fn lasts(&self, now: Instant) -> bool {
        self.broke
            .is_some_and(|t| self.flows.unwrap_or(now).duration_since(t) > STALE)
    }
}

struct VideoOut {
    width: u32,
    height: u32,
    frame: Option<Frame>,
    renderer: Renderer,
    sink: Sink,
    cover: Cover,
    stall: Stall,
    /// The picture is away because somebody changed the camera, so an open lid waits for it.
    restarts: bool,
    /// Others get the cover, while the window may go on showing the picture.
    veiled: bool,
    /// When the cover last went into the camera's buffer.
    cover_at: Option<Instant>,
    framing: Framing,
    background: Background,
    /// Whether the picture in the outputs has its background blurred.
    blurred: bool,
    tag: Overlay,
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
            cover: Cover::new(width, height),
            stall: Stall::default(),
            restarts: false,
            veiled: false,
            cover_at: None,
            framing: Framing::new(),
            background: Background::new(),
            blurred: false,
            tag: Overlay::default(),
        }
    }

    /// Puts the name tag over the picture, or the `view` of it, that both outputs just got, and
    /// hands the face finder a small copy of the whole picture when it is ready for one.
    fn name_tag(&mut self, shared: &Arc<Shared>, frame: &Video, view: Option<Rect>) {
        if !self.tag.sync(shared) {
            return;
        }
        if self.tag.wants_picture() {
            self.tag.offer(frame.clone());
        }
        let timed = nametag::Timing::start();
        self.tag.step(Instant::now());
        let (w, h) = (self.width as usize, self.height as usize);
        let (_, _, at) = Renderer::layout(frame, view, w, h);
        // Placed even with neither output, so a check without a window or camera sees it.
        if let Some(corner) = self.tag.corner(h, at) {
            if let Some(out) = &mut self.frame {
                self.tag.draw_bgrz(&mut out.pixels, w, corner);
            }
            if !self.veiled
                && let Some(buf) = self.sink.yuyv_mut()
            {
                self.tag.draw_yuyv(buf, w, corner);
            }
        }
        nametag::Timing::add(nametag::Timing::OVERLAY, timed, 1);
    }

    /// Puts the cover on the virtual camera, again on every tick, while the lid is not open or the
    /// picture stands still, and the picture never touches that buffer. `last` is when the last
    /// picture came, and `fresh` says that it is about to go out. Returns whether the cover was drawn.
    fn sync_veil(
        &mut self,
        shared: &Shared,
        last: Option<Instant>,
        fresh: bool,
        notify: &dyn Fn(),
    ) -> bool {
        if self.restarts {
            // Asked before a picture that comes too late could go out.
            self.restarts = shared.lose_picture() && last.is_none();
        }
        // Only a picture takes the place of the cover, so nobody is told too early that it is gone.
        let waits = shared.stalled() && last.is_some() && !fresh;
        let now = Instant::now();
        let stalls = self.stall.covers(last, now, Stall::limit(shared));
        if stalls && (self.stall.lasts(now) || shared.is_away()) {
            shared.lose_picture();
        }
        let stalled = stalls || self.restarts || waits;
        if stalled != shared.stalled() {
            shared.set_stalled(stalled);
            notify();
        }
        if fresh && !stalled {
            shared.camera_settled();
        }
        let veiled = shared.covered();
        let was = std::mem::replace(&mut self.veiled, veiled);
        if !veiled {
            if was {
                // The cover is in the buffer, so the bars around the picture need clearing again.
                self.renderer = Renderer::default();
                if last.is_none() {
                    self.sink.fill_idle();
                }
            }
            return false;
        }
        if was && self.cover_at.is_some_and(|t| t.elapsed() < IDLE_TICK) {
            return false;
        }
        let buf = self.sink.yuyv_mut();
        // A camera that opens later still has the old picture in its buffer, so it needs the cover first.
        self.cover_at = buf.is_some().then(Instant::now);
        if let Some(buf) = buf {
            buf.copy_from_slice(&self.cover.yuyv);
        }
        self.cover_at.is_some()
    }

    /// Whether nobody would see this picture, so it is not even scaled, and no mask is made of it.
    /// One more goes to the window when its last one is from before the background was blurred.
    fn unseen(&self, shared: &Shared) -> bool {
        self.veiled
            && !shared.lid_shows_picture()
            && shared.frame().is_some()
            && (self.blurred || !self.background.on())
    }

    /// Blanks both outputs back to the idle slate so the window leaves the live view.
    fn clear_idle(&mut self, shared: &Shared) {
        if let Some(frame) = &mut self.frame {
            frame.pixels.fill(IDLE_COLOR);
            shared.set_frame(None);
        }
        self.sink.fill_idle();
        // The cover, if it is still due, is drawn again.
        self.veiled = false;
        self.renderer = Renderer::default();
        shared.tag.stop_learning();
        self.framing.restart();
    }

    /// Whether a video source is currently active (a connected phone or a USB camera).
    fn accepts_frame(shared: &Shared) -> bool {
        shared.link() != Link::None || shared.fast_wanted()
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
            self.cover = Cover::new(self.width, self.height);
            // Draws the cover again at the new size.
            self.veiled = false;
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

        out.framing.sync(shared.framing());

        // A phone that left, or stopped sending, leaves the live view.
        if last_frame.is_some_and(|t| t.elapsed() > STALE || !VideoOut::accepts_frame(&shared)) {
            last_frame = None;
            out.restarts = shared.lose_picture();
            out.clear_idle(&shared);
            shared.set_camera(None);
            notify_ref();
        }
        // The window and the phone only ask: the brake is here, and the cover goes out instead of
        // the picture.
        let mut covered = out.sync_veil(&shared, last_frame, false, notify_ref);

        // A cover that was just drawn goes out at once.
        let wait = if covered {
            Duration::ZERO
        } else {
            Stall::wait(last_frame, Instant::now(), Stall::limit(&shared))
        };
        let picture = slot.take(wait);
        // Read after the wait, so the first picture after the switch is blurred already.
        out.background.sync(shared.blur());
        let changed = match picture {
            Some(Decoded {
                frame: decoded,
                blend,
                shot,
            }) => {
                let accepts = VideoOut::accepts_frame(&shared);
                // The lid may have moved while this frame was awaited.
                let last = accepts.then(Instant::now).or(last_frame);
                covered |= out.sync_veil(&shared, last, accepts, notify_ref);
                if !accepts {
                    // Drop any frame left in the decoder or a shutting-down USB stream after disconnect.
                    false
                } else if out.unseen(&shared) {
                    last_frame = Some(Instant::now());
                    fps_count += 1;
                    shared.set_picture_at(Instant::now());
                    false
                } else {
                    let yuyv = out.sink.yuyv_mut().filter(|_| !out.veiled);
                    let yuyv = yuyv.map(|buf| YuyvOut {
                        width: out.width,
                        height: out.height,
                        buf,
                    });
                    let view = out.framing.view(&decoded, (out.width, out.height));
                    match out.renderer.render(
                        &decoded,
                        blend.as_ref(),
                        (&mut out.background, shot),
                        view,
                        out.frame.as_mut(),
                        yuyv,
                    ) {
                        Ok(()) => {
                            out.blurred = out.background.on();
                            out.name_tag(&shared, &decoded, view);
                            true
                        }
                        Err(e) => {
                            eprintln!("Could not scale the picture: {e}");
                            false
                        }
                    }
                }
            }
            None => false,
        };

        if changed {
            last_frame = Some(Instant::now());
            fps_count += 1;
            shared.set_picture_at(Instant::now());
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
            let lost = slot.lost.swap(0, Ordering::Relaxed);
            shared.set_blur_trouble(out.background.second(lost));
            fps_count = 0;
            fps_since = Instant::now();
        }
        if !changed && !covered && last_frame.is_some_and(|t| t.elapsed() < IDLE_TICK) {
            continue;
        }
        if shared.size() == (out.width, out.height) && out.sink.size() == (out.width, out.height) {
            // The lid may have shut while the picture was being scaled.
            out.sync_veil(&shared, last_frame, false, notify_ref);
            out.sink.write(&shared, notify_ref);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::{Fast, Lid};

    fn plane_set(f: &mut Video, p: usize, x: usize, y: usize, v: u8) {
        let s = f.stride(p);
        f.data_mut(p)[y * s + x] = v;
    }

    fn plane_get(f: &Video, p: usize, x: usize, y: usize) -> u8 {
        let s = f.stride(p);
        f.data(p)[y * s + x]
    }

    #[test]
    fn pace_keeps_60_fps_and_halves_120_fps() {
        // All of them arrive at once here, so only the phone's times can tell them apart.
        let kept = |gaps: &[i64], pictures: usize| {
            let mut pace = Pace::new();
            let mut taken = 0;
            let mut kept = 0;
            for gap in gaps.iter().cycle().take(pictures) {
                kept += usize::from(pace.keep(Some(taken)));
                taken += gap;
            }
            kept
        };
        assert_eq!(kept(&[33_333], 30), 30, "30 fps");
        assert_eq!(kept(&[16_667], 60), 60, "60 fps");
        assert_eq!(kept(&[8_333], 120), 60, "120 fps");
        // A OnePlus on scrcpy's high-speed camera sends its 120 fps in pairs.
        assert_eq!(kept(&[1_000, 15_667], 120), 60, "120 fps in pairs");
    }

    #[test]
    fn orientation_maps_every_pixel_of_planar_frames() {
        let mut xform = Transformer::new();
        for (w, h) in [(4u32, 2u32), (6, 3)] {
            for quarter in 0..4u8 {
                for flip in [Flip::None, Flip::Mirror, Flip::Vertical] {
                    let o = Orientation { quarter, flip };
                    let mut src = Video::new(Pixel::YUV420P, w, h);
                    for p in 0..3 {
                        let (pw, ph) = (src.plane_width(p) as usize, src.plane_height(p) as usize);
                        for y in 0..ph {
                            for x in 0..pw {
                                plane_set(&mut src, p, x, y, (p * 80 + y * pw + x) as u8);
                            }
                        }
                    }
                    let applied = xform.apply(o, &src).unwrap();
                    if o == Orientation::default() {
                        assert!(applied.is_none(), "identity is a no-op");
                        continue;
                    }
                    let dst = applied.expect("a non-default orientation turns");
                    let (dw, dh) = if !quarter.is_multiple_of(2) {
                        (h, w)
                    } else {
                        (w, h)
                    };
                    assert_eq!((dst.width(), dst.height()), (dw, dh), "q={quarter}");
                    // Independent forward reference: flip the plane, then rotate it clockwise.
                    for p in 0..3 {
                        let (pw, ph) = (src.plane_width(p) as usize, src.plane_height(p) as usize);
                        for sy in 0..ph {
                            for sx in 0..pw {
                                let (fx, fy) = match flip {
                                    Flip::Mirror => (pw - 1 - sx, sy),
                                    Flip::Vertical => (sx, ph - 1 - sy),
                                    Flip::None => (sx, sy),
                                };
                                let (dx, dy) = match quarter {
                                    1 => (ph - 1 - fy, fx),
                                    2 => (pw - 1 - fx, ph - 1 - fy),
                                    3 => (fy, pw - 1 - fx),
                                    _ => (fx, fy),
                                };
                                assert_eq!(
                                    plane_get(&dst, p, dx, dy),
                                    (p * 80 + sy * pw + sx) as u8,
                                    "q={quarter} f={flip:?} plane {p} src({sx},{sy}) -> dst({dx},{dy})"
                                );
                            }
                        }
                    }
                }
            }
        }
        // A plane larger than 1920×1080 takes the multi-threaded path; GRAY8 keeps it one plane.
        let (w, h) = (2000u32, 1100u32);
        let o = Orientation {
            quarter: 1,
            flip: Flip::Mirror,
        };
        let mut big = Video::new(Pixel::GRAY8, w, h);
        let stride = big.stride(0);
        for y in 0..h as usize {
            for x in 0..w as usize {
                big.data_mut(0)[y * stride + x] = ((x * 7 + y * 13) % 251) as u8;
            }
        }
        let turned = xform.apply(o, &big).unwrap().unwrap();
        assert_eq!((turned.width(), turned.height()), (h, w));
        let (pw, ph) = (w as usize, h as usize);
        for sy in 0..ph {
            for sx in 0..pw {
                // Forward reference: mirror, then rotate 90° clockwise.
                let fx = pw - 1 - sx;
                let (dx, dy) = (ph - 1 - sy, fx);
                assert_eq!(
                    plane_get(&turned, 0, dx, dy),
                    ((sx * 7 + sy * 13) % 251) as u8,
                    "big plane src({sx},{sy}) -> dst({dx},{dy})"
                );
            }
        }
        // Identity keeps the frame as is, and a full-range JPEG keeps its format when turned.
        let jpeg_frame = Video::new(Pixel::YUVJ420P, 4, 2);
        assert!(
            xform
                .apply(Orientation::default(), &jpeg_frame)
                .unwrap()
                .is_none()
        );
        let o = Orientation {
            quarter: 1,
            flip: Flip::None,
        };
        let t = xform.apply(o, &jpeg_frame).unwrap().unwrap();
        assert_eq!((t.format(), t.width(), t.height()), (Pixel::YUVJ420P, 2, 4));
        // A packed format is converted to YUV420P first and still turned.
        let t = xform
            .apply(o, &solid_rgb(4, 2, [10, 20, 30]))
            .unwrap()
            .unwrap();
        assert_eq!((t.format(), t.width(), t.height()), (Pixel::YUV420P, 2, 4));
    }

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
                    (&mut Background::new(), Shot::default()),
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
                (&mut Background::new(), Shot::default()),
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
                (&mut Background::new(), Shot::default()),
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
    fn blur_reaches_the_window_and_the_virtual_camera() {
        let (w, h) = (640usize, 360usize);
        let mut src = Video::new(Pixel::YUV420P, w as u32, h as u32);
        src.data_mut(1).fill(128);
        src.data_mut(2).fill(128);
        for (i, pixel) in src.data_mut(0).iter_mut().enumerate() {
            *pixel = [60, 180][i / 2 % 2];
        }
        let mut background = Background::new();
        for on in [false, true] {
            background.sync(on);
            let mut frame = VideoOut::idle_frame(w as u32, h as u32);
            let mut yuyv = vec![0u8; w * h * 2];
            let out = YuyvOut {
                width: w as u32,
                height: h as u32,
                buf: &mut yuyv,
            };
            // Nobody is there, so not one stripe may be left.
            Renderer::default()
                .render(
                    &src,
                    None,
                    (&mut background, Shot::default()),
                    None,
                    Some(&mut frame),
                    Some(out),
                )
                .unwrap();
            let luma: Vec<u8> = yuyv.iter().step_by(2).copied().collect();
            let camera = luma.windows(2).map(|p| p[0].abs_diff(p[1])).max();
            let window = frame.pixels.windows(2);
            let window = window.map(|p| (p[0] as u8).abs_diff(p[1] as u8)).max();
            // The stripes are 120 apart.
            assert_eq!((camera > Some(30), window > Some(30)), (!on, !on));
        }
    }

    #[test]
    fn framing_view_crops_the_picture_into_the_outputs() {
        // A 32x16 picture with a dark left half and a bright right half, into a 16x8 output.
        let mut src = Video::new(Pixel::YUV420P, 32, 16);
        let stride = src.stride(0);
        for y in 0..16 {
            for x in 0..32 {
                src.data_mut(0)[y * stride + x] = if x < 16 { 40 } else { 200 };
            }
        }
        src.data_mut(1).fill(128);
        src.data_mut(2).fill(128);
        let luma = |view: Rect| {
            let mut yuyv = vec![0u8; 16 * 8 * 2];
            let out = YuyvOut {
                width: 16,
                height: 8,
                buf: &mut yuyv,
            };
            Renderer::default()
                .render(
                    &src,
                    None,
                    (&mut Background::new(), Shot::default()),
                    Some(view),
                    None,
                    Some(out),
                )
                .unwrap();
            yuyv.iter().step_by(2).copied().collect::<Vec<u8>>()
        };
        let view = |x: f32, y: f32, w: f32| Rect {
            x,
            y,
            w,
            h: w / 2.0,
        };
        // The whole picture keeps both halves.
        let whole = luma(view(0.0, 0.0, 32.0));
        assert!(
            whole[4 * 16 + 2] < 60 && whole[4 * 16 + 13] > 180,
            "{whole:?}"
        );
        // The right half, twice enlarged, fills the output with the bright side.
        let right = luma(view(16.0, 4.0, 16.0));
        assert!(right.iter().all(|&y| y > 180), "{right:?}");
        // A view reaching past the right edge shows the picture, then black where there is none.
        let past = luma(view(24.0, 4.0, 16.0));
        let row = &past[4 * 16..5 * 16];
        assert!(row[..8].iter().all(|&y| y > 180), "{row:?}");
        assert!(row[8..].iter().all(|&y| y == BLACK_YUYV[0]), "{row:?}");
    }

    #[test]
    fn framing_view_tells_the_name_tag_where_the_whole_picture_went() {
        // Planar, as the phone sends it: other formats are shown whole.
        let src = Video::new(Pixel::YUV420P, 32, 16);
        // Into a 16x8 output.
        let placed = |view: Rect| {
            let (_, _, at) = Renderer::layout(&src, Some(view), 16, 8);
            (at.x, at.y, at.w, at.h, (at.ox, at.oy, at.tw, at.th))
        };
        // The whole picture, halved into the output.
        assert_eq!(
            placed(Rect {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 16.0
            }),
            (0.0, 0.0, 16.0, 8.0, (0, 0, 16, 8))
        );
        // The right half's middle at full size: the whole picture reaches past the output.
        assert_eq!(
            placed(Rect {
                x: 16.0,
                y: 4.0,
                w: 16.0,
                h: 8.0
            }),
            (-16.0, -4.0, 32.0, 16.0, (0, 0, 16, 8))
        );
        // Past the right edge, only the left half of the output has picture.
        assert_eq!(
            placed(Rect {
                x: 24.0,
                y: 4.0,
                w: 16.0,
                h: 8.0
            }),
            (-24.0, -4.0, 32.0, 16.0, (0, 0, 8, 8))
        );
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
                (&mut Background::new(), Shot::default()),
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

    /// A yellow lid over a darker socket, with the eye between them, and nothing else that moves,
    /// at every shape and size a camera has.
    #[test]
    fn cover_draws_the_shut_lid() {
        for (width, height) in [(320u32, 240u32), (641, 361), (720, 1280), (3840, 2160)] {
            let cover = Cover::new(width, height);
            let (w, h) = (width as usize, height as usize);
            let at = |x: f32, y: f32| {
                let (x, y) = ((x * w as f32) as usize, (y * h as f32) as usize);
                cover.yuyv[(y * w + x) * 2]
            };
            let lid = at(0.02, 0.02);
            assert!(lid > 160, "{width}x{height}: the lid is {lid}");
            for (x, y) in [(0.98, 0.02), (0.02, 0.5), (0.98, 0.5), (0.5, 0.6)] {
                let there = at(x, y);
                assert_eq!(there, lid, "{width}x{height}: the lid at {x},{y}");
            }
            let socket = at(0.02, 0.98);
            assert_eq!(at(0.98, 0.98), socket, "{width}x{height}: both ends");
            assert!((100..lid - 8).contains(&socket), "the socket is {socket}");
            assert!(at(0.5, 0.815) < 60, "{width}x{height}: no eye");
            let ink = (0..w).any(|x| cover.yuyv[(h * 2 / 5 * w + x) * 2] < 60);
            assert!(ink, "{width}x{height}: no word on the lid");
        }
        for (width, height) in [(2, 2), (3, 5), (5, 3), (7, 2), (2, 720)] {
            let cover = Cover::new(width, height);
            let slate = cover.yuyv.starts_with(&crate::sink::IDLE_YUYV);
            assert!(!slate, "{width}x{height}: the lid is not drawn");
        }
    }

    #[test]
    fn cover_that_cannot_be_drawn_is_the_idle_slate() {
        let blank = Cover::blank(640, 360);
        assert_eq!(blank.yuyv.len(), 640 * 360 * 2);
        for pair in blank.yuyv.as_chunks::<4>().0 {
            assert_eq!(pair, &crate::sink::IDLE_YUYV);
        }
    }

    fn jpeg(picture: &Video) -> Vec<u8> {
        let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::MJPEG).unwrap();
        let mut encoder = ffmpeg::codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()
            .unwrap();
        encoder.set_width(picture.width());
        encoder.set_height(picture.height());
        encoder.set_format(picture.format());
        encoder.set_time_base((1, 25));
        let mut encoder = encoder.open().unwrap();
        encoder.send_frame(picture).unwrap();
        encoder.send_eof().unwrap();
        let mut packet = ffmpeg::Packet::empty();
        encoder.receive_packet(&mut packet).unwrap();
        packet.data().unwrap().to_vec()
    }

    #[test]
    fn jpeg_gives_the_same_picture_as_ffmpeg() {
        for format in [Pixel::YUVJ420P, Pixel::YUVJ422P, Pixel::YUVJ444P] {
            // An odd size: the last chroma column and row cover half a sample.
            let mut picture = Video::new(format, 99, 57);
            for p in 0..3 {
                let (stride, width) = (picture.stride(p), picture.plane_width(p) as usize);
                for (y, row) in picture.data_mut(p).chunks_mut(stride).enumerate() {
                    for (x, px) in row[..width].iter_mut().enumerate() {
                        *px = (40 + 60 * p + x + 2 * y) as u8;
                    }
                }
            }
            let data = jpeg(&picture);
            let got = Jpeg::decode(&data).unwrap();
            let want = Decoder::new(ffmpeg::codec::Id::MJPEG, false)
                .and_then(|mut d| d.decode(&data, None))
                .unwrap()
                .unwrap();
            assert_eq!(
                (got.format(), got.width(), got.height()),
                (want.format(), 99, 57)
            );
            for p in 0..3 {
                let width = want.plane_width(p) as usize;
                for y in 0..want.plane_height(p) as usize {
                    let got = &got.data(p)[y * got.stride(p)..][..width];
                    let want = &want.data(p)[y * want.stride(p)..][..width];
                    for (x, (g, w)) in got.iter().zip(want).enumerate() {
                        assert!(g.abs_diff(*w) <= 2, "{format:?} plane {p} {x},{y}: {g} {w}");
                    }
                }
            }
        }
    }

    #[test]
    fn jpeg_refuses_damaged_and_oversized_pictures() {
        assert!(Jpeg::decode(b"not a jpeg").is_err(), "garbage");
        let small = jpeg(&Video::new(Pixel::YUVJ420P, 16, 8));
        assert!(Jpeg::decode(&small).is_ok());
        assert!(Jpeg::decode(&small[..small.len() / 2]).is_err(), "cut");
        // An Adobe segment whose last byte is 0 says that the three planes are RGB.
        let adobe = b"\xff\xee\x00\x0eAdobe\x00\x64\x00\x00\x00\x00\x00";
        let rgb = [&small[..2], adobe, &small[2..]].concat();
        let error = Jpeg::decode(&rgb).err().unwrap();
        assert!(error.contains("colours"), "{error}");
        for (width, height) in [(MAX_FRAME_DIM as u32 + 2, 8), (8, MAX_FRAME_DIM as u32 + 2)] {
            let big = jpeg(&Video::new(Pixel::YUVJ420P, width, height));
            assert!(Jpeg::decode(&big).is_err(), "{width}x{height}");
        }
    }

    // The limits belong to every FFmpeg decoder. JPEG is the one codec whose encoder every FFmpeg has.
    #[test]
    fn decoder_keeps_frames_within_max_frame_dim() {
        let blank = |width, height| jpeg(&Video::new(Pixel::YUVJ420P, width, height));
        let mut decoder = Decoder::new(ffmpeg::codec::Id::MJPEG, false).unwrap();
        let frame = decoder.decode(&blank(16, 8), Some(1234));
        let frame = frame.unwrap().expect("decodes");
        assert_eq!(frame.pts(), Some(1234), "a picture keeps its time");
        assert_eq!((frame.width(), frame.height()), (16, 8));

        let wide = blank(MAX_FRAME_DIM as u32 + 2, 8);
        assert!(
            decoder.decode(&wide, None).unwrap().is_none(),
            "too wide dropped"
        );

        assert!(
            decoder.decode(&blank(4200, 4200), None).is_err(),
            "frame over MAX_FRAME_DIM squared refused before allocation"
        );
    }

    // The picture is a grey 16x16 one from x264, because not every FFmpeg can encode H.264.
    #[test]
    fn usb_picture_returns_after_a_stall() {
        const CONFIG: &[u8] = b"\0\0\0\x01\x67\x42\xc0\x0a\xda\x7b\x01\x10\x00\x00\x03\x00\x10\x00\x00\x07\x80\xf1\x22\x6a\0\0\0\x01\x68\xce\x0f\xc8";
        const KEY: &[u8] = b"\0\0\0\x01\x65\x88\x84\x3a\x26\x28\x0e";
        const NEXT: &[u8] = b"\0\0\0\x01\x41\x9a\x20\x6a\x50";
        for (version, config, key) in [("3.3.4", 1 << 63, 1 << 62), ("5.0.1", 1 << 62, 1 << 61)] {
            let shared = Arc::new(Shared::new("tok".into(), None));
            let mut video = crate::fast::Video::new(version);
            let mut send = |head: u64, data: &[u8]| {
                if let Some(packet) = video.packet(head, data.to_vec()) {
                    shared.push(packet);
                }
            };
            // Nobody takes the packets, so the queue overflows and the stream's start is lost.
            send(config, CONFIG);
            send(key, KEY);
            for at in 1..60 {
                send(at, NEXT);
            }
            send(60 | key, KEY);
            let slot = Arc::new(Slot::default());
            {
                let (shared, slot) = (shared.clone(), slot.clone());
                thread::spawn(move || decode_loop(shared, slot));
            }
            let picture = slot.take(Duration::from_secs(5));
            let picture = picture.unwrap_or_else(|| panic!("scrcpy {version}: no picture"));
            assert_eq!(picture.frame.pts(), Some(60), "scrcpy {version}");
        }
    }

    #[test]
    fn only_a_long_stall_covers_the_picture_and_it_never_blinks() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut stall = Stall::default();
        assert!(!stall.covers(None, at(0), Stall::FROZEN), "no picture yet");
        for gap in [33, 200, 450] {
            assert!(
                !stall.covers(Some(at(1000)), at(1000 + gap), Stall::FROZEN),
                "{gap} ms"
            );
        }
        assert_eq!(
            Stall::wait(Some(at(1000)), at(1450), Stall::FROZEN).as_millis(),
            30
        );
        assert!(stall.covers(Some(at(1000)), at(1480), Stall::FROZEN));
        assert!(
            stall.covers(Some(at(1500)), at(1500), Stall::FROZEN),
            "one picture does not uncover at once"
        );
        assert!(
            stall.covers(Some(at(1900)), at(1900), Stall::FROZEN),
            "it steadies at once"
        );
        assert!(stall.covers(Some(at(2060)), at(2070), Stall::FROZEN));
        assert!(!stall.covers(Some(at(2090)), at(2090), Stall::FROZEN));
        assert!(
            !stall.covers(Some(at(2100)), at(2130), Stall::FROZEN),
            "and it stays away"
        );
        assert!(stall.covers(Some(at(2100)), at(3000), Stall::FROZEN));
        assert!(
            !stall.covers(None, at(3010), Stall::FROZEN),
            "a lost phone ends the stall"
        );
        // The computer was busy, and the next picture was already there when it looked again.
        assert!(!stall.covers(Some(at(4000)), at(4000), Stall::FROZEN));
        assert!(stall.covers(Some(at(4500)), at(4500), Stall::FROZEN));
        assert!(!stall.lasts(at(4500)));
    }

    #[test]
    fn pictures_that_slip_through_a_long_break_do_not_end_it() {
        let start = Instant::now();
        // The camera stops after a second, `gap` ms lie between the pictures that still come, and
        // from `back` ms on it runs again. Whether the cover ever went away, and whether it lasted.
        let play = |gap: u64, back: u64, end: u64| {
            let mut stall = Stall::default();
            let (mut last, mut covered, mut lifted, mut lasted) = (0, false, false, false);
            for ms in (0..end).step_by(20) {
                let step = if (1000..back).contains(&ms) { gap } else { 20 };
                if ms - last >= step {
                    last = ms;
                }
                let at = |ms: u64| start + Duration::from_millis(ms);
                let covers = stall.covers(Some(at(last)), at(ms), Stall::FROZEN);
                lifted |= covered && !covers;
                covered |= covers;
                lasted |= covers && stall.lasts(at(ms));
            }
            (covered, lifted, lasted)
        };
        for gap in [500, 900, 1300, 1900, 5000] {
            assert_eq!(play(gap, 6000, 6000), (true, false, true), "every {gap} ms");
        }
        for back in [1500, 1900, 2900] {
            let hiccup = play(5000, back, back + 1000);
            assert_eq!(hiccup, (true, true, false), "a hiccup until {back} ms");
        }
    }

    /// Whether an open lid stays open through a pause of the picture this long, `during` which things
    /// happen on the phone.
    fn stays_open(
        fast: Fast,
        pause: Duration,
        before: impl Fn(&Shared, u64),
        during: impl Fn(&Shared, u64),
    ) -> bool {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        let page = shared.connect(Link::Usb);
        shared.set_fast(fast);
        let mut out = VideoOut::new(&shared, None, false);
        shared.set_lid(Lid::Open);
        before(&shared, page);
        out.sync_veil(&shared, Instant::now().checked_sub(pause), true, &|| {});
        during(&shared, page);
        // Nobody looked during the pause, so all there is to see is that the last picture is old.
        out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
        out.stall = Stall::default();
        out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
        assert_eq!(shared.covered(), shared.lid() != Lid::Open);
        !shared.covered()
    }

    #[test]
    fn a_locked_phone_comes_back_covered_however_short_the_lock_was() {
        let lock = |shared: &Shared, page| shared.set_away(page, true);
        let look = |shared: &Shared, page| {
            shared.set_away(page, true);
            shared.set_away(page, false);
        };
        let change = |shared: &Shared, _| shared.change_camera();
        let nothing = |_: &Shared, _| {};
        let short = Duration::from_millis(250);
        let hiccup = Duration::from_millis(380);
        for fast in [Fast::Off, Fast::On] {
            assert!(stays_open(fast.clone(), hiccup, nothing, nothing));
            assert!(stays_open(fast.clone(), hiccup, change, nothing));
            assert!(!stays_open(fast.clone(), short, nothing, lock), "{fast:?}");
            assert!(!stays_open(fast.clone(), short, nothing, look), "{fast:?}");
            // 60 fps, 30 fps or another lens right before the lock is no excuse, and neither is one
            // that the locked phone tells of only now.
            let late = |shared: &Shared, page| {
                lock(shared, page);
                change(shared, page);
            };
            assert!(!stays_open(fast.clone(), short, change, look), "{fast:?}");
            assert!(!stays_open(fast.clone(), short, nothing, late), "{fast:?}");
        }
        let gone = |shared: &Shared, page| shared.disconnect(page);
        assert!(!stays_open(Fast::On, short, nothing, gone), "no page");
        let again = |shared: &Shared, page| {
            shared.disconnect(page);
            shared.connect(Link::Usb);
        };
        assert!(!stays_open(Fast::On, short, nothing, again), "a new page");
        // Another lens for the USB camera, from the phone that is back.
        let back = |shared: &Shared, page| {
            look(shared, page);
            change(shared, page);
        };
        assert!(stays_open(Fast::On, short, back, nothing));
    }

    #[test]
    fn a_long_break_shuts_the_lid_even_if_nobody_said_why() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        shared.connect(Link::Wifi);
        shared.set_lid(Lid::Open);
        let mut out = VideoOut::new(&shared, None, false);
        let ago = |ms| Instant::now().checked_sub(Duration::from_millis(ms));
        out.sync_veil(&shared, ago(1500), false, &|| {});
        assert_eq!(shared.lid(), Lid::Open, "a hiccup so far");
        out.stall.broke = ago(2100);
        // One picture came in between, so the last one is not old.
        out.sync_veil(&shared, ago(600), false, &|| {});
        assert_eq!(shared.lid(), Lid::Shut);
    }

    #[test]
    fn a_usb_camera_that_returns_by_itself_stays_covered() {
        for restarts in [false, true] {
            let shared = Shared::new("tok".into(), None);
            shared.start_covered();
            shared.connect(Link::Usb);
            shared.want_fast(true);
            shared.set_fast(Fast::On);
            shared.set_lid(Lid::Open);
            let mut out = VideoOut::new(&shared, None, false);
            out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
            assert!(!out.veiled);
            let old = Instant::now().checked_sub(Duration::from_millis(2100));
            out.sync_veil(&shared, old, false, &|| {});
            shared.set_fast(Fast::Starting);
            if restarts {
                out.restarts = shared.lose_picture();
                out.clear_idle(&shared);
                out.sync_veil(&shared, None, false, &|| {});
            }
            shared.set_fast(Fast::On);
            for _ in 0..3 {
                out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
                assert!(out.veiled && shared.covered(), "restarts: {restarts}");
                assert_eq!(shared.lid(), Lid::Shut);
            }
        }
    }

    #[test]
    fn under_a_shut_lid_only_the_blur_asks_for_one_more_picture() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        shared.connect(Link::Wifi);
        shared.set_lid(Lid::Shut);
        let mut out = VideoOut::new(&shared, None, true);
        out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
        assert!(!out.unseen(&shared), "the window has no picture yet");
        shared.set_frame(Some(Arc::new(VideoOut::idle_frame(4, 4))));
        assert!(out.unseen(&shared));
        out.background.sync(true);
        assert!(!out.unseen(&shared), "the last one is sharp");
        out.blurred = true;
        assert!(out.unseen(&shared));
        shared.set_lid(Lid::Peek);
        assert!(!out.unseen(&shared), "somebody looks");
    }

    #[test]
    fn only_a_new_picture_takes_the_place_of_the_cover() {
        let shared = Shared::new("tok".into(), None);
        shared.connect(Link::Wifi);
        let mut out = VideoOut::new(&shared, None, false);
        let frozen = Instant::now().checked_sub(Stall::FROZEN);
        out.sync_veil(&shared, frozen, false, &|| {});
        assert!(shared.covered());
        // The time the cover stays at least is over, and the only picture since then came during it.
        out.stall = Stall::default();
        let last = Some(Instant::now());
        out.sync_veil(&shared, last, false, &|| {});
        assert!(shared.covered(), "the cover is still in the camera");
        out.sync_veil(&shared, last, true, &|| {});
        assert!(!shared.covered());
    }

    #[test]
    fn a_restarted_camera_comes_back_on_air_only_in_time() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        shared.connect(Link::Wifi);
        let mut out = VideoOut::new(&shared, None, false);
        for (ago, lid) in [(2, Lid::Open), (9, Lid::Shut)] {
            shared.set_lid(Lid::Open);
            shared.change_camera();
            out.restarts = shared.lose_picture();
            out.sync_veil(&shared, None, false, &|| {});
            assert!(shared.covered(), "others see the cover meanwhile");
            assert_eq!(shared.lid(), Lid::Open);
            shared.camera_changed_ago(Duration::from_secs(ago));
            out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
            assert_eq!(shared.lid(), lid, "after {ago} s");
            assert!(!shared.lose_picture(), "the next pause is a loss");
            shared.set_lid(lid);
            assert_eq!(out.veiled, lid != Lid::Open);
        }
    }

    #[test]
    fn a_quick_change_of_camera_does_not_excuse_a_later_loss() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        shared.connect(Link::Wifi);
        shared.set_lid(Lid::Open);
        let mut out = VideoOut::new(&shared, None, false);
        shared.change_camera();
        out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
        assert!(
            shared.lose_picture(),
            "the old camera still sent that picture"
        );
        // The new camera came before the cover would.
        shared.camera_changed_ago(Duration::from_secs(2));
        out.sync_veil(&shared, Some(Instant::now()), true, &|| {});
        assert!(!shared.covered());
        assert!(!shared.lose_picture());
        assert_eq!(shared.lid(), Lid::Shut);
    }
}
