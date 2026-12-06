use std::collections::HashSet;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::shared::{Link, Shared, UsbState};
use crate::tools;

const ADB_TIMEOUT: Duration = Duration::from_secs(10);

fn adb(args: &[&str]) -> Option<String> {
    let mut cmd = tools::command("adb");
    cmd.args(args);
    let out = tools::run_output(&mut cmd, ADB_TIMEOUT).ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn devices() -> Option<Vec<(String, String)>> {
    let list = adb(&["devices"])?;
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

fn connect(shared: &Shared, serial: &str) -> bool {
    let port = format!("tcp:{}", crate::USB_PORT);
    if adb(&["-s", serial, "reverse", &port, &port]).is_none() {
        return false;
    }
    thread::sleep(Duration::from_secs(3));
    if shared.link() != Link::Usb {
        let url = format!("'http://localhost:{}/#t={}'", crate::USB_PORT, shared.token);
        let opened = adb(&[
            "-s",
            serial,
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
        ]);
        if opened.is_none() {
            eprintln!("USB: could not open the browser on the phone");
        }
    }
    true
}

pub fn watch(shared: Arc<Shared>) {
    if adb(&["version"]).is_none() {
        eprintln!("USB disabled: adb not found in PATH (android-tools / platform-tools)");
        return;
    }
    let mut ready: HashSet<String> = HashSet::new();
    let mut hinted: HashSet<String> = HashSet::new();
    loop {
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
