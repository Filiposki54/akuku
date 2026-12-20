use std::collections::HashSet;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::shared::{Link, Shared, UsbState};
use crate::tools;

pub struct Adb {
    timeout: Duration,
}

impl Adb {
    pub const DEFAULT: Self = Self::new(Duration::from_secs(10));

    pub const fn new(timeout: Duration) -> Self {
        Adb { timeout }
    }

    fn exec(&self, cmd: &mut Command) -> Result<String, String> {
        let out = tools::run_output(cmd, self.timeout).map_err(|e| format!("adb: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn run(&self, args: &[&str]) -> Result<String, String> {
        let mut cmd = tools::command("adb");
        cmd.args(args);
        self.exec(&mut cmd)
    }

    pub fn device(&self, serial: &str, args: &[&str]) -> Result<String, String> {
        let mut cmd = tools::command("adb");
        cmd.arg("-s").arg(serial).args(args);
        self.exec(&mut cmd)
    }

    pub fn shell(&self, serial: &str, command: &str) -> Result<String, String> {
        self.device(serial, &["shell", command])
    }
}

fn devices() -> Option<Vec<(String, String)>> {
    let list = Adb::DEFAULT.run(&["devices"]).ok()?;
    Some(
        list.lines()
            .skip(1)
            .filter_map(|l| l.split_once('\t'))
            .map(|(serial, state)| (serial.to_string(), state.trim().to_string()))
            .collect(),
    )
}

#[cfg(target_os = "linux")]
const ANDROID_VENDORS: &[&str] = &[
    "18d1", "2a70", "05c6", "04e8", "2717", "22b8", "12d1", "0bb4", "1004", "0fce", "2d95", "22d9",
    "1949", "0e8d",
];

#[cfg(target_os = "linux")]
fn android_on_usb() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else {
        return false;
    };
    entries.flatten().any(|e| {
        std::fs::read_to_string(e.path().join("idVendor"))
            .is_ok_and(|v| ANDROID_VENDORS.contains(&v.trim()))
    })
}

#[cfg(not(target_os = "linux"))]
fn android_on_usb() -> bool {
    false
}

/// Whether adb runs. Akuku looks for it once at start, and while it is missing, again on every
/// round with an Android phone on USB, so installing android-tools needs no restart and an empty
/// port costs nothing.
struct AdbCheck {
    looked: bool,
    found: bool,
}

impl AdbCheck {
    const fn new() -> Self {
        AdbCheck {
            looked: false,
            found: false,
        }
    }

    /// The USB state to show while adb is missing, or `None` once it runs.
    fn missing(
        &mut self,
        phone_on_usb: impl FnOnce() -> bool,
        runs: impl FnOnce() -> bool,
    ) -> Option<UsbState> {
        if self.found {
            return None;
        }
        let phone = phone_on_usb();
        if (!self.looked || phone) && runs() {
            self.found = true;
            if self.looked {
                println!("USB: adb found");
            }
            return None;
        }
        if !self.looked {
            eprintln!("USB: adb not found in PATH, install android-tools (platform-tools)");
        }
        self.looked = true;
        Some(if phone {
            UsbState::NoAdb
        } else {
            UsbState::Absent
        })
    }
}

fn connect(shared: &Shared, serial: &str) -> bool {
    let port = format!("tcp:{}", crate::USB_PORT);
    if Adb::DEFAULT
        .device(serial, &["reverse", &port, &port])
        .is_err()
    {
        return false;
    }
    thread::sleep(Duration::from_secs(3));
    if shared.link() != Link::Usb {
        let token = shared.pairing().token;
        let url = format!("'http://localhost:{}/#t={token}'", crate::USB_PORT);
        let opened = Adb::DEFAULT.device(
            serial,
            &[
                "shell",
                "am",
                "start",
                "-a",
                "android.intent.action.VIEW",
                "-d",
                &url,
                "--es",
                "com.android.browser.application_id",
                "akuku",
            ],
        );
        if opened.is_err() {
            eprintln!("USB: could not open the browser on the phone");
        }
    }
    true
}

pub fn watch(shared: Arc<Shared>) {
    let mut adb = AdbCheck::new();
    let mut ready: HashSet<String> = HashSet::new();
    let mut hinted: HashSet<String> = HashSet::new();
    loop {
        if let Some(state) = adb.missing(android_on_usb, || Adb::DEFAULT.run(&["version"]).is_ok())
        {
            shared.set_usb(state, None);
            thread::sleep(Duration::from_secs(2));
            continue;
        }
        let list = devices().unwrap_or_default();
        ready.retain(|s| {
            list.iter()
                .any(|(serial, state)| serial == s && state == "device")
        });
        let mut unauthorized = false;
        for (serial, state) in &list {
            match state.as_str() {
                "device" if !ready.contains(serial) => {
                    if connect(&shared, serial) {
                        println!("USB: phone {serial} connected");
                        ready.insert(serial.clone());
                    }
                }
                "unauthorized" => {
                    unauthorized = true;
                    if hinted.insert(serial.clone()) {
                        println!("USB: confirm “Allow USB debugging?” on the phone");
                    }
                }
                _ => {}
            }
        }
        let state = if !ready.is_empty() {
            UsbState::Ready
        } else if unauthorized {
            UsbState::Unauthorized
        } else if list.is_empty() && android_on_usb() {
            UsbState::NoDebugging
        } else {
            UsbState::Absent
        };
        if state == UsbState::NoDebugging && shared.usb() != UsbState::NoDebugging {
            println!("USB: phone plugged in without USB debugging, enable it in Developer options");
        }
        let mut serials: Vec<_> = ready.iter().cloned().collect();
        serials.sort();
        shared.set_usb(state, serials.into_iter().next());
        thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn looks_for_adb_again_while_an_android_phone_is_plugged_in() {
        let mut adb = AdbCheck::new();
        let looks = Cell::new(0);
        let missing = || {
            looks.set(looks.get() + 1);
            false
        };
        // At start adb is looked for once, phone or not.
        assert_eq!(adb.missing(|| false, missing), Some(UsbState::Absent));
        assert_eq!(looks.get(), 1);
        // With no Android phone on USB it is not looked for again.
        assert_eq!(adb.missing(|| false, missing), Some(UsbState::Absent));
        assert_eq!(looks.get(), 1);
        // A phone is plugged in: the window says adb is missing, and every round looks again.
        assert_eq!(adb.missing(|| true, missing), Some(UsbState::NoAdb));
        assert_eq!(adb.missing(|| true, missing), Some(UsbState::NoAdb));
        assert_eq!(looks.get(), 3);
        // android-tools got installed: USB works from the next round on, without a restart.
        assert_eq!(adb.missing(|| true, || true), None);
        assert_eq!(adb.missing(|| true, || unreachable!()), None);
    }
}
