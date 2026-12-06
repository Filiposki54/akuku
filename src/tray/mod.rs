//! The tray icon: show or hide the preview window and quit, so Akuku can stay out of the way
//! during a call. Without a tray (no StatusNotifierWatcher, no D-Bus session, another OS) Akuku
//! runs exactly as before; the window just cannot be hidden.
#![cfg_attr(
    not(any(target_os = "linux", windows)),
    allow(dead_code, reason = "no tray on this system")
)]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win32;

use winit::event_loop::EventLoopProxy;

use crate::window::UserEvent;

pub const TITLE: &str = "Akuku";
pub const LIVE_TITLE: &str = "Akuku · live";
pub const TOGGLE_LABEL: &str = "Show / Hide Window";
pub const QUIT_LABEL: &str = "Quit";

/// What the tray asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The menu item or a left click on the icon.
    Toggle,
    /// The tray went away, so a hidden window must come back or it could not be reached.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(dead_code, reason = "only the Linux tray host can go away")
    )]
    Show,
    Quit,
}

/// What the window does for a command, given whether it is visible now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Open,
    Close,
    Focus,
    Exit,
}

impl Command {
    pub fn step(self, visible: bool) -> Step {
        match (self, visible) {
            (Command::Quit, _) => Step::Exit,
            (Command::Toggle, true) => Step::Close,
            (Command::Toggle | Command::Show, false) => Step::Open,
            (Command::Show, true) => Step::Focus,
        }
    }
}

/// Sends tray commands to the window's event loop. Fails quietly once the loop has exited.
#[derive(Clone)]
pub struct Sender(EventLoopProxy<UserEvent>);

impl Sender {
    pub fn send(&self, command: Command) {
        let _ = self.0.send_event(UserEvent::Tray(command));
    }
}

/// The tray icon. Dropping it removes the icon.
pub struct Tray {
    #[cfg(target_os = "linux")]
    inner: linux::Tray,
    #[cfg(windows)]
    inner: Option<win32::Tray>,
}

impl Tray {
    /// Starts the tray icon if the desktop has a tray. Call it on the thread that runs the event
    /// loop: on Windows the icon's messages arrive through that loop.
    #[cfg(target_os = "linux")]
    pub fn start(proxy: EventLoopProxy<UserEvent>) -> Self {
        Tray {
            inner: linux::Tray::start(Sender(proxy)),
        }
    }

    #[cfg(windows)]
    pub fn start(proxy: EventLoopProxy<UserEvent>) -> Self {
        Tray {
            inner: win32::Tray::start(Sender(proxy)),
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn start(_: EventLoopProxy<UserEvent>) -> Self {
        Tray {}
    }

    /// Says whether the camera is live: the icon gains a red dot while it is. Call it only when the
    /// answer changes, because each call redraws the icon.
    #[cfg(target_os = "linux")]
    pub fn set_live(&self, live: bool) {
        self.inner.set_live(live);
    }

    #[cfg(windows)]
    pub fn set_live(&self, live: bool) {
        if let Some(tray) = &self.inner {
            tray.set_live(live);
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn set_live(&self, _: bool) {}
}

/// Which way round the mark reads, so it stays visible on the panel behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// A dark mark, for a light panel. Only the Windows tray asks for it, since Linux panels ship
    /// dark and the mark there stays light.
    #[cfg_attr(
        not(windows),
        allow(dead_code, reason = "only the Windows tray follows the taskbar theme")
    )]
    Dark,
    /// A light mark, for a dark panel.
    Light,
}

impl Tone {
    /// The mark's colour as `0xRRGGBB`.
    pub fn rgb(self) -> u32 {
        match self {
            Tone::Dark => 0x11_11_11,
            Tone::Light => 0xff_ff_ff,
        }
    }
}

/// The tray icon picture, drawn in code so it scales to any size the tray asks for: the brand mark,
/// a disc with a curved lid taken off its top, on a transparent background, with a red dot in the
/// corner while the camera is live. Geometry is in the brand's 24-unit space.
pub struct Icon;

impl Icon {
    /// The live dot, the same red the window's "LIVE" pill uses.
    const LIVE: u32 = 0xe8_32_2b;
    /// Samples per pixel side, for anti-aliased edges.
    const SAMPLES: u32 = 4;

    /// The mark is a disc with a lid: everything inside the disc and below the curve.
    const CENTER: (f32, f32) = (12.0, 13.03);
    const RADIUS: f32 = 9.0;
    /// The curve runs from `EDGE` to `EDGE + WIDTH`, starts and ends at `TOP`, and sags by `SAG`.
    const EDGE: f32 = 4.9;
    const WIDTH: f32 = 14.2;
    const TOP: f32 = 7.5;
    const SAG: f32 = 7.0;
    /// Centre and radius of the live dot.
    const DOT: (f32, f32, f32) = (20.5, 3.5, 3.5);

    /// Straight (not premultiplied) ARGB pixels, row by row from the top.
    pub fn argb(size: u32, tone: Tone, live: bool) -> Vec<u32> {
        let mark = tone.rgb();
        let unit = 24.0 / size as f32;
        let n = Self::SAMPLES;
        let mut pixels = Vec::with_capacity((size * size) as usize);
        for py in 0..size {
            for px in 0..size {
                let (mut covered, mut r, mut g, mut b) = (0u32, 0u32, 0u32, 0u32);
                for sy in 0..n {
                    for sx in 0..n {
                        let x = (px as f32 + (sx as f32 + 0.5) / n as f32) * unit;
                        let y = (py as f32 + (sy as f32 + 0.5) / n as f32) * unit;
                        let color = if live && Self::in_dot(x, y) {
                            Self::LIVE
                        } else if Self::in_mark(x, y) {
                            mark
                        } else {
                            continue;
                        };
                        covered += 1;
                        r += color >> 16 & 0xff;
                        g += color >> 8 & 0xff;
                        b += color & 0xff;
                    }
                }
                pixels.push(match covered {
                    0 => 0,
                    c => ((c * 255 / (n * n)) << 24) | ((r / c) << 16) | ((g / c) << 8) | (b / c),
                });
            }
        }
        pixels
    }

    /// The disc, less the part above the lid's curve. Past the curve's ends the lid is the flat
    /// line at `TOP`.
    fn in_mark(x: f32, y: f32) -> bool {
        let (cx, cy) = Self::CENTER;
        if (x - cx).powi(2) + (y - cy).powi(2) > Self::RADIUS * Self::RADIUS {
            return false;
        }
        // y(x) = TOP + SAG·t·(1−t) for t across the lid, clamped so the ends are flat.
        let t = ((x - Self::EDGE) / Self::WIDTH).clamp(0.0, 1.0);
        y >= Self::TOP + Self::SAG * t * (1.0 - t)
    }

    fn in_dot(x: f32, y: f32) -> bool {
        let (dx, dy, dr) = Self::DOT;
        (x - dx).powi(2) + (y - dy).powi(2) <= dr * dr
    }

    /// ARGB32 in network byte order, the StatusNotifierItem pixmap format.
    #[cfg(any(target_os = "linux", test))]
    pub fn argb_be(size: u32, tone: Tone, live: bool) -> Vec<u8> {
        Self::argb(size, tone, live)
            .iter()
            .flat_map(|p| p.to_be_bytes())
            .collect()
    }

    /// The colour bits (BGRA) and the 1-bit transparency mask for Win32 `CreateIcon`. Mask rows are
    /// padded to 16 bits, and a set bit marks a fully transparent pixel.
    #[cfg(any(windows, test))]
    pub fn bgra_and_mask(size: u32, tone: Tone, live: bool) -> (Vec<u8>, Vec<u8>) {
        let size = size as usize;
        let stride = size.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * size];
        let pixels = Self::argb(size as u32, tone, live);
        for (i, p) in pixels.iter().enumerate() {
            if p >> 24 == 0 {
                let (x, y) = (i % size, i / size);
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        // Little-endian ARGB words are B, G, R, A in memory.
        let bgra = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
        (bgra, mask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

    fn alpha(p: u32) -> u32 {
        p >> 24
    }

    /// The pixel holding a point of the 24-unit space.
    fn pixel(size: u32, x: f32, y: f32) -> usize {
        let s = size as usize;
        let unit = 24.0 / size as f32;
        ((y / unit) as usize) * s + ((x / unit) as usize)
    }

    #[test]
    fn toggle_hides_a_visible_window_and_opens_a_hidden_one() {
        assert_eq!(Command::Toggle.step(true), Step::Close);
        assert_eq!(Command::Toggle.step(false), Step::Open);
    }

    #[test]
    fn show_never_hides() {
        assert_eq!(Command::Show.step(false), Step::Open);
        assert_eq!(Command::Show.step(true), Step::Focus);
    }

    #[test]
    fn quit_exits_whether_or_not_the_window_is_visible() {
        assert_eq!(Command::Quit.step(true), Step::Exit);
        assert_eq!(Command::Quit.step(false), Step::Exit);
    }

    #[test]
    fn icon_has_transparent_corners() {
        for size in SIZES {
            let px = Icon::argb(size, Tone::Light, false);
            let s = size as usize;
            assert_eq!(px.len(), s * s);
            for (x, y) in [(0, 0), (s - 1, 0), (0, s - 1), (s - 1, s - 1)] {
                assert_eq!(alpha(px[y * s + x]), 0, "corner {x},{y} at {size}");
            }
        }
    }

    #[test]
    fn icon_is_an_opaque_mark_at_the_lens() {
        for size in SIZES {
            for (tone, rgb) in [(Tone::Dark, 0x11_11_11), (Tone::Light, 0xff_ff_ff)] {
                let px = Icon::argb(size, tone, false);
                // Centre of the disc, well below the lid's curve.
                assert_eq!(
                    px[pixel(size, 12.0, 15.0)],
                    0xff << 24 | rgb,
                    "{rgb:x} at {size}"
                );
                // Inside the disc but above the curve: the lid is not filled.
                assert_eq!(alpha(px[pixel(size, 12.0, 5.0)]), 0, "lid at {size}");
            }
        }
    }

    #[test]
    fn live_states_shows_a_red_dot_in_the_corner() {
        for size in SIZES {
            let (idle, live) = (
                Icon::argb(size, Tone::Light, false),
                Icon::argb(size, Tone::Light, true),
            );
            let dot = pixel(size, 20.5, 3.5);
            assert_eq!(alpha(idle[dot]), 0, "idle dot at {size}");
            assert_eq!(live[dot], 0xff << 24 | Icon::LIVE, "live dot at {size}");
            // The mark itself is the same in both states.
            let mark = pixel(size, 12.0, 15.0);
            assert_eq!(idle[mark], live[mark], "mark at {size}");
        }
    }

    #[test]
    fn icon_edges_are_anti_aliased() {
        let px = Icon::argb(32, Tone::Light, false);
        assert!(px.iter().any(|&p| (1..0xff).contains(&alpha(p))));
    }

    #[test]
    fn sni_pixmap_is_argb_in_network_order() {
        let size = 22;
        let bytes = Icon::argb_be(size, Tone::Light, true);
        let px = Icon::argb(size, Tone::Light, true);
        assert_eq!(bytes.len(), px.len() * 4);
        let mark = pixel(size, 12.0, 15.0);
        assert_eq!(bytes[mark * 4..mark * 4 + 4], [0xff, 0xff, 0xff, 0xff]);
        let dot = pixel(size, 20.5, 3.5);
        assert_eq!(bytes[dot * 4..dot * 4 + 4], [0xff, 0xe8, 0x32, 0x2b]);
        assert_eq!(bytes[..4], [0, 0, 0, 0]);
    }

    #[test]
    fn win32_icon_bits_are_bgra_with_a_word_aligned_mask() {
        for size in SIZES {
            let s = size as usize;
            let (bgra, mask) = Icon::bgra_and_mask(size, Tone::Dark, false);
            let stride = s.div_ceil(16) * 2;
            assert_eq!(bgra.len(), s * s * 4);
            assert_eq!(mask.len(), stride * s);
            let mark = pixel(size, 12.0, 15.0);
            assert_eq!(
                bgra[mark * 4..mark * 4 + 4],
                [0x11, 0x11, 0x11, 0xff],
                "mark at {size}"
            );
            let bit = |x: usize, y: usize| mask[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            assert!(
                bit(0, 0) && bit(s - 1, 0) && bit(0, s - 1) && bit(s - 1, s - 1),
                "corners at {size}"
            );
            assert!(!bit(mark % s, mark / s), "mark opaque at {size}");
            // Padding bits past the last column stay clear.
            if !s.is_multiple_of(16) {
                for y in 0..s {
                    for x in s..stride * 8 {
                        assert!(!bit(x, y), "padding {x},{y} at {size}");
                    }
                }
            }
        }
    }
}
