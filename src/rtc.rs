use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::channel::ChannelId;
use str0m::config::{DtlsCert, Fingerprint};
use str0m::ice::{IceCreds, StunMessage, TransId};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use crate::server::{End, Session, Token};
use crate::shared::{Link, PageLink, Shared};

const MAX_MESSAGE: u32 = 256 * 1024;
const MAX_FRAME: usize = 16 << 20;
const MAX_CLIENTS: usize = 4;
const MAX_PENDING_PER_IP: usize = 2;
const UDP_BUF: usize = 65535;
const AUTH_TIME: Duration = Duration::from_secs(8);
const SILENCE: Duration = Duration::from_secs(8);
const CHECK: Duration = Duration::from_millis(150);
const RATE_LIMIT: usize = 6;
const RATE_WINDOW: Duration = Duration::from_secs(10);
const MAX_TRACKED_IPS: usize = 64;
const REPLAY_TTL: Duration = Duration::from_secs(60);
const MAX_REPLAY_IDS: usize = 512;

pub struct Cert {
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
}

pub struct Server {
    cert: Cert,
    ip: Ipv4Addr,
    fingerprint: Vec<u8>,
}

struct Creds {
    generation: u64,
    ice: IceCreds,
}

impl Creds {
    fn new(fingerprint: &[u8], shared: &Shared) -> Self {
        let pairing = shared.pairing();
        Creds {
            generation: pairing.generation,
            ice: IceCreds {
                ufrag: hex(&fingerprint[..4]),
                pass: hex(pairing.token.as_bytes()),
            },
        }
    }

    fn current(&mut self, shared: &Shared) -> &IceCreds {
        if shared.pairing_generation() != self.generation {
            let pairing = shared.pairing();
            self.generation = pairing.generation;
            self.ice.pass = hex(pairing.token.as_bytes());
        }
        &self.ice
    }
}

struct RateLimiter {
    hits: HashMap<IpAddr, VecDeque<Instant>>,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            hits: HashMap::new(),
        }
    }

    fn allow(&mut self, ip: IpAddr, now: Instant) -> bool {
        self.hits.retain(|_, q| {
            while q
                .front()
                .is_some_and(|&t| now.saturating_duration_since(t) >= RATE_WINDOW)
            {
                q.pop_front();
            }
            !q.is_empty()
        });
        if !self.hits.contains_key(&ip)
            && self.hits.len() >= MAX_TRACKED_IPS
            && let Some(oldest_ip) = self
                .hits
                .iter()
                .min_by_key(|(_, q)| q.back().copied())
                .map(|(&addr, _)| addr)
        {
            self.hits.remove(&oldest_ip);
        }
        let q = self.hits.entry(ip).or_default();
        if q.len() >= RATE_LIMIT {
            return false;
        }
        q.push_back(now);
        true
    }
}

struct ReplayGuard {
    seen: VecDeque<(TransId, Instant)>,
}

impl ReplayGuard {
    fn new() -> Self {
        Self {
            seen: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        while self
            .seen
            .front()
            .is_some_and(|&(_, t)| now.saturating_duration_since(t) >= REPLAY_TTL)
        {
            self.seen.pop_front();
        }
    }

    fn reject(&mut self, id: TransId, now: Instant) -> bool {
        self.prune(now);
        self.seen.iter().any(|&(existing, _)| existing == id) || self.seen.len() >= MAX_REPLAY_IDS
    }

    fn record(&mut self, id: TransId, now: Instant) {
        self.prune(now);
        if self.seen.len() < MAX_REPLAY_IDS
            && !self.seen.iter().any(|&(existing, _)| existing == id)
        {
            self.seen.push_back((id, now));
        }
    }
}

fn config(cert: &Cert, creds: IceCreds) -> RtcConfig {
    RtcConfig::new()
        .set_dtls_cert(DtlsCert {
            certificate: cert.certificate.clone(),
            private_key: cert.private_key.clone(),
        })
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
    pub fn new(cert: Cert, ip: Ipv4Addr) -> Self {
        let mut rtc = config(&cert, IceCreds::new()).build(Instant::now());
        let fingerprint = rtc.direct_api().local_dtls_fingerprint().bytes.clone();
        Server {
            cert,
            ip,
            fingerprint,
        }
    }

    pub fn link(&self, ip: Ipv4Addr) -> PageLink {
        PageLink::Direct {
            ip,
            port: crate::WIFI_PORT,
            fingerprint: base64url(&self.fingerprint),
        }
    }

    fn is_transient_recv_error(e: &io::Error) -> bool {
        matches!(
            e.kind(),
            ErrorKind::WouldBlock
                | ErrorKind::TimedOut
                | ErrorKind::Interrupted
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionRefused
                | ErrorKind::ConnectionAborted
                | ErrorKind::NotConnected
                | ErrorKind::NetworkUnreachable
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkDown
        ) || e.raw_os_error() == Some(10040)
    }

    fn should_backoff_recv_error(e: &io::Error) -> bool {
        Self::is_transient_recv_error(e)
            && !matches!(
                e.kind(),
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
            )
    }

    fn verify_stun_request<'a>(creds: &IceCreds, data: &'a [u8]) -> Option<(&'a str, TransId)> {
        let stun = StunMessage::parse(data).ok()?;
        if !stun.is_binding_request() {
            return None;
        }
        let (ours, theirs) = stun.username()?.split_once(':')?;
        if theirs.is_empty() || ours != creds.ufrag {
            return None;
        }
        let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
        if !stun.verify(creds.pass.as_bytes(), |key, payloads| {
            hmac.sha1_hmac(key, payloads)
        }) {
            return None;
        }
        Some((theirs, stun.trans_id()))
    }

    fn can_admit_pending(clients: &[Client], ip: IpAddr) -> bool {
        let unauth_from_ip = clients
            .iter()
            .filter(|c| c.session.is_none() && c.peer_ip == ip)
            .count();
        let unauth_total = clients.iter().filter(|c| c.session.is_none()).count();
        if unauth_from_ip >= MAX_PENDING_PER_IP {
            true
        } else {
            unauth_total < MAX_CLIENTS && clients.len() < MAX_CLIENTS * 2
        }
    }

    fn push_pending(clients: &mut Vec<Client>, rtc: Rtc, ip: IpAddr) -> usize {
        let unauth_from_ip = clients
            .iter()
            .filter(|c| c.session.is_none() && c.peer_ip == ip)
            .count();
        if unauth_from_ip >= MAX_PENDING_PER_IP
            && let Some(oldest) = clients
                .iter()
                .position(|c| c.session.is_none() && c.peer_ip == ip)
        {
            clients.remove(oldest);
        }
        clients.push(Client::new(rtc, ip));
        clients.len() - 1
    }

    fn accept(&self, creds: &IceCreds, remote_ufrag: &str, local: SocketAddr) -> Option<Rtc> {
        let mut rtc = config(&self.cert, creds.clone()).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local, "udp").ok()?);
        let mut api = rtc.direct_api();
        api.set_ice_controlling(false);
        api.set_remote_ice_credentials(IceCreds {
            ufrag: remote_ufrag.into(),
            pass: "unused-remote-password".into(),
        });
        api.set_remote_fingerprint(Fingerprint {
            hash_func: "sha-256".into(),
            bytes: vec![0; 32],
        });
        api.start_dtls(false).ok()?;
        api.start_sctp(false);
        Some(rtc)
    }

    pub fn run(&self, shared: Arc<Shared>, port: u16) -> io::Result<()> {
        let socket = UdpSocket::bind(("0.0.0.0", port))?;
        let local = SocketAddr::from((self.ip, port));
        let mut creds = Creds::new(&self.fingerprint, &shared);
        let mut clients: Vec<Client> = Vec::new();
        let mut rate_limiter = RateLimiter::new();
        let mut replay = ReplayGuard::new();
        let mut buf = vec![0u8; UDP_BUF];
        loop {
            clients.retain(|c| c.alive());
            let mut wake = Instant::now() + CHECK;
            for c in &mut clients {
                wake = wake.min(c.drive(&socket, &shared));
            }
            socket.set_read_timeout(Some(
                wake.saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))?;
            match socket.recv_from(&mut buf) {
                Ok((n, source)) => {
                    let data = &buf[..n];
                    if let Ok(contents) = data.try_into() {
                        let now = Instant::now();
                        let input = Input::Receive(
                            now,
                            Receive {
                                proto: Protocol::Udp,
                                source,
                                destination: local,
                                contents,
                            },
                        );
                        let known = clients.iter().position(|c| c.rtc.accepts(&input));
                        let index = known.or_else(|| {
                            let ice = creds.current(&shared);
                            let (theirs, trans_id) = Self::verify_stun_request(ice, data)?;
                            if replay.reject(trans_id, now) {
                                return None;
                            }
                            if !Self::can_admit_pending(&clients, source.ip()) {
                                return None;
                            }
                            if !rate_limiter.allow(source.ip(), now) {
                                return None;
                            }
                            let rtc = self.accept(ice, theirs, local)?;
                            if !rtc.accepts(&input) {
                                return None;
                            }
                            replay.record(trans_id, now);
                            Some(Self::push_pending(&mut clients, rtc, source.ip()))
                        });
                        if let Some(c) = index.and_then(|i| clients.get_mut(i)) {
                            c.input(input);
                        }
                    }
                }
                Err(e) if Self::is_transient_recv_error(&e) => {
                    if Self::should_backoff_recv_error(&e) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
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
    peer_ip: IpAddr,
    channel: Option<ChannelId>,
    session: Option<Session>,
    started: Instant,
    heard: Instant,
    checked: Instant,
    partial: Vec<u8>,
    closing: Option<Instant>,
}

impl Client {
    fn new(rtc: Rtc, peer_ip: IpAddr) -> Self {
        let now = Instant::now();
        Client {
            rtc,
            peer_ip,
            channel: None,
            session: None,
            started: now,
            heard: now,
            checked: now,
            partial: Vec::new(),
            closing: None,
        }
    }

    fn alive(&self) -> bool {
        self.rtc.is_alive()
            && self.heard.elapsed() < SILENCE
            && (self.session.is_some()
                || self.closing.is_some()
                || self.started.elapsed() < AUTH_TIME)
            && self
                .closing
                .is_none_or(|t| t.elapsed() < Duration::from_secs(1))
    }

    fn input(&mut self, input: Input) {
        let is_receive = matches!(input, Input::Receive(..));
        match self.rtc.handle_input(input) {
            Ok(()) => {
                if is_receive {
                    self.heard = Instant::now();
                }
            }
            Err(_) => self.rtc.disconnect(),
        }
    }

    fn send(&mut self, text: &str) {
        if let Some(mut channel) = self.channel.and_then(|id| self.rtc.channel(id)) {
            let _ = channel.write(false, text.as_bytes());
        }
    }

    fn message(&mut self, binary: bool, data: &[u8], shared: &Arc<Shared>) {
        let Some(session) = &self.session else {
            let pairing = shared.pairing();
            if !binary
                && data
                    .strip_prefix(b"auth:")
                    .is_some_and(|t| Token::verify(pairing.token.as_bytes(), t))
            {
                let link = if crate::iphone::Hotspot::is_hotspot(self.peer_ip) {
                    Link::Cable
                } else {
                    Link::Wifi
                };
                self.session = Some(Session::new(shared.clone(), link, pairing.generation));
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
            Some(4 | 5)
                if self
                    .partial
                    .len()
                    .saturating_add(data.len().saturating_sub(1))
                    > MAX_FRAME =>
            {
                self.partial.clear();
                return self.rtc.disconnect();
            }
            Some(4) => {
                self.partial.extend_from_slice(&data[1..]);
                false
            }
            Some(5) => {
                self.partial.extend_from_slice(&data[1..]);
                session.binary(&std::mem::take(&mut self.partial))
            }
            _ => {
                self.partial.clear();
                session.binary(data)
            }
        };
        if confirm {
            self.send("k");
        }
    }

    fn drive(&mut self, socket: &UdpSocket, shared: &Arc<Shared>) -> Instant {
        if self.checked.elapsed() >= CHECK {
            self.checked = Instant::now();
            let state = self.session.as_mut().map(|s| match s.end() {
                None => Ok(s.updates()),
                Some(end) => Err(end),
            });
            match state {
                Some(Ok(texts)) => texts.iter().for_each(|t| self.send(t)),
                Some(Err(end)) if self.closing.is_none() => {
                    if end == End::Unpaired {
                        self.send(end.text());
                    }
                    self.send(End::Replaced.text());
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
                    Event::ChannelData(d) => self.message(d.binary, &d.data, shared),
                    Event::ChannelClose(_)
                    | Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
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

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    struct TestEnv {
        server: Server,
        creds: IceCreds,
    }

    impl TestEnv {
        fn new() -> Self {
            let pair = rcgen::generate_simple_self_signed(vec!["akuku".into()]).unwrap();
            let cert = Cert {
                certificate: pair.cert.der().to_vec(),
                private_key: pair.signing_key.serialize_der(),
            };
            let server = Server::new(cert, Ipv4Addr::new(192, 0, 2, 10));
            let creds = Creds::new(&server.fingerprint, &Shared::new(TOKEN.into(), None)).ice;
            Self { server, creds }
        }

        fn build_stun(&self, username: &str, pass: Option<&[u8]>, trans_id: TransId) -> Vec<u8> {
            let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
            let msg = StunMessage::binding_request(username, trans_id, true, 1, 1000, false);
            let mut buf = vec![0u8; 512];
            let len = msg
                .to_bytes(pass, &mut buf, |k, p| hmac.sha1_hmac(k, p))
                .unwrap();
            buf.truncate(len);
            buf
        }
    }

    #[test]
    fn fingerprint_encoding() {
        assert_eq!(base64url(b"Man"), "TWFu");
        assert_eq!(base64url(b"Ma"), "TWE");
        assert_eq!(base64url(&[0xff; 32]).len(), 43);
    }

    #[test]
    fn udp_buf_is_max_datagram() {
        assert_eq!(UDP_BUF, 65535);
    }

    #[test]
    fn transient_recv_errors() {
        for (kind, transient) in [
            (ErrorKind::WouldBlock, true),
            (ErrorKind::TimedOut, true),
            (ErrorKind::Interrupted, true),
            (ErrorKind::ConnectionReset, true),
            (ErrorKind::ConnectionRefused, true),
            (ErrorKind::ConnectionAborted, true),
            (ErrorKind::NotConnected, true),
            (ErrorKind::NetworkUnreachable, true),
            (ErrorKind::HostUnreachable, true),
            (ErrorKind::NetworkDown, true),
            (ErrorKind::PermissionDenied, false),
            (ErrorKind::InvalidInput, false),
        ] {
            assert_eq!(
                Server::is_transient_recv_error(&io::Error::from(kind)),
                transient,
                "{kind:?}"
            );
        }
        let emsgsize = io::Error::from_raw_os_error(10040);
        assert!(Server::is_transient_recv_error(&emsgsize));
        assert!(Server::should_backoff_recv_error(&emsgsize));
        for (kind, backoff) in [
            (ErrorKind::ConnectionReset, true),
            (ErrorKind::WouldBlock, false),
            (ErrorKind::TimedOut, false),
            (ErrorKind::Interrupted, false),
        ] {
            assert_eq!(
                Server::should_backoff_recv_error(&io::Error::from(kind)),
                backoff,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn stun_verify_before_accept() {
        let env = TestEnv::new();
        let tid = TransId::new();
        let username = format!("{}:remote1", env.creds.ufrag);
        let pass = env.creds.pass.as_bytes();
        let valid = env.build_stun(&username, Some(pass), tid);
        assert_eq!(
            Server::verify_stun_request(&env.creds, &valid),
            Some(("remote1", tid))
        );

        let empty_remote = format!("{}:", env.creds.ufrag);
        for (user, key, label) in [
            (
                username.as_str(),
                Some(b"wrong-password".as_slice()),
                "wrong pass",
            ),
            (username.as_str(), None, "no integrity"),
            ("00000000:remote1", Some(pass), "wrong ufrag"),
            (empty_remote.as_str(), Some(pass), "empty remote"),
        ] {
            let pkt = env.build_stun(user, key, tid);
            assert_eq!(
                Server::verify_stun_request(&env.creds, &pkt),
                None,
                "{label}"
            );
        }

        let mut tampered = valid.clone();
        tampered[25] ^= 0xff;
        assert_eq!(Server::verify_stun_request(&env.creds, &tampered), None);

        let hmac = str0m::crypto::from_feature_flags().sha1_hmac_provider;
        let reply =
            StunMessage::binding_reply(tid, SocketAddr::from((Ipv4Addr::new(192, 0, 2, 20), 5000)));
        let mut reply_buf = vec![0u8; 512];
        let rlen = reply
            .to_bytes(Some(pass), &mut reply_buf, |k, p| hmac.sha1_hmac(k, p))
            .unwrap();
        assert_eq!(
            Server::verify_stun_request(&env.creds, &reply_buf[..rlen]),
            None
        );
    }

    #[test]
    fn reset_pairing_refuses_old_stun_credentials() {
        let env = TestEnv::new();
        let shared = Shared::new(TOKEN.into(), None);
        let mut creds = Creds::new(&env.server.fingerprint, &shared);
        let username = format!("{}:remote1", creds.ice.ufrag);
        let signed = |token: &str| {
            env.build_stun(
                &username,
                Some(hex(token.as_bytes()).as_bytes()),
                TransId::new(),
            )
        };
        let verifies = |creds: &mut Creds, token: &str| {
            Server::verify_stun_request(creds.current(&shared), &signed(token)).is_some()
        };
        assert!(verifies(&mut creds, TOKEN));

        let new_token = "fedcba9876543210fedcba9876543210";
        shared.replace_token(new_token.into());
        assert!(!verifies(&mut creds, TOKEN));
        assert!(verifies(&mut creds, new_token));
    }

    #[test]
    fn rate_limiter_per_ip() {
        let mut limiter = RateLimiter::new();
        let ip_a = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        let ip_b = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2));
        let t0 = Instant::now();
        for _ in 0..RATE_LIMIT {
            assert!(limiter.allow(ip_a, t0));
        }
        assert!(!limiter.allow(ip_a, t0));
        assert!(limiter.allow(ip_b, t0));
        assert!(limiter.allow(ip_a, t0 + RATE_WINDOW));

        for i in 0..(MAX_TRACKED_IPS + 20) {
            let ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, (i % 250 + 1) as u8));
            assert!(limiter.allow(ip, t0 + RATE_WINDOW + Duration::from_millis(i as u64)));
        }
        assert!(limiter.hits.len() <= MAX_TRACKED_IPS);
    }

    #[test]
    fn replay_guard_rejects_duplicate_trans_id() {
        let mut guard = ReplayGuard::new();
        let id1 = TransId::new();
        let id2 = TransId::new();
        let t0 = Instant::now();
        // reject() does not consume the transaction ID until record() is called.
        assert!(!guard.reject(id1, t0));
        assert!(!guard.reject(id1, t0));
        guard.record(id1, t0);
        assert!(guard.reject(id1, t0 + Duration::from_secs(1)));
        assert!(!guard.reject(id2, t0 + Duration::from_secs(1)));
        assert!(!guard.reject(id1, t0 + REPLAY_TTL));

        // Full table rejects new IDs rather than evicting unexpired entries before REPLAY_TTL.
        let mut first = None;
        for i in 0..MAX_REPLAY_IDS {
            let id = TransId::new();
            if i == 0 {
                first = Some(id);
            }
            assert!(!guard.reject(id, t0));
            guard.record(id, t0);
        }
        let overflow = TransId::new();
        assert!(guard.reject(overflow, t0 + Duration::from_secs(1)));
        assert!(guard.reject(first.unwrap(), t0 + Duration::from_secs(1)));
        assert!(!guard.reject(overflow, t0 + REPLAY_TTL));
    }

    #[test]
    fn pending_slot_eviction_protects_other_ips() {
        let env = TestEnv::new();
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let ip_a = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));
        let ip_b = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 12));
        let ip_c = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 13));

        let mut clients = Vec::new();
        for i in 0..MAX_PENDING_PER_IP {
            let rtc = env
                .server
                .accept(&env.creds, &format!("a{i}"), local)
                .unwrap();
            Server::push_pending(&mut clients, rtc, ip_a);
        }
        for i in 0..MAX_PENDING_PER_IP {
            let rtc = env
                .server
                .accept(&env.creds, &format!("b{i}"), local)
                .unwrap();
            Server::push_pending(&mut clients, rtc, ip_b);
        }
        assert_eq!(clients.len(), MAX_CLIENTS);
        assert!(!Server::can_admit_pending(&clients, ip_c));
        assert!(Server::can_admit_pending(&clients, ip_a));

        let rtc_extra = env.server.accept(&env.creds, "a_new", local).unwrap();
        Server::push_pending(&mut clients, rtc_extra, ip_a);
        assert_eq!(clients.len(), MAX_CLIENTS);
        assert_eq!(
            clients.iter().filter(|c| c.peer_ip == ip_b).count(),
            MAX_PENDING_PER_IP
        );
        assert_eq!(
            clients.iter().filter(|c| c.peer_ip == ip_a).count(),
            MAX_PENDING_PER_IP
        );
    }

    #[test]
    fn partial_cleared_on_unfragmented_packet() {
        let env = TestEnv::new();
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let shared = Arc::new(Shared::new("test-token-12345678".into(), None));
        let rtc = env.server.accept(&env.creds, "rem1", local).unwrap();
        let mut client = Client::new(rtc, IpAddr::V4(Ipv4Addr::new(192, 0, 2, 20)));
        client.message(false, b"auth:test-token-12345678", &shared);
        assert!(client.session.is_some());

        // Drain initial Reset pushed by Session::new.
        assert!(matches!(
            shared.take(Duration::ZERO),
            Some(crate::shared::Packet::Reset)
        ));

        client.message(true, &[4, 99, 98, 97], &shared);
        assert_eq!(client.partial, vec![99, 98, 97]);

        // Unfragmented packet (type 0..=3) clears partial before handing to session.
        client.message(true, &[0, 1, 2], &shared);
        assert!(client.partial.is_empty());
        assert!(
            matches!(shared.take(Duration::ZERO), Some(crate::shared::Packet::Jpeg(d)) if d == vec![1, 2])
        );

        // Subsequent fragmented frame must not include stale bytes from before.
        client.message(true, &[4, 0, 10], &shared);
        client.message(true, &[5, 20, 30], &shared);
        assert!(client.partial.is_empty());
        assert!(
            matches!(shared.take(Duration::ZERO), Some(crate::shared::Packet::Jpeg(d)) if d == vec![10, 20, 30])
        );

        // Overflow clears partial and disconnects the client.
        client.partial = vec![0u8; MAX_FRAME];
        client.message(true, &[4, 1], &shared);
        assert!(client.partial.is_empty());
        assert!(!client.rtc.is_alive());
    }

    #[test]
    fn client_auth_constant_time() {
        let env = TestEnv::new();
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let shared = Arc::new(Shared::new("0123456789abcdef0123456789abcdef".into(), None));

        for (rem, octet, binary, payload, want_ok) in [
            (
                "rem1",
                21,
                false,
                b"auth:0123456789abcdef0123456789abcdee".as_slice(),
                false,
            ),
            (
                "rem2",
                22,
                true,
                b"auth:0123456789abcdef0123456789abcdef",
                false,
            ),
            (
                "rem3",
                23,
                false,
                b"auth:0123456789abcdef0123456789abcdef",
                true,
            ),
        ] {
            let mut client = Client::new(
                env.server.accept(&env.creds, rem, local).unwrap(),
                IpAddr::V4(Ipv4Addr::new(192, 0, 2, octet)),
            );
            client.message(binary, payload, &shared);
            assert_eq!(client.session.is_some(), want_ok, "{rem}");
            assert_eq!(client.rtc.is_alive(), want_ok, "{rem}");
        }
    }

    #[test]
    #[ignore]
    fn live_session() {
        let ip: Ipv4Addr = std::env::var("AKUKU_IP")
            .expect("AKUKU_IP")
            .parse()
            .unwrap();
        let pair = rcgen::generate_simple_self_signed(vec!["akuku".into()]).unwrap();
        let cert = Cert {
            certificate: pair.cert.der().to_vec(),
            private_key: pair.signing_key.serialize_der(),
        };
        let server = Server::new(cert, ip);
        let shared = Arc::new(Shared::new(TOKEN.into(), None));
        let link = PageLink::Direct {
            ip,
            port: 18443,
            fingerprint: base64url(&server.fingerprint),
        };
        let fragment = link.url(TOKEN);
        println!(
            "ADDRESS http://localhost:18080/#{}",
            fragment.split_once('#').unwrap().1
        );
        if std::env::var_os("AKUKU_1080").is_some() {
            shared.set_size((1920, 1080));
        }
        let (s, o) = (shared.clone(), shared.clone());
        std::thread::spawn(move || server.run(s, 18443).unwrap());
        std::thread::spawn(move || {
            crate::output::run(o, Some("/nonexistent".into()), Box::new(|| {}))
        });
        let page = std::net::TcpListener::bind("127.0.0.1:18080").unwrap();
        std::thread::spawn(move || {
            for mut c in page.incoming().flatten() {
                let _ = c.read(&mut [0; 2048]);
                let body = include_str!("phone.html");
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        for i in 0..25 {
            std::thread::sleep(Duration::from_secs(1));
            println!(
                "{i}s {:?} {} fps {:?}",
                shared.link(),
                shared.fps(),
                shared.camera()
            );
        }
    }
}
