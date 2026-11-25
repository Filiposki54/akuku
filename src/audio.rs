use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

pub const RATE: u32 = 48_000;
pub const LABEL: &str = "Akuku microphone";
const SOURCE: &str = "akuku_mic";
const PIPE_BYTES: libc::c_int = 8192;

struct Mic {
    module: String,
    fifo: Mutex<File>,
}

static MIC: OnceLock<Option<Mic>> = OnceLock::new();

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn remove_stale() {
    let Some(list) = pactl(&["list", "modules", "short"]) else { return };
    for line in list.lines().filter(|l| l.contains(&format!("source_name={SOURCE}"))) {
        if let Some(id) = line.split_whitespace().next() {
            pactl(&["unload-module", id]);
        }
    }
}

fn create() -> Result<Mic, String> {
    remove_stale();
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = format!("{dir}/akuku-mic.fifo");
    let module = pactl(&[
        "load-module",
        "module-pipe-source",
        &format!("source_name={SOURCE}"),
        &format!("file={path}"),
        "format=s16le",
        &format!("rate={RATE}"),
        "channels=1",
        &format!("source_properties=\"device.description='{LABEL}' device.icon_name=audio-input-microphone\""),
    ])
    .ok_or("PipeWire/pactl not found")?
    .trim()
    .to_string();
    let fifo = OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)
        .map_err(|e| {
            pactl(&["unload-module", &module]);
            e.to_string()
        })?;
    unsafe { libc::fcntl(fifo.as_raw_fd(), libc::F_SETPIPE_SZ, PIPE_BYTES) };
    Ok(Mic { module, fifo: Mutex::new(fifo) })
}

pub fn init() {
    MIC.get_or_init(|| match create() {
        Ok(mic) => {
            println!("Audio: “{LABEL}” ready");
            Some(mic)
        }
        Err(e) => {
            eprintln!("Audio: could not create the microphone ({e})");
            None
        }
    });
}

pub fn write(pcm: &[u8]) {
    let Some(Some(mic)) = MIC.get() else { return };
    let mut fifo = mic.fifo.lock().unwrap();
    for chunk in pcm[..pcm.len() & !1].chunks(4096) {
        match fifo.write(chunk) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => return,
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
    if let Some(Some(mic)) = MIC.get() {
        pactl(&["unload-module", &mic.module]);
    }
}
