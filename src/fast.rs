use std::collections::VecDeque;
use std::io::{self, Read};
use std::net::TcpStream;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::cameras::{self, Direct};
use crate::shared::{Fast, Packet, Shared};

const REMOTE: &str = "/data/local/tmp/akuku-server.jar";
const ADB_TIMEOUT: Duration = Duration::from_secs(10);
const ADB_PUSH_TIMEOUT: Duration = Duration::from_secs(15);
const ADB_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_LOG_BYTES: usize = 16 * 1024;

fn adb_with_timeout(serial: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = crate::tools::command("adb");
    cmd.arg("-s").arg(serial).args(args);
    let out = crate::tools::run_output(&mut cmd, timeout).map_err(|e| format!("adb: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn adb(serial: &str, args: &[&str]) -> Result<String, String> {
    adb_with_timeout(serial, args, ADB_TIMEOUT)
}

fn server_version() -> Result<String, String> {
    let mut cmd = crate::tools::command("scrcpy");
    cmd.arg("--version");
    let out = crate::tools::run_output(&mut cmd, ADB_TIMEOUT).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => {
            "scrcpy not found in PATH, install the scrcpy package".to_string()
        }
        io::ErrorKind::TimedOut => "scrcpy --version timed out".to_string(),
        _ => format!("scrcpy: {e}"),
    })?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "Unknown scrcpy version".to_string())?;
    if !crate::tools::is_safe_token(version) {
        return Err("Invalid scrcpy version".into());
    }
    Ok(version.to_string())
}

fn random_id() -> u32 {
    let mut b = [0u8; 4];
    let _ = rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut b);
    u32::from_le_bytes(b) & 0x7fff_ffff
}

struct Forward {
    serial: String,
    port: u16,
}

impl Forward {
    fn parse_port(output: &str) -> Result<u16, String> {
        let trimmed = output.trim();
        trimmed
            .parse::<u16>()
            .ok()
            .filter(|&port| port != 0)
            .ok_or_else(|| format!("Unexpected adb forward port: {trimmed}"))
    }

    fn open(serial: &str, remote: &str) -> Result<Self, String> {
        let out = adb(serial, &["forward", "tcp:0", remote])?;
        let port = Self::parse_port(&out)?;
        Ok(Forward {
            serial: serial.to_string(),
            port,
        })
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        let _ = adb_with_timeout(
            &self.serial,
            &["forward", "--remove", &format!("tcp:{}", self.port)],
            ADB_CLEANUP_TIMEOUT,
        );
    }
}

#[derive(Default)]
struct TailLog {
    bytes: VecDeque<u8>,
}

impl TailLog {
    fn push(&mut self, chunk: &[u8]) {
        if chunk.len() >= MAX_LOG_BYTES {
            self.bytes.clear();
            self.bytes.extend(&chunk[chunk.len() - MAX_LOG_BYTES..]);
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(chunk.len())
            .saturating_sub(MAX_LOG_BYTES);
        if overflow > 0 {
            self.bytes.drain(..overflow);
        }
        self.bytes.extend(chunk);
    }

    fn text(&self) -> String {
        let (a, b) = self.bytes.as_slices();
        let mut all = Vec::with_capacity(a.len() + b.len());
        all.extend_from_slice(a);
        all.extend_from_slice(b);
        String::from_utf8_lossy(&all).into_owned()
    }
}

struct Session {
    child: Child,
    _forward: Forward,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fill(
    stream: &mut TcpStream,
    buf: &mut [u8],
    shared: &Shared,
    generation: u64,
) -> io::Result<bool> {
    let mut done = 0;
    while done < buf.len() {
        if !shared.fast_wanted() || shared.generation() != generation {
            return Ok(false);
        }
        match stream.read(&mut buf[done..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => done += n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn explain(log: &str) -> String {
    if log.contains("CAMERA_IN_USE") || log.contains("Higher-priority client") {
        "Another app on the phone is using the camera".into()
    } else if log.contains("CAMERA_DISABLED") {
        "Android blocked access to the camera".into()
    } else if let Some(line) = log
        .lines()
        .rev()
        .find(|l| l.contains("ERROR") || l.contains("Exception"))
    {
        line.trim().chars().take(160).collect()
    } else {
        "The phone stopped the 60 fps mode".into()
    }
}

fn read_audio(mut socket: TcpStream) {
    let _ = socket.set_read_timeout(None);
    let mut header = [0u8; 12];
    let mut data = Vec::new();
    while socket.read_exact(&mut header).is_ok() {
        let pts = u64::from_be_bytes(header[..8].try_into().unwrap());
        let len = u32::from_be_bytes(header[8..].try_into().unwrap()) as usize;
        if len > 1 << 20 {
            return;
        }
        data.resize(len, 0);
        if socket.read_exact(&mut data).is_err() {
            return;
        }
        if pts >> 63 & 1 == 0 {
            crate::audio::write_stereo(&data);
        }
    }
}

fn connect(port: u16, dummy: bool) -> Option<TcpStream> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    if dummy {
        let mut byte = [0u8; 1];
        s.read_exact(&mut byte).ok()?;
    }
    Some(s)
}

fn prepare(serial: &str) -> Result<String, String> {
    let version = server_version()?;
    let server = crate::tools::scrcpy_server()?;
    adb_with_timeout(
        serial,
        &["push", &server.to_string_lossy(), REMOTE],
        ADB_PUSH_TIMEOUT,
    )
    .map_err(|e| format!("Could not push the server to the phone: {e}"))?;
    Ok(format!(
        "CLASSPATH={REMOTE} app_process / com.genymobile.scrcpy.Server {version}"
    ))
}

fn stream(shared: &Shared, serial: &str, direct: &Direct) -> Result<(), String> {
    let mic = shared.mic();
    let generation = shared.generation();
    let (width, height) = shared.size();
    let camera = direct.options(shared.screen_angle(), width.max(height))?;
    let server = prepare(serial)?;
    let scid = random_id();
    let forward = Forward::open(serial, &format!("localabstract:scrcpy_{scid:08x}"))?;
    let port = forward.port;

    let audio = if mic {
        "audio=true audio_source=mic audio_codec=raw"
    } else {
        "audio=false"
    };
    let bit_rate = if u64::from(width) * u64::from(height) > 1920 * 1080 {
        40_000_000
    } else {
        20_000_000
    };
    let command = format!(
        "{server} scid={scid:08x} log_level=warn video_source=camera {camera} {audio} control=false \
         tunnel_forward=true send_device_meta=false send_stream_meta=false \
         video_codec=h264 video_bit_rate={bit_rate} video_codec_options=i-frame-interval:float=1"
    );
    let mut child = crate::tools::command("adb")
        .args(["-s", serial, "shell", &command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("adb: {e}"))?;
    let log = Arc::new(Mutex::new(TailLog::default()));
    for pipe in [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child.stderr.take().map(|p| Box::new(p) as _),
    ]
    .into_iter()
    .flatten()
    {
        let log = log.clone();
        thread::spawn(move || {
            let mut pipe = pipe;
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                log.lock().unwrap().push(&buf[..n]);
            }
        });
    }
    let mut session = Session {
        child,
        _forward: forward,
    };
    let failed = |session: &mut Session| {
        let _ = session.child.kill();
        let _ = session.child.wait();
        thread::sleep(Duration::from_millis(200));
        explain(&log.lock().unwrap().text())
    };

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut socket = loop {
        if !shared.fast_wanted() || shared.generation() != generation {
            return Ok(());
        }
        if Instant::now() > deadline || session.child.try_wait().ok().flatten().is_some() {
            return Err(failed(&mut session));
        }
        if let Some(s) = connect(port, true) {
            break s;
        }
        thread::sleep(Duration::from_millis(150));
    };
    if mic {
        match connect(port, false) {
            Some(audio) => {
                thread::Builder::new()
                    .name("audio".into())
                    .spawn(move || read_audio(audio))
                    .ok();
            }
            None => eprintln!("USB: no phone audio in 60 fps mode"),
        }
    }
    socket
        .set_read_timeout(Some(Duration::from_millis(300)))
        .map_err(|e| e.to_string())?;
    let _ = socket.set_nodelay(true);
    shared.set_camera(Some(direct.describe()));

    let mut header = [0u8; 12];
    let mut config: Vec<u8> = Vec::new();
    let mut announced = false;
    loop {
        match fill(&mut socket, &mut header, shared, generation) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(_) => return Err(failed(&mut session)),
        }
        let pts = u64::from_be_bytes(header[..8].try_into().unwrap());
        let len = u32::from_be_bytes(header[8..].try_into().unwrap()) as usize;
        if len == 0 || len > 16 << 20 {
            return Err("Invalid data from the phone".into());
        }
        let mut data = vec![0u8; len];
        match fill(&mut socket, &mut data, shared, generation) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(_) => return Err(failed(&mut session)),
        }
        if pts >> 63 & 1 == 1 {
            config = data;
            continue;
        }
        let key = pts >> 62 & 1 == 1;
        if !config.is_empty() {
            let mut merged = std::mem::take(&mut config);
            merged.extend_from_slice(&data);
            data = merged;
        }
        if !announced {
            announced = true;
            shared.set_fast(Fast::On);
            println!("USB: camera on, {}", direct.describe());
        }
        shared.push(Packet::H264 { data, key });
    }
}

pub fn shutdown(shared: &Shared) {
    shared.want_fast(false);
    let deadline = Instant::now() + Duration::from_secs(2);
    while matches!(shared.fast(), Fast::Starting | Fast::On) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
}

pub fn controller(shared: Arc<Shared>) {
    let mut probed: Option<String> = None;
    loop {
        thread::sleep(Duration::from_millis(200));
        let serial = shared.usb_serial();
        if serial != probed {
            shared.set_lenses(Vec::new());
            if let Some(s) = &serial {
                let lenses = prepare(s)
                    .map(|server| cameras::probe(s, &server))
                    .unwrap_or_default();
                let names: Vec<_> = lenses.iter().map(|l| l.label.as_str()).collect();
                println!(
                    "USB: phone cameras: {}",
                    if names.is_empty() {
                        "none".into()
                    } else {
                        names.join(", ")
                    }
                );
                shared.set_lenses(lenses);
            }
            probed = serial.clone();
        }
        if !shared.fast_wanted() {
            continue;
        }
        let (Some(serial), Some(direct)) = (serial, shared.direct()) else {
            shared.want_fast(false);
            shared.set_fast(Fast::Failed("This mode works only over a USB cable".into()));
            continue;
        };
        shared.set_fast(Fast::Starting);
        shared.push(Packet::Reset);
        let result = stream(&shared, &serial, &direct);
        shared.push(Packet::Reset);
        shared.set_camera(None);
        if result.is_ok() && shared.fast_wanted() {
            println!("USB: settings changed, restarting the camera");
            thread::sleep(Duration::from_millis(400));
            continue;
        }
        shared.want_fast(false);
        if shared.size() == crate::setup::UHD {
            shared.set_size(crate::setup::SIZES[1]);
        }
        match result {
            Ok(()) => {
                println!("USB: camera off");
                thread::sleep(Duration::from_millis(400));
                shared.set_fast(Fast::Off);
            }
            Err(e) => {
                eprintln!("USB: camera stopped: {e}");
                shared.set_fast(Fast::Failed(e));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_log_keeps_last_16kb_safely() {
        let mut log = TailLog::default();
        log.push(b"hello");
        assert_eq!(log.text(), "hello");

        let filler = vec![b'a'; MAX_LOG_BYTES];
        log.push(&filler);
        log.push("żółć\nERROR: boom".as_bytes());
        assert_eq!(log.bytes.len(), MAX_LOG_BYTES);
        assert!(log.text().ends_with("ERROR: boom"));

        let huge = vec![b'x'; MAX_LOG_BYTES * 2];
        log.push(&huge);
        assert_eq!(log.bytes.len(), MAX_LOG_BYTES);
        assert!(log.text().bytes().all(|b| b == b'x'));
    }

    #[test]
    fn forward_parse_port_validates_output() {
        assert_eq!(Forward::parse_port("41234\n").unwrap(), 41234);
        assert!(Forward::parse_port("0\n").is_err());
        assert!(Forward::parse_port("").is_err());
        assert!(Forward::parse_port("not-a-port").is_err());
    }
}
