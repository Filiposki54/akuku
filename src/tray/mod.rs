//! The tray icon: show or hide the preview window and quit, so Akuku can stay out of the way
//! during a call. Without a tray (no StatusNotifierWatcher, no D-Bus session, another OS) Akuku
//! runs exactly as before; the window just cannot be hidden.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code, reason = "no tray on this system"))]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win32;

use winit::event_loop::EventLoopProxy;

use crate::window::UserEvent;

pub const TITLE: &str = "Akuku";
pub const TOGGLE_LABEL: &str = "Show / Hide Window";
pub const QUIT_LABEL: &str = "Quit";

/// What the tray asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// The menu item or a left click on the icon.
    Toggle,
    /// The tray went away, so a hidden window must come back or it could not be reached.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code, reason = "only the Linux tray host can go away"))]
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
    _inner: linux::Tray,
    #[cfg(windows)]
    _inner: Option<win32::Tray>,
}

impl Tray {
    /// Starts the tray icon if the desktop has a tray. Call it on the thread that runs the event
    /// loop: on Windows the icon's messages arrive through that loop.
    #[cfg(target_os = "linux")]
    pub fn start(proxy: EventLoopProxy<UserEvent>) -> Self {
        Tray { _inner: linux::Tray::start(Sender(proxy)) }
    }

    #[cfg(windows)]
    pub fn start(proxy: EventLoopProxy<UserEvent>) -> Self {
        Tray { _inner: win32::Tray::start(Sender(proxy)) }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn start(_: EventLoopProxy<UserEvent>) -> Self {
        Tray {}
    }
}

/// The tray icon picture, drawn in code so it scales to any size the tray asks for: a mint
/// rounded square with a dark lens, as in the preview window's colours.
pub struct Icon;

impl Icon {
    const FILL: u32 = 0xa7_df_c1;
    const LENS: u32 = 0x17_18_20;
    /// Samples per pixel side, for anti-aliased edges.
    const SAMPLES: u32 = 4;

    /// Straight (not premultiplied) ARGB pixels, row by row from the top.
    pub fn argb(size: u32) -> Vec<u32> {
        let s = size as f32;
        let (corner, lens, pupil) = (s * 0.22, s * 0.30, s * 0.12);
        let center = s / 2.0;
        let n = Self::SAMPLES;
        let mut pixels = Vec::with_capacity((size * size) as usize);
        for py in 0..size {
            for px in 0..size {
                let (mut covered, mut r, mut g, mut b) = (0u32, 0u32, 0u32, 0u32);
                for sy in 0..n {
                    for sx in 0..n {
                        let x = px as f32 + (sx as f32 + 0.5) / n as f32;
                        let y = py as f32 + (sy as f32 + 0.5) / n as f32;
                        if !Self::in_rounded_square(x, y, s, corner) {
                            continue;
                        }
                        let d = ((x - center).powi(2) + (y - center).powi(2)).sqrt();
                        let color = if d < lens && d >= pupil { Self::LENS } else { Self::FILL };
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

    fn in_rounded_square(x: f32, y: f32, side: f32, radius: f32) -> bool {
        let cx = x.clamp(radius, side - radius);
        let cy = y.clamp(radius, side - radius);
        (x - cx).powi(2) + (y - cy).powi(2) <= radius * radius
    }

    /// ARGB32 in network byte order, the StatusNotifierItem pixmap format.
    #[cfg(any(target_os = "linux", test))]
    pub fn argb_be(size: u32) -> Vec<u8> {
        Self::argb(size).iter().flat_map(|p| p.to_be_bytes()).collect()
    }

    /// The colour bits (BGRA) and the 1-bit transparency mask for Win32 `CreateIcon`. Mask rows are
    /// padded to 16 bits, and a set bit marks a fully transparent pixel.
    #[cfg(any(windows, test))]
    pub fn bgra_and_mask(size: u32) -> (Vec<u8>, Vec<u8>) {
        let size = size as usize;
        let stride = size.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * size];
        let pixels = Self::argb(size as u32);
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

    fn alpha(p: u32) -> u32 {
        p >> 24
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
    fn icon_has_transparent_corners_and_an_opaque_lens() {
        for size in [16, 22, 24, 32, 48, 64] {
            let px = Icon::argb(size);
            let s = size as usize;
            assert_eq!(px.len(), s * s);
            for (x, y) in [(0, 0), (s - 1, 0), (0, s - 1), (s - 1, s - 1)] {
                assert_eq!(alpha(px[y * s + x]), 0, "corner {x},{y} at {size}");
            }
            // Edge midpoints are inside the square, so fully opaque and mint.
            for (x, y) in [(s / 2, 0), (0, s / 2), (s / 2, s - 1), (s - 1, s / 2)] {
                assert_eq!(px[y * s + x], 0xff << 24 | Icon::FILL, "edge {x},{y} at {size}");
            }
            // The pupil is mint, the ring around it dark.
            let (c, ring) = (s / 2, s / 2 + s / 5);
            assert_eq!(alpha(px[c * s + c]), 0xff);
            assert_eq!(px[c * s + ring], 0xff << 24 | Icon::LENS, "ring at {size}");
        }
    }

    #[test]
    fn icon_is_symmetric() {
        let s = 32usize;
        let px = Icon::argb(s as u32);
        for y in 0..s {
            for x in 0..s {
                assert_eq!(px[y * s + x], px[y * s + (s - 1 - x)], "mirror x at {x},{y}");
                assert_eq!(px[y * s + x], px[(s - 1 - y) * s + x], "mirror y at {x},{y}");
            }
        }
    }

    #[test]
    fn icon_edges_are_anti_aliased() {
        let px = Icon::argb(32);
        assert!(px.iter().any(|&p| (1..0xff).contains(&alpha(p))));
    }

    #[test]
    fn sni_pixmap_is_argb_in_network_order() {
        let size = 22;
        let bytes = Icon::argb_be(size);
        let px = Icon::argb(size);
        assert_eq!(bytes.len(), px.len() * 4);
        let c = (size / 2 * size + size / 2) as usize;
        assert_eq!(bytes[c * 4..c * 4 + 4], [0xff, 0xa7, 0xdf, 0xc1]);
        assert_eq!(bytes[..4], [0, 0, 0, 0]);
    }

    #[test]
    fn win32_icon_bits_are_bgra_with_a_word_aligned_mask() {
        for size in [16u32, 20, 24, 32] {
            let s = size as usize;
            let (bgra, mask) = Icon::bgra_and_mask(size);
            let stride = s.div_ceil(16) * 2;
            assert_eq!(bgra.len(), s * s * 4);
            assert_eq!(mask.len(), stride * s);
            let c = s / 2 * s + s / 2;
            assert_eq!(bgra[c * 4..c * 4 + 4], [0xc1, 0xdf, 0xa7, 0xff]);
            let bit = |x: usize, y: usize| mask[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            assert!(bit(0, 0) && bit(s - 1, 0) && bit(0, s - 1) && bit(s - 1, s - 1), "corners at {size}");
            assert!(!bit(s / 2, s / 2) && !bit(s / 2, 0), "opaque at {size}");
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
