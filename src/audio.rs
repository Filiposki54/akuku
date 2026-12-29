use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
pub const LABEL: &str = "Akuku microphone";
const SOURCE: &str = "akuku_mic";
const PIPE_BYTES: libc::c_int = 8192;
const PACTL_TIMEOUT: Duration = Duration::from_secs(5);
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

struct Mic {
    module: String,
    dir: PathBuf,
    path: PathBuf,
    fifo: File,
}

impl Mic {
    fn pactl(args: &[&str]) -> Option<String> {
        let mut cmd = crate::tools::command("pactl");
        cmd.args(args);
        let out = crate::tools::run_output(&mut cmd, PACTL_TIMEOUT).ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn remove_stale() {
        let Some(list) = Self::pactl(&["list", "modules", "short"]) else {
            return;
        };
        for line in list
            .lines()
            .filter(|l| l.contains(&format!("source_name={SOURCE}")))
        {
            if let Some(id) = line.split_whitespace().next() {
                Self::pactl(&["unload-module", id]);
            }
        }
    }

    fn runtime_base() -> PathBuf {
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
            && !dir.is_empty()
            && !dir
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\''))
        {
            let path = PathBuf::from(&dir);
            if path.is_dir() {
                return path;
            }
        }
        std::env::temp_dir()
    }

    fn create_private_dir(base: &Path) -> Result<PathBuf, String> {
        for _ in 0..16 {
            let mut bytes = [0u8; 8];
            crate::crypto::Crypto::fill(&mut bytes)
                .map_err(|_| "no system randomness".to_string())?;
            let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let dir = base.join(format!("akuku-mic-{suffix}"));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                        .map_err(|e| format!("could not secure microphone directory: {e}"))?;
                    return Ok(dir);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("could not create microphone directory: {e}")),
            }
        }
        Err("could not allocate a unique microphone directory".into())
    }

    fn create() -> Result<Self, String> {
        Self::remove_stale();
        let dir = Self::create_private_dir(&Self::runtime_base())?;
        let path = dir.join("akuku-mic.fifo");
        let path_str = path.to_str().ok_or_else(|| {
            let _ = fs::remove_dir(&dir);
            "non-UTF-8 microphone directory".to_string()
        })?;
        let Some(module) = Self::pactl(&[
            "load-module",
            "module-pipe-source",
            &format!("source_name={SOURCE}"),
            &format!("file={path_str}"),
            "format=s16le",
            &format!("rate={RATE}"),
            "channels=1",
            &format!(
                "source_properties=\"device.description='{LABEL}' device.icon_name=audio-input-microphone\""
            ),
        ]) else {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir(&dir);
            return Err("PipeWire/pactl not found".into());
        };
        let module = module.trim().to_string();
        let fifo = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|e| {
                Self::pactl(&["unload-module", &module]);
                let _ = fs::remove_file(&path);
                let _ = fs::remove_dir(&dir);
                e.to_string()
            })?;
        unsafe { libc::fcntl(fifo.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE_BYTES) };
        Ok(Mic {
            module,
            dir,
            path,
            fifo,
        })
    }

    fn close(self) {
        let Mic {
            module,
            dir,
            path,
            fifo,
        } = self;
        drop(fifo);
        Self::pactl(&["unload-module", &module]);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(&dir);
    }
}

struct AudioState {
    initialized: bool,
    stopped: bool,
    recovering: bool,
    mic: Option<Mic>,
    retry_at: Option<Instant>,
    backoff: Duration,
    logged_error: bool,
}

impl AudioState {
    const fn new() -> Self {
        AudioState {
            initialized: false,
            stopped: false,
            recovering: false,
            mic: None,
            retry_at: None,
            backoff: INITIAL_BACKOFF,
            logged_error: false,
        }
    }

    fn next_backoff(current: Duration) -> Duration {
        current.saturating_mul(2).min(MAX_BACKOFF)
    }

    /// Creates the virtual microphone outside `AUDIO`, then installs it if not stopped.
    /// Returns the re-acquired lock when the microphone is ready to accept audio.
    fn open(restore: bool) -> Option<MutexGuard<'static, Self>> {
        let created = Mic::create();
        let mut state = AUDIO.lock().unwrap();
        if restore {
            state.recovering = false;
        }
        if state.stopped {
            drop(state);
            if let Ok(mic) = created {
                mic.close();
            }
            return None;
        }
        match created {
            Ok(mic) => {
                let verb = if restore { "restored" } else { "ready" };
                println!("Audio: “{LABEL}” {verb}");
                state.mic = Some(mic);
                state.retry_at = None;
                state.backoff = INITIAL_BACKOFF;
                state.logged_error = false;
                Some(state)
            }
            Err(e) => {
                if restore {
                    let wait = state.backoff;
                    eprintln!(
                        "Audio: could not restore the microphone ({e}), retrying in {}s",
                        wait.as_secs()
                    );
                    state.retry_at = Some(Instant::now() + wait);
                    state.backoff = Self::next_backoff(wait);
                } else {
                    eprintln!("Audio: could not create the microphone ({e})");
                }
                None
            }
        }
    }
}

static AUDIO: Mutex<AudioState> = Mutex::new(AudioState::new());

pub fn init() {
    if !crate::owner::Owner::is_me() {
        return;
    }
    {
        let mut state = AUDIO.lock().unwrap();
        if state.initialized || state.stopped {
            return;
        }
        state.initialized = true;
    }
    let _ = AudioState::open(false);
}

pub fn write(pcm: &[u8]) {
    let mut state = AUDIO.lock().unwrap();
    if state.stopped {
        return;
    }
    if state.mic.is_none() {
        if state.recovering || !state.retry_at.is_some_and(|at| Instant::now() >= at) {
            return;
        }
        state.recovering = true;
        drop(state);
        let Some(reacquired) = AudioState::open(true) else {
            return;
        };
        state = reacquired;
    }

    let mut broken = None;
    let AudioState {
        mic, logged_error, ..
    } = &mut *state;
    if let Some(mic) = mic.as_mut() {
        for chunk in pcm[..pcm.len() & !1].chunks(4096) {
            match mic.fifo.write(chunk) {
                Ok(_) => *logged_error = false,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {
                    broken = Some(e);
                    break;
                }
                Err(e) => {
                    if !*logged_error {
                        eprintln!("Audio: microphone write failed ({e})");
                        *logged_error = true;
                    }
                    return;
                }
            }
        }
    }
    if let Some(e) = broken {
        let wait = state.backoff;
        eprintln!(
            "Audio: microphone pipe closed ({e}), reconnecting in {}s",
            wait.as_secs()
        );
        let old = state.mic.take();
        state.retry_at = Some(Instant::now() + wait);
        state.backoff = AudioState::next_backoff(wait);
        drop(state);
        if let Some(old) = old {
            old.close();
        }
    }
}

pub fn write_stereo(pcm: &[u8]) {
    let mono: Vec<u8> = pcm
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|s| {
            let l = i16::from_le_bytes([s[0], s[1]]) as i32;
            let r = i16::from_le_bytes([s[2], s[3]]) as i32;
            (((l + r) / 2) as i16).to_le_bytes()
        })
        .collect();
    write(&mono);
}

pub fn cleanup() {
    let mic = {
        let mut state = AUDIO.lock().unwrap();
        state.stopped = true;
        state.retry_at = None;
        state.mic.take()
    };
    if let Some(mic) = mic {
        mic.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_private_dir_uses_0700_and_unique_paths() {
        let base = std::env::temp_dir();
        let d1 = Mic::create_private_dir(&base).unwrap();
        let d2 = Mic::create_private_dir(&base).unwrap();
        assert_ne!(d1, d2);
        assert_eq!(
            fs::metadata(&d1).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&d2).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::remove_dir(&d1).unwrap();
        fs::remove_dir(&d2).unwrap();
    }

    #[test]
    fn backoff_doubles_and_caps_at_max() {
        let mut b = INITIAL_BACKOFF;
        let mut seq = vec![b.as_secs()];
        for _ in 0..6 {
            b = AudioState::next_backoff(b);
            seq.push(b.as_secs());
        }
        assert_eq!(seq, [1, 2, 4, 8, 16, 30, 30]);
    }
}
