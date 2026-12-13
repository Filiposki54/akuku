//! Compile-time checked translations for the desktop window, banner and tray menu.
//!
//! Adding a field to `Text` fails to compile until every language in `Lang` defines it, so
//! translations cannot silently drift out of sync.

use crate::update::Version;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LangChoice {
    #[default]
    Auto,
    En,
    Pl,
    Es,
    Ja,
}

impl LangChoice {
    pub const ALL: [LangChoice; 5] = [Self::Auto, Self::En, Self::Pl, Self::Es, Self::Ja];

    pub fn id(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::Pl => "pl",
            Self::Es => "es",
            Self::Ja => "ja",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "en" => Self::En,
            "pl" => Self::Pl,
            "es" => Self::Es,
            "ja" => Self::Ja,
            _ => Self::Auto,
        }
    }

    pub fn resolve(self) -> Lang {
        match self {
            Self::Auto => Lang::detect(),
            Self::En => Lang::En,
            Self::Pl => Lang::Pl,
            Self::Es => Lang::Es,
            Self::Ja => Lang::Ja,
        }
    }

    pub fn menu_label(self, active: &Text) -> &'static str {
        match self {
            Self::Auto => active.lang_auto,
            Self::En => "English",
            Self::Pl => "Polski",
            Self::Es => "Español",
            Self::Ja => "日本語",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Pl,
    Es,
    Ja,
}

impl Lang {
    #[cfg(test)]
    pub const ALL: [Lang; 4] = [Self::En, Self::Pl, Self::Es, Self::Ja];

    pub fn from_tag(tag: &str) -> Option<Self> {
        let lower = tag.trim().to_ascii_lowercase();
        let primary = lower
            .split(['_', '-', '.', '@'])
            .next()
            .filter(|s| !s.is_empty())?;
        match primary {
            "en" => Some(Self::En),
            "pl" => Some(Self::Pl),
            "es" => Some(Self::Es),
            "ja" | "jp" => Some(Self::Ja),
            _ => None,
        }
    }

    pub fn detect() -> Self {
        #[cfg(windows)]
        if let Some(lang) = Self::detect_windows() {
            return lang;
        }
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && let Some(lang) = Self::from_tag(&value)
            {
                return lang;
            }
        }
        Self::En
    }

    #[cfg(windows)]
    fn detect_windows() -> Option<Self> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        let primary = unsafe { GetUserDefaultUILanguage() } & 0x03ff;
        match primary {
            0x09 => Some(Self::En),
            0x15 => Some(Self::Pl),
            0x0a => Some(Self::Es),
            0x11 => Some(Self::Ja),
            _ => None,
        }
    }

    pub fn text(self) -> &'static Text {
        match self {
            Self::En => &EN,
            Self::Pl => &PL,
            Self::Es => &ES,
            Self::Ja => &JA,
        }
    }
}

pub struct Text {
    // Tray menu
    pub tray_live_title: &'static str,
    pub tray_tooltip_desc: &'static str,
    pub tray_toggle: &'static str,
    pub tray_theme: &'static str,
    pub tray_language: &'static str,
    pub lang_auto: &'static str,
    pub tray_reset_pairing: &'static str,
    pub tray_check_update: &'static str,
    pub tray_checking_updates: &'static str,
    pub tray_quit: &'static str,
    tray_update_to: &'static str,
    tray_retry_update: &'static str,
    tray_downloading_pct: &'static str,
    tray_downloading: &'static str,
    tray_installing: &'static str,

    // Update banners
    pub banner_checking: &'static str,
    pub banner_ok: &'static str,
    pub banner_update: &'static str,
    pub banner_download: &'static str,
    pub banner_retry: &'static str,
    banner_up_to_date: &'static str,
    banner_available: &'static str,
    banner_downloading_pct: &'static str,
    banner_downloading_mb: &'static str,
    banner_installing: &'static str,
    banner_failed: &'static str,

    // Shell / header / pills
    pub status_check_setup: &'static str,
    pub status_connecting: &'static str,
    pub status_waiting_for_phone: &'static str,
    pub status_hotspot: &'static str,
    pub scan_with: &'static str,
    pub scan_with_iphone: &'static str,
    pub scan_with_phone: &'static str,
    pub scan_hotspot_keep: &'static str,
    pub scan_wifi_same: &'static str,
    pub scan_prompt_short: &'static str,
    pub scan_prompt_long: &'static str,
    pub scan_next_allow: &'static str,
    pub no_system_camera_short: &'static str,
    pub reinstall_restore_camera: &'static str,
    pub keep_iphone_cable: &'static str,
    pub encrypted_connection: &'static str,
    pub label_get_connected: &'static str,
    pub label_status: &'static str,
    pub no_wifi_short: &'static str,
    pub no_wifi_long: &'static str,
    pub no_wifi_plug_in_usb: &'static str,
    pub pill_live: &'static str,
    pub pill_paused: &'static str,

    // Idle steps & hints
    pub step_1_title: &'static str,
    pub step_1_note: &'static str,
    pub step_2_title: &'static str,
    pub step_2_note: &'static str,
    pub step_3_title: &'static str,
    pub step_3_note: &'static str,
    pub other_usb_label: &'static str,
    pub other_usb_note: &'static str,
    pub other_iphone_label: &'static str,
    pub other_iphone_note: &'static str,
    pub scan_wifi_title: &'static str,
    pub scan_wifi_note: &'static str,
    pub scan_wifi_instead_note: &'static str,
    pub scan_hotspot_title: &'static str,
    pub scan_hotspot_note: &'static str,
    pub chip_waiting: &'static str,
    pub chip_usb_unavailable: &'static str,
    pub chip_no_camera: &'static str,
    pub fault_usb_headline: &'static str,
    pub fault_no_camera: &'static str,
    pub fault_no_camera_detail: &'static str,

    // Idle states
    pub idle_starting_usb: &'static str,
    pub idle_phone_connected: &'static str,
    pub idle_waiting_video: &'static str,
    pub idle_iphone_hotspot: &'static str,
    pub idle_scan_with_iphone: &'static str,
    pub idle_phone_plugged_in: &'static str,
    pub idle_enable_usb_debug: &'static str,
    pub idle_confirm_usb_debug: &'static str,
    pub idle_turn_on_camera_page: &'static str,
    pub idle_connect_phone: &'static str,
    idle_phone_connected_path: &'static str,
    idle_usb_unavailable_err: &'static str,

    // Live sidebar & camera controls
    pub camera_button: &'static str,
    pub close_button: &'static str,
    pub tab_stream: &'static str,
    pub tab_image: &'static str,
    pub tab_info: &'static str,
    pub reload_phone_page: &'static str,
    pub ctl_lens: &'static str,
    pub ctl_quality: &'static str,
    pub ctl_frame_rate: &'static str,
    pub ctl_picture: &'static str,
    pub ctl_microphone: &'static str,
    pub ctl_rotation: &'static str,
    pub ctl_flip: &'static str,
    pub ctl_reset: &'static str,
    pub ctl_zoom: &'static str,
    pub ctl_exposure: &'static str,
    pub ctl_brightness: &'static str,
    pub ctl_focus: &'static str,
    pub ctl_metering: &'static str,
    pub action_mute: &'static str,
    pub action_pause: &'static str,
    pub action_resume: &'static str,
    pub live_keys_hint: &'static str,
    pub row_phone: &'static str,
    pub row_connection: &'static str,
    pub row_system_camera: &'static str,
    pub headline_preview_only: &'static str,
    pub headline_picture_paused: &'static str,
    pub headline_choose_akuku: &'static str,
    pub missing_macos: &'static str,
    pub missing_camera: &'static str,
    pub conn_usb_camera: &'static str,
    pub conn_wifi_encrypted: &'static str,
    pub conn_iphone_cable_encrypted: &'static str,
    pub conn_usb: &'static str,
    device_line_linux: &'static str,
    device_line_win: &'static str,
    #[cfg_attr(any(target_os = "linux", windows), allow(dead_code))]
    pub device_line_other: &'static str,

    // Window title status
    pub title_usb_camera: &'static str,
    pub title_starting_usb: &'static str,
    pub title_usb: &'static str,
    pub title_wifi: &'static str,
    pub title_iphone_cable: &'static str,
    pub title_iphone_hotspot: &'static str,
    pub title_no_debugging: &'static str,
    pub title_unauthorized: &'static str,
    pub title_usb_ready: &'static str,
    pub title_scan_or_usb: &'static str,
    pub title_plug_in_usb: &'static str,
    pub title_paused_suffix: &'static str,
    pub title_no_virtual_camera: &'static str,
}

impl Text {
    pub fn tray_update_to(&self, v: &Version) -> String {
        self.tray_update_to.replace("{v}", &v.to_string())
    }

    pub fn tray_retry_update(&self, v: &Version) -> String {
        self.tray_retry_update.replace("{v}", &v.to_string())
    }

    pub fn tray_downloading_pct(&self, v: &Version, pct: u64) -> String {
        self.tray_downloading_pct
            .replace("{v}", &v.to_string())
            .replace("{pct}", &pct.to_string())
    }

    pub fn tray_downloading(&self, v: &Version) -> String {
        self.tray_downloading.replace("{v}", &v.to_string())
    }

    pub fn tray_installing(&self, v: &Version) -> String {
        self.tray_installing.replace("{v}", &v.to_string())
    }

    pub fn banner_up_to_date(&self, v: &str) -> String {
        self.banner_up_to_date.replace("{v}", v)
    }

    pub fn banner_available(&self, v: &Version) -> String {
        self.banner_available.replace("{v}", &v.to_string())
    }

    pub fn banner_downloading_pct(&self, v: &Version, pct: u64) -> String {
        self.banner_downloading_pct
            .replace("{v}", &v.to_string())
            .replace("{pct}", &pct.to_string())
    }

    pub fn banner_downloading_mb(&self, v: &Version, mb: f64) -> String {
        self.banner_downloading_mb
            .replace("{v}", &v.to_string())
            .replace("{mb}", &format!("{mb:.1}"))
    }

    pub fn banner_installing(&self, v: &Version) -> String {
        self.banner_installing.replace("{v}", &v.to_string())
    }

    pub fn banner_failed(&self, reason: &str) -> String {
        self.banner_failed.replace("{reason}", reason)
    }

    pub fn idle_phone_connected_path(&self, path: &str) -> String {
        self.idle_phone_connected_path.replace("{path}", path)
    }

    pub fn idle_usb_unavailable_err(&self, err: &str) -> String {
        self.idle_usb_unavailable_err.replace("{err}", err)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn device_line_linux(&self, name: &str, dev: &str) -> String {
        self.device_line_linux
            .replace("{name}", name)
            .replace("{dev}", dev)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn device_line_win(&self, name: &str) -> String {
        self.device_line_win.replace("{name}", name)
    }

    pub fn steps(&self) -> [(&'static str, &'static str); 3] {
        [
            (self.step_1_title, self.step_1_note),
            (self.step_2_title, self.step_2_note),
            (self.step_3_title, self.step_3_note),
        ]
    }

    pub fn other_paths(&self) -> [(&'static str, &'static str); 2] {
        [
            (self.other_usb_label, self.other_usb_note),
            (self.other_iphone_label, self.other_iphone_note),
        ]
    }

    #[cfg(test)]
    fn all_strings(&self) -> Vec<&'static str> {
        vec![
            self.tray_live_title,
            self.tray_tooltip_desc,
            self.tray_toggle,
            self.tray_theme,
            self.tray_language,
            self.lang_auto,
            self.tray_reset_pairing,
            self.tray_check_update,
            self.tray_checking_updates,
            self.tray_quit,
            self.tray_update_to,
            self.tray_retry_update,
            self.tray_downloading_pct,
            self.tray_downloading,
            self.tray_installing,
            self.banner_checking,
            self.banner_ok,
            self.banner_update,
            self.banner_download,
            self.banner_retry,
            self.banner_up_to_date,
            self.banner_available,
            self.banner_downloading_pct,
            self.banner_downloading_mb,
            self.banner_installing,
            self.banner_failed,
            self.status_check_setup,
            self.status_connecting,
            self.status_waiting_for_phone,
            self.status_hotspot,
            self.scan_with,
            self.scan_with_iphone,
            self.scan_with_phone,
            self.scan_hotspot_keep,
            self.scan_wifi_same,
            self.scan_prompt_short,
            self.scan_prompt_long,
            self.scan_next_allow,
            self.no_system_camera_short,
            self.reinstall_restore_camera,
            self.keep_iphone_cable,
            self.encrypted_connection,
            self.label_get_connected,
            self.label_status,
            self.no_wifi_short,
            self.no_wifi_long,
            self.no_wifi_plug_in_usb,
            self.pill_live,
            self.pill_paused,
            self.step_1_title,
            self.step_1_note,
            self.step_2_title,
            self.step_2_note,
            self.step_3_title,
            self.step_3_note,
            self.other_usb_label,
            self.other_usb_note,
            self.other_iphone_label,
            self.other_iphone_note,
            self.scan_wifi_title,
            self.scan_wifi_note,
            self.scan_wifi_instead_note,
            self.scan_hotspot_title,
            self.scan_hotspot_note,
            self.chip_waiting,
            self.chip_usb_unavailable,
            self.chip_no_camera,
            self.fault_usb_headline,
            self.fault_no_camera,
            self.fault_no_camera_detail,
            self.idle_starting_usb,
            self.idle_phone_connected,
            self.idle_waiting_video,
            self.idle_iphone_hotspot,
            self.idle_scan_with_iphone,
            self.idle_phone_plugged_in,
            self.idle_enable_usb_debug,
            self.idle_confirm_usb_debug,
            self.idle_turn_on_camera_page,
            self.idle_connect_phone,
            self.idle_phone_connected_path,
            self.idle_usb_unavailable_err,
            self.camera_button,
            self.close_button,
            self.tab_stream,
            self.tab_image,
            self.tab_info,
            self.reload_phone_page,
            self.ctl_lens,
            self.ctl_quality,
            self.ctl_frame_rate,
            self.ctl_picture,
            self.ctl_microphone,
            self.ctl_rotation,
            self.ctl_flip,
            self.ctl_reset,
            self.ctl_zoom,
            self.ctl_exposure,
            self.ctl_brightness,
            self.ctl_focus,
            self.ctl_metering,
            self.action_mute,
            self.action_pause,
            self.action_resume,
            self.live_keys_hint,
            self.row_phone,
            self.row_connection,
            self.row_system_camera,
            self.headline_preview_only,
            self.headline_picture_paused,
            self.headline_choose_akuku,
            self.missing_macos,
            self.missing_camera,
            self.conn_usb_camera,
            self.conn_wifi_encrypted,
            self.conn_iphone_cable_encrypted,
            self.conn_usb,
            self.device_line_linux,
            self.device_line_win,
            self.device_line_other,
            self.title_usb_camera,
            self.title_starting_usb,
            self.title_usb,
            self.title_wifi,
            self.title_iphone_cable,
            self.title_iphone_hotspot,
            self.title_no_debugging,
            self.title_unauthorized,
            self.title_usb_ready,
            self.title_scan_or_usb,
            self.title_plug_in_usb,
            self.title_paused_suffix,
            self.title_no_virtual_camera,
        ]
    }
}

pub static EN: Text = Text {
    tray_live_title: "Akuku · live",
    tray_tooltip_desc: "Phone webcam",
    tray_toggle: "Show / Hide Window",
    tray_theme: "Theme",
    tray_language: "Language",
    lang_auto: "Auto (system)",
    tray_reset_pairing: "Reset Pairing (New QR Code)",
    tray_check_update: "Check for Updates",
    tray_checking_updates: "Checking for Updates…",
    tray_quit: "Quit",
    tray_update_to: "Update to v{v}",
    tray_retry_update: "Retry Update to v{v}",
    tray_downloading_pct: "Downloading v{v}… {pct}%",
    tray_downloading: "Downloading v{v}…",
    tray_installing: "Installing v{v}…",

    banner_checking: "Checking for updates…",
    banner_ok: "OK",
    banner_update: "Update",
    banner_download: "Download",
    banner_retry: "Retry",
    banner_up_to_date: "Akuku v{v} is up to date",
    banner_available: "Update available: v{v}",
    banner_downloading_pct: "Downloading v{v}… {pct}%",
    banner_downloading_mb: "Downloading v{v}… {mb} MB",
    banner_installing: "Installing v{v}…",
    banner_failed: "Update failed: {reason}",

    status_check_setup: "Check setup",
    status_connecting: "Connecting",
    status_waiting_for_phone: "Waiting for phone",
    status_hotspot: "Personal Hotspot",
    scan_with: "Scan with",
    scan_with_iphone: "your iPhone.",
    scan_with_phone: "your phone.",
    scan_hotspot_keep: "Keep Personal Hotspot on.",
    scan_wifi_same: "Use the same Wi-Fi on both devices.",
    scan_prompt_short: "Open Camera and scan this code.",
    scan_prompt_long: "Open your phone camera and scan the code.",
    scan_next_allow: "Next, allow camera access on your phone.",
    no_system_camera_short: "No system camera installed.",
    reinstall_restore_camera: "Reinstall Akuku to restore the camera.",
    keep_iphone_cable: "Keep the iPhone connected by cable.",
    encrypted_connection: "Encrypted connection",
    label_get_connected: "GET CONNECTED",
    label_status: "STATUS",
    no_wifi_short: "No Wi-Fi? Connect with USB.",
    no_wifi_long: "No Wi-Fi?   Android · plug in USB      iPhone · enable Personal Hotspot first",
    no_wifi_plug_in_usb: "No Wi-Fi? Plug in USB",
    pill_live: "LIVE",
    pill_paused: "PAUSED",

    step_1_title: "Scan with your phone",
    step_1_note: "Use the camera on the same Wi-Fi.",
    step_2_title: "Check the computer",
    step_2_note: "Trust it and allow camera access.",
    step_3_title: "Choose “Akuku”",
    step_3_note: "Select it as the camera in your call.",
    other_usb_label: "USB",
    other_usb_note: "plug in an Android phone, the camera page opens by itself",
    other_iphone_label: "iPhone",
    other_iphone_note: "turn on Personal Hotspot, then plug in a cable",
    scan_wifi_title: "Scan with your phone.",
    scan_wifi_note: "Same Wi-Fi network · encrypted connection",
    scan_wifi_instead_note: "Wi-Fi instead of the USB camera · encrypted connection",
    scan_hotspot_title: "Scan the code with the iPhone.",
    scan_hotspot_note: "Personal Hotspot · encrypted connection",
    chip_waiting: "Waiting for the phone…",
    chip_usb_unavailable: "USB camera unavailable",
    chip_no_camera: "No system camera",
    fault_usb_headline: "The USB camera didn't start.",
    fault_no_camera: "No system camera yet.",
    fault_no_camera_detail: "Preview only. Run the installer again to restore the camera on Windows or Linux.",

    idle_starting_usb: "Starting the USB camera…",
    idle_phone_connected: "Phone connected",
    idle_waiting_video: "Waiting for video. Turn the camera on in the phone page.",
    idle_iphone_hotspot: "iPhone on Personal Hotspot",
    idle_scan_with_iphone: "Scan this code with the iPhone camera.",
    idle_phone_plugged_in: "Phone plugged in",
    idle_enable_usb_debug: "Enable USB debugging in Developer options.",
    idle_confirm_usb_debug: "Confirm “Allow USB debugging?” on the phone.",
    idle_turn_on_camera_page: "Turn the camera on in the page that opened on the phone.",
    idle_connect_phone: "Connect your phone",
    idle_phone_connected_path: "Phone connected · {path}",
    idle_usb_unavailable_err: "USB camera unavailable: {err}",

    camera_button: "Camera",
    close_button: "Close",
    tab_stream: "Stream",
    tab_image: "Image",
    tab_info: "Info",
    reload_phone_page: "Reload the camera page on your phone.",
    ctl_lens: "Lens",
    ctl_quality: "Quality",
    ctl_frame_rate: "Frame rate",
    ctl_picture: "Picture",
    ctl_microphone: "Microphone",
    ctl_rotation: "Rotation",
    ctl_flip: "Flip",
    ctl_zoom: "Zoom",
    ctl_exposure: "Exposure",
    ctl_reset: "Reset",
    ctl_brightness: "Brightness",
    ctl_focus: "Focus",
    ctl_metering: "Metering",
    action_mute: "Mute",
    action_pause: "Pause",
    action_resume: "Resume",
    live_keys_hint: "M mini   F full screen",
    row_phone: "Phone",
    row_connection: "Connection",
    row_system_camera: "System camera",
    headline_preview_only: "Preview only",
    headline_picture_paused: "Picture paused",
    headline_choose_akuku: "Choose Akuku in your call.",
    missing_macos: "Preview only on macOS",
    missing_camera: "Unavailable · check camera installation",
    conn_usb_camera: "USB camera",
    conn_wifi_encrypted: "Wi-Fi · encrypted",
    conn_iphone_cable_encrypted: "iPhone cable · encrypted",
    conn_usb: "USB",
    device_line_linux: "Camera “{name}”: {dev} · F for full screen",
    device_line_win: "Camera “{name}” · F for full screen",
    device_line_other: "F for full screen",

    title_usb_camera: "Akuku — camera over USB",
    title_starting_usb: "Akuku — starting the USB camera…",
    title_usb: "Akuku — USB",
    title_wifi: "Akuku — Wi-Fi",
    title_iphone_cable: "Akuku — iPhone cable",
    title_iphone_hotspot: "Akuku — iPhone hotspot: scan the code with the iPhone",
    title_no_debugging: "Akuku — phone plugged in: enable USB debugging in Developer options",
    title_unauthorized: "Akuku — confirm USB debugging on the phone",
    title_usb_ready: "Akuku — phone on USB, turn the camera on",
    title_scan_or_usb: "Akuku — scan the code or plug in USB",
    title_plug_in_usb: "Akuku — plug the phone in over USB",
    title_paused_suffix: " · paused",
    title_no_virtual_camera: " · no virtual camera",
};

pub static PL: Text = Text {
    tray_live_title: "Akuku · na żywo",
    tray_tooltip_desc: "Kamera z telefonu",
    tray_toggle: "Pokaż / ukryj okno",
    tray_theme: "Motyw",
    tray_language: "Język",
    lang_auto: "Automatyczny (system)",
    tray_reset_pairing: "Resetuj parowanie (nowy kod QR)",
    tray_check_update: "Sprawdź aktualizacje",
    tray_checking_updates: "Sprawdzanie aktualizacji…",
    tray_quit: "Zakończ",
    tray_update_to: "Aktualizuj do v{v}",
    tray_retry_update: "Ponów aktualizację do v{v}",
    tray_downloading_pct: "Pobieranie v{v}… {pct}%",
    tray_downloading: "Pobieranie v{v}…",
    tray_installing: "Instalowanie v{v}…",

    banner_checking: "Sprawdzanie aktualizacji…",
    banner_ok: "OK",
    banner_update: "Aktualizuj",
    banner_download: "Pobierz",
    banner_retry: "Ponów",
    banner_up_to_date: "Akuku v{v} jest aktualne",
    banner_available: "Dostępna aktualizacja: v{v}",
    banner_downloading_pct: "Pobieranie v{v}… {pct}%",
    banner_downloading_mb: "Pobieranie v{v}… {mb} MB",
    banner_installing: "Instalowanie v{v}…",
    banner_failed: "Błąd aktualizacji: {reason}",

    status_check_setup: "Sprawdź konfigurację",
    status_connecting: "Łączenie",
    status_waiting_for_phone: "Czekam na telefon",
    status_hotspot: "Hotspot osobisty",
    scan_with: "Zeskanuj",
    scan_with_iphone: "iPhone’em.",
    scan_with_phone: "telefonem.",
    scan_hotspot_keep: "Pozostaw Hotspot osobisty włączony.",
    scan_wifi_same: "Użyj tej samej sieci Wi-Fi na obu urządzeniach.",
    scan_prompt_short: "Otwórz Aparat i zeskanuj ten kod.",
    scan_prompt_long: "Otwórz aparat w telefonie i zeskanuj kod.",
    scan_next_allow: "Potem zezwól na dostęp do kamery w telefonie.",
    no_system_camera_short: "Brak zainstalowanej kamery systemowej.",
    reinstall_restore_camera: "Zainstaluj Akuku ponownie, aby przywrócić kamerę.",
    keep_iphone_cable: "Pozostaw iPhone’a podłączonego kablem.",
    encrypted_connection: "Połączenie szyfrowane",
    label_get_connected: "POŁĄCZENIE",
    label_status: "STATUS",
    no_wifi_short: "Brak Wi-Fi? Podłącz przez USB.",
    no_wifi_long: "Brak Wi-Fi?   Android · podłącz USB      iPhone · włącz Hotspot osobisty",
    no_wifi_plug_in_usb: "Brak Wi-Fi? Podłącz USB",
    pill_live: "NA ŻYWO",
    pill_paused: "PAUZA",

    step_1_title: "Zeskanuj telefonem",
    step_1_note: "Użyj aparatu w tej samej sieci Wi-Fi.",
    step_2_title: "Sprawdź komputer",
    step_2_note: "Zaufaj mu i zezwól na dostęp do kamery.",
    step_3_title: "Wybierz „Akuku”",
    step_3_note: "Ustaw je jako kamerę w rozmowie.",
    other_usb_label: "USB",
    other_usb_note: "podłącz telefon z Androidem, strona otworzy się sama",
    other_iphone_label: "iPhone",
    other_iphone_note: "włącz Hotspot osobisty i podłącz kabel",
    scan_wifi_title: "Zeskanuj telefonem.",
    scan_wifi_note: "Ta sama sieć Wi-Fi · szyfrowane połączenie",
    scan_wifi_instead_note: "Wi-Fi zamiast kamery USB · szyfrowane połączenie",
    scan_hotspot_title: "Zeskanuj kod iPhone’em.",
    scan_hotspot_note: "Hotspot osobisty · szyfrowane połączenie",
    chip_waiting: "Czekam na telefon…",
    chip_usb_unavailable: "Kamera USB niedostępna",
    chip_no_camera: "Brak kamery systemowej",
    fault_usb_headline: "Kamera USB nie uruchomiła się.",
    fault_no_camera: "Brak kamery systemowej.",
    fault_no_camera_detail: "Tylko podgląd. Uruchom instalator ponownie, aby przywrócić kamerę w Windows lub Linux.",

    idle_starting_usb: "Uruchamianie kamery USB…",
    idle_phone_connected: "Telefon połączony",
    idle_waiting_video: "Czekam na obraz. Włącz kamerę na stronie w telefonie.",
    idle_iphone_hotspot: "iPhone przez Hotspot osobisty",
    idle_scan_with_iphone: "Zeskanuj ten kod aparatem w iPhonie.",
    idle_phone_plugged_in: "Telefon podłączony",
    idle_enable_usb_debug: "Włącz debugowanie USB w opcjach programisty.",
    idle_confirm_usb_debug: "Potwierdź „Zezwalać na debugowanie USB?” w telefonie.",
    idle_turn_on_camera_page: "Włącz kamerę na stronie otwartej w telefonie.",
    idle_connect_phone: "Podłącz telefon",
    idle_phone_connected_path: "Telefon połączony · {path}",
    idle_usb_unavailable_err: "Kamera USB niedostępna: {err}",

    camera_button: "Kamera",
    close_button: "Zamknij",
    tab_stream: "Obraz",
    tab_image: "Kolor",
    tab_info: "Info",
    reload_phone_page: "Odśwież stronę kamery w telefonie.",
    ctl_lens: "Obiektyw",
    ctl_quality: "Jakość",
    ctl_frame_rate: "Klatki/s",
    ctl_picture: "Obraz",
    ctl_microphone: "Mikrofon",
    ctl_rotation: "Obrót",
    ctl_flip: "Odbicie",
    ctl_zoom: "Zoom",
    ctl_exposure: "Ekspozycja",
    ctl_reset: "Reset",
    ctl_brightness: "Jasność",
    ctl_focus: "Ostrość",
    ctl_metering: "Pomiar",
    action_mute: "Wycisz",
    action_pause: "Pauza",
    action_resume: "Wznów",
    live_keys_hint: "M mini   F pełny ekran",
    row_phone: "Telefon",
    row_connection: "Połączenie",
    row_system_camera: "Kamera systemowa",
    headline_preview_only: "Tylko podgląd",
    headline_picture_paused: "Obraz wstrzymany",
    headline_choose_akuku: "Wybierz Akuku w rozmowie.",
    missing_macos: "Tylko podgląd na macOS",
    missing_camera: "Niedostępna · sprawdź instalację kamery",
    conn_usb_camera: "Kamera USB",
    conn_wifi_encrypted: "Wi-Fi · szyfrowane",
    conn_iphone_cable_encrypted: "Kabel iPhone · szyfrowane",
    conn_usb: "USB",
    device_line_linux: "Kamera „{name}”: {dev} · F pełny ekran",
    device_line_win: "Kamera „{name}” · F pełny ekran",
    device_line_other: "F pełny ekran",

    title_usb_camera: "Akuku — kamera przez USB",
    title_starting_usb: "Akuku — uruchamianie kamery USB…",
    title_usb: "Akuku — USB",
    title_wifi: "Akuku — Wi-Fi",
    title_iphone_cable: "Akuku — kabel iPhone",
    title_iphone_hotspot: "Akuku — hotspot iPhone: zeskanuj kod iPhone’em",
    title_no_debugging: "Akuku — telefon podłączony: włącz debugowanie USB",
    title_unauthorized: "Akuku — potwierdź debugowanie USB w telefonie",
    title_usb_ready: "Akuku — telefon przez USB, włącz kamerę",
    title_scan_or_usb: "Akuku — zeskanuj kod lub podłącz USB",
    title_plug_in_usb: "Akuku — podłącz telefon przez USB",
    title_paused_suffix: " · pauza",
    title_no_virtual_camera: " · brak kamery wirtualnej",
};

pub static ES: Text = Text {
    tray_live_title: "Akuku · en vivo",
    tray_tooltip_desc: "Cámara del teléfono",
    tray_toggle: "Mostrar / ocultar ventana",
    tray_theme: "Tema",
    tray_language: "Idioma",
    lang_auto: "Automático (sistema)",
    tray_reset_pairing: "Restablecer vinculación (nuevo QR)",
    tray_check_update: "Buscar actualizaciones",
    tray_checking_updates: "Buscando actualizaciones…",
    tray_quit: "Salir",
    tray_update_to: "Actualizar a v{v}",
    tray_retry_update: "Reintentar actualización a v{v}",
    tray_downloading_pct: "Descargando v{v}… {pct}%",
    tray_downloading: "Descargando v{v}…",
    tray_installing: "Instalando v{v}…",

    banner_checking: "Buscando actualizaciones…",
    banner_ok: "OK",
    banner_update: "Actualizar",
    banner_download: "Descargar",
    banner_retry: "Reintentar",
    banner_up_to_date: "Akuku v{v} está actualizado",
    banner_available: "Actualización disponible: v{v}",
    banner_downloading_pct: "Descargando v{v}… {pct}%",
    banner_downloading_mb: "Descargando v{v}… {mb} MB",
    banner_installing: "Instalando v{v}…",
    banner_failed: "Error al actualizar: {reason}",

    status_check_setup: "Revisar ajustes",
    status_connecting: "Conectando",
    status_waiting_for_phone: "Esperando al teléfono",
    status_hotspot: "Compartir Internet",
    scan_with: "Escanea con",
    scan_with_iphone: "tu iPhone.",
    scan_with_phone: "tu teléfono.",
    scan_hotspot_keep: "Mantén activado Compartir Internet.",
    scan_wifi_same: "Usa la misma red Wi-Fi en ambos dispositivos.",
    scan_prompt_short: "Abre Cámara y escanea este código.",
    scan_prompt_long: "Abre la cámara del teléfono y escanea el código.",
    scan_next_allow: "Luego permite la cámara en tu teléfono.",
    no_system_camera_short: "No hay cámara del sistema instalada.",
    reinstall_restore_camera: "Reinstala Akuku para restaurar la cámara.",
    keep_iphone_cable: "Mantén el iPhone conectado por cable.",
    encrypted_connection: "Conexión cifrada",
    label_get_connected: "CONECTAR",
    label_status: "ESTADO",
    no_wifi_short: "¿Sin Wi-Fi? Conecta por USB.",
    no_wifi_long: "¿Sin Wi-Fi?   Android · conecta USB      iPhone · activa Compartir Internet",
    no_wifi_plug_in_usb: "¿Sin Wi-Fi? Conecta USB",
    pill_live: "EN VIVO",
    pill_paused: "PAUSA",

    step_1_title: "Escanea con el teléfono",
    step_1_note: "Usa la cámara en la misma red Wi-Fi.",
    step_2_title: "Revisa el ordenador",
    step_2_note: "Confía en él y permite la cámara.",
    step_3_title: "Elige “Akuku”",
    step_3_note: "Selecciónalo como cámara en tu llamada.",
    other_usb_label: "USB",
    other_usb_note: "conecta un Android, la página se abre sola",
    other_iphone_label: "iPhone",
    other_iphone_note: "activa Compartir Internet y conecta el cable",
    scan_wifi_title: "Escanea con tu teléfono.",
    scan_wifi_note: "Misma red Wi-Fi · conexión cifrada",
    scan_wifi_instead_note: "Wi-Fi en lugar de la cámara USB · conexión cifrada",
    scan_hotspot_title: "Escanea el código con el iPhone.",
    scan_hotspot_note: "Compartir Internet · conexión cifrada",
    chip_waiting: "Esperando al teléfono…",
    chip_usb_unavailable: "Cámara USB no disponible",
    chip_no_camera: "Sin cámara del sistema",
    fault_usb_headline: "La cámara USB no se inició.",
    fault_no_camera: "Aún no hay cámara del sistema.",
    fault_no_camera_detail: "Solo vista previa. Ejecuta el instalador de nuevo para restaurar la cámara en Windows o Linux.",

    idle_starting_usb: "Iniciando la cámara USB…",
    idle_phone_connected: "Teléfono conectado",
    idle_waiting_video: "Esperando vídeo. Activa la cámara en la página del teléfono.",
    idle_iphone_hotspot: "iPhone con Compartir Internet",
    idle_scan_with_iphone: "Escanea este código con la cámara del iPhone.",
    idle_phone_plugged_in: "Teléfono conectado",
    idle_enable_usb_debug: "Activa la depuración USB en opciones de desarrollador.",
    idle_confirm_usb_debug: "Confirma “¿Permitir depuración USB?” en el teléfono.",
    idle_turn_on_camera_page: "Activa la cámara en la página abierta en el teléfono.",
    idle_connect_phone: "Conecta tu teléfono",
    idle_phone_connected_path: "Teléfono conectado · {path}",
    idle_usb_unavailable_err: "Cámara USB no disponible: {err}",

    camera_button: "Cámara",
    close_button: "Cerrar",
    tab_stream: "Vídeo",
    tab_image: "Imagen",
    tab_info: "Info",
    reload_phone_page: "Recarga la página de cámara en tu teléfono.",
    ctl_lens: "Lente",
    ctl_quality: "Calidad",
    ctl_frame_rate: "Cuadros/s",
    ctl_picture: "Imagen",
    ctl_microphone: "Micrófono",
    ctl_rotation: "Rotación",
    ctl_flip: "Volteo",
    ctl_zoom: "Zoom",
    ctl_exposure: "Exposición",
    ctl_reset: "Reiniciar",
    ctl_brightness: "Brillo",
    ctl_focus: "Enfoque",
    ctl_metering: "Medición",
    action_mute: "Silenciar",
    action_pause: "Pausar",
    action_resume: "Reanudar",
    live_keys_hint: "M mini   F pantalla completa",
    row_phone: "Teléfono",
    row_connection: "Conexión",
    row_system_camera: "Cámara del sistema",
    headline_preview_only: "Solo vista previa",
    headline_picture_paused: "Imagen en pausa",
    headline_choose_akuku: "Elige Akuku en tu llamada.",
    missing_macos: "Solo vista previa en macOS",
    missing_camera: "No disponible · revisa la instalación",
    conn_usb_camera: "Cámara USB",
    conn_wifi_encrypted: "Wi-Fi · cifrado",
    conn_iphone_cable_encrypted: "Cable iPhone · cifrado",
    conn_usb: "USB",
    device_line_linux: "Cámara “{name}”: {dev} · F pantalla completa",
    device_line_win: "Cámara “{name}” · F pantalla completa",
    device_line_other: "F pantalla completa",

    title_usb_camera: "Akuku — cámara por USB",
    title_starting_usb: "Akuku — iniciando la cámara USB…",
    title_usb: "Akuku — USB",
    title_wifi: "Akuku — Wi-Fi",
    title_iphone_cable: "Akuku — cable iPhone",
    title_iphone_hotspot: "Akuku — hotspot iPhone: escanea con el iPhone",
    title_no_debugging: "Akuku — teléfono conectado: activa la depuración USB",
    title_unauthorized: "Akuku — confirma la depuración USB en el teléfono",
    title_usb_ready: "Akuku — teléfono por USB, activa la cámara",
    title_scan_or_usb: "Akuku — escanea el código o conecta USB",
    title_plug_in_usb: "Akuku — conecta el teléfono por USB",
    title_paused_suffix: " · pausa",
    title_no_virtual_camera: " · sin cámara virtual",
};

pub static JA: Text = Text {
    tray_live_title: "Akuku · 配信中",
    tray_tooltip_desc: "スマホWebカメラ",
    tray_toggle: "ウィンドウを表示 / 非表示",
    tray_theme: "テーマ",
    tray_language: "言語",
    lang_auto: "自動（システム）",
    tray_reset_pairing: "ペアリングをリセット（新しいQR）",
    tray_check_update: "アップデートを確認",
    tray_checking_updates: "アップデートを確認中…",
    tray_quit: "終了",
    tray_update_to: "v{v} にアップデート",
    tray_retry_update: "v{v} の更新を再試行",
    tray_downloading_pct: "v{v} をダウンロード中… {pct}%",
    tray_downloading: "v{v} をダウンロード中…",
    tray_installing: "v{v} をインストール中…",

    banner_checking: "アップデートを確認中…",
    banner_ok: "OK",
    banner_update: "更新",
    banner_download: "ダウンロード",
    banner_retry: "再試行",
    banner_up_to_date: "Akuku v{v} は最新です",
    banner_available: "アップデートがあります: v{v}",
    banner_downloading_pct: "v{v} をダウンロード中… {pct}%",
    banner_downloading_mb: "v{v} をダウンロード中… {mb} MB",
    banner_installing: "v{v} をインストール中…",
    banner_failed: "更新に失敗しました: {reason}",

    status_check_setup: "設定を確認",
    status_connecting: "接続中",
    status_waiting_for_phone: "スマホを待機中",
    status_hotspot: "インターネット共有",
    scan_with: "スキャン",
    scan_with_iphone: "iPhoneで。",
    scan_with_phone: "スマホで。",
    scan_hotspot_keep: "インターネット共有をオンのままにしてください。",
    scan_wifi_same: "両方の端末で同じWi-Fiに接続してください。",
    scan_prompt_short: "カメラを開いてこのコードをスキャン。",
    scan_prompt_long: "スマホのカメラを開いてコードをスキャンしてください。",
    scan_next_allow: "次に、スマホでカメラを許可してください。",
    no_system_camera_short: "システムカメラがありません。",
    reinstall_restore_camera: "カメラを復元するにはAkukuを再インストールしてください。",
    keep_iphone_cable: "iPhoneをケーブルで接続したままにしてください。",
    encrypted_connection: "暗号化接続",
    label_get_connected: "接続手順",
    label_status: "ステータス",
    no_wifi_short: "Wi-Fiなし？USBで接続。",
    no_wifi_long: "Wi-Fiなし？ Android・USB接続   iPhone・インターネット共有をオン",
    no_wifi_plug_in_usb: "Wi-Fiなし？USB接続",
    pill_live: "LIVE",
    pill_paused: "一時停止",

    step_1_title: "スマホでスキャン",
    step_1_note: "同じWi-Fiのカメラを使用。",
    step_2_title: "パソコンで確認",
    step_2_note: "信頼してカメラを許可します。",
    step_3_title: "「Akuku」を選択",
    step_3_note: "通話アプリのカメラに指定します。",
    other_usb_label: "USB",
    other_usb_note: "Androidを接続すると自動でページが開きます",
    other_iphone_label: "iPhone",
    other_iphone_note: "インターネット共有をオンにしてケーブル接続",
    scan_wifi_title: "スマホでスキャン。",
    scan_wifi_note: "同じWi-Fiネットワーク・暗号化接続",
    scan_wifi_instead_note: "USBカメラの代わりにWi-Fi・暗号化接続",
    scan_hotspot_title: "iPhoneでコードをスキャン。",
    scan_hotspot_note: "インターネット共有・暗号化接続",
    chip_waiting: "スマホを待機中…",
    chip_usb_unavailable: "USBカメラを利用できません",
    chip_no_camera: "システムカメラなし",
    fault_usb_headline: "USBカメラを起動できませんでした。",
    fault_no_camera: "システムカメラがまだありません。",
    fault_no_camera_detail: "プレビューのみです。WindowsまたはLinuxでインストーラーを再実行してください。",

    idle_starting_usb: "USBカメラを起動中…",
    idle_phone_connected: "スマホ接続済み",
    idle_waiting_video: "映像を待機中。スマホのページでカメラをオンにしてください。",
    idle_iphone_hotspot: "iPhone インターネット共有",
    idle_scan_with_iphone: "iPhoneのカメラでこのコードをスキャン。",
    idle_phone_plugged_in: "スマホを接続しました",
    idle_enable_usb_debug: "開発者向けオプションでUSBデバッグを有効にしてください。",
    idle_confirm_usb_debug: "スマホで「USBデバッグを許可しますか？」を確認。",
    idle_turn_on_camera_page: "スマホで開いたページのカメラをオンにしてください。",
    idle_connect_phone: "スマホを接続",
    idle_phone_connected_path: "スマホ接続済み · {path}",
    idle_usb_unavailable_err: "USBカメラを利用できません: {err}",

    camera_button: "カメラ",
    close_button: "閉じる",
    tab_stream: "配信",
    tab_image: "映像",
    tab_info: "情報",
    reload_phone_page: "スマホのカメラページを再読み込みしてください。",
    ctl_lens: "レンズ",
    ctl_quality: "画質",
    ctl_frame_rate: "FPS",
    ctl_picture: "映像",
    ctl_microphone: "マイク",
    ctl_rotation: "回転",
    ctl_flip: "反転",
    ctl_zoom: "ズーム",
    ctl_exposure: "露出",
    ctl_reset: "リセット",
    ctl_brightness: "明るさ",
    ctl_focus: "フォーカス",
    ctl_metering: "測光",
    action_mute: "ミュート",
    action_pause: "一時停止",
    action_resume: "再開",
    live_keys_hint: "M ミニ   F 全画面",
    row_phone: "スマホ",
    row_connection: "接続",
    row_system_camera: "システムカメラ",
    headline_preview_only: "プレビューのみ",
    headline_picture_paused: "映像を一時停止中",
    headline_choose_akuku: "通話アプリでAkukuを選択。",
    missing_macos: "macOSではプレビューのみ",
    missing_camera: "利用不可・カメラのインストールを確認",
    conn_usb_camera: "USBカメラ",
    conn_wifi_encrypted: "Wi-Fi · 暗号化",
    conn_iphone_cable_encrypted: "iPhoneケーブル · 暗号化",
    conn_usb: "USB",
    device_line_linux: "カメラ「{name}」: {dev} · Fで全画面",
    device_line_win: "カメラ「{name}」 · Fで全画面",
    device_line_other: "Fで全画面",

    title_usb_camera: "Akuku — USBカメラ",
    title_starting_usb: "Akuku — USBカメラを起動中…",
    title_usb: "Akuku — USB",
    title_wifi: "Akuku — Wi-Fi",
    title_iphone_cable: "Akuku — iPhoneケーブル",
    title_iphone_hotspot: "Akuku — iPhone共有: iPhoneでコードをスキャン",
    title_no_debugging: "Akuku — スマホ接続済み: USBデバッグを有効にしてください",
    title_unauthorized: "Akuku — スマホでUSBデバッグを許可してください",
    title_usb_ready: "Akuku — USB接続済み、カメラをオンにしてください",
    title_scan_or_usb: "Akuku — コードをスキャンするかUSB接続",
    title_plug_in_usb: "Akuku — USBでスマホを接続",
    title_paused_suffix: " · 一時停止",
    title_no_virtual_camera: " · 仮想カメラなし",
};

#[cfg(test)]
mod tests {
    use super::*;
    use ab_glyph::Font as _;

    #[test]
    fn choice_round_trips() {
        for choice in LangChoice::ALL {
            assert_eq!(LangChoice::parse(choice.id()), choice);
        }
        assert_eq!(LangChoice::parse("unknown"), LangChoice::Auto);
        assert_eq!(LangChoice::parse("PL"), LangChoice::Pl);
    }

    #[test]
    fn detects_tags() {
        assert_eq!(Lang::from_tag("en"), Some(Lang::En));
        assert_eq!(Lang::from_tag("en_US.UTF-8"), Some(Lang::En));
        assert_eq!(Lang::from_tag("pl-PL"), Some(Lang::Pl));
        assert_eq!(Lang::from_tag("es_MX.UTF-8"), Some(Lang::Es));
        assert_eq!(Lang::from_tag("ja_JP.UTF-8"), Some(Lang::Ja));
        assert_eq!(Lang::from_tag("jp"), Some(Lang::Ja));
        assert_eq!(Lang::from_tag("C"), None);
    }

    #[test]
    fn all_translations_have_glyphs() {
        let fonts = crate::draw::fonts();
        for lang in Lang::ALL {
            for s in lang.text().all_strings() {
                for c in s.chars() {
                    if c.is_whitespace() {
                        continue;
                    }
                    let has_inter = fonts.regular.glyph_id(c).0 != 0
                        && fonts.bold.glyph_id(c).0 != 0
                        && fonts.extra_bold.glyph_id(c).0 != 0;
                    let has_jp = fonts.japanese.glyph_id(c).0 != 0;
                    assert!(
                        has_inter || has_jp,
                        "lang {lang:?} missing glyph '{c}' (U+{:04X}) in {s:?}",
                        c as u32
                    );
                }
            }
        }
    }
}
