//! StatusNotifierItem over D-Bus (KDE, GNOME with the AppIndicator extension, waybar, and most
//! other panels). Pure Rust, so it needs no GTK or libappindicator.

use std::sync::{Arc, Mutex};
use std::thread;

use crate::setup;
use crate::window::omarchy::Omarchy;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{MenuItem, OfflineReason, ToolTip};

use super::{
    CHECK_UPDATE_LABEL, Command, Icon, LIVE_TITLE, QUIT_LABEL, RESET_LABEL, Sender, TITLE,
    TOGGLE_LABEL, Tone,
};

const ICON_SIZES: [u32; 4] = [22, 32, 48, 64];
/// Most Linux panels are dark, so the mark is light.
const TONE: Tone = Tone::Light;

struct Item {
    sender: Sender,
    live: bool,
    update_label: String,
    update_enabled: bool,
}

impl Item {
    fn theme_menu(&self) -> Option<MenuItem<Self>> {
        let themes = Omarchy::detect()?;
        let choices = themes.choices();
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
            select: Box::new(move |_: &mut Self, index| {
                if let Some((id, _)) = choices.get(index)
                    && let Err(error) = setup::save_theme(id)
                {
                    eprintln!("Could not save theme: {error}");
                }
            }),
        };
        Some(
            SubMenu {
                label: "Theme".into(),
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
        let title = if self.live { LIVE_TITLE } else { TITLE };
        ToolTip {
            title: title.into(),
            description: "Phone webcam".into(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.sender.send(Command::Toggle);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut menu = vec![
            StandardItem {
                label: TOGGLE_LABEL.into(),
                activate: Box::new(|item: &mut Self| item.sender.send(Command::Toggle)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: RESET_LABEL.into(),
                activate: Box::new(|item: &mut Self| item.sender.send(Command::ResetPairing)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: self.update_label.clone(),
                enabled: self.update_enabled,
                activate: Box::new(|item: &mut Self| item.sender.send(Command::Update)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: QUIT_LABEL.into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|item: &mut Self| item.sender.send(Command::Quit)),
                ..Default::default()
            }
            .into(),
        ];
        if let Some(themes) = self.theme_menu() {
            menu.insert(1, themes);
        }
        menu
    }

    fn watcher_offline(&self, _: OfflineReason) -> bool {
        // The panel went away; bring a hidden window back. The icon returns with the panel.
        self.sender.send(Command::Show);
        true
    }
}

struct Inner {
    handle: Option<Handle<Item>>,
    live: bool,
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
        let inner = Arc::new(Mutex::new(Inner {
            handle: None,
            live: false,
            update_label: CHECK_UPDATE_LABEL.into(),
            update_enabled: true,
        }));
        let slot = inner.clone();
        let register = move || {
            let (live, update_label, update_enabled) = {
                let s = slot.lock().unwrap_or_else(|e| e.into_inner());
                (s.live, s.update_label.clone(), s.update_enabled)
            };
            if let Ok(h) = (Item {
                sender,
                live,
                update_label: update_label.clone(),
                update_enabled,
            })
            .spawn()
            {
                let mut s = slot.lock().unwrap_or_else(|e| e.into_inner());
                if s.live != live
                    || s.update_label != update_label
                    || s.update_enabled != update_enabled
                {
                    let (live, label, enabled) = (s.live, s.update_label.clone(), s.update_enabled);
                    let _ = h.update(|item: &mut Item| {
                        item.live = live;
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
