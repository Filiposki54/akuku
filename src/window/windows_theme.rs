use super::{INK, Palette, TextColors, Theme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowsTheme {
    pub id: &'static str,
    pub label: &'static str,
    pub mode: Option<Theme>,
}

impl WindowsTheme {
    pub const CHOICES: [Self; 3] = [
        Self {
            id: "system",
            label: "Follow Windows",
            mode: None,
        },
        Self {
            id: "light",
            label: "Light",
            mode: Some(Theme::Light),
        },
        Self {
            id: "dark",
            label: "Dark",
            mode: Some(Theme::Dark),
        },
    ];

    pub fn from_id(id: &str) -> Self {
        Self::CHOICES
            .into_iter()
            .find(|choice| choice.id == id)
            .unwrap_or(Self::CHOICES[0])
    }

    pub(super) fn palette(self) -> Option<Palette> {
        match self.mode? {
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
    fn windows_theme_restores_overrides_and_falls_back_to_system() {
        for choice in WindowsTheme::CHOICES {
            let restored = WindowsTheme::from_id(choice.id);
            assert_eq!(restored, choice, "{}", choice.label);
            match restored.mode {
                None => assert!(restored.palette().is_none()),
                Some(Theme::Light) => {
                    assert!(restored.palette().unwrap().preview_text == TextColors::LIGHT)
                }
                Some(Theme::Dark) => {
                    assert!(restored.palette().unwrap().preview_text == TextColors::DARK)
                }
            }
        }
        assert!(WindowsTheme::from_id("unknown").palette().is_none());
    }
}
