//! Omarchy replaces the entire current theme directory on every switch.
//! Read only palette data, never run a theme or change the desktop.
use std::fs;
use std::path::{Path, PathBuf};

use super::{Palette, TextColors};
use crate::i18n::Text;

pub(crate) struct Omarchy {
    current: PathBuf,
    custom: PathBuf,
    stock: PathBuf,
}

impl Omarchy {
    pub(crate) fn detect() -> Option<Self> {
        let home = std::env::home_dir()?;
        let current = home.join(".local/state/omarchy/current/theme/colors.toml");
        if !current.is_file() {
            return None;
        }
        let stock = std::env::var_os("OMARCHY_PATH")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from("/usr/share/omarchy"));
        Some(Self {
            current,
            custom: home.join(".config/omarchy/themes"),
            stock: stock.join("themes"),
        })
    }

    /// Every choice the tray and the theme button offer, in their order.
    pub(crate) fn ids(&self) -> Vec<String> {
        let mut names = std::collections::BTreeSet::new();
        for root in [&self.stock, &self.custom] {
            for entry in fs::read_dir(root).into_iter().flatten().flatten() {
                if let Ok(name) = entry.file_name().into_string()
                    && !name.starts_with('.')
                    && !name.chars().any(char::is_control)
                    && entry.path().join("colors.toml").is_file()
                {
                    names.insert(name);
                }
            }
        }
        ["system".into(), "default".into()]
            .into_iter()
            .chain(names.into_iter().map(|name| format!("theme:{name}")))
            .collect()
    }

    /// The choice after @current, for the theme button. A choice that went away starts over.
    pub(super) fn next(&self, current: &str) -> String {
        let ids = self.ids();
        let after = ids
            .iter()
            .position(|id| id == current)
            .map_or(0, |i| (i + 1) % ids.len());
        ids[after].clone()
    }

    /// The name a choice goes by, worked out from its id alone.
    pub(crate) fn label(choice: &str, text: &Text) -> String {
        match choice.strip_prefix("theme:") {
            Some(name) => name
                .split('-')
                .filter_map(|word| {
                    let mut chars = word.chars();
                    Some(format!(
                        "{}{}",
                        chars.next()?.to_uppercase(),
                        chars.as_str()
                    ))
                })
                .collect::<Vec<_>>()
                .join(" "),
            None if choice == "default" => "Akuku".into(),
            None => text.theme_system.into(),
        }
    }

    pub(super) fn resolve(&self, choice: &str) -> Option<Palette> {
        if choice == "default" {
            return None;
        }
        if let Some(name) = choice.strip_prefix("theme:")
            && Path::new(name).file_name()?.to_str()? == name
        {
            for root in [&self.custom, &self.stock] {
                if let Some(colors) = Self::read(&root.join(name).join("colors.toml")) {
                    return Some(colors);
                }
            }
        }
        Self::read(&self.current)
    }

    pub(super) fn read(path: &Path) -> Option<Palette> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() > 64 * 1024 {
            return None;
        }
        let text = fs::read_to_string(path).ok()?;
        // The flat #rrggbb keys shared by stock and user themes.
        let color = |key: &str| {
            text.lines().find_map(|line| {
                let (name, value) = line.split_once('=')?;
                if name.trim() != key {
                    return None;
                }
                let value = value.trim().strip_prefix(['"', '\''])?;
                let (hex, _) = value.strip_prefix('#')?.split_once(['"', '\''])?;
                (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                    .then(|| u32::from_str_radix(hex, 16).ok())
                    .flatten()
            })
        };
        let background = color("background")?;
        let foreground = color("foreground")?;
        let accent = color("accent")?;
        Some(Palette {
            background,
            foreground,
            accent,
            accent_text: Self::accent_text(accent),
            soft: foreground,
            secondary: foreground,
            dot: (background, 0.23),
            idle_background: background,
            preview_text: TextColors::themed(foreground),
            ready: color("green").unwrap_or(accent),
            sidebar: color("dark_background").unwrap_or(background),
            panel_text: TextColors::themed(foreground),
        })
    }

    /// The label and icons on an accent-filled button: the brand ink or white, whichever reads
    /// better on this theme's accent, because an accent can be as light as Akuku yellow or as dark
    /// as a deep blue. The theme's own two colors are not enough here, since a pair that suits text
    /// on the background can still leave an accent in the middle of both.
    fn accent_text(accent: u32) -> u32 {
        if Self::contrast(accent, super::WHITE) >= Self::contrast(accent, super::INK) {
            super::WHITE
        } else {
            super::INK
        }
    }

    /// The WCAG contrast ratio of two `0xrrggbb` colors, from 1 to 21.
    fn contrast(a: u32, b: u32) -> f32 {
        let luminance = |color: u32| {
            let channel = |shift: u32| {
                let value = ((color >> shift) & 0xff) as f32 / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::EN;

    #[test]
    fn follows_changes_and_keeps_a_local_override() {
        let root = std::env::temp_dir().join(format!("akuku-theme-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let themes = Omarchy {
            current: root.join("current/colors.toml"),
            custom: root.join("custom"),
            stock: root.join("stock"),
        };
        let write = |path: &Path, accent: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(
                path,
                format!(
                    "background = \"#101010\"\nforeground = \"#eeeeee\"\naccent = \"#{accent}\"\n"
                ),
            )
            .unwrap();
        };
        let custom = themes.custom.join("night-sky/colors.toml");
        write(&themes.current, "dd8800");
        write(&themes.stock.join("night-sky/colors.toml"), "cccccc");
        write(&custom, "88ccee");
        assert_eq!(themes.ids().len(), 3);
        assert_eq!(themes.next("system"), "default");
        assert_eq!(themes.next("default"), "theme:night-sky");
        assert_eq!(themes.next("theme:night-sky"), "system");
        assert_eq!(themes.next("theme:gone"), "system");
        assert_eq!(Omarchy::label("theme:night-sky", &EN), "Night Sky");
        assert_eq!(Omarchy::label("system", &EN), "System");
        assert_eq!(themes.resolve("system").unwrap().accent, 0xdd8800);
        fs::rename(root.join("current"), root.join("old")).unwrap();
        write(&themes.current, "11aa99");
        assert_eq!(themes.resolve("system").unwrap().accent, 0x11aa99);
        assert_eq!(themes.resolve("theme:night-sky").unwrap().accent, 0x88ccee);
        fs::remove_file(custom).unwrap();
        assert_eq!(themes.resolve("theme:night-sky").unwrap().accent, 0xcccccc);
        assert_eq!(themes.resolve("theme:../old").unwrap().accent, 0x11aa99);
        assert!(themes.resolve("default").is_none());
        write(&themes.current, "bad");
        assert!(themes.resolve("system").is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
