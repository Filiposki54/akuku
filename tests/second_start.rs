#![cfg(target_os = "linux")]
//! Starts the real Akuku with a stand-in `pactl` that records every call and remembers the modules.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

/// The load fails after the module is listed, so the test needs no sound server behind the FIFO.
const PACTL: &str = r#"#!/bin/sh
echo "$*" >> "$PACTL_DIR/calls"
case $1 in
  list) cat "$PACTL_DIR/modules" ;;
  load-module) printf '7\t%s\t%s\n' "$2" "$3 $4" > "$PACTL_DIR/modules"; exit 1 ;;
  unload-module) : > "$PACTL_DIR/modules" ;;
esac
"#;

struct Desk(PathBuf);

impl Desk {
    fn new() -> Self {
        // Cargo's own absolute directory inside `target`, which nobody else writes to.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("second-start-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("bin")).unwrap();
        let pactl = dir.join("bin/pactl");
        fs::write(&pactl, PACTL).unwrap();
        fs::set_permissions(&pactl, fs::Permissions::from_mode(0o755)).unwrap();
        for file in ["modules", "calls", "camera"] {
            fs::write(dir.join(file), "").unwrap();
        }
        Desk(dir)
    }

    /// The `pactl` calls since the last time.
    fn calls(&self) -> Vec<String> {
        let calls = fs::read_to_string(self.0.join("calls")).unwrap();
        fs::write(self.0.join("calls"), "").unwrap();
        calls
            .lines()
            .map(|l| l.split(' ').next().unwrap().to_string())
            .collect()
    }

    fn start(&self, name: &str) -> Akuku {
        let log = self.0.join(name);
        let out = File::create(&log).unwrap();
        let path = std::env::var("PATH").unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_akuku"))
            .args(["--no-window", "--no-usb", "--no-update-check"])
            .args(["--ip", "127.0.0.1", "--device"])
            .arg(self.0.join("camera"))
            .env("PATH", format!("{}:{path}", self.0.join("bin").display()))
            .env("PACTL_DIR", &self.0)
            .env("XDG_RUNTIME_DIR", &self.0)
            // Even if the system's pactl ran instead, it could not reach the user's microphone.
            .env("PULSE_SERVER", self.0.join("no-sound-server"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        Akuku { child, log }
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Akuku {
    child: Child,
    log: PathBuf,
}

impl Akuku {
    /// Akuku sets up the microphone before the camera, and says how each camera attempt ended.
    fn camera_line(&self) -> String {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let log = fs::read_to_string(&self.log).unwrap();
            if let Some(line) = log.lines().find(|l| l.contains("virtual camera")) {
                return line.to_string();
            }
            assert!(Instant::now() < deadline, "no word about the camera: {log}");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Akuku {
    /// SIGKILL, as in a crash: nothing is cleaned up.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn second_start_leaves_the_first_ones_microphone_and_camera_alone() {
    let desk = Desk::new();
    let tried = "Could not open the virtual camera";

    let first = desk.start("first.log");
    assert!(first.camera_line().starts_with(tried));
    assert_eq!(desk.calls(), ["list", "load-module"]);

    let second = desk.start("second.log");
    let camera = second.camera_line();
    assert_eq!(desk.calls(), [""; 0], "the second Akuku used pactl");
    assert!(!camera.starts_with(tried), "the second Akuku: {camera}");
    drop(second);

    // The first one crashes, and the next start removes the microphone it left behind.
    drop(first);
    let next = desk.start("next.log");
    assert!(next.camera_line().starts_with(tried));
    assert_eq!(desk.calls(), ["list", "unload-module", "load-module"]);
}
