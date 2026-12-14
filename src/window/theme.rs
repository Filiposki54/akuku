use super::{INK, Palette, TextColors, Theme};
use crate::i18n::Text;

/// The window's own theme where the desktop has no palette for Akuku to follow: the system's
/// light or dark, or one of them pinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThemeChoice {
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|choice| choice.id() == id)
            .unwrap_or(Self::System)
    }

    pub fn label(self, text: &Text) -> &'static str {
        match self {
            Self::System => text.theme_system,
            Self::Light => text.theme_light,
            Self::Dark => text.theme_dark,
        }
    }

    /// The one the theme button switches to.
    pub(super) fn next(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn mode(self) -> Option<Theme> {
        match self {
            Self::System => None,
            Self::Light => Some(Theme::Light),
            Self::Dark => Some(Theme::Dark),
        }
    }

    pub(super) fn palette(self) -> Option<Palette> {
        match self.mode()? {
            Theme::Dark => Some(Palette::akuku(true)),
            Theme::Light => Some(Palette {
                background: 0xf6_f5_ee,
                foreground: INK,
                soft: 0x37_38_39,
                secondary: 0x49_4a_4b,
                accent: 0x85_53_00,
                accent_text: super::WHITE,
                dot: (INK, 0.22),
                idle_background: 0xe7_e6_de,
                preview_text: TextColors::LIGHT,
                ready: 0x16_66_39,
                ..Palette::akuku(false)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_choice_restores_overrides_and_falls_back_to_system() {
        for choice in ThemeChoice::ALL {
            let restored = ThemeChoice::from_id(choice.id());
            assert_eq!(restored, choice);
            match restored.mode() {
                None => assert!(restored.palette().is_none()),
                Some(Theme::Light) => {
                    assert!(restored.palette().unwrap().preview_text == TextColors::LIGHT)
                }
                Some(Theme::Dark) => {
                    assert!(restored.palette().unwrap().preview_text == TextColors::DARK)
                }
            }
        }
        assert!(ThemeChoice::from_id("unknown").palette().is_none());
    }

    #[test]
    fn theme_button_visits_every_choice_and_comes_back() {
        let mut seen = vec![ThemeChoice::System];
        let mut choice = ThemeChoice::System.next();
        while choice != ThemeChoice::System {
            seen.push(choice);
            choice = choice.next();
        }
        assert_eq!(seen, ThemeChoice::ALL);
    }
}
