//! Test-only picture generators and frame verifiers shared by `akuku-camera` unit tests and the
//! `dshow-check` example. Compiled out of the production camera DLL.

use akuku_camera::picture::{Fit, Pixels, Rgb};

pub struct Check;

impl Check {
    /// Red, green and blue of pixel (`x`, `y`), counted from the top, in a frame of this format.
    pub fn rgb_at(
        pixels: Pixels,
        frame: &[u8],
        width: usize,
        height: usize,
        x: usize,
        y: usize,
    ) -> [u8; 3] {
        let (w, h) = (width, height);
        let (luma, u, v) = match pixels {
            Pixels::Rgb24 | Pixels::Rgb32 => {
                let bpp = if pixels == Pixels::Rgb24 { 3 } else { 4 };
                let at = (h - 1 - y) * pixels.frame_size(w as u32, 1) + x * bpp;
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

    /// Checks that `frame` looks like the placeholder: the dark background with light text.
    pub fn placeholder(
        frame: &[u8],
        pixels: Pixels,
        width: usize,
        height: usize,
    ) -> Result<(), String> {
        let (mut dark, mut light, mut total) = (0, 0, 0);
        for y in (0..height).step_by(2) {
            for x in (0..width).step_by(2) {
                let [r, g, b] = Self::rgb_at(pixels, frame, width, height, x, y);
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

    /// The size the CI feeder publishes.
    pub const SOURCE: (usize, usize) = (1280, 720);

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
            let got = Check::rgb_at(pixels, frame, width, height, x, y);
            if got.iter().zip(want).any(|(g, w)| g.abs_diff(w) > 24) {
                return Err(format!("{what} at {x},{y} is {got:?}, expected {want:?}"));
            }
        }
        Ok(())
    }
}
