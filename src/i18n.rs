//! Compile-time checked translations for the desktop window, banner and tray menu.
//!
//! Adding a field to `Text` fails to compile until every language in `Lang` defines it, so
//! translations cannot silently drift out of sync.

use crate::shared::NoCamera;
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
    pub theme_system: &'static str,
    pub theme_light: &'static str,
    pub theme_dark: &'static str,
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
    pub scan_hotspot_keep: &'static str,
    pub no_system_camera_short: &'static str,
    pub reinstall_restore_camera: &'static str,
    pub camera_needs_restart: &'static str,
    pub restart_for_camera: &'static str,
    pub camera_secure_boot: &'static str,
    pub camera_busy: &'static str,
    pub close_camera_app: &'static str,
    pub keep_iphone_cable: &'static str,
    pub encrypted_connection: &'static str,
    pub label_get_connected: &'static str,
    pub label_status: &'static str,
    pub no_wifi_plug_in_usb: &'static str,
    pub help: &'static str,

    // The eyelid. The words up to `lid_search` are painted in Dela Gothic One, so every letter in
    // them must be in that font: Polish ones go without diacritics.
    pub lid_shut_word: &'static str,
    pub lid_peek_word: &'static str,
    pub lid_open_word: &'static str,
    pub lid_ask_word: &'static str,
    pub lid_nobody: &'static str,
    pub lid_only_you: &'static str,
    pub lid_scan: &'static str,
    pub lid_almost: &'static str,
    pub lid_search: &'static str,
    pub lid_covered: &'static str,
    pub lid_you: &'static str,
    pub lid_release: &'static str,
    pub lid_seen: &'static str,
    pub lid_no_camera: &'static str,
    pub lid_stalled: &'static str,
    pub lid_heard: &'static str,
    pub lid_muted: &'static str,
    pub lid_mic_note: &'static str,
    pub lid_mic_off: &'static str,
    pub lid_others_covered: &'static str,
    pub lid_framing: &'static str,
    pub lid_blur: &'static str,
    pub lid_light: &'static str,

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
    pub scan_wifi_instead_note: &'static str,
    pub scan_hotspot_title: &'static str,
    pub scan_hotspot_note: &'static str,
    pub fault_usb_headline: &'static str,

    // Idle states
    pub idle_starting_usb: &'static str,
    pub idle_phone_connected: &'static str,
    pub idle_waiting_video: &'static str,
    pub idle_phone_plugged_in: &'static str,
    pub idle_enable_usb_debug: &'static str,
    pub idle_confirm_usb_debug: &'static str,
    pub idle_install_adb: &'static str,
    pub idle_turn_on_camera_page: &'static str,
    pub idle_connect_phone: &'static str,
    idle_phone_connected_path: &'static str,
    idle_usb_unavailable_err: &'static str,
    /// The USB camera errors Akuku words itself, in the same order in every language.
    usb_errors: [&'static str; 11],

    // Live sidebar & camera controls
    pub camera_button: &'static str,
    pub tab_stream: &'static str,
    pub tab_image: &'static str,
    pub tab_info: &'static str,
    pub tab_tag: &'static str,
    pub tag_nick: &'static str,
    pub tag_nick_hint: &'static str,
    pub tag_show: &'static str,
    pub tag_on: &'static str,
    pub tag_off: &'static str,
    pub tag_face: &'static str,
    pub tag_face_any: &'static str,
    pub tag_face_known: &'static str,
    pub tag_face_learning: &'static str,
    pub tag_turn: &'static str,
    pub tag_turn_back: &'static str,
    pub tag_tilt: &'static str,
    pub tag_tilt_back: &'static str,
    pub tag_missing: &'static str,
    pub tag_many: &'static str,
    pub tag_hold: &'static str,
    pub tag_retry: &'static str,
    pub tag_cancel: &'static str,
    pub tag_learn: &'static str,
    pub tag_forget: &'static str,
    pub tag_note: &'static str,
    pub reload_phone_page: &'static str,
    pub quality_in_use: &'static str,
    pub blur_slow: &'static str,
    pub blur_failed: &'static str,
    pub ctl_lens: &'static str,
    pub ctl_quality: &'static str,
    pub ctl_frame_rate: &'static str,
    pub ctl_microphone: &'static str,
    pub ctl_rotation: &'static str,
    pub ctl_flip: &'static str,
    pub ctl_reset: &'static str,
    pub ctl_zoom: &'static str,
    pub ctl_exposure: &'static str,
    pub ctl_brightness: &'static str,
    pub ctl_focus: &'static str,
    pub ctl_auto_framing: &'static str,
    pub ctl_blur: &'static str,
    pub action_mute: &'static str,
    pub val_lens_main: &'static str,
    pub val_lens_front: &'static str,
    pub val_lens_default: &'static str,
    pub val_lens_wide: &'static str,
    pub val_lens_wide_macro: &'static str,
    pub val_lens_macro: &'static str,
    pub val_lens_auxiliary: &'static str,
    pub val_lens_back: &'static str,
    pub val_lens_tele: &'static str,
    pub val_auto: &'static str,
    pub val_live: &'static str,
    pub val_paused: &'static str,
    pub val_on: &'static str,
    pub val_off: &'static str,
    pub val_mirror: &'static str,
    pub val_vertical: &'static str,
    pub val_locked: &'static str,
    pub val_mic_off_phone: &'static str,
    pub info_front_camera: &'static str,
    pub info_back_camera: &'static str,
    pub info_high_speed_120: &'static str,
    pub info_fps_over_usb: &'static str,
    pub row_phone: &'static str,
    pub row_connection: &'static str,
    pub row_system_camera: &'static str,
    pub headline_preview_only: &'static str,
    pub headline_covered: &'static str,
    pub headline_choose_akuku: &'static str,
    pub headline_blur_slow: &'static str,
    pub headline_blur_failed: &'static str,
    pub missing_macos: &'static str,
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
    pub title_no_adb: &'static str,
    pub title_usb_ready: &'static str,
    pub title_scan_or_usb: &'static str,
    pub title_plug_in_usb: &'static str,
    pub title_paused_suffix: &'static str,
    pub title_no_virtual_camera: &'static str,
}

impl Text {
    /// Why the system has no camera, and the one step that brings it back.
    pub fn no_camera(&self, reason: NoCamera) -> (&'static str, &'static str) {
        match reason {
            NoCamera::Missing => (self.no_system_camera_short, self.reinstall_restore_camera),
            NoCamera::Restart => (self.camera_needs_restart, self.restart_for_camera),
            NoCamera::SecureBoot => (self.camera_secure_boot, self.reinstall_restore_camera),
            NoCamera::Busy => (self.camera_busy, self.close_camera_app),
        }
    }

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
        self.idle_usb_unavailable_err
            .replace("{err}", self.usb_error(err))
    }

    /// An error that `fast.rs` or `server.rs` words in English, in this language. Anything else,
    /// such as adb's own output, stays as it came.
    pub fn usb_error<'a>(&'a self, err: &'a str) -> &'a str {
        let known = EN.usb_errors.iter().position(|e| *e == err);
        known.map_or(err, |i| self.usb_errors[i])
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

    pub fn lens_label(&self, label: &str) -> String {
        match label {
            "Main" => self.val_lens_main.to_string(),
            "Front" => self.val_lens_front.to_string(),
            "Default" => self.val_lens_default.to_string(),
            "Wide" => self.val_lens_wide.to_string(),
            "Wide / macro" => self.val_lens_wide_macro.to_string(),
            "Macro" => self.val_lens_macro.to_string(),
            "Auxiliary" => self.val_lens_auxiliary.to_string(),
            _ => {
                for (prefix, translated) in [
                    ("Front ", self.val_lens_front),
                    ("Back ", self.val_lens_back),
                    ("Tele ", self.val_lens_tele),
                ] {
                    if let Some(rest) = label.strip_prefix(prefix) {
                        return format!("{translated} {rest}");
                    }
                }
                label.to_string()
            }
        }
    }

    pub fn control_value(&self, key: &str, value: &str, editable: bool) -> String {
        if key == "mic" && !editable {
            return self.val_mic_off_phone.to_string();
        }
        if key == "lens" {
            return self.lens_label(value);
        }
        match value {
            "Auto" => self.val_auto.to_string(),
            "Live" => self.val_live.to_string(),
            "Paused" => self.val_paused.to_string(),
            "On" => self.val_on.to_string(),
            "Off" => self.val_off.to_string(),
            "Mirror" => self.val_mirror.to_string(),
            "Vertical" => self.val_vertical.to_string(),
            "Locked" => self.val_locked.to_string(),
            other => other.to_string(),
        }
    }

    pub fn camera_info(&self, info: &str) -> String {
        for (prefix, translated) in [
            ("front camera ", self.info_front_camera),
            ("back camera ", self.info_back_camera),
        ] {
            if let Some(rest) = info.strip_prefix(prefix) {
                return format!("{translated} {rest}");
            }
        }
        if let Some((label, tail)) = info.split_once(" · ") {
            let head = self.lens_label(label);
            if tail == "high-speed 120 fps" {
                return format!("{head} · {}", self.info_high_speed_120);
            }
            if let Some(fps) = tail.strip_suffix(" fps over USB") {
                return format!("{head} · {fps} {}", self.info_fps_over_usb);
            }
            if head != label {
                return format!("{head} · {tail}");
            }
        }
        info.to_string()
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

    /// The words painted on the lid in the display font.
    #[cfg(test)]
    pub fn lid_words(&self) -> [&'static str; 9] {
        [
            self.lid_shut_word,
            self.lid_peek_word,
            self.lid_open_word,
            self.lid_ask_word,
            self.lid_nobody,
            self.lid_only_you,
            self.lid_scan,
            self.lid_almost,
            self.lid_search,
        ]
    }

    #[cfg(test)]
    fn all_strings(&self) -> Vec<&'static str> {
        let mut all = vec![
            self.tray_live_title,
            self.tray_tooltip_desc,
            self.tray_toggle,
            self.tray_theme,
            self.theme_system,
            self.theme_light,
            self.theme_dark,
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
            self.scan_hotspot_keep,
            self.no_system_camera_short,
            self.reinstall_restore_camera,
            self.camera_needs_restart,
            self.restart_for_camera,
            self.camera_secure_boot,
            self.camera_busy,
            self.close_camera_app,
            self.keep_iphone_cable,
            self.encrypted_connection,
            self.label_get_connected,
            self.label_status,
            self.no_wifi_plug_in_usb,
            self.help,
            self.lid_shut_word,
            self.lid_peek_word,
            self.lid_open_word,
            self.lid_ask_word,
            self.lid_nobody,
            self.lid_only_you,
            self.lid_scan,
            self.lid_almost,
            self.lid_search,
            self.lid_covered,
            self.lid_you,
            self.lid_release,
            self.lid_seen,
            self.lid_no_camera,
            self.lid_stalled,
            self.lid_heard,
            self.lid_muted,
            self.lid_mic_note,
            self.lid_mic_off,
            self.lid_others_covered,
            self.lid_framing,
            self.lid_blur,
            self.lid_light,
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
            self.scan_wifi_instead_note,
            self.scan_hotspot_title,
            self.scan_hotspot_note,
            self.fault_usb_headline,
            self.idle_starting_usb,
            self.idle_phone_connected,
            self.idle_waiting_video,
            self.idle_phone_plugged_in,
            self.idle_enable_usb_debug,
            self.idle_confirm_usb_debug,
            self.idle_install_adb,
            self.idle_turn_on_camera_page,
            self.idle_connect_phone,
            self.idle_phone_connected_path,
            self.idle_usb_unavailable_err,
            self.camera_button,
            self.tab_stream,
            self.tab_image,
            self.tab_info,
            self.tab_tag,
            self.tag_nick,
            self.tag_nick_hint,
            self.tag_show,
            self.tag_on,
            self.tag_off,
            self.tag_face,
            self.tag_face_any,
            self.tag_face_known,
            self.tag_face_learning,
            self.tag_turn,
            self.tag_turn_back,
            self.tag_tilt,
            self.tag_tilt_back,
            self.tag_missing,
            self.tag_many,
            self.tag_hold,
            self.tag_retry,
            self.tag_cancel,
            self.tag_learn,
            self.tag_forget,
            self.tag_note,
            self.reload_phone_page,
            self.quality_in_use,
            self.blur_slow,
            self.blur_failed,
            self.ctl_lens,
            self.ctl_quality,
            self.ctl_frame_rate,
            self.ctl_microphone,
            self.ctl_rotation,
            self.ctl_flip,
            self.ctl_reset,
            self.ctl_zoom,
            self.ctl_exposure,
            self.ctl_brightness,
            self.ctl_focus,
            self.ctl_auto_framing,
            self.ctl_blur,
            self.action_mute,
            self.val_lens_main,
            self.val_lens_front,
            self.val_lens_default,
            self.val_lens_wide,
            self.val_lens_wide_macro,
            self.val_lens_macro,
            self.val_lens_auxiliary,
            self.val_lens_back,
            self.val_lens_tele,
            self.val_auto,
            self.val_live,
            self.val_paused,
            self.val_on,
            self.val_off,
            self.val_mirror,
            self.val_vertical,
            self.val_locked,
            self.val_mic_off_phone,
            self.info_front_camera,
            self.info_back_camera,
            self.info_high_speed_120,
            self.info_fps_over_usb,
            self.row_phone,
            self.row_connection,
            self.row_system_camera,
            self.headline_preview_only,
            self.headline_covered,
            self.headline_choose_akuku,
            self.headline_blur_slow,
            self.headline_blur_failed,
            self.missing_macos,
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
            self.title_no_adb,
            self.title_usb_ready,
            self.title_scan_or_usb,
            self.title_plug_in_usb,
            self.title_paused_suffix,
            self.title_no_virtual_camera,
        ];
        all.extend(self.usb_errors);
        all
    }
}

pub static EN: Text = Text {
    tray_live_title: "Akuku · live",
    tray_tooltip_desc: "Phone webcam",
    tray_toggle: "Show / Hide Window",
    tray_theme: "Theme",
    theme_system: "System",
    theme_light: "Light",
    theme_dark: "Dark",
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
    scan_hotspot_keep: "Keep Personal Hotspot on.",
    no_system_camera_short: "No system camera installed.",
    reinstall_restore_camera: "Reinstall Akuku to restore the camera.",
    camera_needs_restart: "The system was updated.",
    restart_for_camera: "Restart the computer to load the camera.",
    camera_secure_boot: "Secure Boot may be blocking the camera.",
    camera_busy: "Another app may be using the camera.",
    close_camera_app: "Close that app, for example OBS.",
    keep_iphone_cable: "Keep the iPhone connected by cable.",
    encrypted_connection: "Encrypted connection",
    label_get_connected: "GET CONNECTED",
    label_status: "STATUS",
    no_wifi_plug_in_usb: "No Wi-Fi? Plug in USB",
    help: "Help",

    lid_shut_word: "A…",
    lid_peek_word: "A ku…",
    lid_open_word: "A kuku!",
    lid_ask_word: "A ku…?",
    lid_nobody: "Nobody is watching",
    lid_only_you: "Only you see this",
    lid_scan: "Scan me with your phone",
    lid_almost: "Almost there",
    lid_search: "Looking for your phone",
    lid_covered: "Covered",
    lid_you: "Only you",
    lid_release: "Let go and they see you",
    lid_seen: "They see you",
    lid_no_camera: "No system camera",
    lid_stalled: "Picture stopped, they see the cover",
    lid_heard: "They hear you",
    lid_muted: "Muted",
    lid_mic_note: "The lid does not mute you. They still hear you.",
    lid_mic_off: "The phone’s microphone is off.",
    lid_others_covered: "Others see the cover, not a frozen picture.",
    lid_framing: "Follow face",
    lid_blur: "Blur",
    lid_light: "Light",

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
    scan_wifi_instead_note: "Wi-Fi instead of the USB camera · encrypted connection",
    scan_hotspot_title: "Scan the code with the iPhone.",
    scan_hotspot_note: "Personal Hotspot · encrypted connection",
    fault_usb_headline: "The USB camera didn't start.",

    idle_starting_usb: "Starting the USB camera…",
    idle_phone_connected: "Phone connected",
    idle_waiting_video: "Waiting for video. Turn the camera on in the phone page.",
    idle_phone_plugged_in: "Phone plugged in",
    idle_enable_usb_debug: "Enable USB debugging in Developer options.",
    idle_confirm_usb_debug: "Confirm “Allow USB debugging?” on the phone.",
    idle_install_adb: "Install android-tools (adb) to use the USB cable.",
    idle_turn_on_camera_page: "Turn the camera on in the page that opened on the phone.",
    idle_connect_phone: "Connect your phone",
    idle_phone_connected_path: "Phone connected · {path}",
    idle_usb_unavailable_err: "USB camera unavailable: {err}",
    usb_errors: [
        "Another app on the phone is using the camera",
        "Android blocked access to the camera",
        "The camera on the phone stopped working",
        "The phone stopped the 60 fps mode",
        "This mode works only over a USB cable",
        "The phone cameras are still loading, try again in a moment",
        "Camera not found, try again in a moment",
        "This camera does not support 60 fps",
        "4K works only over a USB cable",
        "This phone does not offer 4K",
        "No picture came from the phone",
    ],

    camera_button: "Camera",
    tab_stream: "Stream",
    tab_image: "Image",
    tab_info: "Info",
    tab_tag: "Tag",
    tag_nick: "Nick",
    tag_nick_hint: "Click to type",
    tag_show: "Name tag",
    tag_on: "On",
    tag_off: "Off",
    tag_face: "Over",
    tag_face_any: "Largest face",
    tag_face_known: "Your face",
    tag_face_learning: "Look at the camera",
    tag_turn: "Turn slightly to one side",
    tag_turn_back: "Turn to the other side",
    tag_tilt: "Tilt your head to one side",
    tag_tilt_back: "Tilt to the other side",
    tag_missing: "Move into view",
    tag_many: "Only one face, please",
    tag_hold: "Hold still",
    tag_retry: "Move back and try again",
    tag_cancel: "Cancel",
    tag_learn: "Remember me",
    tag_forget: "Forget me",
    tag_note: "Your face stays on this computer.",
    reload_phone_page: "Reload the camera page on your phone.",
    quality_in_use: "Another app uses the camera. Turn it off there, then change the quality.",
    blur_slow: "This computer is too slow for background blur here. Choose a lower quality or frame rate.",
    blur_failed: "Akuku cannot find the person, so the whole picture is blurred. Turn background blur off and on.",
    ctl_lens: "Lens",
    ctl_quality: "Quality",
    ctl_frame_rate: "Frame rate",
    ctl_microphone: "Microphone",
    ctl_rotation: "Rotation",
    ctl_flip: "Flip",
    ctl_zoom: "Zoom",
    ctl_exposure: "Exposure",
    ctl_reset: "Reset",
    ctl_brightness: "Brightness",
    ctl_focus: "Focus",
    ctl_auto_framing: "Auto-framing",
    ctl_blur: "Background blur",
    action_mute: "Mute",
    val_lens_main: "Main",
    val_lens_front: "Front",
    val_lens_default: "Default",
    val_lens_wide: "Wide",
    val_lens_wide_macro: "Wide / macro",
    val_lens_macro: "Macro",
    val_lens_auxiliary: "Auxiliary",
    val_lens_back: "Back",
    val_lens_tele: "Tele",
    val_auto: "Auto",
    val_live: "Live",
    val_paused: "Paused",
    val_on: "On",
    val_off: "Off",
    val_mirror: "Mirror",
    val_vertical: "Vertical",
    val_locked: "Locked",
    val_mic_off_phone: "Off · enable on phone",
    info_front_camera: "front camera",
    info_back_camera: "back camera",
    info_high_speed_120: "high-speed 120 fps",
    info_fps_over_usb: "fps over USB",
    row_phone: "Phone",
    row_connection: "Connection",
    row_system_camera: "System camera",
    headline_preview_only: "Preview only",
    headline_covered: "Others see the cover.",
    headline_choose_akuku: "Choose Akuku in your call.",
    headline_blur_slow: "Background blur is too heavy at this quality.",
    headline_blur_failed: "Background blur has a problem.",
    missing_macos: "Preview only on macOS",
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
    title_no_adb: "Akuku — phone plugged in: install android-tools (adb) for the USB cable",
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
    theme_system: "Systemowy",
    theme_light: "Jasny",
    theme_dark: "Ciemny",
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
    scan_hotspot_keep: "Pozostaw Hotspot osobisty włączony.",
    no_system_camera_short: "Brak zainstalowanej kamery systemowej.",
    reinstall_restore_camera: "Zainstaluj Akuku ponownie, aby przywrócić kamerę.",
    camera_needs_restart: "System został zaktualizowany.",
    restart_for_camera: "Uruchom komputer ponownie, aby włączyć kamerę.",
    camera_secure_boot: "Secure Boot może blokować kamerę.",
    camera_busy: "Kamera może być zajęta.",
    close_camera_app: "Zamknij program, który jej używa, np. OBS.",
    keep_iphone_cable: "Pozostaw iPhone’a podłączonego kablem.",
    encrypted_connection: "Połączenie szyfrowane",
    label_get_connected: "POŁĄCZENIE",
    label_status: "STATUS",
    no_wifi_plug_in_usb: "Brak Wi-Fi? Podłącz USB",
    help: "Pomoc",

    lid_shut_word: "A…",
    lid_peek_word: "A ku…",
    lid_open_word: "A kuku!",
    lid_ask_word: "A ku…?",
    lid_nobody: "Nikt nie patrzy",
    lid_only_you: "Widzisz tylko ty",
    lid_scan: "Zeskanuj mnie telefonem",
    lid_almost: "Jeszcze chwila",
    lid_search: "Szukam telefonu",
    lid_covered: "Zasłonięte",
    lid_you: "Tylko ty",
    lid_release: "Puść, a cię zobaczą",
    lid_seen: "Widzą cię",
    lid_no_camera: "Brak kamery w systemie",
    lid_stalled: "Obraz stanął, inni widzą zasłonę",
    lid_heard: "Słychać cię",
    lid_muted: "Wyciszony",
    lid_mic_note: "Powieka nie wycisza. Nadal cię słychać.",
    lid_mic_off: "Mikrofon telefonu jest wyłączony.",
    lid_others_covered: "Inni widzą zasłonę, nie zamrożony kadr.",
    lid_framing: "Śledź twarz",
    lid_blur: "Rozmycie",
    lid_light: "Światło",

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
    scan_wifi_instead_note: "Wi-Fi zamiast kamery USB · szyfrowane połączenie",
    scan_hotspot_title: "Zeskanuj kod iPhone’em.",
    scan_hotspot_note: "Hotspot osobisty · szyfrowane połączenie",
    fault_usb_headline: "Kamera USB nie uruchomiła się.",

    idle_starting_usb: "Uruchamianie kamery USB…",
    idle_phone_connected: "Telefon połączony",
    idle_waiting_video: "Czekam na obraz. Włącz kamerę na stronie w telefonie.",
    idle_phone_plugged_in: "Telefon podłączony",
    idle_enable_usb_debug: "Włącz debugowanie USB w opcjach programisty.",
    idle_confirm_usb_debug: "Potwierdź „Zezwalać na debugowanie USB?” w telefonie.",
    idle_install_adb: "Zainstaluj android-tools (adb), aby używać kabla USB.",
    idle_turn_on_camera_page: "Włącz kamerę na stronie otwartej w telefonie.",
    idle_connect_phone: "Podłącz telefon",
    idle_phone_connected_path: "Telefon połączony · {path}",
    idle_usb_unavailable_err: "Kamera USB niedostępna: {err}",
    usb_errors: [
        "Inna aplikacja w telefonie używa kamery",
        "Android zablokował dostęp do kamery",
        "Kamera w telefonie przestała działać",
        "Telefon zatrzymał tryb 60 fps",
        "Ten tryb działa tylko przez kabel USB",
        "Kamery telefonu jeszcze się wczytują, spróbuj za chwilę",
        "Nie znaleziono kamery, spróbuj za chwilę",
        "Ta kamera nie obsługuje 60 fps",
        "4K działa tylko przez kabel USB",
        "Ten telefon nie obsługuje 4K",
        "Z telefonu nie dociera obraz",
    ],

    camera_button: "Kamera",
    tab_stream: "Strumień",
    tab_image: "Kadr",
    tab_info: "Info",
    tab_tag: "Nick",
    tag_nick: "Nick",
    tag_nick_hint: "Kliknij i wpisz",
    tag_show: "Plakietka",
    tag_on: "Wł.",
    tag_off: "Wył.",
    tag_face: "Nad",
    tag_face_any: "Największą twarzą",
    tag_face_known: "Twoją twarzą",
    tag_face_learning: "Patrz w kamerę",
    tag_turn: "Obróć głowę lekko w bok",
    tag_turn_back: "Obróć głowę w drugą stronę",
    tag_tilt: "Przechyl głowę na bok",
    tag_tilt_back: "Przechyl głowę w drugą stronę",
    tag_missing: "Pokaż twarz",
    tag_many: "W kadrze ma być jedna twarz",
    tag_hold: "Nie ruszaj się",
    tag_retry: "Wróć do środka i ponów",
    tag_cancel: "Anuluj",
    tag_learn: "Zapamiętaj mnie",
    tag_forget: "Zapomnij mnie",
    tag_note: "Twoja twarz zostaje na tym komputerze.",
    reload_phone_page: "Odśwież stronę kamery w telefonie.",
    quality_in_use: "Inny program używa kamery. Wyłącz ją tam, potem zmień jakość.",
    blur_slow: "Komputer nie nadąża z rozmyciem tła. Wybierz niższą jakość albo mniej klatek.",
    blur_failed: "Akuku nie może znaleźć osoby, więc rozmywa cały obraz. Wyłącz i włącz rozmycie tła.",
    ctl_lens: "Obiektyw",
    ctl_quality: "Jakość",
    ctl_frame_rate: "Klatki/s",
    ctl_microphone: "Mikrofon",
    ctl_rotation: "Obrót",
    ctl_flip: "Odbicie",
    ctl_zoom: "Zoom",
    ctl_exposure: "Ekspozycja",
    ctl_reset: "Reset",
    ctl_brightness: "Jasność",
    ctl_focus: "Ostrość",
    ctl_auto_framing: "Auto-kadrowanie",
    ctl_blur: "Rozmycie tła",
    action_mute: "Wycisz",
    val_lens_main: "Główny",
    val_lens_front: "Przedni",
    val_lens_default: "Domyślny",
    val_lens_wide: "Szeroki",
    val_lens_wide_macro: "Szer. / makro",
    val_lens_macro: "Makro",
    val_lens_auxiliary: "Dodatkowy",
    val_lens_back: "Tylny",
    val_lens_tele: "Tele",
    val_auto: "Auto",
    val_live: "Na żywo",
    val_paused: "Pauza",
    val_on: "Wł.",
    val_off: "Wył.",
    val_mirror: "Lustro",
    val_vertical: "Pionowe",
    val_locked: "Blokada",
    val_mic_off_phone: "Wył. · włącz w telefonie",
    info_front_camera: "przednia kamera",
    info_back_camera: "tylna kamera",
    info_high_speed_120: "szybka 120 fps",
    info_fps_over_usb: "fps przez USB",
    row_phone: "Telefon",
    row_connection: "Połączenie",
    row_system_camera: "Kamera systemowa",
    headline_preview_only: "Tylko podgląd",
    headline_covered: "Inni widzą zasłonę.",
    headline_choose_akuku: "Wybierz Akuku w rozmowie.",
    headline_blur_slow: "Rozmycie tła jest za ciężkie w tej jakości.",
    headline_blur_failed: "Rozmycie tła ma problem.",
    missing_macos: "Tylko podgląd na macOS",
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
    title_no_adb: "Akuku — telefon podłączony: zainstaluj android-tools (adb) dla kabla USB",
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
    theme_system: "Sistema",
    theme_light: "Claro",
    theme_dark: "Oscuro",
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
    scan_hotspot_keep: "Mantén activado Compartir Internet.",
    no_system_camera_short: "No hay cámara del sistema instalada.",
    reinstall_restore_camera: "Reinstala Akuku para restaurar la cámara.",
    camera_needs_restart: "El sistema se ha actualizado.",
    restart_for_camera: "Reinicia el equipo para activar la cámara.",
    camera_secure_boot: "Secure Boot puede bloquear la cámara.",
    camera_busy: "Otra app puede estar usando la cámara.",
    close_camera_app: "Cierra esa app, por ejemplo OBS.",
    keep_iphone_cable: "Mantén el iPhone conectado por cable.",
    encrypted_connection: "Conexión cifrada",
    label_get_connected: "CONECTAR",
    label_status: "ESTADO",
    no_wifi_plug_in_usb: "¿Sin Wi-Fi? Conecta USB",
    help: "Ayuda",

    lid_shut_word: "A…",
    lid_peek_word: "A ku…",
    lid_open_word: "A kuku!",
    lid_ask_word: "A ku…?",
    lid_nobody: "Nadie te ve",
    lid_only_you: "Solo lo ves tú",
    lid_scan: "Escanéame con el móvil",
    lid_almost: "Un momento",
    lid_search: "Busco tu móvil",
    lid_covered: "Tapado",
    lid_you: "Solo tú",
    lid_release: "Suelta y te verán",
    lid_seen: "Te ven",
    lid_no_camera: "Sin cámara del sistema",
    lid_stalled: "Imagen parada, ven la cortina",
    lid_heard: "Te oyen",
    lid_muted: "Silenciado",
    lid_mic_note: "El párpado no te silencia. Te siguen oyendo.",
    lid_mic_off: "El micrófono del móvil está apagado.",
    lid_others_covered: "Los demás ven la cortina, no una imagen congelada.",
    lid_framing: "Seguir cara",
    lid_blur: "Desenfoque",
    lid_light: "Luz",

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
    scan_wifi_instead_note: "Wi-Fi en lugar de la cámara USB · conexión cifrada",
    scan_hotspot_title: "Escanea el código con el iPhone.",
    scan_hotspot_note: "Compartir Internet · conexión cifrada",
    fault_usb_headline: "La cámara USB no se inició.",

    idle_starting_usb: "Iniciando la cámara USB…",
    idle_phone_connected: "Teléfono conectado",
    idle_waiting_video: "Esperando vídeo. Activa la cámara en la página del teléfono.",
    idle_phone_plugged_in: "Teléfono conectado",
    idle_enable_usb_debug: "Activa la depuración USB en opciones de desarrollador.",
    idle_confirm_usb_debug: "Confirma “¿Permitir depuración USB?” en el teléfono.",
    idle_install_adb: "Instala android-tools (adb) para usar el cable USB.",
    idle_turn_on_camera_page: "Activa la cámara en la página abierta en el teléfono.",
    idle_connect_phone: "Conecta tu teléfono",
    idle_phone_connected_path: "Teléfono conectado · {path}",
    idle_usb_unavailable_err: "Cámara USB no disponible: {err}",
    usb_errors: [
        "Otra app del teléfono está usando la cámara",
        "Android bloqueó el acceso a la cámara",
        "La cámara del teléfono dejó de funcionar",
        "El teléfono detuvo el modo 60 fps",
        "Este modo solo funciona por cable USB",
        "Las cámaras se están cargando, inténtalo en un momento",
        "Cámara no encontrada, inténtalo en un momento",
        "Esta cámara no admite 60 fps",
        "4K solo funciona por cable USB",
        "Este teléfono no ofrece 4K",
        "No llega imagen del teléfono",
    ],

    camera_button: "Cámara",
    tab_stream: "Vídeo",
    tab_image: "Encuadre",
    tab_info: "Info",
    tab_tag: "Nombre",
    tag_nick: "Nombre",
    tag_nick_hint: "Haz clic y escribe",
    tag_show: "Etiqueta",
    tag_on: "Sí",
    tag_off: "No",
    tag_face: "Sobre",
    tag_face_any: "La cara más grande",
    tag_face_known: "Tu cara",
    tag_face_learning: "Mira a la cámara",
    tag_turn: "Gira un poco la cabeza",
    tag_turn_back: "Gira hacia el otro lado",
    tag_tilt: "Inclina la cabeza a un lado",
    tag_tilt_back: "Inclínala al otro lado",
    tag_missing: "Muestra la cara",
    tag_many: "Solo una cara en la imagen",
    tag_hold: "No te muevas",
    tag_retry: "Vuelve al centro y repite",
    tag_cancel: "Cancelar",
    tag_learn: "Recuérdame",
    tag_forget: "Olvídame",
    tag_note: "Tu cara se queda en este equipo.",
    reload_phone_page: "Recarga la página de cámara en tu teléfono.",
    quality_in_use: "Otra aplicación usa la cámara. Apágala allí y luego cambia la calidad.",
    blur_slow: "Este equipo no puede con el desenfoque de fondo. Elige menos calidad o menos fotogramas.",
    blur_failed: "Akuku no encuentra a la persona y desenfoca toda la imagen. Apaga y enciende el desenfoque de fondo.",
    ctl_lens: "Lente",
    ctl_quality: "Calidad",
    ctl_frame_rate: "Cuadros/s",
    ctl_microphone: "Micrófono",
    ctl_rotation: "Rotación",
    ctl_flip: "Volteo",
    ctl_zoom: "Zoom",
    ctl_exposure: "Exposición",
    ctl_reset: "Reiniciar",
    ctl_brightness: "Brillo",
    ctl_focus: "Enfoque",
    ctl_auto_framing: "Autoencuadre",
    ctl_blur: "Desenfoque de fondo",
    action_mute: "Silenciar",
    val_lens_main: "Principal",
    val_lens_front: "Frontal",
    val_lens_default: "Estándar",
    val_lens_wide: "Angular",
    val_lens_wide_macro: "Ang. / macro",
    val_lens_macro: "Macro",
    val_lens_auxiliary: "Auxiliar",
    val_lens_back: "Trasera",
    val_lens_tele: "Tele",
    val_auto: "Auto",
    val_live: "En vivo",
    val_paused: "En pausa",
    val_on: "Activo",
    val_off: "No",
    val_mirror: "Espejo",
    val_vertical: "Vertical",
    val_locked: "Bloqueado",
    val_mic_off_phone: "No · activa en teléfono",
    info_front_camera: "cámara frontal",
    info_back_camera: "cámara trasera",
    info_high_speed_120: "alta vel. 120 fps",
    info_fps_over_usb: "fps por USB",
    row_phone: "Teléfono",
    row_connection: "Conexión",
    row_system_camera: "Cámara del sistema",
    headline_preview_only: "Solo vista previa",
    headline_covered: "Los demás ven la cortina.",
    headline_choose_akuku: "Elige Akuku en tu llamada.",
    headline_blur_slow: "El desenfoque es demasiado pesado a esta calidad.",
    headline_blur_failed: "El desenfoque de fondo tiene un problema.",
    missing_macos: "Solo vista previa en macOS",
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
    title_no_adb: "Akuku — teléfono conectado: instala android-tools (adb) para el cable USB",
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
    theme_system: "システム",
    theme_light: "ライト",
    theme_dark: "ダーク",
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
    scan_hotspot_keep: "インターネット共有をオンのままにしてください。",
    no_system_camera_short: "システムカメラがありません。",
    reinstall_restore_camera: "カメラを復元するにはAkukuを再インストールしてください。",
    camera_needs_restart: "システムを更新しました。",
    restart_for_camera: "カメラを使用するにはPCを再起動してください。",
    camera_secure_boot: "セキュアブートが有効です。",
    camera_busy: "カメラを開けません。",
    close_camera_app: "カメラを使用中のアプリを終了してください。",
    keep_iphone_cable: "iPhoneをケーブルで接続したままにしてください。",
    encrypted_connection: "暗号化接続",
    label_get_connected: "接続手順",
    label_status: "ステータス",
    no_wifi_plug_in_usb: "Wi-Fiなし？USB接続",
    help: "使い方",

    lid_shut_word: "ア…",
    lid_peek_word: "アク…",
    lid_open_word: "アクク!",
    lid_ask_word: "アク…?",
    lid_nobody: "だれも見ていません",
    lid_only_you: "見えるのは自分だけ",
    lid_scan: "スマホで読み取って",
    lid_almost: "もう少しです",
    lid_search: "スマホを探しています",
    lid_covered: "非表示",
    lid_you: "自分だけ",
    lid_release: "離すと相手に見えます",
    lid_seen: "相手に見えています",
    lid_no_camera: "システムカメラなし",
    lid_stalled: "映像停止中・相手にはカバー",
    lid_heard: "声は聞こえます",
    lid_muted: "ミュート中",
    lid_mic_note: "まぶたを閉じても声は聞こえます。",
    lid_mic_off: "スマホのマイクはオフです。",
    lid_others_covered: "相手には静止画ではなくカバーが見えます。",
    lid_framing: "顔を追う",
    lid_blur: "ぼかし",
    lid_light: "明るさ",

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
    scan_wifi_instead_note: "USBカメラの代わりにWi-Fi・暗号化接続",
    scan_hotspot_title: "iPhoneでコードをスキャン。",
    scan_hotspot_note: "インターネット共有・暗号化接続",
    fault_usb_headline: "USBカメラを起動できませんでした。",

    idle_starting_usb: "USBカメラを起動中…",
    idle_phone_connected: "スマホ接続済み",
    idle_waiting_video: "映像を待機中。スマホのページでカメラをオンにしてください。",
    idle_phone_plugged_in: "スマホを接続しました",
    idle_enable_usb_debug: "開発者向けオプションでUSBデバッグを有効にしてください。",
    idle_confirm_usb_debug: "スマホで「USBデバッグを許可しますか？」を確認。",
    idle_install_adb: "USBケーブルには android-tools (adb) をインストールしてください。",
    idle_turn_on_camera_page: "スマホで開いたページのカメラをオンにしてください。",
    idle_connect_phone: "スマホを接続",
    idle_phone_connected_path: "スマホ接続済み · {path}",
    idle_usb_unavailable_err: "USBカメラを利用できません: {err}",
    usb_errors: [
        "スマホの別のアプリがカメラを使用中です",
        "Androidがカメラをブロックしました",
        "スマホのカメラが停止しました",
        "スマホが60 fpsを停止しました",
        "USBケーブル接続でのみ利用できます",
        "カメラを読み込み中です。少し待って再試行してください",
        "カメラがありません。少し待って再試行してください",
        "このカメラは60 fpsを利用できません",
        "4KはUSBケーブル接続でのみ利用できます",
        "このスマホは4Kを利用できません",
        "スマホの映像がありません",
    ],

    camera_button: "カメラ",
    tab_stream: "配信",
    tab_image: "画面",
    tab_info: "情報",
    tab_tag: "ネーム",
    tag_nick: "ネーム",
    tag_nick_hint: "クリックして設定",
    tag_show: "ネームタグ",
    tag_on: "オン",
    tag_off: "オフ",
    tag_face: "表示",
    tag_face_any: "画面のメイン",
    tag_face_known: "あなた",
    tag_face_learning: "カメラの方を向いて",
    tag_turn: "少し横を向いて",
    tag_turn_back: "反対側を向いて",
    tag_tilt: "頭を横に傾けて",
    tag_tilt_back: "反対側に傾けて",
    tag_missing: "顔を映してください",
    tag_many: "一人だけ映ってください",
    tag_hold: "そのまま",
    tag_retry: "正面に戻って再試行",
    tag_cancel: "キャンセル",
    tag_learn: "あなたを設定",
    tag_forget: "リセット",
    tag_note: "データはこのパソコンだけで使います。",
    reload_phone_page: "スマホのカメラページを再読み込みしてください。",
    quality_in_use: "カメラは別のアプリで使用中です。そこでオフにして、画質を再設定してください。",
    blur_slow: "このパソコンでは背景ぼかしが追いつきません。画質かフレームレートを下げてください。",
    blur_failed: "人物を検出できないため、映像全体をぼかしています。背景ぼかしをオフにしてからオンにしてください。",
    ctl_lens: "レンズ",
    ctl_quality: "画質",
    ctl_frame_rate: "FPS",
    ctl_microphone: "マイク",
    ctl_rotation: "回転",
    ctl_flip: "反転",
    ctl_zoom: "ズーム",
    ctl_exposure: "露出",
    ctl_reset: "リセット",
    ctl_brightness: "明るさ",
    ctl_focus: "フォーカス",
    ctl_auto_framing: "自動フレーミング",
    ctl_blur: "背景ぼかし",
    action_mute: "ミュート",
    val_lens_main: "メイン",
    val_lens_front: "フロント",
    val_lens_default: "デフォルト",
    val_lens_wide: "ワイド",
    val_lens_wide_macro: "ワイド / マクロ",
    val_lens_macro: "マクロ",
    val_lens_auxiliary: "別カメラ",
    val_lens_back: "リア",
    val_lens_tele: "テレ",
    val_auto: "自動",
    val_live: "配信中",
    val_paused: "一時停止",
    val_on: "オン",
    val_off: "オフ",
    val_mirror: "ミラー",
    val_vertical: "反転",
    val_locked: "ロック",
    val_mic_off_phone: "オフ · スマホでオン",
    info_front_camera: "フロントカメラ",
    info_back_camera: "リアカメラ",
    info_high_speed_120: "120 fps（USB）",
    info_fps_over_usb: "fps（USB）",
    row_phone: "スマホ",
    row_connection: "接続",
    row_system_camera: "システムカメラ",
    headline_preview_only: "プレビューのみ",
    headline_covered: "相手にはカバーが見えます。",
    headline_choose_akuku: "通話アプリでAkukuを選択。",
    headline_blur_slow: "この画質では背景ぼかしが重すぎます。",
    headline_blur_failed: "背景ぼかしに問題があります。",
    missing_macos: "macOSではプレビューのみ",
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
    title_no_adb: "Akuku — スマホ接続済み: USBケーブルには android-tools (adb) をインストールしてください",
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
    fn usb_errors_are_translated_in_the_window_and_on_the_phone() {
        let sources = [include_str!("fast.rs"), include_str!("server.rs")].concat();
        let explain = sources.split("fn explain").nth(1).unwrap();
        let explained = explain.split("\n}").next().unwrap().split("\".into()");
        let explained = explained.filter_map(|s| s.rsplit_once('"').map(|(_, error)| error));
        let worded = sources
            .split("Failed(")
            .skip(1)
            .filter_map(|s| s.trim_start().strip_prefix('"')?.split('"').next())
            .chain(explained.filter(|e| !e.trim().is_empty() && !e.contains('\n')));
        for error in worded.chain(EN.usb_errors) {
            assert!(sources.contains(error), "{error} is never sent");
            assert!(
                include_str!("phone.html").contains(&format!("|{error}'")),
                "the phone page does not translate {error}"
            );
            for lang in [Lang::Pl, Lang::Es, Lang::Ja] {
                assert_ne!(lang.text().usb_error(error), error, "{lang:?}");
            }
        }
        assert_eq!(
            Lang::Pl.text().usb_error("adb: no device"),
            "adb: no device"
        );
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
