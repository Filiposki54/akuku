//! StatusNotifierItem over D-Bus (KDE, GNOME with the AppIndicator extension, waybar, and most
//! other panels). Pure Rust, so it needs no GTK or libappindicator.

use std::sync::{Arc, Mutex};
use std::thread;

use crate::i18n::{LangChoice, Text};
use crate::setup;
use crate::window::omarchy::Omarchy;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, Submenu};
use ksni::{Error, MenuItem, ToolTip};

use super::{Command, Icon, Sender, TITLE, Tone};

const ICON_SIZES: [u32; 4] = [22, 32, 48, 64];
/// Most Linux panels are dark, so the mark is light.
const TONE: Tone = Tone::Light;

struct Item {
    sender: Sender,
    live: bool,
    framing: bool,
    blur: bool,
    lang: LangChoice,
    update_label: String,
    update_enabled: bool,
}

impl Item {
    fn text(&self) -> &'static Text {
        self.lang.resolve().text()
    }

    fn language_menu(&self) -> MenuItem<Self> {
        let text = self.text();
        let selected = LangChoice::ALL
            .iter()
            .position(|&c| c == self.lang)
            .unwrap_or(0);
        let group = RadioGroup {
            selected,
            options: LangChoice::ALL
                .iter()
                .map(|&choice| RadioItem {
                    label: choice.menu_label(text).into(),
                    ..Default::default()
                })
                .collect(),
            select: Box::new(|item: &mut Self, index, _| {
                if let Some(&choice) = LangChoice::ALL.get(index) {
                    item.lang = choice;
                    item.sender.send(Command::Language(choice));
                }
            }),
        };
        Submenu {
            label: text.tray_language.into(),
            submenu: vec![group.into()],
            ..Default::default()
        }
        .into()
    }

    fn theme_menu(&self) -> Option<MenuItem<Self>> {
        let themes = Omarchy::detect()?;
        let text = self.text();
        // A single underscore would mark a menu mnemonic.
        let choices: Vec<(String, String)> = themes
            .ids()
            .into_iter()
            .map(|id| {
                let label = Omarchy::label(&id, text).replace('_', "__");
                (id, label)
            })
            .collect();
        let saved = setup::saved_theme();
        let selected = choices.iter().position(|(id, _)| id == &saved).unwrap_or(0);
        let group = RadioGroup {
            selected,
            options: choices
                .iter()
                .map(|(_, label)| RadioItem {
                    label: label.clone(),
                    ..Default::default()
                })
                .collect(),
            select: Box::new(move |_: &mut Self, index, _| {
                if let Some((id, _)) = choices.get(index)
                    && let Err(error) = setup::save_theme(id)
                {
                    eprintln!("Could not save theme: {error}");
                }
            }),
        };
        Some(
            Submenu {
                label: self.text().tray_theme.into(),
                submenu: vec![group.into()],
                ..Default::default()
            }
            .into(),
        )
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "akuku".into()
    }

    fn title(&self) -> String {
        TITLE.into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        ICON_SIZES
            .iter()
            .map(|&size| {
                let (side, data) = Icon::argb_be(size, TONE, self.live);
                ksni::Icon {
                    width: side as i32,
                    height: side as i32,
                    data,
                }
            })
            .collect()
    }

    fn tool_tip(&self) -> ToolTip {
        let text = self.text();
        let title = if self.live {
            text.tray_live_title
        } else {
            TITLE
        };
        ToolTip {
            title: title.into(),
            description: text.tray_tooltip_desc.into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        self.sender.send(Command::Toggle);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let text = self.text();
        let mut menu = vec![
            StandardItem {
                label: text.tray_toggle.into(),
                activate: Box::new(|item: &mut Self, _| item.sender.send(Command::Toggle)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: text.ctl_auto_framing.into(),
                checked: self.framing,
                activate: Box::new(|item: &mut Self, _| {
                    item.sender.send(Command::Framing(!item.framing))
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: text.ctl_blur.into(),
                checked: self.blur,
                activate: Box::new(|item: &mut Self, _| {
                    item.sender.send(Command::Blur(!item.blur))
                }),
                ..Default::default()
            }
            .into(),
            self.language_menu(),
            MenuItem::Separator,
            StandardItem {
                label: text.tray_reset_pairing.into(),
                activate: Box::new(|item: &mut Self, _| item.sender.send(Command::ResetPairing)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.update_label.clone(),
                enabled: self.update_enabled,
                activate: Box::new(|item: &mut Self, _| item.sender.send(Command::Update)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: text.tray_quit.into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|item: &mut Self, _| item.sender.send(Command::Quit)),
                ..Default::default()
            }
            .into(),
        ];
        if let Some(themes) = self.theme_menu() {
            menu.insert(1, themes);
        }
        menu
    }

    fn tray_unavailable(&self, _: Error) -> bool {
        // The panel went away; bring a hidden window back. The icon returns with the panel.
        self.sender.send(Command::Show);
        true
    }
}

struct Inner {
    handle: Option<Handle<Item>>,
    live: bool,
    framing: bool,
    blur: bool,
    lang: LangChoice,
    update_label: String,
    update_enabled: bool,
}

pub struct Tray {
    inner: Arc<Mutex<Inner>>,
}

impl Tray {
    /// Registers the icon on a background thread, so a slow or missing D-Bus never delays the
    /// window. Without a session bus or a StatusNotifierWatcher it does nothing.
    pub fn start(sender: Sender) -> Self {
        let lang = setup::saved_lang();
        let inner = Arc::new(Mutex::new(Inner {
            handle: None,
            live: false,
            framing: false,
            blur: false,
            lang,
            update_label: lang.resolve().text().tray_check_update.into(),
            update_enabled: true,
        }));
        let slot = inner.clone();
        let register = move || {
            let (live, framing, blur, lang, update_label, update_enabled) = {
                let s = slot.lock().unwrap_or_else(|e| e.into_inner());
                (
                    s.live,
                    s.framing,
                    s.blur,
                    s.lang,
                    s.update_label.clone(),
                    s.update_enabled,
                )
            };
            if let Ok(h) = (Item {
                sender,
                live,
                framing,
                blur,
                lang,
                update_label: update_label.clone(),
                update_enabled,
            })
            .spawn()
            {
                let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
                if s.live != live
                    || s.framing != framing
                    || s.blur != blur
                    || s.lang != lang
                    || s.update_label != update_label
                    || s.update_enabled != update_enabled
                {
                    let (live, framing, blur, lang, label, enabled) = (
                        s.live,
                        s.framing,
                        s.blur,
                        s.lang,
                        s.update_label.clone(),
                        s.update_enabled,
                    );
                    let _ = h.update(|item: &mut Item| {
                        item.live = live;
                        item.framing = framing;
                        item.blur = blur;
                        item.lang = lang;
                        item.update_label = label;
                        item.update_enabled = enabled;
                    });
                }
                s.handle = Some(h);
            }
        };
        let _ = thread::Builder::new().name("tray".into()).spawn(register);
        Tray { inner }
    }

    /// Redraws the icon with or without the live dot. The panel is sent the new pixmap.
    pub fn set_live(&self, live: bool) {
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.live = live;
        if let Some(h) = s.handle.as_ref() {
            // Waits for the tray service to take the change, so two calls cannot cross over.
            let _ = h.update(|item: &mut Item| item.live = live);
        }
    }

    pub fn set_update(&self, label: String, enabled: bool) {
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.update_label = label.clone();
        s.update_enabled = enabled;
        if let Some(h) = s.handle.as_ref() {
            let _ = h.update(|item: &mut Item| {
                item.update_label = label;
                item.update_enabled = enabled;
            });
        }
    }

    pub fn set_lang(&self, lang: LangChoice) {
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.lang = lang;
        if let Some(h) = s.handle.as_ref() {
            let _ = h.update(|item: &mut Item| item.lang = lang);
        }
    }

    pub fn set_framing(&self, on: bool) {
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.framing = on;
        if let Some(h) = s.handle.as_ref() {
            let _ = h.update(|item: &mut Item| item.framing = on);
        }
    }

    pub fn set_blur(&self, on: bool) {
        let mut s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        s.blur = on;
        if let Some(h) = s.handle.as_ref() {
            let _ = h.update(|item: &mut Item| item.blur = on);
        }
    }

    /// Rebuilds the menu, so the theme picked in the window is the one ticked.
    pub fn theme_changed(&self) {
        let s = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = s.handle.as_ref() {
            let _ = h.update(|_: &mut Item| {});
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(h) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .handle
            .take()
        {
            // Do not wait: the process is about to exit and closing the bus removes the icon anyway.
            drop(h.shutdown());
        }
    }
}
