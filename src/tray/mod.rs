//! The tray icon: show or hide the preview window, reset the pairing and quit, so Akuku can stay out of the way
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

use crate::i18n::LangChoice;
use crate::window::UserEvent;

pub const TITLE: &str = "Akuku";
#[cfg_attr(not(windows), allow(dead_code))]
pub const LIVE_TITLE: &str = "Akuku · live";
#[cfg_attr(not(windows), allow(dead_code))]
pub const TOGGLE_LABEL: &str = "Show / Hide Window";
#[cfg_attr(not(windows), allow(dead_code))]
pub const RESET_LABEL: &str = "Reset Pairing (New QR Code)";
#[cfg_attr(not(windows), allow(dead_code))]
pub const CHECK_UPDATE_LABEL: &str = "Check for Updates";
#[cfg_attr(not(windows), allow(dead_code))]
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
    /// Makes a new pairing code, so phones paired with the old one lose access.
    ResetPairing,
    /// Checks for a newer release or installs the one already found.
    Update,
    #[cfg(windows)]
    Theme(crate::window::theme::ThemeChoice),
    /// Switches the desktop display language.
    Language(LangChoice),
    /// Turns auto-framing on or off.
    Framing(bool),
    /// Turns the background blur on or off.
    Blur(bool),
    Quit,
}

/// What the window does for a command, given whether it is visible now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Open,
    Close,
    Focus,
    ResetPairing,
    Update,
    #[cfg(windows)]
    Theme(crate::window::theme::ThemeChoice),
    Language(LangChoice),
    Framing(bool),
    Blur(bool),
    Exit,
}

impl Command {
    pub fn step(self, visible: bool) -> Step {
        match (self, visible) {
            (Command::Quit, _) => Step::Exit,
            (Command::ResetPairing, _) => Step::ResetPairing,
            #[cfg(windows)]
            (Command::Theme(theme), _) => Step::Theme(theme),
            (Command::Update, _) => Step::Update,
            (Command::Language(choice), _) => Step::Language(choice),
            (Command::Framing(on), _) => Step::Framing(on),
            (Command::Blur(on), _) => Step::Blur(on),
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

    /// Updates the label and enabled state of the tray's update menu entry.
    #[cfg(target_os = "linux")]
    pub fn set_update(&self, label: String, enabled: bool) {
        self.inner.set_update(label, enabled);
    }

    #[cfg(windows)]
    pub fn set_update(&self, label: String, enabled: bool) {
        if let Some(tray) = &self.inner {
            tray.set_update(label, enabled);
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn set_update(&self, _: String, _: bool) {}

    /// Updates the tray menu and tooltip language.
    #[cfg(target_os = "linux")]
    pub fn set_lang(&self, choice: LangChoice) {
        self.inner.set_lang(choice);
    }

    #[cfg(windows)]
    pub fn set_lang(&self, choice: LangChoice) {
        if let Some(tray) = &self.inner {
            tray.set_lang(choice);
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn set_lang(&self, _: LangChoice) {}

    /// Ticks or clears the auto-framing menu entry.
    #[cfg(target_os = "linux")]
    pub fn set_framing(&self, on: bool) {
        self.inner.set_framing(on);
    }

    #[cfg(windows)]
    pub fn set_framing(&self, on: bool) {
        if let Some(tray) = &self.inner {
            tray.set_framing(on);
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn set_framing(&self, _: bool) {}

    /// Ticks or clears the background blur menu entry.
    #[cfg(target_os = "linux")]
    pub fn set_blur(&self, on: bool) {
        self.inner.set_blur(on);
    }

    #[cfg(windows)]
    pub fn set_blur(&self, on: bool) {
        if let Some(tray) = &self.inner {
            tray.set_blur(on);
        }
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    pub fn set_blur(&self, _: bool) {}

    /// Says the window switched the theme. The Windows menu is built when it opens, so only the
    /// Linux one needs it.
    #[cfg(target_os = "linux")]
    pub fn theme_changed(&self) {
        self.inner.theme_changed();
    }

    #[cfg(not(target_os = "linux"))]
    pub fn theme_changed(&self) {}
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

/// Pre-rasterized tray icons generated from `assets/brand/tray-*.svg` by `scripts/brand-icons.sh`,
/// embedded as straight RGBA so the SVG files are the single source of truth for the mark.
pub struct Icon;

impl Icon {
    #[cfg(any(windows, test))]
    const SIZES: &'static [u32] = &[16, 20, 22, 24, 28, 32, 40, 48, 64];
    #[cfg(not(any(windows, test)))]
    const SIZES: &'static [u32] = &[22, 32, 48, 64];

    /// Straight RGBA bytes for the smallest pre-rasterized size at least `want` pixels wide
    /// (clamped to 64 px).
    pub fn rgba(want: u32, tone: Tone, live: bool) -> (u32, &'static [u8]) {
        let size = Self::SIZES
            .iter()
            .copied()
            .find(|&s| s >= want)
            .unwrap_or(64);
        macro_rules! set {
            ($prefix:literal) => {
                match size {
                    #[cfg(any(windows, test))]
                    16 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-16.rgba")),
                    #[cfg(any(windows, test))]
                    20 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-20.rgba")),
                    22 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-22.rgba")),
                    #[cfg(any(windows, test))]
                    24 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-24.rgba")),
                    #[cfg(any(windows, test))]
                    28 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-28.rgba")),
                    32 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-32.rgba")),
                    #[cfg(any(windows, test))]
                    40 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-40.rgba")),
                    48 => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-48.rgba")),
                    _ => include_bytes!(concat!("../../assets/brand/tray/", $prefix, "-64.rgba")),
                }
            };
        }
        let bytes: &'static [u8] = match (tone, live) {
            (Tone::Light, false) => set!("tray-white"),
            (Tone::Light, true) => set!("tray-white-live"),
            #[cfg(any(windows, test))]
            (Tone::Dark, false) => set!("tray-black"),
            #[cfg(any(windows, test))]
            (Tone::Dark, true) => set!("tray-black-live"),
            #[cfg(not(any(windows, test)))]
            (Tone::Dark, _) => unreachable!("only the Windows tray uses Tone::Dark"),
        };
        (size, bytes)
    }

    /// ARGB32 in network byte order, the StatusNotifierItem pixmap format.
    #[cfg(any(target_os = "linux", test))]
    pub fn argb_be(want: u32, tone: Tone, live: bool) -> (u32, Vec<u8>) {
        let (size, rgba) = Self::rgba(want, tone, live);
        let data = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, a]| [a, r, g, b])
            .collect();
        (size, data)
    }

    /// The colour bits (BGRA) and the 1-bit transparency mask for Win32 `CreateIcon`. Mask rows are
    /// padded to 16 bits, and a set bit marks a fully transparent pixel.
    #[cfg(any(windows, test))]
    pub fn bgra_and_mask(want: u32, tone: Tone, live: bool) -> (u32, Vec<u8>, Vec<u8>) {
        let (size, rgba) = Self::rgba(want, tone, live);
        let s = size as usize;
        let stride = s.div_ceil(16) * 2;
        let mut mask = vec![0u8; stride * s];
        let mut bgra = Vec::with_capacity(rgba.len());
        for (i, &[r, g, b, a]) in rgba.as_chunks::<4>().0.iter().enumerate() {
            bgra.extend_from_slice(&[b, g, r, a]);
            if a == 0 {
                let (x, y) = (i % s, i / s);
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
        (size, bgra, mask)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE_RGBA: [u8; 4] = [0xe8, 0x32, 0x2b, 0xff];

    /// The pixel holding a point of the 24-unit space.
    fn pixel(size: u32, x: f32, y: f32) -> usize {
        let s = size as usize;
        let unit = 24.0 / size as f32;
        ((y / unit) as usize) * s + ((x / unit) as usize)
    }

    fn rgba_at(bytes: &[u8], idx: usize) -> [u8; 4] {
        bytes[idx * 4..idx * 4 + 4].try_into().unwrap()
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
        for &size in Icon::SIZES {
            let (got, px) = Icon::rgba(size, Tone::Light, false);
            assert_eq!(got, size);
            let s = size as usize;
            assert_eq!(px.len(), s * s * 4);
            for (x, y) in [(0, 0), (s - 1, 0), (0, s - 1), (s - 1, s - 1)] {
                assert_eq!(rgba_at(px, y * s + x)[3], 0, "corner {x},{y} at {size}");
            }
        }
        // Standard Windows DPI sizes (125%, 175%, 250%) match exactly; intermediate sizes round up.
        assert_eq!(Icon::rgba(20, Tone::Dark, false).0, 20);
        assert_eq!(Icon::rgba(28, Tone::Dark, false).0, 28);
        assert_eq!(Icon::rgba(40, Tone::Dark, false).0, 40);
        assert_eq!(Icon::rgba(18, Tone::Dark, false).0, 20);
        assert_eq!(Icon::rgba(96, Tone::Light, true).0, 64);
    }

    #[test]
    fn icon_is_an_opaque_mark_at_the_lens() {
        for &size in Icon::SIZES {
            for (tone, want) in [
                (Tone::Dark, [0x11, 0x11, 0x11, 0xff]),
                (Tone::Light, [0xff, 0xff, 0xff, 0xff]),
            ] {
                let (_, px) = Icon::rgba(size, tone, false);
                // Centre of the disc, well below the lid's curve.
                assert_eq!(
                    rgba_at(px, pixel(size, 12.0, 15.0)),
                    want,
                    "{tone:?} at {size}"
                );
                // Inside the disc but above the curve: the lid is not filled.
                assert_eq!(rgba_at(px, pixel(size, 12.0, 5.0))[3], 0, "lid at {size}");
            }
        }
    }

    #[test]
    fn live_states_shows_a_red_dot_in_the_corner() {
        for &size in Icon::SIZES {
            let (_, idle) = Icon::rgba(size, Tone::Light, false);
            let (_, live) = Icon::rgba(size, Tone::Light, true);
            let dot = pixel(size, 20.5, 3.5);
            assert_eq!(rgba_at(idle, dot)[3], 0, "idle dot at {size}");
            assert_eq!(rgba_at(live, dot), LIVE_RGBA, "live dot at {size}");
            // The mark itself is the same in both states.
            let mark = pixel(size, 12.0, 15.0);
            assert_eq!(rgba_at(idle, mark), rgba_at(live, mark), "mark at {size}");
        }
    }

    #[test]
    fn icon_edges_are_anti_aliased() {
        let (_, px) = Icon::rgba(32, Tone::Light, false);
        assert!(
            px.as_chunks::<4>()
                .0
                .iter()
                .any(|p| (1..0xff).contains(&p[3]))
        );
    }

    #[test]
    fn sni_pixmap_is_argb_in_network_order() {
        let size = 22;
        let (got, bytes) = Icon::argb_be(size, Tone::Light, true);
        assert_eq!(got, size);
        let (_, px) = Icon::rgba(size, Tone::Light, true);
        assert_eq!(bytes.len(), px.len());
        let mark = pixel(size, 12.0, 15.0);
        assert_eq!(bytes[mark * 4..mark * 4 + 4], [0xff, 0xff, 0xff, 0xff]);
        let dot = pixel(size, 20.5, 3.5);
        assert_eq!(bytes[dot * 4..dot * 4 + 4], [0xff, 0xe8, 0x32, 0x2b]);
        assert_eq!(bytes[..4], [0, 0, 0, 0]);
    }

    #[test]
    fn win32_icon_bits_are_bgra_with_a_word_aligned_mask() {
        for &size in Icon::SIZES {
            let s = size as usize;
            let (got, bgra, mask) = Icon::bgra_and_mask(size, Tone::Dark, false);
            assert_eq!(got, size);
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
