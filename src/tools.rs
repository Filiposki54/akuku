use std::path::{Path, PathBuf};
use std::process::Command;

pub const SERVER_ENV: &str = "AKUKU_SCRCPY_SERVER";

const SERVER_FILE: &str = "scrcpy-server";

fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_string() }
}

pub fn command(name: &str) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(name);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

const KNOWN: &[&str] = &[
    "/usr/share/scrcpy/scrcpy-server",
    "/opt/homebrew/share/scrcpy/scrcpy-server",
    "/usr/local/share/scrcpy/scrcpy-server",
];

fn candidates() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().as_deref().and_then(Path::parent) {
        found.push(dir.join(SERVER_FILE));
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            found.push(dir.join(SERVER_FILE));
            let scrcpy = dir.join(exe_name("scrcpy"));
            if scrcpy.is_file() {
                let real = scrcpy.canonicalize().unwrap_or(scrcpy);
                if let Some(bin) = real.parent() {
                    found.push(bin.join(SERVER_FILE));
                    found.push(bin.join("../share/scrcpy").join(SERVER_FILE));
                }
                found.push(dir.join("../share/scrcpy").join(SERVER_FILE));
            }
        }
    }
    found.extend(KNOWN.iter().map(PathBuf::from));
    found
}

pub fn scrcpy_server() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os(SERVER_ENV).filter(|v| !v.is_empty()) {
        let custom = PathBuf::from(custom);
        return if custom.is_file() {
            Ok(custom)
        } else {
            Err(format!("{SERVER_ENV} points to a missing file: {}", custom.display()))
        };
    }
    candidates()
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .ok_or_else(|| format!("scrcpy-server not found, set its path in {SERVER_ENV}"))
}
