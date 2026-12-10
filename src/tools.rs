use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const SERVER_ENV: &str = "AKUKU_SCRCPY_SERVER";

const SERVER_FILE: &str = "scrcpy-server";
const MAX_CMD_OUTPUT: usize = 1 << 20;

pub fn is_safe_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn run_output(command: &mut Command, timeout: Duration) -> io::Result<Output> {
    fn drain_capped(mut reader: impl Read) -> Vec<u8> {
        let mut out = Vec::new();
        let _ = reader
            .by_ref()
            .take(MAX_CMD_OUTPUT as u64)
            .read_to_end(&mut out);
        let _ = io::copy(&mut reader, &mut io::sink());
        out
    }

    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .map(|r| thread::spawn(move || drain_capped(r)));
    let stderr = child
        .stderr
        .take()
        .map(|r| thread::spawn(move || drain_capped(r)));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::TimedOut, "command timed out"));
            }
            None => thread::sleep(Duration::from_millis(20)),
        }
    };
    let stdout = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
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
    if let Some(dir) = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
    {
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
            Err(format!(
                "{SERVER_ENV} points to a missing file: {}",
                custom.display()
            ))
        };
    }
    candidates()
        .into_iter()
        .find(|p| Path::new(p).is_file())
        .ok_or_else(|| format!("scrcpy-server not found, set its path in {SERVER_ENV}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_token_whitelist() {
        for ok in ["0", "back_0", "3.1", "5.0.1-rc1"] {
            assert!(is_safe_token(ok), "expected valid: {ok}");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            "0;id",
            "$(id)",
            "0\nid",
            "../x",
            "a b",
            too_long.as_str(),
        ] {
            assert!(!is_safe_token(bad), "expected invalid: {bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_output_returns_stdout() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo hello"]);
        let out = run_output(&mut cmd, Duration::from_secs(2)).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hello\n");
    }

    #[cfg(unix)]
    #[test]
    fn run_output_caps_output_and_lets_the_command_finish() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "head -c 3000000 /dev/zero"]);
        let out = run_output(&mut cmd, Duration::from_secs(5)).unwrap();
        assert!(
            out.status.success(),
            "the command was not blocked on a full pipe"
        );
        assert_eq!(out.stdout.len(), MAX_CMD_OUTPUT);
    }

    #[cfg(unix)]
    #[test]
    fn run_output_times_out() {
        let mut cmd = Command::new("sleep");
        cmd.arg("10");
        let start = Instant::now();
        let err = run_output(&mut cmd, Duration::from_millis(100)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
