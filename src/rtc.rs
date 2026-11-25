use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::config::{DtlsCert, Fingerprint};
use str0m::channel::ChannelId;
use str0m::ice::{IceCreds, StunMessage};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use crate::server::Session;
use crate::shared::{Link, Shared};

const MAX_MESSAGE: u32 = 256 * 1024;
const MAX_FRAME: usize = 16 << 20;
const MAX_CLIENTS: usize = 4;
const AUTH_TIME: Duration = Duration::from_secs(8);
const SILENCE: Duration = Duration::from_secs(8);
const CHECK: Duration = Duration::from_millis(150);

pub struct Cert {
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
}

pub struct Server {
    cert: Cert,
    ip: Ipv4Addr,
    token: String,
}

fn config(cert: &Cert, creds: IceCreds) -> RtcConfig {
    RtcConfig::new()
        .set_dtls_cert(DtlsCert { certificate: cert.certificate.clone(), private_key: cert.private_key.clone() })
        .set_local_ice_credentials(creds)
        .set_ice_lite(true)
        .set_fingerprint_verification(false)
        .set_sctp_max_message_size(MAX_MESSAGE)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().fold(0u32, |n, &b| n << 8 | b as u32) << (8 * (3 - chunk.len()));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    out
}

impl Server {
    pub fn new(cert: Cert, ip: Ipv4Addr, token: String) -> Self {
        Server { cert, ip, token }
    }

    fn fingerprint(&self) -> Vec<u8> {
        let creds = IceCreds { ufrag: "x".into(), pass: self.token.clone() };
        let mut rtc = config(&self.cert, creds).build(Instant::now());
        rtc.direct_api().local_dtls_fingerprint().bytes.clone()
    }

    pub fn fragment(&self, port: u16) -> String {
        format!("t={}&d={}:{port}&f={}", self.token, self.ip, base64url(&self.fingerprint()))
    }

    fn creds(&self) -> IceCreds {
        IceCreds { ufrag: hex(&self.fingerprint()[..4]), pass: hex(self.token.as_bytes()) }
    }

    fn accept(&self, creds: &IceCreds, remote_ufrag: &str, local: SocketAddr) -> Option<Rtc> {
        let mut rtc = config(&self.cert, creds.clone()).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local, "udp").ok()?);
        let mut api = rtc.direct_api();
        api.set_ice_controlling(false);
        api.set_remote_ice_credentials(IceCreds { ufrag: remote_ufrag.into(), pass: "unused-remote-password".into() });
        api.set_remote_fingerprint(Fingerprint { hash_func: "sha-256".into(), bytes: vec![0; 32] });
        api.start_dtls(false).ok()?;
        api.start_sctp(false);
        Some(rtc)
    }

    pub fn run(&self, shared: Arc<Shared>, port: u16) -> io::Result<()> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        let local = SocketAddr::from((self.ip, port));
        let creds = self.creds();
        let mut clients: Vec<Client> = Vec::new();
        let mut buf = vec![0u8; 2048];
        loop {
            clients.retain(|c| c.alive());
            let mut wake = Instant::now() + CHECK;
            for c in &mut clients {
                wake = wake.min(c.drive(&socket, &shared, &self.token));
            }
            socket.set_read_timeout(Some(wake.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))))?;
            match socket.recv_from(&mut buf) {
                Ok((n, source)) => {
                    let data = &buf[..n];
                    if let Ok(contents) = data.try_into() {
                        let input = Input::Receive(
                            Instant::now(),
                            Receive { proto: Protocol::Udp, source, destination: local, contents },
                        );
                        let known = clients.iter().position(|c| c.rtc.accepts(&input));
                        let index = known.or_else(|| {
                            let stun = StunMessage::parse(data).ok()?;
                            let (ours, theirs) = stun.split_username()?;
                            if ours != creds.ufrag {
                                return None;
                            }
                            let rtc = self.accept(&creds, theirs, local)?;
                            if !rtc.accepts(&input) {
                                return None;
                            }
                            if clients.iter().filter(|c| c.session.is_none()).count() >= MAX_CLIENTS {
                                let oldest = clients.iter().position(|c| c.session.is_none())?;
                                clients.remove(oldest);
                            }
                            clients.push(Client::new(rtc));
                            Some(clients.len() - 1)
                        });
                        if let Some(c) = index.and_then(|i| clients.get_mut(i)) {
                            c.heard = Instant::now();
                            c.input(input);
                        }
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
            let now = Instant::now();
            for c in &mut clients {
                c.input(Input::Timeout(now));
            }
        }
    }
}

struct Client {
    rtc: Rtc,
    channel: Option<ChannelId>,
    session: Option<Session>,
    started: Instant,
    heard: Instant,
    checked: Instant,
    partial: Vec<u8>,
    closing: Option<Instant>,
}

impl Client {
    fn new(rtc: Rtc) -> Self {
        let now = Instant::now();
        Client { rtc, channel: None, session: None, started: now, heard: now, checked: now, partial: Vec::new(), closing: None }
    }

    fn alive(&self) -> bool {
        self.rtc.is_alive()
            && self.heard.elapsed() < SILENCE
            && (self.session.is_some() || self.closing.is_some() || self.started.elapsed() < AUTH_TIME)
            && self.closing.is_none_or(|t| t.elapsed() < Duration::from_secs(1))
    }

    fn input(&mut self, input: Input) {
        if self.rtc.handle_input(input).is_err() {
            self.rtc.disconnect();
        }
    }

    fn send(&mut self, text: &str) {
        if let Some(mut channel) = self.channel.and_then(|id| self.rtc.channel(id)) {
            let _ = channel.write(false, text.as_bytes());
        }
    }

    fn message(&mut self, binary: bool, data: &[u8], shared: &Arc<Shared>, token: &str) {
        let Some(session) = &self.session else {
            if !binary && data.strip_prefix(b"auth:") == Some(token.as_bytes()) {
                self.session = Some(Session::new(shared.clone(), Link::Wifi));
            } else {
                self.rtc.disconnect();
            }
            return;
        };
        if !session.active() {
            return;
        }
        if !binary {
            if let Ok(text) = std::str::from_utf8(data) {
                session.text(text);
            }
            return;
        }
        let confirm = match data.first() {
            Some(4 | 5) if self.partial.len() + data.len() > MAX_FRAME => return self.rtc.disconnect(),
            Some(4) => {
                self.partial.extend_from_slice(&data[1..]);
                false
            }
            Some(5) => {
                self.partial.extend_from_slice(&data[1..]);
                session.binary(&std::mem::take(&mut self.partial))
            }
            _ => session.binary(data),
        };
        if confirm {
            self.send("k");
        }
    }

    fn drive(&mut self, socket: &UdpSocket, shared: &Arc<Shared>, token: &str) -> Instant {
        if self.checked.elapsed() >= CHECK {
            self.checked = Instant::now();
            match self.session.as_mut().map(|s| if s.active() { Some(s.updates()) } else { None }) {
                Some(Some(texts)) => texts.iter().for_each(|t| self.send(t)),
                Some(None) if self.closing.is_none() => {
                    self.send("replaced");
                    self.closing = Some(Instant::now());
                }
                _ => {}
            }
        }
        loop {
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => return t,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.send_to(&t.contents, t.destination);
                }
                Ok(Output::Event(event)) => match event {
                    Event::ChannelOpen(id, _) => self.channel = Some(id),
                    Event::ChannelData(d) => self.message(d.binary, &d.data, shared, token),
                    Event::ChannelClose(_) | Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        self.rtc.disconnect();
                        self.session = None;
                        return Instant::now();
                    }
                    _ => {}
                },
                Err(_) => {
                    self.rtc.disconnect();
                    return Instant::now();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn fingerprint_encoding() {
        assert_eq!(base64url(b"Man"), "TWFu");
        assert_eq!(base64url(b"Ma"), "TWE");
        assert_eq!(base64url(&[0xff; 32]).len(), 43);
    }

    #[test]
    #[ignore]
    fn live_session() {
        let ip: Ipv4Addr = std::env::var("AKUKU_IP").expect("AKUKU_IP").parse().unwrap();
        let pair = rcgen::generate_simple_self_signed(vec!["akuku".into()]).unwrap();
        let cert = Cert { certificate: pair.cert.der().to_vec(), private_key: pair.signing_key.serialize_der() };
        let server = Server::new(cert, ip, "0123456789abcdef0123456789abcdef".into());
        println!("ADDRESS http://localhost:18080/#{}", server.fragment(18443));
        let shared = Arc::new(Shared::new("test".into(), None));
        if std::env::var_os("AKUKU_1080").is_some() {
            shared.set_size((1920, 1080));
        }
        let (s, o) = (shared.clone(), shared.clone());
        std::thread::spawn(move || server.run(s, 18443).unwrap());
        std::thread::spawn(move || crate::output::run(o, Some("/nonexistent".into()), Box::new(|| {})));
        let page = std::net::TcpListener::bind("127.0.0.1:18080").unwrap();
        std::thread::spawn(move || {
            for mut c in page.incoming().flatten() {
                let _ = c.read(&mut [0; 2048]);
                let body = include_str!("phone.html");
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        for i in 0..25 {
            std::thread::sleep(Duration::from_secs(1));
            println!("{i}s {:?} {} fps {:?}", shared.link(), shared.fps(), shared.camera());
        }
    }
}
