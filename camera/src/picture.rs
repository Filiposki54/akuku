//! Turns Akuku's YUY2 frames into the picture a video app asked for: its size, with the
//! frame fitted inside it unstretched, in its pixel format.

use crate::frame::Yuy2;

/// The pixel formats the camera offers. Chrome and WebRTC (Firefox, Discord) prefer I420,
/// DirectShow's own filters and ffmpeg take YUY2 first, OpenCV and older apps ask for RGB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pixels {
    Yuy2,
    I420,
    Nv12,
    Rgb24,
    Rgb32,
}

impl Pixels {
    /// In the order the camera lists them. YUY2 stays first, as before.
    pub const ALL: [Pixels; 5] = [
        Pixels::Yuy2,
        Pixels::I420,
        Pixels::Nv12,
        Pixels::Rgb24,
        Pixels::Rgb32,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Pixels::Yuy2 => "YUY2",
            Pixels::I420 => "I420",
            Pixels::Nv12 => "NV12",
            Pixels::Rgb24 => "RGB24",
            Pixels::Rgb32 => "RGB32",
        }
    }

    /// `biCompression`: the FOURCC, or `BI_RGB` (0) for RGB.
    pub fn compression(self) -> u32 {
        match self {
            Pixels::Rgb24 | Pixels::Rgb32 => 0,
            other => {
                u32::from_le_bytes(other.name().as_bytes()[..4].try_into().unwrap_or_default())
            }
        }
    }

    pub fn bits(self) -> u16 {
        match self {
            Pixels::Yuy2 => 16,
            Pixels::I420 | Pixels::Nv12 => 12,
            Pixels::Rgb24 => 24,
            Pixels::Rgb32 => 32,
        }
    }

    pub fn is_rgb(self) -> bool {
        matches!(self, Pixels::Rgb24 | Pixels::Rgb32)
    }

    /// Whether a picture of this size can be sent. Every format is made from a YUY2 picture,
    /// which needs whole pixel pairs, and 4:2:0 also needs whole pairs of rows.
    pub fn allows(self, width: u32, height: u32) -> bool {
        width.is_multiple_of(2)
            && (height.is_multiple_of(2) || !matches!(self, Pixels::I420 | Pixels::Nv12))
    }

    /// Bytes in one frame. RGB rows are padded to 4 bytes, as bitmaps are.
    pub fn frame_size(self, width: u32, height: u32) -> usize {
        let (w, h) = (width as usize, height as usize);
        match self {
            Pixels::Yuy2 => w * h * 2,
            Pixels::I420 | Pixels::Nv12 => w * h + 2 * (w / 2) * (h / 2),
            Pixels::Rgb24 => (w * 3).next_multiple_of(4) * h,
            Pixels::Rgb32 => w * h * 4,
        }
    }

    /// Writes a `width`×`height` YUY2 picture into `out` in this format. RGB rows go
    /// bottom-up, which is what a positive `biHeight` means; YUV rows go top-down.
    pub fn convert(self, yuy2: &[u8], width: usize, height: usize, out: &mut [u8]) {
        let rows = || yuy2.chunks_exact(width * 2).take(height);
        match self {
            Pixels::Yuy2 => out[..width * height * 2].copy_from_slice(&yuy2[..width * height * 2]),
            Pixels::I420 | Pixels::Nv12 => {
                let (luma, chroma) = out[..self.frame_size(width as u32, height as u32)]
                    .split_at_mut(width * height);
                for (src, dst) in rows().zip(luma.chunks_exact_mut(width)) {
                    for (px, y) in src.as_chunks::<2>().0.iter().zip(dst) {
                        *y = px[0];
                    }
                }
                let half = width / 2;
                let chroma_rows = yuy2.chunks_exact(width * 4).take(height / 2);
                let averaged = chroma_rows.map(|pair| {
                    let (top, bottom) = pair.split_at(width * 2);
                    let mean = |a: u8, b: u8| (a as u16 + b as u16).div_ceil(2) as u8;
                    top.as_chunks::<4>()
                        .0
                        .iter()
                        .zip(bottom.as_chunks::<4>().0)
                        .map(move |(a, b)| (mean(a[1], b[1]), mean(a[3], b[3])))
                });
                if self == Pixels::I420 {
                    let (u_plane, v_plane) = chroma.split_at_mut(half * (height / 2));
                    let planes = u_plane
                        .chunks_exact_mut(half)
                        .zip(v_plane.chunks_exact_mut(half));
                    for (row, (us, vs)) in averaged.zip(planes) {
                        for ((u, v), (du, dv)) in row.zip(us.iter_mut().zip(vs.iter_mut())) {
                            (*du, *dv) = (u, v);
                        }
                    }
                } else {
                    for (row, dst) in averaged.zip(chroma.chunks_exact_mut(half * 2)) {
                        for ((u, v), uv) in row.zip(dst.as_chunks_mut::<2>().0) {
                            *uv = [u, v];
                        }
                    }
                }
            }
            Pixels::Rgb24 | Pixels::Rgb32 => {
                let bpp = if self == Pixels::Rgb24 { 3 } else { 4 };
                let stride = self.frame_size(width as u32, 1);
                for (src, dst) in rows().zip(out[..stride * height].chunks_exact_mut(stride).rev())
                {
                    for (yuyv, rgb) in src
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(dst.chunks_exact_mut(bpp * 2))
                    {
                        let (u, v) = (yuyv[1], yuyv[3]);
                        Rgb::from_yuv(yuyv[0], u, v).write(&mut rgb[..bpp]);
                        Rgb::from_yuv(yuyv[2], u, v).write(&mut rgb[bpp..]);
                    }
                }
            }
        }
    }
}

impl Pixels {
    /// Red, green and blue of pixel (`x`, `y`), counted from the top, in a frame of this format.
    pub fn rgb_at(self, frame: &[u8], width: usize, height: usize, x: usize, y: usize) -> [u8; 3] {
        let (w, h) = (width, height);
        let (luma, u, v) = match self {
            Pixels::Rgb24 | Pixels::Rgb32 => {
                let bpp = if self == Pixels::Rgb24 { 3 } else { 4 };
                let at = (h - 1 - y) * self.frame_size(w as u32, 1) + x * bpp;
                return [frame[at + 2], frame[at + 1], frame[at]];
            }
            Pixels::Yuy2 => {
                let pair = (y * w + (x & !1)) * 2;
                (frame[(y * w + x) * 2], frame[pair + 1], frame[pair + 3])
            }
            Pixels::I420 => {
                let c = (y / 2) * (w / 2) + x / 2;
                (
                    frame[y * w + x],
                    frame[w * h + c],
                    frame[w * h + (w / 2) * (h / 2) + c],
                )
            }
            Pixels::Nv12 => {
                let c = w * h + (y / 2) * w + (x & !1);
                (frame[y * w + x], frame[c], frame[c + 1])
            }
        };
        Rgb::from_yuv(luma, u, v).0
    }
}

/// Red, green, blue from a BT.601 limited-range colour, the range Akuku writes.
struct Rgb([u8; 3]);

impl Rgb {
    fn from_yuv(y: u8, u: u8, v: u8) -> Rgb {
        let c = 298 * (y as i32 - 16);
        let (d, e) = (u as i32 - 128, v as i32 - 128);
        let clip = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
        Rgb([
            clip(c + 409 * e),
            clip(c - 100 * d - 208 * e),
            clip(c + 516 * d),
        ])
    }

    /// Bitmap byte order: blue, green, red, then 255 for RGB32's unused byte.
    fn write(&self, out: &mut [u8]) {
        let [r, g, b] = self.0;
        out[..3].copy_from_slice(&[b, g, r]);
        if let Some(x) = out.get_mut(3) {
            *x = 255;
        }
    }
}

/// Fits a picture inside another of a different shape, keeping its proportions, with black
/// bars where they differ. A 16:9 frame asked for at 640×480 gets bars above and below.
pub struct Fit;

impl Fit {
    /// The area of the `dw`×`dh` output that the `sw`×`sh` source fills: x, y, width, height.
    /// x and width stay even so YUY2 pixel pairs line up.
    pub fn area(sw: usize, sh: usize, dw: usize, dh: usize) -> (usize, usize, usize, usize) {
        if sw == 0 || sh == 0 || sw * dh == dw * sh {
            return (0, 0, dw, dh);
        }
        if sw * dh > dw * sh {
            let h = (dw * sh / sw).clamp(1, dh);
            (0, (dh - h) / 2, dw, h)
        } else {
            let w = ((dh * sw / sh) & !1).clamp(2, dw);
            (((dw - w) / 2) & !1, 0, w, dh)
        }
    }

    /// Scales `src` (YUY2, `sw`×`sh`) into `out` (YUY2, `dw`×`dh`).
    pub fn scale(src: &[u8], sw: usize, sh: usize, out: &mut [u8], dw: usize, dh: usize) {
        let out = &mut out[..dw * dh * 2];
        let (x, y, w, h) = Self::area(sw, sh, dw, dh);
        if (x, y, w, h) == (0, 0, sw, sh) {
            out.copy_from_slice(&src[..dw * dh * 2]);
            return;
        }
        if (w, h) != (dw, dh) {
            Yuy2::fill_black(out);
        }
        let xmap: Vec<usize> = (0..w / 2).map(|i| (i * 2 * sw / w) & !1).collect();
        for (row, line) in out.chunks_exact_mut(dw * 2).skip(y).take(h).enumerate() {
            let src_row = &src[(row * sh / h) * sw * 2..][..sw * 2];
            let line = &mut line[x * 2..(x + w) * 2];
            for (px, &sx) in line.as_chunks_mut::<4>().0.iter_mut().zip(&xmap) {
                px.copy_from_slice(&src_row[sx * 2..sx * 2 + 4]);
            }
        }
    }
}

/// What the camera shows while Akuku is not running: the name and what to do, so the
/// camera never looks broken or blank.
pub struct Placeholder;

impl Placeholder {
    const BACKGROUND: [u8; 3] = [40, 136, 124];
    const TEXT: u8 = 235;
    const TITLE: &str = "AKUKU";
    const HINT: &str = "OPEN AKUKU TO SHOW YOUR PHONE";

    /// Draws the placeholder as a `width`×`height` YUY2 picture.
    pub fn draw(out: &mut [u8], width: usize, height: usize) {
        let [y, u, v] = Self::BACKGROUND;
        for px in out[..width * height * 2].as_chunks_mut::<4>().0 {
            *px = [y, u, y, v];
        }
        let title = Self::unit(width, height, Self::TITLE, 7);
        let hint = Self::unit(width, height, Self::HINT, 28);
        let block = 7 * title + 4 * title + 7 * hint;
        let top = height.saturating_sub(block) / 2;
        Self::text(out, width, height, Self::TITLE, title, top);
        Self::text(out, width, height, Self::HINT, hint, top + 11 * title);
    }

    /// The size of one font pixel: the text spans at most 80% of the width, and a capital
    /// is about `height / lines` tall.
    fn unit(width: usize, height: usize, text: &str, lines: usize) -> usize {
        let columns = text.len() * 6 - 1;
        (width * 4 / 5 / columns).min(height / lines / 7).max(1)
    }

    fn text(out: &mut [u8], width: usize, height: usize, text: &str, unit: usize, top: usize) {
        let span = (text.len() * 6 - 1) * unit;
        let left = width.saturating_sub(span) / 2;
        for (i, ch) in text.bytes().enumerate() {
            let rows = Font::glyph(ch);
            for (gy, bits) in rows.iter().enumerate() {
                for gx in 0..5 {
                    if bits & (0b10000 >> gx) == 0 {
                        continue;
                    }
                    let x0 = left + (i * 6 + gx) * unit;
                    let y0 = top + gy * unit;
                    for py in y0..(y0 + unit).min(height) {
                        for px in x0..(x0 + unit).min(width) {
                            let at = (py * width + px) * 2;
                            out[at] = Self::TEXT;
                            out[(at & !3) + 1] = 128;
                            out[(at & !3) + 3] = 128;
                        }
                    }
                }
            }
        }
    }
}

/// A 5×7 capital font, just the letters the placeholder uses.
struct Font;

impl Font {
    fn glyph(ch: u8) -> [u8; 7] {
        match ch {
            b'A' => [
                0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
            ],
            b'E' => [
                0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
            ],
            b'H' => [
                0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
            ],
            b'K' => [
                0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
            ],
            b'N' => [
                0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
            ],
            b'O' => [
                0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
            ],
            b'P' => [
                0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
            ],
            b'R' => [
                0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
            ],
            b'S' => [
                0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
            ],
            b'T' => [
                0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
            ],
            b'U' => [
                0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
            ],
            b'W' => [
                0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
            ],
            b'Y' => [
                0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
            ],
            _ => [0; 7],
        }
    }
}

/// A frame of four colour bars (white, red, green, blue) over a grey strip on the bottom
/// quarter, in YUY2. Tests and the CI feeder send it, so a reader can check colours,
/// orientation and proportions of what an app receives.
pub struct Bars;

impl Bars {
    /// Y, U, V of white, red, green, blue and the grey strip.
    pub const COLORS: [[u8; 3]; 5] = [
        [235, 128, 128],
        [81, 90, 240],
        [145, 54, 34],
        [41, 240, 110],
        [126, 128, 128],
    ];

    pub fn draw(width: usize, height: usize) -> Vec<u8> {
        let mut out = vec![0u8; width * height * 2];
        for (row, line) in out.chunks_exact_mut(width * 2).enumerate() {
            for (pair, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let bar = if row >= height * 3 / 4 {
                    4
                } else {
                    pair * 2 * 4 / width
                };
                let [y, u, v] = Self::COLORS[bar];
                *px = [y, u, y, v];
            }
        }
        out
    }
}

impl Bars {
    /// The size the CI feeder publishes.
    pub const SOURCE: (usize, usize) = (1280, 720);

    /// Checks that `frame`, as an app received it, shows the bars the feeder sends: the right
    /// colours in the right places, the grey strip at the bottom, and black bars where the
    /// picture's shape differs from 16:9.
    pub fn check(frame: &[u8], pixels: Pixels, width: usize, height: usize) -> Result<(), String> {
        let (sw, sh) = Self::SOURCE;
        let (ax, ay, aw, ah) = Fit::area(sw, sh, width, height);
        let expect = [
            [255, 255, 255],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [128, 128, 128],
        ];
        let mut spots: Vec<(usize, usize, [u8; 3], &str)> = (0..4)
            .map(|bar| {
                (
                    ax + aw * (2 * bar + 1) / 8,
                    ay + ah * 3 / 8,
                    expect[bar],
                    ["white", "red", "green", "blue"][bar],
                )
            })
            .collect();
        spots.push((ax + aw / 2, ay + ah * 7 / 8, expect[4], "grey strip"));
        if ay > 0 {
            spots.push((width / 2, ay / 2, [0, 0, 0], "black bar"));
        }
        if ax > 1 {
            spots.push((ax / 2, height / 2, [0, 0, 0], "black bar"));
        }
        for (x, y, want, what) in spots {
            let got = pixels.rgb_at(frame, width, height, x, y);
            if got.iter().zip(want).any(|(g, w)| g.abs_diff(w) > 24) {
                return Err(format!("{what} at {x},{y} is {got:?}, expected {want:?}"));
            }
        }
        Ok(())
    }
}

impl Placeholder {
    /// Checks that `frame` looks like the placeholder: the dark background with light text.
    pub fn check(frame: &[u8], pixels: Pixels, width: usize, height: usize) -> Result<(), String> {
        let (mut dark, mut light, mut total) = (0, 0, 0);
        for y in (0..height).step_by(2) {
            for x in (0..width).step_by(2) {
                let [r, g, b] = pixels.rgb_at(frame, width, height, x, y);
                let level = (r as u32 + g as u32 + b as u32) / 3;
                total += 1;
                if level < 60 {
                    dark += 1;
                } else if level > 200 {
                    light += 1;
                }
            }
        }
        if dark * 10 < total * 7 || light * 200 < total {
            return Err(format!(
                "{dark} dark and {light} light of {total} pixels, not the placeholder"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_match_the_bitmap_rules() {
        assert_eq!(Pixels::Yuy2.frame_size(640, 480), 640 * 480 * 2);
        assert_eq!(Pixels::I420.frame_size(640, 480), 640 * 480 * 3 / 2);
        assert_eq!(Pixels::Nv12.frame_size(1280, 720), 1280 * 720 * 3 / 2);
        assert_eq!(Pixels::Rgb24.frame_size(642, 2), 1928 * 2);
        assert_eq!(Pixels::Rgb32.frame_size(640, 480), 640 * 480 * 4);
        assert_eq!(Pixels::Yuy2.compression(), u32::from_le_bytes(*b"YUY2"));
        assert_eq!(Pixels::I420.compression(), u32::from_le_bytes(*b"I420"));
        assert_eq!(Pixels::Rgb24.compression(), 0);
        assert!(!Pixels::I420.allows(640, 361));
        assert!(Pixels::Yuy2.allows(640, 361));
        assert!(Pixels::Rgb24.allows(642, 361));
        assert!(!Pixels::Rgb24.allows(641, 360));
    }

    #[test]
    fn bars_convert_to_every_format_with_the_right_colours_and_orientation() {
        let (w, h) = (64, 32);
        let bars = Bars::draw(w, h);
        let expect = [
            [255, 255, 255],
            [255, 0, 0],
            [0, 255, 0],
            [0, 0, 255],
            [128, 128, 128],
        ];
        for p in Pixels::ALL {
            let mut out = vec![0u8; p.frame_size(w as u32, h as u32)];
            p.convert(&bars, w, h, &mut out);
            for (bar, want) in expect.iter().enumerate() {
                let (x, y) = if bar == 4 {
                    (w / 2, h - 2)
                } else {
                    (bar * w / 4 + 4, 4)
                };
                let got = p.rgb_at(&out, w, h, x, y);
                for (g, e) in got.iter().zip(want) {
                    assert!(
                        g.abs_diff(*e) <= 3,
                        "{} bar {bar}: got {got:?}, want {want:?}",
                        p.name()
                    );
                }
            }
        }
    }

    #[test]
    fn nv12_keeps_luma_and_averages_chroma_of_two_rows() {
        let yuy2 = [
            10, 100, 11, 200, 12, 102, 13, 202, 20, 110, 21, 210, 22, 112, 23, 212,
        ];
        let mut nv12 = [0u8; 12];
        Pixels::Nv12.convert(&yuy2, 4, 2, &mut nv12);
        assert_eq!(&nv12[..8], &[10, 11, 12, 13, 20, 21, 22, 23]);
        assert_eq!(&nv12[8..], &[105, 205, 107, 207]);
    }

    #[test]
    fn rgb24_rows_with_padding_stay_aligned() {
        let (w, h) = (6, 2);
        let bars = Bars::draw(w, h);
        let mut out = vec![7u8; Pixels::Rgb24.frame_size(w as u32, h as u32)];
        Pixels::Rgb24.convert(&bars, w, h, &mut out);
        assert_eq!(out.len(), 20 * 2);
        assert_eq!(&out[18..20], &[7, 7], "padding is left alone");
    }

    #[test]
    fn a_wide_frame_gets_bars_above_and_below_in_a_4_3_picture() {
        assert_eq!(Fit::area(1280, 720, 640, 480), (0, 60, 640, 360));
        assert_eq!(Fit::area(720, 1280, 1280, 720), (438, 0, 404, 720));
        assert_eq!(Fit::area(1280, 720, 1920, 1080), (0, 0, 1920, 1080));
        let src = Bars::draw(1280, 720);
        let mut out = vec![0u8; 640 * 480 * 2];
        Fit::scale(&src, 1280, 720, &mut out, 640, 480);
        assert_eq!(&out[..4], &Yuy2::BLACK, "top bar is black");
        assert_eq!(
            out[(100 * 640 + 8) * 2],
            235,
            "the picture starts below the bar, white on the left"
        );
        assert_eq!(
            out[(410 * 640 + 8) * 2],
            126,
            "the grey strip ends above the bottom bar"
        );
        assert_eq!(&out[(470 * 640) * 2..][..4], &Yuy2::BLACK);
    }

    #[test]
    fn same_size_is_a_plain_copy() {
        let src = Bars::draw(64, 36);
        let mut out = vec![0u8; src.len()];
        Fit::scale(&src, 64, 36, &mut out, 64, 36);
        assert_eq!(out, src);
    }

    #[test]
    fn placeholder_has_text_on_a_dark_background_at_any_size() {
        for (w, h) in [(1280, 720), (640, 480), (320, 240), (160, 120), (2, 2)] {
            let mut out = vec![0u8; w * h * 2];
            Placeholder::draw(&mut out, w, h);
            let luma: Vec<u8> = out.iter().step_by(2).copied().collect();
            let bright = luma.iter().filter(|&&y| y == Placeholder::TEXT).count();
            assert!(luma.iter().all(|&y| y == 40 || y == Placeholder::TEXT));
            if w >= 160 {
                assert!(
                    bright > luma.len() / 100 && bright < luma.len() / 4,
                    "{w}x{h}: {bright} text pixels"
                );
            }
        }
    }

    #[test]
    fn bars_check_passes_in_every_format_and_shape_and_catches_a_flip() {
        let (sw, sh) = Bars::SOURCE;
        let src = Bars::draw(sw, sh);
        for (w, h) in [
            (1280, 720),
            (640, 480),
            (320, 240),
            (1920, 1080),
            (640, 360),
        ] {
            let mut yuy2 = vec![0u8; w * h * 2];
            Fit::scale(&src, sw, sh, &mut yuy2, w, h);
            for p in Pixels::ALL {
                let mut out = vec![0u8; p.frame_size(w as u32, h as u32)];
                p.convert(&yuy2, w, h, &mut out);
                assert_eq!(Bars::check(&out, p, w, h), Ok(()), "{} {w}x{h}", p.name());
                assert!(Placeholder::check(&out, p, w, h).is_err());
            }
        }
        let (sw, sh) = Bars::SOURCE;
        let upside_down: Vec<u8> = src.chunks_exact(sw * 2).rev().flatten().copied().collect();
        assert!(Bars::check(&upside_down, Pixels::Yuy2, sw, sh).is_err());
    }

    #[test]
    fn placeholder_check_knows_the_placeholder() {
        for (w, h) in [(1280, 720), (640, 480), (320, 240)] {
            let mut yuy2 = vec![0u8; w * h * 2];
            Placeholder::draw(&mut yuy2, w, h);
            for p in Pixels::ALL {
                let mut out = vec![0u8; p.frame_size(w as u32, h as u32)];
                p.convert(&yuy2, w, h, &mut out);
                assert_eq!(
                    Placeholder::check(&out, p, w, h),
                    Ok(()),
                    "{} {w}x{h}",
                    p.name()
                );
                assert!(Bars::check(&out, p, w, h).is_err());
            }
        }
    }
}
