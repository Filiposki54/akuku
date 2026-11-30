use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_server::tls_rustls::RustlsConfig;
use serde::Deserialize;

use crate::cameras::{self, Kind};
use crate::setup::{SIZES, UHD};
use crate::shared::{Fast, Link, Packet, Shared};

const REPLACED: u16 = 4000;

#[derive(Clone)]
struct App {
    shared: Arc<Shared>,
    link: Link,
    page: Arc<String>,
}

fn router(app: App) -> Router {
    Router::new().route("/", get(page)).route("/ws", get(ws)).with_state(app)
}

async fn page(State(app): State<App>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        app.page.as_str().to_owned(),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Pairing {
    t: String,
}

async fn ws(State(app): State<App>, Query(q): Query<Pairing>, upgrade: WebSocketUpgrade) -> Response {
    if q.t != app.shared.token {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(16 << 20)
        .max_frame_size(16 << 20)
        .on_upgrade(move |socket| session(socket, app))
}

fn lenses_message(shared: &Shared) -> String {
    let list: Vec<String> = shared
        .lenses()
        .iter()
        .map(|l| {
            let kind = match l.kind {
                Kind::Main => 'm',
                Kind::Front => 'f',
                Kind::Usb => 'u',
            };
            let label = l.label.replace(['|', ';'], " ");
            format!("{}|{kind}|{}|{label}|{}", l.id, cameras::sixty(l).is_some() as u8, l.uhd as u8)
        })
        .collect();
    format!("lenses:{}", list.join(";"))
}

fn start_direct(shared: &Shared, request: &str) {
    let lenses = shared.lenses();
    let direct = match request.strip_prefix("lens:") {
        Some(id) => lenses.iter().find(|l| l.id == id).map(|l| {
            if shared.size() == UHD && !l.uhd {
                shared.set_size(SIZES[1]);
            }
            cameras::plain(l)
        }),
        None => lenses.iter().find(|l| l.kind == Kind::Main).and_then(cameras::sixty).inspect(|_| {
            if shared.size() == UHD {
                shared.set_size(SIZES[1]);
            }
        }),
    };
    match direct {
        Some(direct) => shared.start_direct(direct),
        None if lenses.is_empty() => shared.set_fast(Fast::Failed("The phone cameras are still loading, try again in a moment".into())),
        None if request.starts_with("lens:") => shared.set_fast(Fast::Failed("Camera not found, try again in a moment".into())),
        None => shared.set_fast(Fast::Failed("This camera does not support 60 fps".into())),
    }
}

fn choose_size(shared: &Shared, size: (u32, u32)) {
    let direct = shared.direct().filter(|_| shared.fast_wanted());
    if size == UHD {
        let lenses = shared.lenses();
        let lens = direct
            .as_ref()
            .and_then(|d| lenses.iter().find(|l| l.id == d.camera_id && l.uhd))
            .or_else(|| lenses.iter().find(|l| l.kind == Kind::Main && l.uhd));
        match lens {
            Some(lens) if shared.size() == UHD && direct.as_ref().is_some_and(|d| d.camera_id == lens.id && !d.high_speed) => {}
            Some(lens) => {
                shared.set_size(UHD);
                shared.start_direct(cameras::plain(lens));
            }
            None if shared.usb_serial().is_none() => shared.set_fast(Fast::Failed("4K works only over a USB cable".into())),
            None if lenses.is_empty() => shared.set_fast(Fast::Failed("The phone cameras are still loading, try again in a moment".into())),
            None => shared.set_fast(Fast::Failed("This phone does not offer 4K".into())),
        }
        return;
    }
    if !SIZES.contains(&size) {
        return;
    }
    shared.set_size(size);
    crate::setup::save_size(size);
    if let Some(direct) = direct.filter(|d| !d.high_speed) {
        shared.start_direct(direct);
    }
}

fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

fn fast_message(state: &Fast) -> String {
    match state {
        Fast::Off => "fast:off".into(),
        Fast::Starting => "fast:starting".into(),
        Fast::On => "fast:on".into(),
        Fast::Failed(e) => format!("fast:err:{e}"),
    }
}

pub struct Session {
    shared: Arc<Shared>,
    id: u64,
    fast: Option<String>,
    usb: Option<bool>,
    fps: Option<u32>,
    size: Option<(u32, u32)>,
    lenses: Option<String>,
    direct: Option<String>,
}

impl Session {
    pub fn new(shared: Arc<Shared>, link: Link) -> Self {
        let id = shared.connect(link);
        if !matches!(shared.fast(), Fast::On | Fast::Starting) {
            shared.push(Packet::Reset);
        }
        Session { shared, id, fast: None, usb: None, fps: None, size: None, lenses: None, direct: None }
    }

    pub fn active(&self) -> bool {
        self.shared.is_active(self.id)
    }

    pub fn binary(&self, data: &[u8]) -> bool {
        let shared = &self.shared;
        let busy = matches!(shared.fast(), Fast::On | Fast::Starting);
        if data.first() == Some(&3) {
            if !busy && shared.mic() {
                crate::audio::write(&data[1..]);
            }
            return false;
        }
        match data.first() {
            _ if busy => {}
            Some(0) => shared.push(Packet::Jpeg(data[1..].to_vec())),
            Some(kind @ (1 | 2)) => shared.push(Packet::H264 { data: data[1..].to_vec(), key: *kind == 1 }),
            _ => {}
        }
        true
    }

    pub fn text(&self, text: &str) {
        let shared = &self.shared;
        if let Some(info) = text.strip_prefix("info:") {
            if !matches!(shared.fast(), Fast::On | Fast::Starting) {
                shared.set_camera(Some(info.chars().take(80).collect()));
            }
        } else if text == "mode:60" || text.starts_with("lens:") {
            start_direct(shared, text);
        } else if text == "mode:30" {
            if shared.size() == UHD {
                shared.set_size(SIZES[1]);
            }
            shared.want_fast(false);
        } else if let Some(angle) = text.strip_prefix("angle:").and_then(|a| a.parse::<u32>().ok()) {
            shared.set_screen_angle(angle % 360 / 90 * 90);
        } else if let Some(on) = text.strip_prefix("mic:") {
            shared.set_mic(on == "1");
        } else if let Some(size) = text.strip_prefix("res:").and_then(parse_size) {
            choose_size(shared, size);
        }
    }

    pub fn updates(&mut self) -> Vec<String> {
        let shared = &self.shared;
        let mut fast = fast_message(&shared.fast());
        if self.fast.is_none() && fast.starts_with("fast:err:") {
            fast = "fast:off".into();
        }
        let usb = shared.usb_serial().is_some();
        let fps = shared.fps();
        let mut out = Vec::new();
        let size = shared.size();
        if self.size != Some(size) {
            out.push(format!("size:{}x{}", size.0, size.1));
            self.size = Some(size);
        }
        if self.fast.as_ref() != Some(&fast) {
            out.push(fast.clone());
            self.fast = Some(fast);
        }
        if self.usb != Some(usb) {
            out.push(format!("usb:{}", usb as u8));
            self.usb = Some(usb);
        }
        if self.fps != Some(fps) {
            out.push(format!("fps:{fps}"));
            self.fps = Some(fps);
        }
        let lenses = lenses_message(shared);
        if self.lenses.as_ref() != Some(&lenses) {
            out.push(lenses.clone());
            self.lenses = Some(lenses);
        }
        let direct = format!("direct:{}", shared.direct().map(|d| format!("{},{}", d.camera_id, d.high_speed as u8)).unwrap_or_default());
        if self.direct.as_ref() != Some(&direct) {
            out.push(direct.clone());
            self.direct = Some(direct);
        }
        if shared.take_size_busy() {
            out.push("sizebusy".into());
        }
        if shared.take_key_request() {
            out.push("key".into());
        }
        out
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.shared.disconnect(self.id);
    }
}

async fn session(mut socket: WebSocket, app: App) {
    let mut session = Session::new(app.shared, app.link);
    let mut check = tokio::time::interval(Duration::from_millis(150));
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(data))) if session.active() => {
                    if session.binary(&data) && socket.send(Message::Text("k".into())).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Text(text))) => session.text(text.as_str()),
                Some(Ok(_)) => {}
                _ => return,
            },
            _ = check.tick() => {
                for text in if session.active() { session.updates() } else { Vec::new() } {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        return;
                    }
                }
            }
        }
        if !session.active() {
            let close = CloseFrame { code: REPLACED, reason: "replaced".into() };
            let _ = socket.send(Message::Close(Some(close))).await;
            return;
        }
    }
}

pub fn run(shared: Arc<Shared>, tls: Option<Arc<rustls::ServerConfig>>) {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async move {
        let page = Arc::new(include_str!("phone.html").to_string());
        let usb = router(App { shared: shared.clone(), link: Link::Usb, page: page.clone() });
        let wifi = router(App { shared, link: Link::Wifi, page });

        let usb_server = async {
            match tokio::net::TcpListener::bind(("127.0.0.1", crate::USB_PORT)).await {
                Ok(listener) => {
                    let _ = axum::serve(listener, usb).await;
                }
                Err(e) => eprintln!("USB disabled, port {} is busy: {e}", crate::USB_PORT),
            }
        };
        let wifi_server = async {
            let Some(tls) = tls else { return };
            let addr = SocketAddr::from(([0, 0, 0, 0], crate::WIFI_PORT));
            let server = axum_server::bind_rustls(addr, RustlsConfig::from_config(tls));
            if let Err(e) = server.serve(wifi.into_make_service()).await {
                eprintln!("Wi-Fi fallback disabled, port {} is busy: {e}", crate::WIFI_PORT);
            }
        };
        tokio::join!(usb_server, wifi_server);
    });
}
