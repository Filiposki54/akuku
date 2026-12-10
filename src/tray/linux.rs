//! StatusNotifierItem over D-Bus (KDE, GNOME with the AppIndicator extension, waybar, and most
//! other panels). Pure Rust, so it needs no GTK or libappindicator.

use std::sync::{Arc, Mutex};
use std::thread;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::StandardItem;
use ksni::{MenuItem, OfflineReason, ToolTip};

use super::{
    Command, Icon, LIVE_TITLE, QUIT_LABEL, RESET_LABEL, Sender, TITLE, TOGGLE_LABEL, Tone,
};

const ICON_SIZES: [u32; 4] = [22, 32, 48, 64];
/// Most Linux panels are dark, so the mark is light.
const TONE: Tone = Tone::Light;

struct Item {
    sender: Sender,
    live: bool,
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
        vec![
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
            MenuItem::Separator,
            StandardItem {
                label: QUIT_LABEL.into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|item: &mut Self| item.sender.send(Command::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn watcher_offline(&self, _: OfflineReason) -> bool {
        // The panel went away; bring a hidden window back. The icon returns with the panel.
        self.sender.send(Command::Show);
        true
    }
}

pub struct Tray {
    handle: Arc<Mutex<Option<Handle<Item>>>>,
}

impl Tray {
    /// Registers the icon on a background thread, so a slow or missing D-Bus never delays the
    /// window. Without a session bus or a StatusNotifierWatcher it does nothing.
    pub fn start(sender: Sender) -> Self {
        let handle = Arc::new(Mutex::new(None));
        let slot = handle.clone();
        let register = move || {
            if let Ok(h) = (Item {
                sender,
                live: false,
            })
            .spawn()
            {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
            }
        };
        let _ = thread::Builder::new().name("tray".into()).spawn(register);
        Tray { handle }
    }

    /// Redraws the icon with or without the live dot. The panel is sent the new pixmap.
    pub fn set_live(&self, live: bool) {
        let handle = self.handle.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = handle.as_ref() {
            // Waits for the tray service to take the change, so two calls cannot cross over.
            let _ = h.update(|item: &mut Item| item.live = live);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some(h) = self.handle.lock().unwrap_or_else(|e| e.into_inner()).take() {
            // Do not wait: the process is about to exit and closing the bus removes the icon anyway.
            drop(h.shutdown());
        }
    }
}
