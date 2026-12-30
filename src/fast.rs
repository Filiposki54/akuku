use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read};
use std::net::TcpStream;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::adb::Adb;
use crate::cameras::{self, Direct};
use crate::shared::{Fast, Packet, Shared};

const REMOTE: &str = "/data/local/tmp/akuku-server.jar";
const ADB_TIMEOUT: Duration = Duration::from_secs(10);
const ADB_PUSH_TIMEOUT: Duration = Duration::from_secs(15);
const ADB_CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_LOG_BYTES: usize = 16 * 1024;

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
    let _ = crate::crypto::Crypto::fill(&mut b);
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
        let out = Adb::DEFAULT.device(serial, &["forward", "tcp:0", remote])?;
        let port = Self::parse_port(&out)?;
        Ok(Forward {
            serial: serial.to_string(),
            port,
        })
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        let _ = Adb::new(ADB_CLEANUP_TIMEOUT).device(
            &self.serial,
            &["forward", "--remove", &format!("tcp:{}", self.port)],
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

/// Asks the phone over adb whether its screen is on. The USB camera streams on without a pause when
/// somebody locks the phone, so nothing else tells.
struct Screen(Child);

impl Screen {
    /// Prints `true` or `false` until nobody reads it any more.
    const ASK: &str =
        "while echo \"$(dumpsys deviceidle get screen 2>&1 | head -n 1)\"; do sleep 0.3; done";

    /// `on` is what the phone said last, also before the camera restarted.
    fn watch(serial: &str, shared: &Arc<Shared>, on: &Arc<AtomicBool>) -> Option<Self> {
        let mut child = crate::tools::command("adb")
            .args(["-s", serial, "shell", Self::ASK])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let pipe = child.stdout.take()?;
        let (shared, on) = (shared.clone(), on.clone());
        thread::spawn(move || Self::read(BufReader::new(pipe), &shared, &on));
        Some(Screen(child))
    }

    /// Only a screen that goes off shuts the lid. Somebody may open it again and leave the phone
    /// dark. Another answer tells nothing.
    fn read(answers: impl BufRead, shared: &Shared, on: &AtomicBool) {
        let mut told = false;
        for line in answers.lines().map_while(Result::ok) {
            let now = match line.trim() {
                "true" => true,
                "false" => false,
                _ => {
                    if !std::mem::replace(&mut told, true) {
                        eprintln!("USB: the phone does not say whether its screen is on");
                    }
                    continue;
                }
            };
            if on.swap(now, Ordering::Relaxed) && !now {
                shared.phone_locked();
            }
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Turns the packets of scrcpy's video stream into packets for the decoder.
pub(crate) struct Video {
    /// The header bits that mark the stream's settings and a key frame.
    config_bit: u64,
    key_bit: u64,
    /// The settings (SPS and PPS). scrcpy sends them once, but every new decoder needs them.
    config: Vec<u8>,
}

impl Video {
    pub(crate) fn new(version: &str) -> Self {
        // scrcpy 4.0 took the top bit for something else and moved these two down.
        let old = matches!(version.split('.').next(), Some("1" | "2" | "3"));
        let top = if old { 63 } else { 62 };
        Video {
            config_bit: 1 << top,
            key_bit: 1 << (top - 1),
            config: Vec::new(),
        }
    }

    pub(crate) fn packet(&mut self, head: u64, mut data: Vec<u8>) -> Option<Packet> {
        if head & self.config_bit != 0 {
            self.config = data;
            return None;
        }
        let key = head & self.key_bit != 0;
        if key {
            data.splice(..0, self.config.iter().copied());
        }
        let taken = Some((head & !(7 << 61)) as i64);
        Some(Packet::H264 { data, key, taken })
    }
}

/// Watches that the computer really shows the phone's pictures: the stream can go on without them.
struct Watch {
    started: Instant,
    /// The camera was already restarted once to get the picture back.
    restarted: bool,
    /// What the window calls the camera.
    camera: String,
    /// Whether the phone's screen was on when it was last asked.
    screen: Arc<AtomicBool>,
}

impl Watch {
    /// After this long without a picture the phone and the window stop saying that it is live.
    const STALE: Duration = Duration::from_secs(2);
    /// After this long the camera is restarted, and the second time in a row given up.
    const LOST: Duration = Duration::from_secs(8);

    fn new() -> Self {
        Watch {
            started: Instant::now(),
            restarted: false,
            camera: String::new(),
            screen: Arc::new(AtomicBool::new(true)),
        }
    }

    fn start(&mut self, shared: &Shared, camera: String) {
        shared.set_camera(Some(camera.clone()));
        self.camera = camera;
        self.started = Instant::now();
    }

    /// Keeps `Fast` true to the picture. False once the picture has been gone for too long.
    fn check(&mut self, shared: &Shared, now: Instant) -> bool {
        let picture = shared.picture_at().filter(|at| *at > self.started);
        let gone = now.saturating_duration_since(picture.unwrap_or(self.started));
        if gone >= Self::STALE {
            shared.set_fast(Fast::Starting);
        } else if let Some(at) = picture {
            // A short burst after a restart is no recovery.
            if at - self.started >= Self::LOST {
                self.restarted = false;
            }
            shared.set_fast(Fast::On);
            // The video output forgets it when the picture stops.
            if shared.camera().is_none() {
                shared.set_camera(Some(self.camera.clone()));
            }
        }
        gone < Self::LOST
    }

    /// What to do about a lost picture: restart the camera once, then say that it is gone.
    fn lost(&mut self) -> Result<(), String> {
        if std::mem::replace(&mut self.restarted, true) {
            return Err("No picture came from the phone".into());
        }
        eprintln!("USB: no picture from the phone");
        Ok(())
    }
}

/// Reads until `buf` is full. False when the camera is no longer wanted as it is, and `TimedOut` when
/// the picture is lost.
fn fill(
    stream: &mut TcpStream,
    buf: &mut [u8],
    shared: &Shared,
    generation: u64,
    watch: &mut Watch,
) -> io::Result<bool> {
    let mut done = 0;
    while done < buf.len() {
        if !shared.fast_wanted() || shared.generation() != generation {
            return Ok(false);
        }
        if !watch.check(shared, Instant::now()) {
            return Err(io::ErrorKind::TimedOut.into());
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
        let line = line.trim();
        if line.starts_with("[server] ERROR: Camera error") {
            eprintln!("USB: {line}");
            return "The camera on the phone stopped working".into();
        }
        line.chars().take(160).collect()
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
        // A server that accepts but stays silent must not hold up the start for good.
        s.set_read_timeout(Some(START_TIMEOUT)).ok()?;
        s.read_exact(&mut byte).ok()?;
    }
    Some(s)
}

/// Puts the server on the phone. Returns the command that starts it, and its version.
fn prepare(serial: &str) -> Result<(String, String), String> {
    let version = server_version()?;
    let server = crate::tools::scrcpy_server()?;
    Adb::new(ADB_PUSH_TIMEOUT)
        .device(serial, &["push", &server.to_string_lossy(), REMOTE])
        .map_err(|e| format!("Could not push the server to the phone: {e}"))?;
    let command =
        format!("CLASSPATH={REMOTE} app_process / com.genymobile.scrcpy.Server {version}");
    Ok((command, version))
}

fn stream(
    shared: &Arc<Shared>,
    serial: &str,
    direct: &Direct,
    watch: &mut Watch,
) -> Result<(), String> {
    let mic = shared.mic();
    let generation = shared.generation();
    let (width, height) = shared.size();
    let camera = direct.options(shared.screen_angle(), width.max(height))?;
    let (server, version) = prepare(serial)?;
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

    let deadline = Instant::now() + START_TIMEOUT;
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

    let mut header = [0u8; 12];
    let mut video = Video::new(&version);
    let mut announced = false;
    watch.start(shared, direct.describe());
    let _screen = Screen::watch(serial, shared, &watch.screen);
    loop {
        match fill(&mut socket, &mut header, shared, generation, watch) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return watch.lost(),
            Err(_) => return Err(failed(&mut session)),
        }
        let head = u64::from_be_bytes(header[..8].try_into().unwrap());
        let len = u32::from_be_bytes(header[8..].try_into().unwrap()) as usize;
        if len == 0 || len > 16 << 20 {
            return Err("Invalid data from the phone".into());
        }
        let mut data = vec![0u8; len];
        match fill(&mut socket, &mut data, shared, generation, watch) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return watch.lost(),
            Err(_) => return Err(failed(&mut session)),
        }
        let Some(packet) = video.packet(head, data) else {
            continue;
        };
        if !announced {
            announced = true;
            println!("USB: camera on, {}", direct.describe());
        }
        shared.push(packet);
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
    let mut watch = Watch::new();
    loop {
        thread::sleep(Duration::from_millis(200));
        let serial = shared.usb_serial();
        if serial != probed {
            shared.set_lenses(Vec::new());
            if let Some(s) = &serial {
                let lenses = prepare(s)
                    .map(|(server, _)| cameras::probe(s, &server))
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
        let result = stream(&shared, &serial, &direct, &mut watch);
        shared.push(Packet::Reset);
        shared.set_camera(None);
        if result.is_ok() && shared.fast_wanted() {
            println!("USB: restarting the camera");
            thread::sleep(Duration::from_millis(400));
            continue;
        }
        watch.restarted = false;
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
    use crate::shared::Lid;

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
    fn a_lost_picture_is_told_then_restarted_then_given_up() {
        let shared = Shared::new("tok".into(), None);
        let mut watch = Watch::new();
        let t = watch.started;
        let at = |s| t + Duration::from_secs(s);

        shared.set_picture_at(at(10));
        assert!(watch.check(&shared, at(11)));
        assert_eq!(shared.fast(), Fast::On, "a short gap");
        assert!(watch.check(&shared, at(12)));
        assert_eq!(shared.fast(), Fast::Starting, "no longer called live");
        shared.set_picture_at(at(13));
        assert!(watch.check(&shared, at(13)));
        assert_eq!(shared.fast(), Fast::On, "back by itself");
        assert!(shared.camera().is_some(), "named again");

        assert!(!watch.check(&shared, at(21)));
        assert_eq!(watch.lost(), Ok(()), "restarts once");
        watch.started = at(21);
        shared.set_picture_at(at(22));
        assert!(watch.check(&shared, at(22)));
        assert!(watch.lost().is_err(), "a short burst is no recovery");
        shared.set_picture_at(at(30));
        assert!(watch.check(&shared, at(30)));
        assert_eq!(
            watch.lost(),
            Ok(()),
            "a lasting picture allows a new restart"
        );
    }

    #[test]
    fn a_phone_whose_screen_goes_off_shuts_the_lid() {
        let shared = Shared::new("tok".into(), None);
        shared.start_covered();
        let on = AtomicBool::new(true);
        let lid = |answers: &str| {
            shared.set_lid(Lid::Open);
            Screen::read(answers.as_bytes(), &shared, &on);
            shared.lid()
        };
        assert_eq!(lid("true\r\ntrue\n"), Lid::Open);
        assert_eq!(lid("true\nfalse\nfalse\n"), Lid::Shut, "locked");
        assert_eq!(lid("false\nfalse\n"), Lid::Open, "opened in the dark");
        assert_eq!(lid("true\nfalse\ntrue\n"), Lid::Shut, "a short lock");
        let silent = "Can't find service: deviceidle\n\n";
        assert_eq!(lid(silent), Lid::Open, "no answer is no lock");
        assert_eq!(lid(&format!("{silent}false\n")), Lid::Shut, "a late one is");
    }

    #[test]
    fn forward_parse_port_validates_output() {
        assert_eq!(Forward::parse_port("41234\n").unwrap(), 41234);
        assert!(Forward::parse_port("0\n").is_err());
        assert!(Forward::parse_port("").is_err());
        assert!(Forward::parse_port("not-a-port").is_err());
    }
}
