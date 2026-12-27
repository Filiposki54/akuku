use std::sync::OnceLock;

use ab_glyph::{Font as _, FontRef, PxScale, ScaleFont as _, point};

pub struct Fonts {
    pub regular: FontRef<'static>,
    pub bold: FontRef<'static>,
    pub extra_bold: FontRef<'static>,
    /// Dela Gothic One, for the アクク wordmark.
    pub display: FontRef<'static>,
    /// Noto Sans JP Bold, for the small Japanese labels on the strip and the sidebar.
    pub japanese: FontRef<'static>,
    /// DM Mono, for technical data such as the picture size and the frame rate.
    pub mono: FontRef<'static>,
}

impl Fonts {
    /// The display face, when it can write all of `text`: one line never mixes two faces.
    pub fn display_for(&self, text: &str) -> &FontRef<'static> {
        let writes = text.chars().all(|c| self.display.glyph_id(c).0 != 0);
        if writes {
            &self.display
        } else {
            &self.extra_bold
        }
    }
}

pub fn fonts() -> &'static Fonts {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    FONTS.get_or_init(|| Fonts {
        regular: FontRef::try_from_slice(include_bytes!("../assets/fonts/Inter-Regular.ttf"))
            .expect("font"),
        bold: FontRef::try_from_slice(include_bytes!("../assets/fonts/Inter-Bold.ttf"))
            .expect("font"),
        extra_bold: FontRef::try_from_slice(include_bytes!("../assets/fonts/Inter-ExtraBold.ttf"))
            .expect("font"),
        display: FontRef::try_from_slice(include_bytes!(
            "../assets/fonts/DelaGothicOne-Regular.ttf"
        ))
        .expect("font"),
        japanese: FontRef::try_from_slice(include_bytes!("../assets/fonts/NotoSansJP-Bold.ttf"))
            .expect("font"),
        mono: FontRef::try_from_slice(include_bytes!("../assets/fonts/DMMono-Regular.ttf"))
            .expect("font"),
    })
}

pub type Paint = (u32, f32);

pub struct Canvas<'a> {
    pub buf: &'a mut [u32],
    pub w: usize,
    pub h: usize,
}

fn mix(dst: u32, color: u32, a: f32) -> u32 {
    if a >= 1.0 {
        return color;
    }
    let ch = |shift: u32| {
        let d = ((dst >> shift) & 0xff) as f32;
        let c = ((color >> shift) & 0xff) as f32;
        ((d + (c - d) * a).round() as u32) << shift
    };
    ch(16) | ch(8) | ch(0)
}

impl Canvas<'_> {
    fn blend(&mut self, x: i32, y: i32, color: u32, a: f32) {
        if a <= 0.0 || x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let p = &mut self.buf[y as usize * self.w + x as usize];
        *p = mix(*p, color, a);
    }

    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, (color, alpha): Paint) {
        let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
        let (x0, y0) = (x.floor().max(0.0) as i32, y.floor().max(0.0) as i32);
        let (x1, y1) = (
            (x + w).ceil().min(self.w as f32) as i32,
            (y + h).ceil().min(self.h as f32) as i32,
        );
        for py in y0..y1 {
            let cy = py as f32 + 0.5;
            for px in x0..x1 {
                let cx = px as f32 + 0.5;
                let dx = (x + r - cx).max(cx - (x + w - r)).max(0.0);
                let dy = (y + r - cy).max(cy - (y + h - r)).max(0.0);
                let edge = (x - cx).max(cx - (x + w)).max(y - cy).max(cy - (y + h));
                let d = if dx > 0.0 && dy > 0.0 {
                    (dx * dx + dy * dy).sqrt() - r
                } else {
                    edge
                };
                let cover = (0.5 - d).clamp(0.0, 1.0);
                self.blend(px, py, color, cover * alpha);
            }
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, paint: Paint) {
        self.round_rect(cx - r, cy - r, 2.0 * r, 2.0 * r, r, paint);
    }

    /// The light/dark symbol: a ring of width `stroke` with its left half filled.
    pub fn contrast(&mut self, cx: f32, cy: f32, r: f32, stroke: f32, (color, alpha): Paint) {
        let (x0, y0) = (
            (cx - r).floor().max(0.0) as i32,
            (cy - r).floor().max(0.0) as i32,
        );
        let (x1, y1) = (
            (cx + r).ceil().min(self.w as f32) as i32,
            (cy + r).ceil().min(self.h as f32) as i32,
        );
        for py in y0..y1 {
            for px in x0..x1 {
                let (dx, dy) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
                let dist = (dx * dx + dy * dy).sqrt();
                let disc = (0.5 - (dist - r)).clamp(0.0, 1.0);
                let ring = (0.5 + dist - (r - stroke)).clamp(0.0, 1.0);
                let left = (0.5 - dx).clamp(0.0, 1.0);
                self.blend(px, py, color, disc * ring.max(left) * alpha);
            }
        }
    }

    pub fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, (color, alpha): Paint) {
        let (rx, ry) = (rx.max(0.5), ry.max(0.5));
        let (x0, y0) = (
            (cx - rx).floor().max(0.0) as i32,
            (cy - ry).floor().max(0.0) as i32,
        );
        let (x1, y1) = (
            (cx + rx).ceil().min(self.w as f32) as i32,
            (cy + ry).ceil().min(self.h as f32) as i32,
        );
        let edge = rx.min(ry);
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = (px as f32 + 0.5 - cx) / rx;
                let dy = (py as f32 + 0.5 - cy) / ry;
                let d = ((dx * dx + dy * dy).sqrt() - 1.0) * edge;
                self.blend(px, py, color, (0.5 - d).clamp(0.0, 1.0) * alpha);
            }
        }
    }

    /// Vector render of `assets/brand/icon.svg` at any size, used by both the window header and
    /// the paused stream cover so every surface shares one crisp master mark.
    pub fn brand_icon(&mut self, x: f32, y: f32, size: f32) {
        const GOLD: u32 = 0xff_c9_00;
        const INK: u32 = 0x11_11_11;
        const PUPIL: u32 = 0x2b_2b_2b;
        const WHITE: u32 = 0xff_ff_ff;
        const RED: u32 = 0xe8_32_2b;
        let u = size / 1024.0;
        self.round_rect(x, y, size, size, 232.0 * u, (GOLD, 1.0));
        self.circle(x + 512.0 * u, y + 604.0 * u, 304.0 * u, (INK, 1.0));
        self.circle(x + 512.0 * u, y + 640.0 * u, 116.0 * u, (PUPIL, 1.0));
        self.circle(x + 598.0 * u, y + 586.0 * u, 40.0 * u, (WHITE, 1.0));
        self.round_rect(
            x + 150.0 * u,
            y + 150.0 * u,
            724.0 * u,
            200.0 * u,
            0.0,
            (GOLD, 1.0),
        );
        self.ellipse(
            x + 512.0 * u,
            y + 330.0 * u,
            440.0 * u,
            140.0 * u,
            (GOLD, 1.0),
        );
        self.circle(x + 836.0 * u, y + 188.0 * u, 44.0 * u, (RED, 1.0));
    }

    pub fn text(
        &mut self,
        font: &FontRef<'static>,
        size: f32,
        x: f32,
        baseline: f32,
        paint: Paint,
        text: &str,
    ) -> f32 {
        self.text_spaced(font, size, x, baseline, paint, text, 0.0)
    }

    /// Draws text with `tracking` pixels between the letters. Returns the width it used.
    #[allow(clippy::too_many_arguments)]
    pub fn text_spaced(
        &mut self,
        font: &FontRef<'static>,
        size: f32,
        x: f32,
        baseline: f32,
        (color, alpha): Paint,
        text: &str,
        tracking: f32,
    ) -> f32 {
        let scale = PxScale::from(size);
        let fallback = &fonts().japanese;
        let scaled = font.as_scaled(scale);
        let fb_scaled = fallback.as_scaled(scale);
        let mut caret = x;
        let mut prev: Option<(*const FontRef<'static>, ab_glyph::GlyphId)> = None;
        for c in text.chars() {
            let primary_id = scaled.glyph_id(c);
            let (active_font, id) = if primary_id.0 != 0 {
                (font, primary_id)
            } else {
                let fb_id = fb_scaled.glyph_id(c);
                if fb_id.0 != 0 {
                    (fallback, fb_id)
                } else {
                    (font, primary_id)
                }
            };
            let active_scaled = active_font.as_scaled(scale);
            if let Some((prev_font, p)) = prev
                && std::ptr::eq(prev_font, active_font)
            {
                caret += active_scaled.kern(p, id);
            }
            let glyph = id.with_scale_and_position(scale, point(caret, baseline));
            caret += active_scaled.h_advance(id) + tracking;
            prev = Some((active_font as *const _, id));
            if let Some(outline) = active_font.outline_glyph(glyph) {
                let b = outline.px_bounds();
                outline.draw(|gx, gy, cover| {
                    self.blend(
                        b.min.x as i32 + gx as i32,
                        b.min.y as i32 + gy as i32,
                        color,
                        cover * alpha,
                    );
                });
            }
        }
        caret - x - if text.is_empty() { 0.0 } else { tracking }
    }
}

pub fn measure(font: &FontRef<'static>, size: f32, text: &str) -> f32 {
    measure_spaced(font, size, text, 0.0)
}

/// The width `text` takes with `tracking` pixels between the letters.
pub fn measure_spaced(font: &FontRef<'static>, size: f32, text: &str, tracking: f32) -> f32 {
    let scale = PxScale::from(size);
    let fallback = &fonts().japanese;
    let scaled = font.as_scaled(scale);
    let fb_scaled = fallback.as_scaled(scale);
    let mut width = 0.0;
    let mut prev: Option<(*const FontRef<'static>, ab_glyph::GlyphId)> = None;
    for c in text.chars() {
        let primary_id = scaled.glyph_id(c);
        let (active_font, id) = if primary_id.0 != 0 {
            (font, primary_id)
        } else {
            let fb_id = fb_scaled.glyph_id(c);
            if fb_id.0 != 0 {
                (fallback, fb_id)
            } else {
                (font, primary_id)
            }
        };
        let active_scaled = active_font.as_scaled(scale);
        if let Some((prev_font, p)) = prev
            && std::ptr::eq(prev_font, active_font)
        {
            width += active_scaled.kern(p, id);
        }
        width += active_scaled.h_advance(id) + tracking;
        prev = Some((active_font as *const _, id));
    }
    (width - if text.is_empty() { 0.0 } else { tracking }).max(0.0)
}

/// Shortens `text` with an ellipsis until it fits in `max` pixels.
pub fn ellipsize(font: &FontRef<'static>, size: f32, text: &str, max: f32) -> String {
    if measure(font, size, text) <= max {
        return text.to_string();
    }
    let mut trimmed = text.trim_end_matches('…').trim_end().to_string();
    while trimmed.pop().is_some() {
        let candidate = format!("{}…", trimmed.trim_end());
        if measure(font, size, &candidate) <= max {
            return candidate;
        }
    }
    "…".to_string()
}

pub fn wrap(font: &FontRef<'static>, size: f32, text: &str, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if measure(font, size, &candidate) <= max {
            line = candidate;
            continue;
        }
        if !line.is_empty() && measure(font, size, word) <= max {
            lines.push(std::mem::replace(&mut line, word.to_string()));
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        // A word wider than the line, such as a path, or Japanese, which has no spaces.
        for ch in word.chars() {
            let mut next = line.clone();
            next.push(ch);
            if !line.is_empty() && measure(font, size, &next) > max {
                lines.push(std::mem::take(&mut line));
            }
            line.push(ch);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_long_text() {
        let f = &fonts().regular;
        let lines = wrap(
            f,
            16.0,
            "Scan the code with your phone camera on the same Wi-Fi network",
            150.0,
        );
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|l| measure(f, 16.0, l) <= 150.0));
        let path = "scrcpy: /usr/local/share/scrcpy/scrcpy-server-is-missing";
        let lines = wrap(f, 16.0, path, 150.0);
        assert!(lines.iter().all(|l| measure(f, 16.0, l) <= 150.0));
        assert_eq!(lines.concat(), path.replace(' ', ""));
        let short = ellipsize(
            f,
            16.0,
            "Update available: v0.6.0 · run the install command again",
            150.0,
        );
        assert!(short.ends_with('…') && measure(f, 16.0, &short) <= 150.0);
        assert_eq!(ellipsize(f, 16.0, "fits", 150.0), "fits");
        for c in "“”…—×·éąężł→✓".chars() {
            assert_ne!(f.glyph_id(c).0, 0, "missing glyph {c}");
        }
    }

    #[test]
    fn brand_fonts_draw_the_wordmark() {
        let f = fonts();
        for c in "アクク".chars() {
            assert_ne!(f.display.glyph_id(c).0, 0, "missing glyph {c}");
        }
        for c in "AKUKU…·“”✓!".chars() {
            assert_ne!(f.extra_bold.glyph_id(c).0, 0, "missing glyph {c}");
        }
        for c in "ばあ!".chars() {
            assert_ne!(f.japanese.glyph_id(c).0, 0, "missing glyph {c}");
        }
        for c in "0123456789×·fps ".chars() {
            assert_ne!(f.mono.glyph_id(c).0, 0, "missing glyph {c}");
        }
        let (size, track) = (12.0, 3.0);
        assert!(
            measure_spaced(&f.extra_bold, size, "AKUKU", track)
                > measure(&f.extra_bold, size, "AKUKU")
        );
    }

    #[test]
    fn the_display_font_writes_every_word_on_the_lid() {
        let f = fonts();
        for lang in crate::i18n::Lang::ALL {
            for text in lang.text().lid_words() {
                let whole = std::ptr::eq(f.display_for(text), &f.display);
                assert!(
                    whole,
                    "{lang:?}: {text:?} needs a letter scripts/brand-fonts.sh left out"
                );
            }
        }
        assert!(std::ptr::eq(f.display_for("Zasłonięte"), &f.extra_bold));
    }

    #[test]
    fn rounded_rect_stays_inside() {
        let mut buf = vec![0u32; 20 * 20];
        let mut c = Canvas {
            buf: &mut buf,
            w: 20,
            h: 20,
        };
        c.round_rect(-5.0, 15.0, 40.0, 10.0, 4.0, (0xffffff, 1.0));
        assert_eq!(buf[19 * 20 + 10], 0xffffff);
        assert_eq!(buf[10 * 20 + 10], 0);
    }
}
