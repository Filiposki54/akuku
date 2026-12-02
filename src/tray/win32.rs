//! The notification-area icon through the Win32 shell API. Its hidden window lives on the
//! thread that runs winit's event loop, which also pumps this window's messages.

use std::cell::RefCell;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, GetCursorPos, GetSystemMetrics, HICON, MF_SEPARATOR, MF_STRING, PostMessageW,
    RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use super::{Command, Icon, QUIT_LABEL, Sender, TITLE, TOGGLE_LABEL};

const CALLBACK: u32 = WM_APP + 1;
const ICON_ID: u32 = 1;
const MENU_TOGGLE: usize = 1;
const MENU_QUIT: usize = 2;

struct State {
    sender: Sender,
    data: NOTIFYICONDATAW,
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

pub struct Tray {
    hwnd: HWND,
    icon: HICON,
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
        let wc = WNDCLASSW { lpfnWndProc: Some(Self::wndproc), hInstance: instance, lpszClassName: class, ..Default::default() };
        if unsafe { RegisterClassW(&wc) } == 0 {
            return Err(windows::core::Error::from_thread());
        }
        // A hidden top-level window, never shown: the popup menu needs a window that can take the
        // foreground, which a message-only window cannot.
        let hwnd = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("Akuku"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(instance), None)
        }?;
        let icon = match unsafe { Self::icon(instance) } {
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
        for (dst, src) in data.szTip.iter_mut().zip(TITLE.encode_utf16().take(127)) {
            *dst = src;
        }
        // Explorer broadcasts this when it starts or restarts, and the icon must be added again.
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        // Before Explorer is up (right after sign-in) this fails, and TaskbarCreated adds it later.
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
        STATE.with_borrow_mut(|s| *s = Some(State { sender, data, taskbar_created }));
        Ok(Tray { hwnd, icon })
    }

    unsafe fn icon(instance: HINSTANCE) -> windows::core::Result<HICON> {
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64);
        let (bgra, mask) = Icon::bgra_and_mask(size as u32);
        unsafe { CreateIcon(Some(instance), size, size, 1, 32, mask.as_ptr(), bgra.as_ptr()) }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Shows the menu at the pointer and returns the chosen command.
    unsafe fn menu(hwnd: HWND) -> Option<Command> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        let (toggle, quit) = (Self::wide(TOGGLE_LABEL), Self::wide(QUIT_LABEL));
        let mut point = POINT::default();
        let chosen = unsafe {
            let _ = AppendMenuW(menu, MF_STRING, MENU_TOGGLE, PCWSTR(toggle.as_ptr()));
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
            MENU_QUIT => Some(Command::Quit),
            _ => None,
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // Clone what is needed and release the borrow: the menu's modal loop calls back in here.
        let Some((sender, data, taskbar_created)) =
            STATE.with_borrow(|s| s.as_ref().map(|s| (s.sender.clone(), s.data, s.taskbar_created)))
        else {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };
        match msg {
            CALLBACK => {
                let command = match lparam.0 as u32 {
                    WM_LBUTTONUP => Some(Command::Toggle),
                    WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { Self::menu(hwnd) },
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
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DestroyIcon(self.icon);
        }
    }
}
