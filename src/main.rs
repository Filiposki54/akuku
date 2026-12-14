#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod adb;
#[cfg(target_os = "linux")]
mod audio;
#[cfg(not(target_os = "linux"))]
#[path = "audio_none.rs"]
mod audio;
mod cameras;
mod crypto;
mod draw;
mod face;
mod fast;
mod framing;
mod i18n;
mod iphone;
mod nametag;
mod output;
mod rtc;
mod server;
mod setup;
mod shared;
mod sink;
mod tools;
mod tray;
mod update;
mod window;

use std::sync::Arc;
use std::thread;

pub const USB_PORT: u16 = 8765;
pub const WIFI_PORT: u16 = 8443;
pub const PAGE: &str = "https://filiposki54.github.io/akuku/cam/";

pub struct Config {
    pub size: Option<(u32, u32)>,
    pub device: Option<String>,
    pub ip: Option<std::net::Ipv4Addr>,
    pub window: bool,
    pub usb: bool,
    pub update_check: bool,
}

impl Config {
    const MIN_WIDTH: u32 = 160;
    const MIN_HEIGHT: u32 = 120;
    const MAX_WIDTH: u32 = 3840;
    const MAX_HEIGHT: u32 = 2160;

    fn parse_size(value: &str) -> Option<(u32, u32)> {
        let (w, h) = value.split_once('x')?;
        let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
        if !(Self::MIN_WIDTH..=Self::MAX_WIDTH).contains(&w)
            || !(Self::MIN_HEIGHT..=Self::MAX_HEIGHT).contains(&h)
            || !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
        {
            return None;
        }
        w.checked_mul(h)?
            .checked_mul(4)
            .and_then(|n| usize::try_from(n).ok())?;
        Some((w, h))
    }
}

#[cfg(target_os = "linux")]
const USAGE: &str = "Usage: akuku [options]\n\n\
     --size WIDTHxHEIGHT  camera resolution (default: last chosen on the phone, 1280x720)\n\
     --device PATH        v4l2loopback device (default: the one named Akuku, else the first)\n\
     --ip ADDRESS         local network address (default: detected)\n\
     --no-window          virtual camera only, no preview window\n\
     --no-usb             do not connect phones over adb\n\
     --no-update-check    do not check for newer releases on startup (or AKUKU_NO_UPDATE_CHECK=1)\n\
     -h, --help           print this help\n\
     -V, --version        print the version";
#[cfg(not(target_os = "linux"))]
const USAGE: &str = "Usage: akuku [options]\n\n\
     --size WIDTHxHEIGHT  picture resolution (default: 1280x720)\n\
     --ip ADDRESS         local network address (default: detected)\n\
     --no-usb             do not connect phones over adb\n\
     --no-update-check    do not check for newer releases on startup (or AKUKU_NO_UPDATE_CHECK=1)\n\
     -h, --help           print this help\n\
     -V, --version        print the version";

#[cfg(all(windows, not(debug_assertions)))]
fn attach_console() {
    // A release build uses the GUI subsystem and has no console, so text printed
    // for --help, --version or a bad option would vanish without this.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

#[cfg(not(all(windows, not(debug_assertions))))]
fn attach_console() {}

fn usage() -> ! {
    attach_console();
    eprintln!("{USAGE}");
    std::process::exit(2)
}

fn parse_args() -> Config {
    let mut cfg = Config {
        size: None,
        device: None,
        ip: None,
        window: true,
        usb: true,
        update_check: !update::UpdateCheck::disabled_by_env(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--size" => {
                let v = args.next().unwrap_or_else(|| usage());
                cfg.size = Some(Config::parse_size(&v).unwrap_or_else(|| usage()));
            }
            #[cfg(target_os = "linux")]
            "--device" => cfg.device = Some(args.next().unwrap_or_else(|| usage())),
            "--ip" => {
                cfg.ip = Some(
                    args.next()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or_else(|| usage()),
                )
            }
            #[cfg(target_os = "linux")]
            "--no-window" => cfg.window = false,
            "--no-usb" => cfg.usb = false,
            "--no-update-check" => cfg.update_check = false,
            "-h" | "--help" => {
                attach_console();
                println!("{USAGE}");
                std::process::exit(0)
            }
            "-V" | "--version" => {
                attach_console();
                println!("akuku {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0)
            }
            _ => usage(),
        }
    }
    cfg
}

#[cfg(target_os = "linux")]
fn handle_signals(shared: Arc<shared::Shared>) {
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::sigaddset(&mut set, sig);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        thread::Builder::new()
            .name("signals".into())
            .spawn(move || {
                let mut sig = 0;
                libc::sigwait(&set, &mut sig);
                fast::shutdown(&shared);
                audio::cleanup();
                std::process::exit(0);
            })
            .unwrap();
    }
}

#[cfg(not(target_os = "linux"))]
fn handle_signals(_: Arc<shared::Shared>) {}

/// Installer steps for the Windows 11 camera. They are not in --help.
#[cfg(windows)]
fn camera_command() -> Option<i32> {
    use akuku_camera::VirtualCamera;
    use akuku_camera::users::Users;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let program = std::env::current_exe().ok()?;
    let result = match args.as_slice() {
        ["--install-camera"] => VirtualCamera::install(&program),
        ["--remove-camera"] => VirtualCamera::remove(&program),
        ["--camera-machine", "install", sid] if Users::is_sid(sid) => {
            VirtualCamera::register_machine(&program, sid)
        }
        ["--camera-machine", "remove", sid] if Users::is_sid(sid) => {
            VirtualCamera::unregister_machine(sid)
        }
        _ => return None,
    };
    attach_console();
    match result {
        Ok(()) => Some(0),
        Err(e) => {
            eprintln!("Akuku camera: {e}");
            Some(1)
        }
    }
}

fn main() {
    #[cfg(windows)]
    if let Some(code) = camera_command() {
        std::process::exit(code)
    }
    let cfg = parse_args();
    let setup = setup::prepare(cfg.ip).unwrap_or_else(|e| {
        eprintln!("Could not start: {e}");
        std::process::exit(1)
    });
    update::Updater::cleanup_temp(&setup.state_dir);
    let shared = Arc::new(shared::Shared::new(setup.token.clone(), setup.wifi.clone()));
    shared.set_size(
        cfg.size
            .or_else(setup::saved_size)
            .unwrap_or(setup::SIZES[0]),
    );
    shared.set_state_dir(setup.state_dir.clone());
    shared.set_orient(setup::read_orient(&setup.state_dir).unwrap_or_default());
    shared.set_framing(setup::read_framing(&setup.state_dir));
    shared.set_name_tag(setup::read_name_tag(&setup.state_dir));
    shared.owner.load(&setup.state_dir);
    handle_signals(shared.clone());
    audio::init();

    println!(
        "USB:   plug in an Android phone with USB debugging enabled, the page opens by itself"
    );
    println!("       or turn on Personal Hotspot on an iPhone, plug it in and scan the code");
    match &setup.wifi {
        Some(link) => {
            let url = link.url(&setup.token);
            println!("Wi-Fi: scan the code in the window or open on the phone:\n       {url}");
        }
        None => println!("Wi-Fi: no local network address found (use --ip)"),
    }

    if let Some(link) = setup
        .local
        .as_ref()
        .filter(|l| Some(*l) != setup.wifi.as_ref())
    {
        println!(
            "       without internet (the browser will warn about the certificate):\n       {}",
            link.url(&setup.token)
        );
    }
    if let Some(rtc) = setup.rtc.map(Arc::new) {
        let watch = (shared.clone(), rtc.clone());
        thread::Builder::new()
            .name("iphone".into())
            .spawn(move || iphone::Hotspot::watch(watch.0, watch.1))
            .unwrap();
        let shared = shared.clone();
        let run = move || {
            if let Err(e) = rtc.run(shared, WIFI_PORT) {
                eprintln!("Direct Wi-Fi disabled, port {WIFI_PORT}/udp: {e}");
            }
        };
        thread::Builder::new()
            .name("webrtc".into())
            .spawn(run)
            .unwrap();
    }
    {
        let shared = shared.clone();
        let tls = setup.tls.clone();
        thread::Builder::new()
            .name("server".into())
            .spawn(move || server::run(shared, tls))
            .unwrap();
    }
    if cfg.usb {
        let shared = shared.clone();
        thread::Builder::new()
            .name("usb".into())
            .spawn(move || adb::watch(shared))
            .unwrap();
    }
    if cfg.usb {
        let shared = shared.clone();
        thread::Builder::new()
            .name("60fps".into())
            .spawn(move || fast::controller(shared))
            .unwrap();
    }

    if cfg.window {
        let event_loop = window::event_loop();
        if cfg.update_check {
            let update_proxy = event_loop.create_proxy();
            let update_notify: update::Notify = Arc::new(move || {
                let _ = update_proxy.send_event(window::UserEvent::Refresh);
            });
            update::UpdateCheck::spawn(shared.clone(), Some(update_notify));
        }
        let proxy = event_loop.create_proxy();
        let notify: output::Notify = Box::new(move || {
            let _ = proxy.send_event(window::UserEvent::Refresh);
        });
        {
            let shared = shared.clone();
            let device = cfg.device.clone();
            thread::Builder::new()
                .name("video".into())
                .spawn(move || output::run(shared, device, notify))
                .unwrap();
        }
        window::run(event_loop, shared.clone());
        fast::shutdown(&shared);
    } else {
        if cfg.update_check {
            update::UpdateCheck::spawn(shared.clone(), None);
        }
        output::run_headless(shared.clone(), cfg.device);
    }
    audio::cleanup();
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if let Some(exe) = shared.take_relaunch() {
        update::Updater::exec_relaunch(&exe);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_validates_bounds_parity_and_overflow() {
        for (input, want) in [
            ("160x120", Some((160, 120))),
            ("1280x720", Some((1280, 720))),
            ("1920x1080", Some((1920, 1080))),
            ("3840x2160", Some((3840, 2160))),
            ("158x120", None),
            ("160x118", None),
            ("161x120", None),
            ("1280x721", None),
            ("3842x2160", None),
            ("3840x2162", None),
            ("4096x2160", None),
            ("100000x100000", None),
            ("4294967296x120", None),
            ("1280", None),
            ("1280x720x30", None),
            ("", None),
            ("abcxdef", None),
        ] {
            assert_eq!(Config::parse_size(input), want, "{input:?}");
        }
    }
}
