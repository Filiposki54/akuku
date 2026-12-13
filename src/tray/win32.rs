//! The notification-area icon through the Win32 shell API. Its hidden window lives on the
//! thread that runs winit's event loop, which also pumps this window's messages.

use std::cell::RefCell;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, GetSystemMetrics, HICON, HMENU, MF_CHECKED,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW,
    RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use super::{
    CHECK_UPDATE_LABEL, Command, Icon, LIVE_TITLE, QUIT_LABEL, RESET_LABEL, Sender, TITLE,
    TOGGLE_LABEL, Tone,
};
use crate::window::windows_theme::WindowsTheme;

const CALLBACK: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const MENU_TOGGLE: usize = 1;
const MENU_QUIT: usize = 2;
const MENU_RESET: usize = 3;
const MENU_UPDATE: usize = 4;
const MENU_THEME: usize = 5;

struct State {
    sender: Sender,
    data: NOTIFYICONDATAW,
    taskbar_created: u32,
    update_label: String,
    update_enabled: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct Tray {
    hwnd: HWND,
    instance: HINSTANCE,
}

impl Tray {
    pub fn start(sender: Sender) -> Option<Self> {
        match unsafe { Self::create(sender) } {
            Ok(tray) => Some(tray),
            Err(e) => {
                eprintln!("Tray icon unavailable: {e}");
                None
            }
        }
    }

    unsafe fn create(sender: Sender) -> windows::core::Result<Self> {
        let instance: HINSTANCE = unsafe { GetModuleHandleW(PCWSTR::null()) }?.into();
        let class = w!("AkukuTray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(Self::wndproc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&wc) } == 0 {
            return Err(windows::core::Error::from_thread());
        }
        // A hidden top-level window, never shown: the popup menu needs a window that can take the
        // foreground, which a message-only window cannot.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class,
                w!("Akuku"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            )
        }?;
        let icon = match unsafe { Self::icon(instance, false) } {
            Ok(icon) => icon,
            Err(e) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                return Err(e);
            }
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: icon,
            ..Default::default()
        };
        Self::set_tip(&mut data, false);
        // Explorer broadcasts this when it starts or restarts, and the icon must be added again.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // Before Explorer is up (right after sign-in) this fails, and TaskbarCreated adds it later.
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        STATE.with_borrow_mut(|s| {
            *s = Some(State {
                sender,
                data,
                taskbar_created,
                update_label: CHECK_UPDATE_LABEL.into(),
                update_enabled: true,
            })
        });
        Ok(Tray { hwnd, instance })
    }

    /// Redraws the icon with or without the live dot: a new `HICON` replaces the old one.
    /// Call it on the thread that created the icon.
    pub fn set_live(&self, live: bool) {
        let Ok(icon) = (unsafe { Self::icon(self.instance, live) }) else {
            return;
        };
        let replaced = STATE.with_borrow_mut(|s| {
            let Some(state) = s.as_mut() else {
                return false;
            };
            let old = state.data.hIcon;
            state.data.hIcon = icon;
            Self::set_tip(&mut state.data, live);
            let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &state.data) };
            let _ = unsafe { DestroyIcon(old) };
            true
        });
        if !replaced {
            let _ = unsafe { DestroyIcon(icon) };
        }
    }

    pub fn set_update(&self, label: String, enabled: bool) {
        STATE.with_borrow_mut(|s| {
            if let Some(state) = s.as_mut() {
                state.update_label = label;
                state.update_enabled = enabled;
            }
        });
    }

    unsafe fn icon(instance: HINSTANCE, live: bool) -> windows::core::Result<HICON> {
        let want = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
        let (size, bgra, mask) = Icon::bgra_and_mask(want, Self::tone(), live);
        unsafe {
            CreateIcon(
                Some(instance),
                size as i32,
                size as i32,
                1,
                32,
                mask.as_ptr(),
                bgra.as_ptr(),
            )
        }
    }

    /// The taskbar follows the system theme: a light theme wants the dark mark. Any trouble reading
    /// the setting keeps the light mark, which shows on the dark default.
    fn tone() -> Tone {
        let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        let name = w!("SystemUsesLightTheme");
        let mut light = 0u32;
        let mut size = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                RRF_RT_REG_DWORD,
                None,
                Some(std::ptr::from_mut(&mut light).cast()),
                Some(&mut size),
            )
        };
        if status.is_ok() && light == 1 {
            Tone::Dark
        } else {
            Tone::Light
        }
    }

    fn set_tip(data: &mut NOTIFYICONDATAW, live: bool) {
        data.szTip.fill(0);
        let text = if live { LIVE_TITLE } else { TITLE };
        for (dst, src) in data.szTip.iter_mut().zip(text.encode_utf16()) {
            *dst = src;
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    unsafe fn add_themes(menu: HMENU) {
        let Ok(themes) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        let saved = WindowsTheme::from_id(&crate::setup::saved_theme());
        for (index, choice) in WindowsTheme::CHOICES.iter().enumerate() {
            let label = Self::wide(choice.label);
            let flags = if *choice == saved {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let _ =
                unsafe { AppendMenuW(themes, flags, MENU_THEME + index, PCWSTR(label.as_ptr())) };
        }
        // On success the parent menu owns the submenu.
        if unsafe { AppendMenuW(menu, MF_POPUP, themes.0 as usize, w!("Theme")) }.is_err() {
            let _ = unsafe { DestroyMenu(themes) };
        }
    }

    /// Shows the menu at the pointer and returns the chosen command.
    unsafe fn menu(hwnd: HWND, update_label: &str, update_enabled: bool) -> Option<Command> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        let (toggle, reset, update, quit) = (
            Self::wide(TOGGLE_LABEL),
            Self::wide(RESET_LABEL),
            Self::wide(update_label),
            Self::wide(QUIT_LABEL),
        );
        let update_flags = if update_enabled {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        let mut point = POINT::default();
        let chosen = unsafe {
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE, PCWSTR(toggle.as_ptr()));
            Self::add_themes(menu);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_RESET, PCWSTR(reset.as_ptr()));
            let _ = AppendMenuW(menu, update_flags, MENU_UPDATE, PCWSTR(update.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(quit.as_ptr()));
            let _ = GetCursorPos(&mut point);
            // Without the foreground the menu would not close when the user clicks elsewhere.
            let _ = SetForegroundWindow(hwnd);
            let flags = TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY;
            let chosen = TrackPopupMenu(menu, flags, point.x, point.y, None, hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            chosen.0 as usize
        };
        match chosen {
            MENU_TOGGLE => Some(Command::Toggle),
            MENU_RESET => Some(Command::ResetPairing),
            MENU_UPDATE if update_enabled => Some(Command::Update),
            MENU_QUIT => Some(Command::Quit),
            MENU_THEME.. => WindowsTheme::CHOICES
                .get(chosen - MENU_THEME)
                .copied()
                .map(Command::Theme),
            _ => None,
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // Clone what is needed and release the borrow: the menu's modal loop calls back in here.
        let Some((sender, data, taskbar_created, update_label, update_enabled)) = STATE
            .with_borrow(|s| {
                s.as_ref().map(|s| {
                    (
                        s.sender.clone(),
                        s.data,
                        s.taskbar_created,
                        s.update_label.clone(),
                        s.update_enabled,
                    )
                })
            })
        else {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };
        match msg {
            CALLBACK => {
                let command = match lparam.0 as u32 {
                    WM_LBUTTONUP => Some(Command::Toggle),
                    WM_RBUTTONUP | WM_CONTEXTMENU => unsafe {
                        Self::menu(hwnd, &update_label, update_enabled)
                    },
                    _ => None,
                };
                if let Some(command) = command {
                    sender.send(command);
                }
                LRESULT(0)
            }
            m if m == taskbar_created && taskbar_created != 0 => {
                let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Without NIM_DELETE a dead icon stays in the tray until the pointer passes over it.
        if let Some(state) = STATE.with_borrow_mut(Option::take) {
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &state.data) };
            let _ = unsafe { DestroyIcon(state.data.hIcon) };
        }
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}
