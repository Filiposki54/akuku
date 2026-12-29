use std::collections::HashMap;
use std::future::Ready;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum_server::accept::Accept;
use axum_server::tls_rustls::{RustlsAcceptor, RustlsConfig};
use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::cameras::{self, Kind};
use crate::setup::{SIZES, UHD};
use crate::shared::{Fast, Lid, Link, Orientation, Packet, Shared};

const REPLACED: u16 = 4000;
const MAX_CONNECTIONS: usize = 16;
const MAX_CONNECTIONS_PER_IP: usize = 4;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const CSP: &str = "default-src 'none'; script-src 'unsafe-inline' blob:; style-src 'unsafe-inline'; connect-src 'self' ws: wss:; img-src 'self' data: blob:; media-src 'self' blob:; worker-src blob:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum End {
    Replaced,
    Unpaired,
}

impl End {
    pub fn text(self) -> &'static str {
        match self {
            End::Replaced => "replaced",
            End::Unpaired => "unpaired",
        }
    }
}

pub struct Token;

impl Token {
    fn key() -> &'static [u8; 32] {
        static KEY: OnceLock<[u8; 32]> = OnceLock::new();
        KEY.get_or_init(|| {
            let mut key = [0u8; 32];
            crate::crypto::Crypto::fill(&mut key).expect("system randomness");
            key
        })
    }

    /// Constant-time token verification via per-process keyed double-HMAC.
    pub fn verify(expected: &[u8], provided: &[u8]) -> bool {
        if expected.is_empty() || provided.is_empty() {
            return false;
        }
        let key = Self::key();
        let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
        let a = hmac.sha1_hmac(key, &[expected]);
        let b = hmac.sha1_hmac(key, &[provided]);
        let mut diff = 0u8;
        for (&x, &y) in a.iter().zip(b.iter()) {
            diff |= std::hint::black_box(x ^ y);
        }
        if std::hint::black_box(diff) != 0 || expected.len() != provided.len() {
            return false;
        }
        let mut raw_diff = 0u8;
        for (&x, &y) in expected.iter().zip(provided.iter()) {
            raw_diff |= std::hint::black_box(x ^ y);
        }
        std::hint::black_box(raw_diff) == 0
    }
}

struct OriginCheck;

impl OriginCheck {
    fn is_valid_port(port: &str) -> bool {
        !port.is_empty() && !port.starts_with('0') && port.parse::<u16>().is_ok_and(|p| p > 0)
    }

    fn is_clean_authority(s: &str) -> bool {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b'\\' | b'@' | b'?' | b'#'))
    }

    fn is_localhost_origin(origin: &str) -> bool {
        let Some(authority) = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
        else {
            return false;
        };
        if !Self::is_clean_authority(authority) {
            return false;
        }
        if let Some(rest) = authority.strip_prefix("[::1]") {
            return rest.is_empty() || rest.strip_prefix(':').is_some_and(Self::is_valid_port);
        }
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if port.is_some_and(|p| !Self::is_valid_port(p)) {
            return false;
        }
        host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
    }

    fn is_ip_authority(authority: &str) -> bool {
        if !Self::is_clean_authority(authority) {
            return false;
        }
        if let Some(inner) = authority.strip_prefix('[') {
            let Some((ip, rest)) = inner.split_once(']') else {
                return false;
            };
            return ip.parse::<Ipv6Addr>().is_ok()
                && (rest.is_empty() || rest.strip_prefix(':').is_some_and(Self::is_valid_port));
        }
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        port.is_none_or(Self::is_valid_port) && host.parse::<Ipv4Addr>().is_ok()
    }

    fn allowed(origin: Option<&str>, host: Option<&str>, link: Link) -> bool {
        let Some(origin) = origin else {
            return false;
        };
        if origin.is_empty() || origin == "null" {
            return false;
        }
        if origin == "https://filiposki54.github.io" || Self::is_localhost_origin(origin) {
            return true;
        }
        if link != Link::Wifi {
            return false;
        }
        let Some(host) = host.filter(|h| Self::is_clean_authority(h)) else {
            return false;
        };
        let Some(origin_authority) = origin.strip_prefix("https://") else {
            return false;
        };
        Self::is_ip_authority(origin_authority) && origin_authority.eq_ignore_ascii_case(host)
    }
}

struct IpPermit {
    counts: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl Drop for IpPermit {
    fn drop(&mut self) {
        let mut map = self.counts.lock().unwrap();
        if let Some(count) = map.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

struct LimitedStream<I> {
    inner: I,
    _permit: OwnedSemaphorePermit,
    _ip_permit: IpPermit,
}

impl<I: AsyncRead + Unpin> AsyncRead for LimitedStream<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<I: AsyncWrite + Unpin> AsyncWrite for LimitedStream<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

#[derive(Clone)]
struct LimitAcceptor {
    permits: Arc<Semaphore>,
    per_ip: Arc<Mutex<HashMap<IpAddr, usize>>>,
    per_ip_limit: usize,
    #[cfg(test)]
    total_limit: usize,
}

impl LimitAcceptor {
    fn new(limit: usize, per_ip_limit: usize) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(limit)),
            per_ip: Arc::new(Mutex::new(HashMap::new())),
            per_ip_limit,
            #[cfg(test)]
            total_limit: limit,
        }
    }

    #[cfg(test)]
    fn active(&self) -> usize {
        self.total_limit
            .saturating_sub(self.permits.available_permits())
    }
}

impl<S> Accept<TcpStream, S> for LimitAcceptor {
    type Stream = LimitedStream<TcpStream>;
    type Service = S;
    type Future = Ready<io::Result<(Self::Stream, Self::Service)>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        let res = (|| {
            let ip = stream.peer_addr()?.ip();
            let permit = self.permits.clone().try_acquire_owned().map_err(|_| {
                io::Error::new(io::ErrorKind::ConnectionRefused, "too many connections")
            })?;
            let mut counts = self.per_ip.lock().unwrap();
            let entry = counts.entry(ip).or_insert(0);
            if *entry >= self.per_ip_limit {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    "too many connections from peer",
                ));
            }
            *entry += 1;
            drop(counts);
            Ok((
                LimitedStream {
                    inner: stream,
                    _permit: permit,
                    _ip_permit: IpPermit {
                        counts: self.per_ip.clone(),
                        ip,
                    },
                },
                service,
            ))
        })();
        std::future::ready(res)
    }
}

#[derive(Clone)]
struct App {
    shared: Arc<Shared>,
    link: Link,
    page: Arc<String>,
}

fn router(app: App) -> Router {
    Router::new()
        .route("/", get(page))
        .route("/ws", get(ws))
        .with_state(app)
}

async fn page(State(app): State<App>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_SECURITY_POLICY, CSP),
        ],
        app.page.as_str().to_owned(),
    )
        .into_response()
}

#[derive(Deserialize)]
struct WsQuery {
    t: String,
}

async fn ws(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let pairing = app.shared.pairing();
    if !OriginCheck::allowed(origin, host, app.link)
        || !Token::verify(pairing.token.as_bytes(), q.t.as_bytes())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    upgrade
        .max_message_size(16 << 20)
        .max_frame_size(16 << 20)
        .on_upgrade(move |socket| session(socket, app, pairing.generation))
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
            format!(
                "{}|{kind}|{}|{label}|{}",
                l.id,
                cameras::sixty(l).is_some() as u8,
                l.uhd as u8
            )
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
            cameras::plain(l, shared.size())
        }),
        None => lenses
            .iter()
            .find(|l| l.kind == Kind::Main)
            .and_then(cameras::sixty)
            .inspect(|_| {
                if shared.size() == UHD {
                    shared.set_size(SIZES[1]);
                }
            }),
    };
    match direct {
        Some(direct) => shared.start_direct(direct),
        None if lenses.is_empty() => shared.set_fast(Fast::Failed(
            "The phone cameras are still loading, try again in a moment".into(),
        )),
        None if request.starts_with("lens:") => shared.set_fast(Fast::Failed(
            "Camera not found, try again in a moment".into(),
        )),
        None => shared.set_fast(Fast::Failed("This camera does not support 60 fps".into())),
    }
}

fn choose_size(shared: &Shared, size: (u32, u32), link: Link) {
    if shared.refuse_size(size) {
        return;
    }
    let direct = shared.direct().filter(|_| shared.fast_wanted());
    if size == UHD && link == Link::Cable && direct.is_none() {
        shared.choose_size(UHD);
        return;
    }
    if size == UHD {
        let lenses = shared.lenses();
        let lens = direct
            .as_ref()
            .and_then(|d| lenses.iter().find(|l| l.id == d.camera_id && l.uhd))
            .or_else(|| lenses.iter().find(|l| l.kind == Kind::Main && l.uhd));
        match lens {
            Some(lens)
                if shared.size() == UHD
                    && direct
                        .as_ref()
                        .is_some_and(|d| d.camera_id == lens.id && !d.high_speed) => {}
            Some(lens) => {
                shared.choose_size(UHD);
                shared.start_direct(cameras::plain(lens, UHD));
            }
            None if shared.usb_serial().is_none() => {
                shared.set_fast(Fast::Failed("4K works only over a USB cable".into()))
            }
            None if lenses.is_empty() => shared.set_fast(Fast::Failed(
                "The phone cameras are still loading, try again in a moment".into(),
            )),
            None => shared.set_fast(Fast::Failed("This phone does not offer 4K".into())),
        }
        return;
    }
    if !SIZES.contains(&size) {
        return;
    }
    shared.choose_size(size);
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
    generation: u64,
    link: Link,
    cable_sent: bool,
    fast: Option<String>,
    usb: Option<bool>,
    fps: Option<u32>,
    peek: Option<bool>,
    paused: Option<bool>,
    stalled: bool,
    size: Option<(u32, u32)>,
    lenses: Option<String>,
    direct: Option<String>,
    orient: Option<String>,
}

impl Session {
    pub fn new(shared: Arc<Shared>, link: Link, generation: u64) -> Self {
        // A code checked just before a reset must not push the newly paired phone aside.
        let current = generation == shared.pairing_generation();
        let id = if current { shared.connect(link) } else { 0 };
        if current && !matches!(shared.fast(), Fast::On | Fast::Starting) {
            shared.push(Packet::Reset);
        }
        if current && link != Link::Cable && shared.size() == UHD && !shared.fast_wanted() {
            shared.set_size(shared.base_size());
        }
        Session {
            shared,
            id,
            generation,
            link,
            cable_sent: false,
            fast: None,
            usb: None,
            fps: None,
            peek: None,
            paused: None,
            stalled: false,
            size: None,
            lenses: None,
            direct: None,
            orient: None,
        }
    }

    pub fn end(&self) -> Option<End> {
        if self.shared.pairing_generation() != self.generation {
            Some(End::Unpaired)
        } else if !self.shared.is_active(self.id) {
            Some(End::Replaced)
        } else {
            None
        }
    }

    pub fn active(&self) -> bool {
        self.end().is_none()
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
            Some(kind @ (1 | 2)) => shared.push(Packet::H264 {
                data: data[1..].to_vec(),
                key: *kind == 1,
                taken: None,
            }),
            _ => {}
        }
        true
    }

    pub fn text(&self, text: &str) {
        let shared = &self.shared;
        if let Some(controls) = text.strip_prefix("controls:") {
            shared.set_controls(self.id, controls);
        } else if let Some(info) = text.strip_prefix("info:") {
            if !matches!(shared.fast(), Fast::On | Fast::Starting) {
                shared.set_camera(Some(info.chars().take(80).collect()));
            }
        } else if text == "mode:60" || text.starts_with("lens:") {
            // The phone has already closed its own camera, even if the other one cannot start.
            shared.change_camera();
            start_direct(shared, text);
        } else if text == "mode:30" {
            shared.change_camera();
            if shared.size() == UHD {
                shared.set_size(SIZES[1]);
            }
            shared.want_fast(false);
        } else if let Some(angle) = text
            .strip_prefix("angle:")
            .and_then(|a| a.parse::<u32>().ok())
        {
            shared.set_screen_angle(angle % 360 / 90 * 90);
        } else if let Some(on) = text.strip_prefix("mic:") {
            shared.set_mic(on == "1");
        } else if let Some(on) = text.strip_prefix("pause:") {
            // Raising the lid says from where, unless the person saw it shut.
            let (to, seen) = match on {
                "1" => (Lid::Shut, Lid::Shut),
                "0:peek" => (Lid::Open, Lid::Peek),
                _ => (Lid::Open, Lid::Shut),
            };
            shared.phone_lid(self.id, to, seen);
        } else if text == "peek" {
            shared.phone_lid(self.id, Lid::Peek, Lid::Shut);
        } else if text == "peek:open" {
            shared.phone_lid(self.id, Lid::Peek, Lid::Open);
        } else if let Some(on) = text.strip_prefix("away:") {
            shared.set_away(self.id, on == "1");
        } else if text == "restart" {
            // The phone changes its own camera, because the person chose another lens or frame rate.
            shared.change_camera();
        } else if let Some(size) = text.strip_prefix("res:").and_then(parse_size) {
            choose_size(shared, size, self.link);
        } else if let Some(orient) = text.strip_prefix("orient:").and_then(Orientation::parse) {
            shared.set_orient(orient);
        }
    }

    pub fn updates(&mut self) -> Vec<String> {
        let shared = &self.shared;
        let cable = self.link == Link::Cable;
        let size_busy = shared.take_size_busy();
        if size_busy {
            // The page may already show the camera it asked for, so tell it what still runs.
            (self.fast, self.direct) = (None, None);
        }
        let mut fast = if cable {
            "fast:off".into()
        } else {
            fast_message(&shared.fast())
        };
        if self.fast.is_none() && fast.starts_with("fast:err:") {
            fast = "fast:off".into();
        }
        let usb = !cable && shared.usb_serial().is_some();
        let fps = shared.fps();
        let mut out = Vec::new();
        if !self.cable_sent {
            out.push("controls?".into());
            out.push(format!("cable:{}", cable as u8));
            self.cable_sent = true;
        }
        out.extend(shared.take_commands(self.id));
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
        // `paused:` is 1 for both states of the cover. A page learns from `peek:` that the computer knows
        // "only you see this", and an older page ignores it. The one that keeps the page from calling an
        // open lid shut goes first. Both go before `fps:`, which tells the page that this computer has
        // said all it knows.
        // The stall is read before the lid: a loss shuts the lid first and ends the stall then, so a page
        // never hears that the stall is over while the shut lid is not said yet.
        let stalled = shared.stalled();
        let lid = shared.lid();
        let peek = lid == Lid::Peek;
        let paused = lid != Lid::Open;
        let mut lids = Vec::new();
        if self.peek != Some(peek) {
            lids.push(format!("peek:{}", peek as u8));
            self.peek = Some(peek);
        }
        if self.paused != Some(paused) {
            lids.push(format!("paused:{}", paused as u8));
            self.paused = Some(paused);
        }
        if !paused {
            lids.reverse();
        }
        // A picture that stands still is said before the lid opens, and one that moves again after it shut,
        // so the page never says "they see you" in between.
        if self.stalled != stalled {
            let at = if stalled { 0 } else { lids.len() };
            lids.insert(at, format!("stalled:{}", stalled as u8));
            self.stalled = stalled;
        }
        out.extend(lids);
        if self.fps != Some(fps) {
            out.push(format!("fps:{fps}"));
            self.fps = Some(fps);
        }
        let lenses = if cable {
            "lenses:".into()
        } else {
            lenses_message(shared)
        };
        if self.lenses.as_ref() != Some(&lenses) {
            out.push(lenses.clone());
            self.lenses = Some(lenses);
        }
        let direct = if cable {
            "direct:".into()
        } else {
            format!(
                "direct:{}",
                shared
                    .direct()
                    .map(|d| format!("{},{}", d.camera_id, (d.high_speed || d.fps >= 60) as u8))
                    .unwrap_or_default()
            )
        };
        if self.direct.as_ref() != Some(&direct) {
            out.push(direct.clone());
            self.direct = Some(direct);
        }
        let orient = format!("orient:{}", shared.orient().encode());
        if self.orient.as_ref() != Some(&orient) {
            out.push(orient.clone());
            self.orient = Some(orient);
        }
        if size_busy {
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
        if self.link == Link::Cable
            && self.shared.is_active(self.id)
            && self.shared.size() == UHD
            && !self.shared.fast_wanted()
        {
            self.shared.set_size(self.shared.base_size());
        }
        self.shared.disconnect(self.id);
    }
}

async fn session(mut socket: WebSocket, app: App, generation: u64) {
    let mut session = Session::new(app.shared, app.link, generation);
    let mut check = tokio::time::interval(Duration::from_millis(150));
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Binary(data))) if session.active() => {
                    if session.binary(&data) && socket.send(Message::Text("k".into())).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Text(text))) if session.active() => session.text(text.as_str()),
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
        if let Some(end) = session.end() {
            // Pages older than `unpaired` still stop the camera on the takeover close.
            if end == End::Unpaired {
                let _ = socket.send(Message::Text(end.text().into())).await;
            }
            let close = CloseFrame {
                code: REPLACED,
                reason: End::Replaced.text().into(),
            };
            let _ = socket.send(Message::Close(Some(close))).await;
            return;
        }
    }
}

/// `tls` holds the certificate for the computer's address, and a new one when the address changes.
/// The Wi-Fi port opens with the first one.
pub fn run(
    shared: Arc<Shared>,
    mut tls: tokio::sync::watch::Receiver<Option<Arc<rustls::ServerConfig>>>,
) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let page = Arc::new(include_str!("phone.html").to_string());
        let usb = router(App {
            shared: shared.clone(),
            link: Link::Usb,
            page: page.clone(),
        });
        let wifi = router(App {
            shared,
            link: Link::Wifi,
            page,
        });

        let usb_server = async {
            let addr = SocketAddr::from(([127, 0, 0, 1], crate::USB_PORT));
            let mut server = axum_server::bind(addr)
                .acceptor(LimitAcceptor::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_IP))
                .first_request_timeout(HTTP_TIMEOUT);
            server
                .http_builder()
                .http1()
                .header_read_timeout(HTTP_TIMEOUT);
            server
                .http_builder()
                .http2()
                .keep_alive_interval(Some(HTTP_TIMEOUT))
                .keep_alive_timeout(HTTP_TIMEOUT);
            if let Err(e) = server.serve(usb.into_make_service()).await {
                eprintln!("USB disabled, port {} is busy: {e}", crate::USB_PORT);
            }
        };
        let wifi_server = async {
            let Ok(Some(first)) = tls.wait_for(Option::is_some).await.map(|c| c.clone()) else {
                return;
            };
            let config = RustlsConfig::from_config(first);
            let current = config.clone();
            tokio::spawn(async move {
                while tls.changed().await.is_ok() {
                    if let Some(next) = tls.borrow_and_update().clone() {
                        current.reload_from_config(next);
                    }
                }
            });
            let addr = SocketAddr::from(([0, 0, 0, 0], crate::WIFI_PORT));
            let acceptor = RustlsAcceptor::new(config)
                .handshake_timeout(HTTP_TIMEOUT)
                .acceptor(LimitAcceptor::new(MAX_CONNECTIONS, MAX_CONNECTIONS_PER_IP));
            let mut server = axum_server::bind(addr)
                .acceptor(acceptor)
                .first_request_timeout(HTTP_TIMEOUT);
            server
                .http_builder()
                .http1()
                .header_read_timeout(HTTP_TIMEOUT);
            server
                .http_builder()
                .http2()
                .keep_alive_interval(Some(HTTP_TIMEOUT))
                .keep_alive_timeout(HTTP_TIMEOUT);
            if let Err(e) = server.serve(wifi.into_make_service()).await {
                eprintln!(
                    "Wi-Fi fallback disabled, port {} is busy: {e}",
                    crate::WIFI_PORT
                );
            }
        };
        tokio::join!(usb_server, wifi_server);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cameras::Direct;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn token_verify_constant_time() {
        for (a, b, want) in [
            (
                b"abcdef0123456789".as_slice(),
                b"abcdef0123456789".as_slice(),
                true,
            ),
            (b"abcdef0123456789", b"abcdef0123456788", false),
            (b"abcdef0123456789", b"abcdef012345678", false),
            (b"abcdef0123456789", b"abcdef01234567890", false),
            (b"abcdef0123456789", b"", false),
            (b"", b"", false),
            (b"", b"abcdef", false),
        ] {
            assert_eq!(Token::verify(a, b), want, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn origin_check() {
        const IP: &str = "192.0.2.10:8443";
        const LO: &str = "localhost:8765";
        const LB: &str = "127.0.0.1:8765";
        assert!(!OriginCheck::allowed(None, Some(LB), Link::Usb));
        for (origin, host, link, want) in [
            ("https://filiposki54.github.io", IP, Link::Wifi, true),
            ("http://localhost", LO, Link::Usb, true),
            ("http://localhost:8765", LO, Link::Usb, true),
            ("https://127.0.0.1:8443", "127.0.0.1:8443", Link::Wifi, true),
            ("http://[::1]:8765", "[::1]:8765", Link::Usb, true),
            ("https://192.0.2.10:8443", IP, Link::Wifi, true),
            ("null", LB, Link::Usb, false),
            ("", LB, Link::Usb, false),
            ("https://evil.example", LB, Link::Usb, false),
            (
                "http://evil.example:8765",
                "evil.example:8765",
                Link::Usb,
                false,
            ),
            (
                "https://evil.example:8443",
                "evil.example:8443",
                Link::Wifi,
                false,
            ),
            (
                "http://192.0.2.10:8765",
                "192.0.2.10:8765",
                Link::Usb,
                false,
            ),
            (
                "https://filiposki54.github.io.evil.example",
                IP,
                Link::Wifi,
                false,
            ),
            ("http://filiposki54.github.io", IP, Link::Wifi, false),
            ("https://filiposki54.github.io:8443", IP, Link::Wifi, false),
            ("http://localhost.evil.example", LO, Link::Usb, false),
            ("http://localhost:8765/path", LO, Link::Usb, false),
            ("http://user@localhost:8765", LO, Link::Usb, false),
            ("http://192.0.2.10:8443", IP, Link::Wifi, false),
            ("https://192.0.2.10:8443", IP, Link::Usb, false),
            ("https://192.0.2.10:8443", IP, Link::None, false),
        ] {
            assert_eq!(
                OriginCheck::allowed(Some(origin), Some(host), link),
                want,
                "origin={origin:?} host={host:?} link={link:?}"
            );
        }
    }

    #[test]
    fn direct_updates_native_60fps() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let mut sess = Session::new(shared.clone(), Link::Usb, 0);
        for (camera_id, label, fps, high_speed, want) in [
            ("0", "Main", 60, false, "direct:0,1"),
            ("2", "Wide", 30, false, "direct:2,0"),
            ("0", "Main", 120, true, "direct:0,1"),
        ] {
            shared.start_direct(Direct {
                camera_id: camera_id.into(),
                label: label.into(),
                fps,
                high_speed,
                front: false,
                sensor: 90,
            });
            assert!(
                sess.updates().contains(&want.to_string()),
                "expected {want}"
            );
        }
    }

    #[test]
    fn uhd_over_usb_stays_at_30_fps() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        shared.set_lenses(vec![cameras::Lens {
            id: "0".into(),
            kind: Kind::Main,
            label: "Main".into(),
            fps: 60,
            high_speed: false,
            uhd: true,
            front: false,
            sensor: 90,
        }]);
        let sess = Session::new(shared.clone(), Link::Usb, 0);
        for (text, size, fps) in [
            ("res:3840x2160", UHD, 30),
            ("lens:0", UHD, 30),
            ("mode:60", SIZES[1], 60),
            ("res:3840x2160", UHD, 30),
        ] {
            sess.text(text);
            assert_eq!(shared.size(), size, "{text}");
            assert_eq!(shared.direct().unwrap().fps, fps, "{text}");
        }
    }

    #[test]
    fn iphone_cable_offers_4k_and_wifi_does_not() {
        let shared = Arc::new(Shared::new("test".into(), None));
        shared.set_size(SIZES[0]);
        shared.set_usb(crate::shared::UsbState::Ready, Some("android-123".into()));
        {
            let mut cable = Session::new(shared.clone(), Link::Cable, 0);
            let first = cable.updates();
            assert!(first.contains(&"cable:1".to_string()));
            assert!(first.contains(&"usb:0".to_string()));
            assert!(!cable.updates().contains(&"cable:1".to_string()));
            cable.text("res:3840x2160");
            assert_eq!(shared.size(), UHD);
            assert!(cable.updates().contains(&"size:3840x2160".to_string()));
        }
        // Dropping the active cable session restores the saved non-UHD size.
        assert_eq!(shared.size(), SIZES[0]);

        shared.set_usb(crate::shared::UsbState::Absent, None);
        let mut wifi = Session::new(shared.clone(), Link::Wifi, 0);
        let first = wifi.updates();
        assert!(first.contains(&"cable:0".to_string()));
        assert!(!first.contains(&"cable:1".to_string()));
        wifi.text("res:3840x2160");
        assert_eq!(shared.size(), SIZES[0]);
    }

    #[test]
    fn a_camera_in_use_keeps_its_quality_and_the_phone_camera_running() {
        let shared = Arc::new(Shared::new("test".into(), None));
        shared.set_size(SIZES[0]);
        let mut phone = Session::new(shared.clone(), Link::Cable, 0);
        phone.updates();
        shared.set_camera_in_use(true);
        phone.text("res:3840x2160");
        assert_eq!(shared.size(), SIZES[0]);
        assert!(shared.size_refused());
        assert_eq!(phone.updates(), ["fast:off", "direct:", "sizebusy"]);
        phone.text("res:1280x720");
        assert!(phone.updates().is_empty(), "the same quality is no change");

        shared.set_camera_in_use(false);
        assert!(!shared.size_refused());
        phone.text("res:3840x2160");
        assert_eq!(shared.size(), UHD);
    }

    #[test]
    fn controls_follow_active_phone() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let mut first = Session::new(shared.clone(), Link::Wifi, 0);
        assert!(first.updates().contains(&"controls?".to_string()));
        first.text("controls:rotate=0");
        let (id, state) = shared.controls();
        assert_eq!(state, "rotate=0");
        shared.adjust(id, "adjust:rotate:+".into());
        assert_eq!(first.updates(), ["adjust:rotate:+"]);
        shared.adjust(id, "adjust:rotate:-".into());
        let mut second = Session::new(shared.clone(), Link::Usb, 0);
        first.text("controls:rotate=90");
        assert!(shared.controls().1.is_empty());
        second.text("controls:rotate=180");
        shared.adjust(id, "adjust:rotate:+".into());
        assert!(!second.updates().iter().any(|m| m.starts_with("adjust:")));
    }

    #[test]
    fn orient_message_sets_and_echoes() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let mut sess = Session::new(shared.clone(), Link::Wifi, 0);
        assert!(sess.updates().contains(&"orient:0".to_string()));
        sess.text("orient:90m");
        assert_eq!(shared.orient(), Orientation::parse("90m").unwrap());
        assert!(sess.updates().contains(&"orient:90m".to_string()));
        sess.text("orient:nope");
        assert_eq!(
            shared.orient().encode(),
            "90m",
            "garbage keeps the last value"
        );
    }

    #[test]
    fn replaced_session_becomes_inactive() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let s1 = Session::new(shared.clone(), Link::Wifi, 0);
        assert!(s1.active());
        let s2 = Session::new(shared, Link::Wifi, 0);
        assert!(!s1.active());
        assert!(s2.active());
    }

    #[test]
    fn code_checked_before_a_reset_does_not_take_over() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        shared.replace_token("fedcba9876543210fedcba9876543210".into());
        let paired = Session::new(shared.clone(), Link::Wifi, 1);
        let stale = Session::new(shared, Link::Wifi, 0);
        assert_eq!(stale.end(), Some(End::Unpaired));
        assert!(paired.active());
    }

    #[test]
    fn pause_text_reaches_the_computer_and_is_echoed() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let mut sess = Session::new(shared.clone(), Link::Wifi, 0);
        sess.text("pause:1");
        assert!(shared.paused());
        assert!(sess.updates().contains(&"paused:1".to_string()));
        sess.text("pause:0");
        assert!(!shared.paused());
        assert!(sess.updates().contains(&"paused:0".to_string()));
        // Others see the cover instead of a picture that stands still. Pause stays what it was.
        shared.set_stalled(true);
        assert_eq!(sess.updates(), ["stalled:1"]);
        // A page that connects now hears of the stall before it hears of the open lid.
        let next = Session::new(shared.clone(), Link::Wifi, 0).updates();
        let at = |text: &str| next.iter().position(|u| u == text);
        assert!(at("stalled:1").unwrap() < at("paused:0").unwrap());
        shared.set_stalled(false);
        assert_eq!(sess.updates(), ["stalled:0"]);
        shared.set_stalled(true);
        sess.updates();
        shared.set_lid(Lid::Shut);
        shared.set_stalled(false);
        assert_eq!(sess.updates(), ["paused:1", "stalled:0"]);
    }

    #[test]
    fn only_the_phone_sees_the_picture_when_it_asks_to_peek() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let mut sess = Session::new(shared.clone(), Link::Wifi, 0);
        let at = |updates: &[String], text: &str| updates.iter().position(|u| u == text);
        assert!(at(&sess.updates(), "peek:0").is_some(), "said at once");
        let covers = shared.covers();
        sess.text("peek");
        assert_eq!(shared.lid(), Lid::Peek);
        assert!(
            shared.covers() > covers,
            "a hand on the lid may not undo it"
        );
        // An older page hears only the second message, and that one alone says "covered".
        assert_eq!(sess.updates(), ["peek:1", "paused:1"]);
        sess.text("pause:1");
        assert_eq!(shared.lid(), Lid::Shut);
        assert_eq!(sess.updates(), ["peek:0"]);
        // The computer shuts the lid while the finger still holds the A ku… it saw.
        sess.text("peek");
        sess.updates();
        shared.set_lid(Lid::Shut);
        sess.text("pause:0:peek");
        sess.text("peek:open");
        assert_eq!(shared.lid(), Lid::Shut, "nobody saw that cover yet");
        shared.set_lid(Lid::Open);
        sess.text("peek:open");
        assert_eq!(shared.lid(), Lid::Peek);
        sess.text("pause:1");
        sess.updates();
        sess.text("peek");
        sess.updates();
        sess.text("pause:0:peek");
        assert_eq!(shared.lid(), Lid::Open);
        // Never `peek:0` first: with the old `paused:1` it would read as shut.
        assert_eq!(sess.updates(), ["paused:0", "peek:0"]);
        sess.text("pause:1");
        shared.connect(Link::Wifi);
        sess.text("peek");
        assert_eq!(shared.lid(), Lid::Shut, "a replaced phone moves nothing");
    }

    #[test]
    fn a_phone_page_out_of_sight_is_heard() {
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));
        let sess = Session::new(shared.clone(), Link::Wifi, 0);
        assert!(!shared.is_away());
        sess.text("away:1");
        assert!(shared.is_away());
        sess.text("away:0");
        assert!(shared.is_away(), "its camera needs a moment");
        shared.connect(Link::Wifi);
        assert!(!shared.is_away(), "a new page looks");
    }

    async fn raw_request(addr: SocketAddr, req: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") && req.contains("Upgrade: websocket") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn http_headers_ws_auth_and_limits() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let token = "0123456789abcdef0123456789abcdef";
            let shared = Arc::new(Shared::new(token.into(), None));
            let app = router(App {
                shared,
                link: Link::Usb,
                page: Arc::new("<!doctype html><title>Akuku</title>".into()),
            });
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let handle = axum_server::Handle::new();
            let acceptor = LimitAcceptor::new(4, 2);
            let mut server = axum_server::from_tcp(listener)
                .unwrap()
                .handle(handle.clone())
                .acceptor(acceptor.clone())
                .first_request_timeout(Duration::from_millis(200));
            server.http_builder().http1().header_read_timeout(Duration::from_millis(200));
            let task = tokio::spawn(async move {
                let _ = server.serve(app.into_make_service()).await;
            });

            let addr = handle.listening().await.unwrap();

            // GET / security headers
            let page_resp = raw_request(
                addr,
                "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await;
            let lower = page_resp.to_ascii_lowercase();
            assert!(lower.starts_with("http/1.1 200 ok"), "{page_resp}");
            for header in [
                "x-frame-options: deny",
                "x-content-type-options: nosniff",
                "cache-control: no-store",
                "referrer-policy: no-referrer",
                "content-security-policy:",
                "frame-ancestors 'none'",
                "script-src 'unsafe-inline' blob:",
            ] {
                assert!(lower.contains(header), "missing {header} in {page_resp}");
            }

            let drain = || async {
                let start = tokio::time::Instant::now();
                while acceptor.active() > 0 {
                    assert!(
                        start.elapsed() < Duration::from_secs(2),
                        "permits did not drain within 2s"
                    );
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };

            // /ws Origin & Token checks
            let ws_req = |origin: Option<&str>, tok: &str| {
                let org = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
                format!(
                    "GET /ws?t={tok} HTTP/1.1\r\nHost: 127.0.0.1\r\n{org}Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
                )
            };
            for (origin, tok, status) in [
                (None, token, "HTTP/1.1 403"),
                (Some("null"), token, "HTTP/1.1 403"),
                (Some("https://evil.example"), token, "HTTP/1.1 403"),
                (Some("https://filiposki54.github.io"), "wrong-token", "HTTP/1.1 403"),
                (Some("https://filiposki54.github.io"), token, "HTTP/1.1 101"),
            ] {
                drain().await;
                let resp = raw_request(addr, &ws_req(origin, tok)).await;
                assert!(resp.starts_with(status), "origin={origin:?} -> {resp}");
            }
            drain().await;

            // Per-IP LimitAcceptor (per_ip_limit = 2) + first_request_timeout frees permits.
            let _idle1 = TcpStream::connect(addr).await.unwrap();
            let _idle2 = TcpStream::connect(addr).await.unwrap();
            let wait_start = tokio::time::Instant::now();
            while acceptor.active() < 2 {
                assert!(wait_start.elapsed() < Duration::from_secs(2));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let mut over = TcpStream::connect(addr).await.unwrap();
            let _ = over.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await;
            let mut over_buf = Vec::new();
            let _ = over.read_to_end(&mut over_buf).await;
            assert!(!String::from_utf8_lossy(&over_buf).contains("200 OK"));

            // Wait deterministically for first_request_timeout to drop idle connections and free permits.
            drain().await;
            let recovered = raw_request(
                addr,
                "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .await;
            assert!(recovered.starts_with("HTTP/1.1 200 OK"), "{recovered}");

            handle.shutdown();
            let _ = task.await;
        });
    }

    async fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        stream.read_exact(&mut head).await.unwrap();
        let len = match head[1] & 0x7f {
            126 => stream.read_u16().await.unwrap() as usize,
            127 => stream.read_u64().await.unwrap() as usize,
            n => n as usize,
        };
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).await.unwrap();
        (head[0] & 0x0f, payload)
    }

    async fn open_socket(addr: SocketAddr, token: &str) -> Result<TcpStream, String> {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!(
            "GET /ws?t={token} HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://filiposki54.github.io\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        if head.starts_with("HTTP/1.1 101") {
            Ok(stream)
        } else {
            Err(head)
        }
    }

    #[test]
    fn reset_pairing_ends_the_session_and_refuses_the_old_code() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let old = "0123456789abcdef0123456789abcdef";
            let new = "fedcba9876543210fedcba9876543210";
            let shared = Arc::new(Shared::new(old.into(), None));
            let app = router(App {
                shared: shared.clone(),
                link: Link::Usb,
                page: Arc::new(String::new()),
            });
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let handle = axum_server::Handle::new();
            let server = axum_server::from_tcp(listener)
                .unwrap()
                .handle(handle.clone());
            let task = tokio::spawn(async move {
                let _ = server.serve(app.into_make_service()).await;
            });
            let addr = handle.listening().await.unwrap();

            let mut paired = open_socket(addr, old).await.unwrap();
            shared.want_fast(true);
            shared.replace_token(new.into());
            assert!(
                !shared.fast_wanted(),
                "the USB camera of the old phone stops"
            );

            let ended = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let (opcode, payload) = read_frame(&mut paired).await;
                    if opcode == 1 && payload == b"unpaired" {
                        return read_frame(&mut paired).await;
                    }
                }
            })
            .await
            .expect("the paired phone was told it was unpaired");
            assert_eq!(ended.0, 8, "a close frame follows the text");
            assert_eq!(u16::from_be_bytes([ended.1[0], ended.1[1]]), 4000);

            let refused = open_socket(addr, old).await.unwrap_err();
            assert!(refused.starts_with("HTTP/1.1 403"), "{refused}");
            assert!(open_socket(addr, new).await.is_ok());

            handle.shutdown();
            let _ = task.await;
        });
    }
}
