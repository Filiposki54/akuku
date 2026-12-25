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
const PENDING_GRACE: Duration = Duration::from_secs(2);
const SILENCE: Duration = Duration::from_secs(8);
const CHECK: Duration = Duration::from_millis(150);
const RATE_LIMIT: usize = 6;
const RATE_WINDOW: Duration = Duration::from_secs(10);
const MAX_TRACKED_IPS: usize = 64;
const REPLAY_TTL: Duration = Duration::from_secs(60);
const MAX_REPLAY_IDS: usize = 512;
const MAX_REPLAY_UFRAGS: usize = 512;

pub struct Cert {
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
}

pub struct Server {
    cert: Cert,
    /// Only names the local candidate. The socket takes every address, and phones use the one in
    /// their link, so it does not follow the network.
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
    ufrags: VecDeque<String>,
}

impl ReplayGuard {
    fn new() -> Self {
        Self {
            seen: VecDeque::new(),
            ufrags: VecDeque::new(),
        }
    }

    fn clear(&mut self) {
        self.seen.clear();
        self.ufrags.clear();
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

    fn reject(&mut self, id: TransId, ufrag: &str, now: Instant) -> bool {
        self.prune(now);
        if !ufrag.is_empty() && self.ufrags.iter().any(|existing| existing == ufrag) {
            return true;
        }
        self.seen.iter().any(|&(existing, _)| existing == id) || self.seen.len() >= MAX_REPLAY_IDS
    }

    fn record(&mut self, id: TransId, ufrag: &str, now: Instant) {
        self.prune(now);
        if self.seen.len() < MAX_REPLAY_IDS
            && !self.seen.iter().any(|&(existing, _)| existing == id)
        {
            self.seen.push_back((id, now));
        }
        if !ufrag.is_empty() && !self.ufrags.iter().any(|existing| existing == ufrag) {
            if self.ufrags.len() >= MAX_REPLAY_UFRAGS {
                self.ufrags.pop_front();
            }
            self.ufrags.push_back(ufrag.to_string());
        }
    }
}

struct Peers {
    creds: Creds,
    clients: Vec<Client>,
    rate_limiter: RateLimiter,
    replay: ReplayGuard,
}

impl Peers {
    fn new(fingerprint: &[u8], shared: &Shared) -> Self {
        Self {
            creds: Creds::new(fingerprint, shared),
            clients: Vec::new(),
            rate_limiter: RateLimiter::new(),
            replay: ReplayGuard::new(),
        }
    }

    fn admission_slot(&self, ip: IpAddr, now: Instant) -> Option<Option<usize>> {
        let unauth_from_ip = self
            .clients
            .iter()
            .filter(|c| c.session.is_none() && c.peer_ip == ip)
            .count();
        if unauth_from_ip >= MAX_PENDING_PER_IP {
            return self
                .clients
                .iter()
                .enumerate()
                .filter(|(_, c)| c.session.is_none() && c.peer_ip == ip && !c.rtc.is_connected())
                .min_by_key(|(_, c)| c.started)
                .map(|(i, _)| Some(i));
        }
        let unauth_total = self.clients.iter().filter(|c| c.session.is_none()).count();
        if unauth_total < MAX_CLIENTS && self.clients.len() < MAX_CLIENTS * 2 {
            return Some(None);
        }
        self.clients
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.session.is_none()
                    && !c.rtc.is_connected()
                    && now.saturating_duration_since(c.started) >= PENDING_GRACE
            })
            .min_by_key(|(_, c)| c.started)
            .map(|(i, _)| Some(i))
    }

    fn push_pending(
        &mut self,
        rtc: Rtc,
        remote_ufrag: &str,
        ip: IpAddr,
        now: Instant,
    ) -> Option<usize> {
        let evict = self.admission_slot(ip, now)?;
        if let Some(oldest) = evict {
            self.clients.remove(oldest);
        }
        self.clients
            .push(Client::new(rtc, remote_ufrag.into(), ip, now));
        Some(self.clients.len() - 1)
    }

    fn receive(
        &mut self,
        server: &Server,
        shared: &Shared,
        local: SocketAddr,
        source: SocketAddr,
        data: &[u8],
        now: Instant,
    ) -> bool {
        let Ok(contents) = data.try_into() else {
            return false;
        };
        let input = Input::Receive(
            now,
            Receive {
                proto: Protocol::Udp,
                source,
                destination: local,
                contents,
            },
        );
        // STUN Binding Requests start with 0x00; check their remote ufrag so a fresh
        // reconnect reusing a nominated source address is not swallowed by an older client.
        let stun_ufrag = (data.first() == Some(&0))
            .then(|| StunMessage::parse(data).ok())
            .flatten()
            .filter(|m| m.is_binding_request())
            .and_then(|m| m.username().and_then(|u| u.split_once(':')).map(|(_, t)| t));
        // Use rposition so a fresh reconnect reusing a nominated source address receives
        // its subsequent DTLS packets instead of the older client at the front.
        if let Some(idx) = self
            .clients
            .iter()
            .rposition(|c| c.rtc.accepts(&input) && stun_ufrag.is_none_or(|u| c.remote_ufrag == u))
        {
            self.clients[idx].input(input);
            return true;
        }
        let prev_gen = self.creds.generation;
        let _ = self.creds.current(shared);
        if self.creds.generation != prev_gen {
            self.replay.clear();
        }
        let ice = &self.creds.ice;
        let Some((theirs, trans_id)) = Server::verify_stun_request(ice, data) else {
            return false;
        };
        if self.replay.reject(trans_id, theirs, now) {
            return false;
        }
        if self.admission_slot(source.ip(), now).is_none() {
            return false;
        }
        if !self.rate_limiter.allow(source.ip(), now) {
            return false;
        }
        let Some(rtc) = server.accept(ice, theirs, local, now) else {
            return false;
        };
        if !rtc.accepts(&input) {
            return false;
        }
        self.replay.record(trans_id, theirs, now);
        let Some(idx) = self.push_pending(rtc, theirs, source.ip(), now) else {
            return false;
        };
        self.clients[idx].input(input);
        true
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

    fn accept(
        &self,
        creds: &IceCreds,
        remote_ufrag: &str,
        local: SocketAddr,
        now: Instant,
    ) -> Option<Rtc> {
        let mut rtc = config(&self.cert, creds.clone()).build(now);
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
        let mut peers = Peers::new(&self.fingerprint, &shared);
        let mut buf = vec![0u8; UDP_BUF];
        loop {
            let now = Instant::now();
            peers.clients.retain(|c| c.alive(now));
            let mut wake = now + CHECK;
            for c in &mut peers.clients {
                wake = wake.min(c.drive(&socket, &shared));
            }
            socket.set_read_timeout(Some(
                wake.saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))?;
            match socket.recv_from(&mut buf) {
                Ok((n, source)) => {
                    peers.receive(self, &shared, local, source, &buf[..n], Instant::now());
                }
                Err(e) if Self::is_transient_recv_error(&e) => {
                    if Self::should_backoff_recv_error(&e) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                Err(e) => return Err(e),
            }
            let now = Instant::now();
            for c in &mut peers.clients {
                c.input(Input::Timeout(now));
            }
        }
    }
}

struct Client {
    rtc: Rtc,
    remote_ufrag: String,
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
    fn new(rtc: Rtc, remote_ufrag: String, peer_ip: IpAddr, now: Instant) -> Self {
        Client {
            rtc,
            remote_ufrag,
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

    fn alive(&self, now: Instant) -> bool {
        self.rtc.is_alive()
            && now.saturating_duration_since(self.heard) < SILENCE
            && (self.session.is_some()
                || self.closing.is_some()
                || now.saturating_duration_since(self.started) < AUTH_TIME)
            && self
                .closing
                .is_none_or(|t| now.saturating_duration_since(t) < Duration::from_secs(1))
    }

    fn input(&mut self, input: Input) {
        let received_at = match input {
            Input::Receive(now, _) => Some(now),
            Input::Timeout(_) => None,
        };
        match self.rtc.handle_input(input) {
            Ok(()) => {
                if let Some(now) = received_at {
                    self.heard = now;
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

        fn connect_dtls(
            &self,
            peers: &mut Peers,
            shared: &Shared,
            local: SocketAddr,
            remote: SocketAddr,
            now: Instant,
        ) -> (usize, String, Instant) {
            let mut client = RtcConfig::new()
                .set_fingerprint_verification(false)
                .build(now);
            let remote_ufrag = client.direct_api().local_ice_credentials().ufrag;
            client
                .add_local_candidate(Candidate::host(remote, "udp").unwrap())
                .unwrap();
            client.add_remote_candidate(Candidate::host(local, "udp").unwrap());
            {
                let mut api = client.direct_api();
                api.set_ice_controlling(true);
                api.set_remote_ice_credentials(self.creds.clone());
                api.set_remote_fingerprint(Fingerprint {
                    hash_func: "sha-256".into(),
                    bytes: self.server.fingerprint.clone(),
                });
                api.start_dtls(true).unwrap();
                api.start_sctp(true);
            }
            let mut t = now;
            for _ in 0..64 {
                while let Ok(out) = client.poll_output() {
                    match out {
                        Output::Transmit(tx) => {
                            peers.receive(&self.server, shared, local, tx.source, &tx.contents, t);
                        }
                        Output::Event(_) => {}
                        Output::Timeout(_) => break,
                    }
                }
                if let Some(idx) = peers
                    .clients
                    .iter()
                    .position(|c| c.remote_ufrag == remote_ufrag)
                {
                    while let Ok(out) = peers.clients[idx].rtc.poll_output() {
                        match out {
                            Output::Transmit(tx) => {
                                let contents = (&*tx.contents).try_into().unwrap();
                                client
                                    .handle_input(Input::Receive(
                                        t,
                                        Receive {
                                            proto: Protocol::Udp,
                                            source: tx.source,
                                            destination: tx.destination,
                                            contents,
                                        },
                                    ))
                                    .unwrap();
                            }
                            Output::Event(_) => {}
                            Output::Timeout(_) => break,
                        }
                    }
                    if peers.clients[idx].rtc.is_connected() {
                        return (idx, remote_ufrag, t);
                    }
                }
                t += Duration::from_millis(10);
                client.handle_input(Input::Timeout(t)).unwrap();
                if let Some(srv) = peers
                    .clients
                    .iter_mut()
                    .find(|c| c.remote_ufrag == remote_ufrag)
                {
                    srv.input(Input::Timeout(t));
                }
            }
            panic!("DTLS handshake did not complete");
        }

        fn drain_stun_reply(client: &mut Client, expected: TransId) -> bool {
            let mut matched = false;
            while let Ok(out) = client.rtc.poll_output() {
                match out {
                    Output::Transmit(tx) => {
                        if let Ok(msg) = StunMessage::parse(&tx.contents)
                            && !msg.is_binding_request()
                            && msg.trans_id() == expected
                        {
                            matched = true;
                        }
                    }
                    Output::Event(_) => {}
                    Output::Timeout(_) => break,
                }
            }
            matched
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
        assert!(!guard.reject(id1, "", t0));
        assert!(!guard.reject(id1, "", t0));
        guard.record(id1, "", t0);
        assert!(guard.reject(id1, "", t0 + Duration::from_secs(1)));
        assert!(!guard.reject(id2, "", t0 + Duration::from_secs(1)));
        assert!(!guard.reject(id1, "", t0 + REPLAY_TTL));

        // Full table rejects new IDs rather than evicting unexpired entries before REPLAY_TTL.
        let mut first = None;
        for i in 0..MAX_REPLAY_IDS {
            let id = TransId::new();
            if i == 0 {
                first = Some(id);
            }
            assert!(!guard.reject(id, "", t0));
            guard.record(id, "", t0);
        }
        let overflow = TransId::new();
        assert!(guard.reject(overflow, "", t0 + Duration::from_secs(1)));
        assert!(guard.reject(first.unwrap(), "", t0 + Duration::from_secs(1)));
        assert!(!guard.reject(overflow, "", t0 + REPLAY_TTL));
    }

    #[test]
    fn pending_slot_eviction_protects_other_ips() {
        let env = TestEnv::new();
        let shared = Shared::new(TOKEN.into(), None);
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let ip_a = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));
        let ip_b = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 12));
        let ip_c = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 13));
        let t0 = Instant::now();

        let mut peers = Peers::new(&env.server.fingerprint, &shared);
        for i in 0..MAX_PENDING_PER_IP {
            let ufrag = format!("a{i}");
            let rtc = env.server.accept(&env.creds, &ufrag, local, t0).unwrap();
            assert!(peers.push_pending(rtc, &ufrag, ip_a, t0).is_some());
        }
        for i in 0..MAX_PENDING_PER_IP {
            let ufrag = format!("b{i}");
            let rtc = env.server.accept(&env.creds, &ufrag, local, t0).unwrap();
            assert!(peers.push_pending(rtc, &ufrag, ip_b, t0).is_some());
        }
        assert_eq!(peers.clients.len(), MAX_CLIENTS);
        assert!(peers.admission_slot(ip_c, t0).is_none());
        assert!(peers.admission_slot(ip_a, t0).is_some());

        let rtc_extra = env.server.accept(&env.creds, "a_new", local, t0).unwrap();
        assert!(peers.push_pending(rtc_extra, "a_new", ip_a, t0).is_some());
        assert_eq!(peers.clients.len(), MAX_CLIENTS);
        assert_eq!(
            peers.clients.iter().filter(|c| c.peer_ip == ip_b).count(),
            MAX_PENDING_PER_IP
        );
        assert_eq!(
            peers.clients.iter().filter(|c| c.peer_ip == ip_a).count(),
            MAX_PENDING_PER_IP
        );
    }

    #[test]
    fn known_session_stun_replay_rejected_for_new_clients() {
        let env = TestEnv::new();
        let shared = Shared::new(TOKEN.into(), None);
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let phone = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 50), 50000));
        let spoof_a = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 101), 40001));
        let spoof_b = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 102), 40002));
        let mut peers = Peers::new(&env.server.fingerprint, &shared);
        let t0 = Instant::now();
        let pass = env.creds.pass.as_bytes();

        // Establish a real ICE + DTLS session for the phone.
        let (idx, ufrag1, t) = env.connect_dtls(&mut peers, &shared, local, phone, t0);
        assert_eq!(peers.clients.len(), 1);
        assert!(peers.clients[idx].rtc.is_connected());

        let user1 = format!("{}:{ufrag1}", env.creds.ufrag);
        let consent_id = TransId::new();
        let consent_pkt = env.build_stun(&user1, Some(pass), consent_id);

        // Consent freshness STUN and retransmission on the active session produce real ICE replies.
        assert!(peers.receive(
            &env.server,
            &shared,
            local,
            phone,
            &consent_pkt,
            t + Duration::from_secs(1),
        ));
        assert!(TestEnv::drain_stun_reply(
            &mut peers.clients[idx],
            consent_id
        ));
        assert!(peers.receive(
            &env.server,
            &shared,
            local,
            phone,
            &consent_pkt,
            t + Duration::from_millis(1200),
        ));
        assert!(TestEnv::drain_stun_reply(
            &mut peers.clients[idx],
            consent_id
        ));

        // High-volume consent checks on an active session must NOT exhaust the global replay table.
        for i in 0..(MAX_REPLAY_IDS + 20) {
            let tid = TransId::new();
            let pkt = env.build_stun(&user1, Some(pass), tid);
            assert!(peers.receive(
                &env.server,
                &shared,
                local,
                phone,
                &pkt,
                t + Duration::from_secs(2) + Duration::from_millis(i as u64),
            ));
            let _ = TestEnv::drain_stun_reply(&mut peers.clients[idx], tid);
        }

        // A fresh reconnect reusing the exact same nominated SocketAddr while the old client
        // is still present must NOT be swallowed or stalled during ICE or DTLS.
        let (reuse_idx, _, t) = env.connect_dtls(
            &mut peers,
            &shared,
            local,
            phone,
            t + Duration::from_secs(4),
        );
        assert_eq!(peers.clients.len(), 2);
        assert_eq!(reuse_idx, 1);
        assert!(peers.clients[reuse_idx].rtc.is_connected());

        // After sessions disconnect, replaying the captured consent STUN from a spoofed IP
        // must NOT spawn a new pending client, either before or after REPLAY_TTL.
        peers.clients.clear();
        assert!(!peers.receive(
            &env.server,
            &shared,
            local,
            spoof_a,
            &consent_pkt,
            t + Duration::from_secs(6),
        ));
        assert!(peers.clients.is_empty());

        let after_ttl = t + REPLAY_TTL + Duration::from_secs(10);
        assert!(!peers.receive(
            &env.server,
            &shared,
            local,
            spoof_b,
            &consent_pkt,
            after_ttl,
        ));
        assert!(peers.clients.is_empty());

        // A legitimate reconnect with a fresh RTCPeerConnection (new ufrag + TransId) succeeds.
        let fresh_tid = TransId::new();
        let fresh_pkt = env.build_stun(
            &format!("{}:phone2", env.creds.ufrag),
            Some(pass),
            fresh_tid,
        );
        assert!(peers.receive(
            &env.server,
            &shared,
            local,
            phone,
            &fresh_pkt,
            after_ttl + Duration::from_secs(1),
        ));
        assert_eq!(peers.clients.len(), 1);
        assert!(TestEnv::drain_stun_reply(&mut peers.clients[0], fresh_tid));
    }

    #[test]
    fn stale_unverified_pending_clients_evicted_for_new_peer() {
        let env = TestEnv::new();
        let shared = Shared::new(TOKEN.into(), None);
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let mut peers = Peers::new(&env.server.fingerprint, &shared);
        let pass = env.creds.pass.as_bytes();
        let t0 = Instant::now();

        // First slot completes a real DTLS handshake (peer proved IP reachability).
        let reachable_peer = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 40), 41000));
        let (_, _, t) = env.connect_dtls(&mut peers, &shared, local, reachable_peer, t0);
        assert_eq!(peers.clients.len(), 1);
        assert!(peers.clients[0].rtc.is_connected());

        // Remaining MAX_CLIENTS - 1 slots are filled by spoofed-IP STUN-only peers.
        for i in 1..MAX_CLIENTS {
            let spoof = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 100 + i as u8), 42000));
            let user = format!("{}:spoof{i}", env.creds.ufrag);
            let pkt = env.build_stun(&user, Some(pass), TransId::new());
            let ts = t + Duration::from_millis(i as u64 * 10);
            assert!(peers.receive(&env.server, &shared, local, spoof, &pkt, ts));
        }
        assert_eq!(peers.clients.len(), MAX_CLIENTS);

        // Before PENDING_GRACE, a new IP is still refused to protect in-flight handshakes.
        let legit = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 50), 50000));
        let legit_pkt = env.build_stun(
            &format!("{}:legit1", env.creds.ufrag),
            Some(pass),
            TransId::new(),
        );
        assert!(!peers.receive(
            &env.server,
            &shared,
            local,
            legit,
            &legit_pkt,
            t + PENDING_GRACE - Duration::from_millis(100),
        ));

        // Once PENDING_GRACE elapses, the oldest unprogressed spoofed slot is evicted
        // while the reachable DTLS-connected pending peer is preserved.
        let after_grace = t + PENDING_GRACE + Duration::from_millis(100);
        assert!(peers.receive(&env.server, &shared, local, legit, &legit_pkt, after_grace));
        assert_eq!(peers.clients.len(), MAX_CLIENTS);
        assert!(
            peers
                .clients
                .iter()
                .any(|c| c.peer_ip == reachable_peer.ip() && c.rtc.is_connected()),
            "DTLS-connected pending peer must not be evicted across IPs"
        );
        assert!(peers.clients.iter().any(|c| c.peer_ip == legit.ip()));
        assert!(
            !peers
                .clients
                .iter()
                .any(|c| c.peer_ip == IpAddr::V4(Ipv4Addr::new(192, 0, 2, 101))),
            "oldest unprogressed spoofed slot should be evicted"
        );

        // Same-IP eviction at MAX_PENDING_PER_IP also protects DTLS-connected peers:
        // two DTLS-connected pending clients from one IP must not be evicted by a 3rd attempt.
        let mut same_ip_peers = Peers::new(&env.server.fingerprint, &shared);
        let peer_ip = Ipv4Addr::new(192, 0, 2, 60);
        let (_, _, t1) = env.connect_dtls(
            &mut same_ip_peers,
            &shared,
            local,
            SocketAddr::from((peer_ip, 51001)),
            after_grace,
        );
        let (_, _, t2) = env.connect_dtls(
            &mut same_ip_peers,
            &shared,
            local,
            SocketAddr::from((peer_ip, 51002)),
            t1 + Duration::from_millis(10),
        );
        assert_eq!(same_ip_peers.clients.len(), MAX_PENDING_PER_IP);
        assert!(same_ip_peers.clients.iter().all(|c| c.rtc.is_connected()));
        let extra = env.build_stun(
            &format!("{}:same3", env.creds.ufrag),
            Some(pass),
            TransId::new(),
        );
        assert!(!same_ip_peers.receive(
            &env.server,
            &shared,
            local,
            SocketAddr::from((peer_ip, 51003)),
            &extra,
            t2 + PENDING_GRACE + Duration::from_secs(1),
        ));
        assert_eq!(same_ip_peers.clients.len(), MAX_PENDING_PER_IP);
    }

    #[test]
    fn partial_cleared_on_unfragmented_packet() {
        let env = TestEnv::new();
        let local = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 10), 8443));
        let shared = Arc::new(Shared::new("test-token-12345678".into(), None));
        let now = Instant::now();
        let rtc = env.server.accept(&env.creds, "rem1", local, now).unwrap();
        let mut client = Client::new(
            rtc,
            "rem1".into(),
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 20)),
            now,
        );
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
            let now = Instant::now();
            let mut client = Client::new(
                env.server.accept(&env.creds, rem, local, now).unwrap(),
                rem.into(),
                IpAddr::V4(Ipv4Addr::new(192, 0, 2, octet)),
                now,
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
