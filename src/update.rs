//! Startup and on-demand checks for a newer Akuku release, plus in-app updates.
//!
//! Version checks ask github.com where `releases/latest` redirects and read the tag
//! from the `Location` header: one HEAD request with no cookies, no account and no
//! data about the computer. When the user clicks Update, Akuku downloads the release
//! asset and its `.sha256` checksum over HTTPS (only from GitHub's release hosts),
//! verifies the SHA-256 digest before running anything, and launches the installer
//! (Windows) or atomically exchanges `~/.local/share/akuku` and restarts in place
//! (Linux). Other installs open the GitHub release page in the browser.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;

use crate::crypto::Crypto;
use crate::shared::Shared;

/// Callback invoked whenever `UpdateState` changes so the window and tray redraw immediately.
pub type Notify = Arc<dyn Fn() + Send + Sync>;
/// Callback invoked when the update is ready to take over and Akuku should exit cleanly.
pub type Quit = Arc<dyn Fn() + Send + Sync>;

/// A `MAJOR.MINOR.PATCH` release version. Akuku tags releases `vX.Y.Z` and never
/// publishes pre-releases as the latest release, so anything else does not parse.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

impl Version {
    /// Parses a version or a release tag such as `v0.5.1`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut parts = text.strip_prefix(['v', 'V']).unwrap_or(text).split('.');
        let mut number = || {
            let part = parts.next()?;
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = Version(number()?, number()?, number()?);
        parts.next().is_none().then_some(version)
    }

    /// The version of this build.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("CARGO_PKG_VERSION is X.Y.Z")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// What the user can click on the desktop update banner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BannerAction {
    Install(Version),
    Check,
    Dismiss,
}

/// Everything the window needs to draw the update banner and handle clicks on it.
#[derive(Clone, Debug, PartialEq)]
pub struct BannerView {
    pub text: String,
    pub button: Option<(&'static str, BannerAction)>,
    pub dismiss: bool,
    pub progress: Option<f32>,
    pub alarm: bool,
}

/// Lifecycle of checking for, downloading and applying an Akuku release.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Version),
    Downloading {
        version: Version,
        done: u64,
        total: Option<u64>,
    },
    Installing(Version),
    Failed {
        version: Option<Version>,
        reason: String,
    },
}

impl UpdateState {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing(_)
        )
    }

    /// The banner to draw in the idle window, if any.
    pub fn banner(
        &self,
        can_self_update: bool,
        text: &'static crate::i18n::Text,
    ) -> Option<BannerView> {
        match self {
            Self::Idle => None,
            Self::Checking => Some(BannerView {
                text: text.banner_checking.into(),
                button: None,
                dismiss: false,
                progress: None,
                alarm: false,
            }),
            Self::UpToDate => Some(BannerView {
                text: text.banner_up_to_date(env!("CARGO_PKG_VERSION")),
                button: Some((text.banner_ok, BannerAction::Dismiss)),
                dismiss: false,
                progress: None,
                alarm: false,
            }),
            Self::Available(v) => Some(BannerView {
                text: text.banner_available(v),
                button: Some((
                    if can_self_update {
                        text.banner_update
                    } else {
                        text.banner_download
                    },
                    BannerAction::Install(v.clone()),
                )),
                dismiss: false,
                progress: None,
                alarm: false,
            }),
            Self::Downloading {
                version,
                done,
                total,
            } => {
                let (msg, progress) = match *total {
                    Some(t) if t > 0 => {
                        let pct = (done.saturating_mul(100) / t).min(100);
                        (
                            text.banner_downloading_pct(version, pct),
                            Some((*done as f32 / t as f32).clamp(0.0, 1.0)),
                        )
                    }
                    _ => (
                        text.banner_downloading_mb(version, *done as f64 / 1_048_576.0),
                        None,
                    ),
                };
                Some(BannerView {
                    text: msg,
                    button: None,
                    dismiss: false,
                    progress,
                    alarm: false,
                })
            }
            Self::Installing(v) => Some(BannerView {
                text: text.banner_installing(v),
                button: None,
                dismiss: false,
                progress: Some(1.0),
                alarm: false,
            }),
            Self::Failed { version, reason } => {
                let action = match version {
                    Some(v) => BannerAction::Install(v.clone()),
                    None => BannerAction::Check,
                };
                Some(BannerView {
                    text: text.banner_failed(reason),
                    button: Some((text.banner_retry, action)),
                    dismiss: true,
                    progress: None,
                    alarm: true,
                })
            }
        }
    }

    /// Label and enabled flag for the tray menu's update entry.
    pub fn tray_item(&self, text: &crate::i18n::Text) -> (String, bool) {
        match self {
            Self::Idle | Self::UpToDate | Self::Failed { version: None, .. } => {
                (text.tray_check_update.into(), true)
            }
            Self::Checking => (text.tray_checking_updates.into(), false),
            Self::Available(v) => (text.tray_update_to(v), true),
            Self::Downloading {
                version,
                done,
                total,
            } => {
                let label = match *total {
                    Some(t) if t > 0 => {
                        let pct = (done.saturating_mul(100) / t).min(100);
                        text.tray_downloading_pct(version, pct)
                    }
                    _ => text.tray_downloading(version),
                };
                (label, false)
            }
            Self::Installing(v) => (text.tray_installing(v), false),
            Self::Failed {
                version: Some(v), ..
            } => (text.tray_retry_update(v), true),
        }
    }
}

/// The release check: whether it runs, the request, and the hint it prints.
pub struct UpdateCheck;

impl UpdateCheck {
    const HOST: &str = "github.com";
    const PATH: &str = "/Filiposki54/akuku/releases/latest";
    const TAG_PREFIX: &str = "https://github.com/Filiposki54/akuku/releases/tag/";
    const TIMEOUT: Duration = Duration::from_secs(5);
    const MAX_HEAD: usize = 32 << 10;
    pub const ENV: &str = "AKUKU_NO_UPDATE_CHECK";

    /// True when `AKUKU_NO_UPDATE_CHECK` is set to anything other than empty or `0`.
    pub fn disabled_by_env() -> bool {
        std::env::var_os(Self::ENV).is_some_and(|v| !v.is_empty() && v != "0")
    }

    /// Silent startup check. When a newer release exists it prints a hint and
    /// stores the version in `shared` for the window and tray.
    pub fn spawn(shared: Arc<Shared>, notify: Option<Notify>) {
        let check = move || {
            let Some(latest) = Self::latest() else { return };
            if latest > Version::current() {
                println!("{}", Self::hint(&latest));
                shared.set_update_available(latest);
                if let Some(notify) = notify {
                    notify();
                }
            }
        };
        let _ = thread::Builder::new()
            .name("update-check".into())
            .spawn(check);
    }

    /// User-triggered check from the tray menu or Retry button. Reports up-to-date
    /// and error states back to the UI.
    pub fn spawn_manual(shared: Arc<Shared>, notify: Notify) {
        if !shared.begin_update_check() {
            return;
        }
        notify();
        let err_shared = shared.clone();
        let err_notify = notify.clone();
        let check = move || {
            let next = match Self::latest_result() {
                Ok(latest) if latest > Version::current() => {
                    println!("{}", Self::hint(&latest));
                    UpdateState::Available(latest)
                }
                Ok(_) => UpdateState::UpToDate,
                Err(reason) => UpdateState::Failed {
                    version: None,
                    reason,
                },
            };
            shared.set_update_state(next);
            notify();
        };
        if thread::Builder::new()
            .name("update-check".into())
            .spawn(check)
            .is_err()
        {
            err_shared.set_update_state(UpdateState::Failed {
                version: None,
                reason: "could not start update check".into(),
            });
            err_notify();
        }
    }

    /// The one-line hint for the terminal.
    pub fn hint(latest: &Version) -> String {
        let current = env!("CARGO_PKG_VERSION");
        let how = if cfg!(windows) {
            "download https://github.com/Filiposki54/akuku/releases/latest/download/AkukuSetup.exe"
        } else if cfg!(target_os = "linux") {
            "run: curl -fsSL https://filiposki54.github.io/akuku/install.sh | sh"
        } else {
            "see https://github.com/Filiposki54/akuku/releases/latest"
        };
        format!("Update: Akuku {latest} is available (you have {current}). To update, {how}")
    }

    fn latest() -> Option<Version> {
        Self::latest_result().ok()
    }

    fn latest_result() -> Result<Version, String> {
        let head = Self::request().map_err(|_| "could not reach github.com".to_string())?;
        let tag = Self::tag_from_response(&head)
            .ok_or_else(|| "could not read latest release".to_string())?;
        Version::parse(tag).ok_or_else(|| "unexpected release version".to_string())
    }

    fn request() -> io::Result<String> {
        let deadline = Instant::now() + Self::TIMEOUT;
        let left = || {
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1))
        };
        let mut tls = HttpsClient::connect(Self::HOST, left())?;
        let request = format!(
            "HEAD {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: akuku/{}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            Self::PATH,
            Self::HOST,
            env!("CARGO_PKG_VERSION"),
        );
        tls.write_all(request.as_bytes())?;
        tls.flush()?;

        let mut head = Vec::new();
        let mut chunk = [0u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            if head.len() > Self::MAX_HEAD || Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            tls.sock.set_read_timeout(Some(left()))?;
            match tls.read(&mut chunk)? {
                0 => break,
                n => head.extend_from_slice(&chunk[..n]),
            }
        }
        Ok(String::from_utf8_lossy(&head).into_owned())
    }

    /// The release tag from a redirect to `…/releases/tag/<tag>`.
    fn tag_from_response(head: &str) -> Option<&str> {
        let mut lines = head.split("\r\n");
        let status: u16 = lines.next()?.split_whitespace().nth(1)?.parse().ok()?;
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return None;
        }
        let location = lines.take_while(|l| !l.is_empty()).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("location")
                .then(|| value.trim())
        })?;
        let tag = location.strip_prefix(Self::TAG_PREFIX)?;
        (!tag.is_empty() && !tag.contains(['/', '?', '#'])).then_some(tag)
    }
}

/// Minimal TLS connection builder shared by version checks and asset downloads.
struct HttpsClient;

impl HttpsClient {
    fn connect(
        host: &str,
        timeout: Duration,
    ) -> io::Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
        let deadline = Instant::now() + timeout;
        let left = || {
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1))
        };
        let addrs = (host, 443).to_socket_addrs()?;
        let mut tcp = Err(io::ErrorKind::NotFound.into());
        for addr in addrs {
            tcp = TcpStream::connect_timeout(&addr, left());
            if tcp.is_ok() || Instant::now() >= deadline {
                break;
            }
        }
        let tcp = tcp?;
        tcp.set_read_timeout(Some(left()))?;
        tcp.set_write_timeout(Some(left()))?;

        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(Crypto::provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let name = ServerName::try_from(host.to_string()).map_err(io::Error::other)?;
        let conn =
            rustls::ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
        Ok(rustls::StreamOwned::new(conn, tcp))
    }
}

/// HTTPS asset download, HTTP/1.1 body decoding, and SHA-256 verification.
#[cfg_attr(
    not(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        test
    )),
    allow(dead_code, reason = "downloads run on Windows and Linux x86_64")
)]
mod download {
    use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::HttpsClient;
    use crate::crypto::Crypto;

    const MAX_REDIRECTS: usize = 5;
    const MAX_HEAD: usize = 32 << 10;

    /// Exact GitHub hosts that serve release pages and release asset downloads.
    const ALLOWED_HOSTS: &[&str] = &[
        "github.com",
        "objects.githubusercontent.com",
        "release-assets.githubusercontent.com",
        "github-releases.githubusercontent.com",
    ];

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct HttpsUrl {
        pub host: String,
        pub path: String,
    }

    pub(super) struct Transfer;

    impl Transfer {
        pub(super) fn is_allowed_host(host: &str) -> bool {
            ALLOWED_HOSTS
                .iter()
                .any(|allowed| host.eq_ignore_ascii_case(allowed))
        }

        pub(super) fn parse_url(url: &str) -> Result<HttpsUrl, String> {
            let rest = url
                .strip_prefix("https://")
                .ok_or_else(|| "redirect left HTTPS".to_string())?;
            if rest.bytes().any(|b| b <= b' ' || b == 0x7f) {
                return Err("invalid redirect URL".to_string());
            }
            let (authority, path) = match rest.find(['/', '?']) {
                Some(i) if rest.as_bytes()[i] == b'/' => (&rest[..i], rest[i..].to_string()),
                Some(i) => (&rest[..i], format!("/{}", &rest[i..])),
                None => (rest, "/".to_string()),
            };
            if authority.contains(['@', '\\', '#']) {
                return Err("invalid redirect host".to_string());
            }
            let host = match authority.split_once(':') {
                Some((h, "443")) => h,
                Some(_) => return Err("unexpected redirect port".to_string()),
                None => authority,
            };
            if !Self::is_allowed_host(host) {
                return Err("untrusted redirect host".to_string());
            }
            let path = path.split('#').next().unwrap_or("/").to_string();
            Ok(HttpsUrl {
                host: host.to_string(),
                path,
            })
        }

        pub(super) fn parse_redirect(
            current: &HttpsUrl,
            location: &str,
        ) -> Result<HttpsUrl, String> {
            let location = location.trim();
            if location.starts_with('/') && !location.starts_with("//") {
                if location.bytes().any(|b| b <= b' ' || b == 0x7f) {
                    return Err("invalid redirect path".to_string());
                }
                let path = location.split('#').next().unwrap_or("/").to_string();
                return Ok(HttpsUrl {
                    host: current.host.clone(),
                    path,
                });
            }
            Self::parse_url(location)
        }

        pub(super) fn get(
            url: &str,
            max_bytes: u64,
            io_timeout: Duration,
            overall_timeout: Duration,
            sink: &mut impl Write,
            mut on_progress: impl FnMut(u64, Option<u64>),
        ) -> Result<u64, String> {
            let deadline = Instant::now() + overall_timeout;
            let mut current = Self::parse_url(url)?;
            for _ in 0..=MAX_REDIRECTS {
                if Instant::now() >= deadline {
                    return Err("download timed out".to_string());
                }
                let step_timeout = io_timeout
                    .min(deadline.saturating_duration_since(Instant::now()))
                    .max(Duration::from_millis(1));
                let mut tls = HttpsClient::connect(&current.host, step_timeout)
                    .map_err(|_| "could not reach download server".to_string())?;
                let request = format!(
                    "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: akuku/{}\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
                    current.path,
                    current.host,
                    env!("CARGO_PKG_VERSION"),
                );
                tls.write_all(request.as_bytes())
                    .and_then(|()| tls.flush())
                    .map_err(|_| "download request failed".to_string())?;

                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let header_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    if buf.len() > MAX_HEAD {
                        return Err("response headers too large".to_string());
                    }
                    if Instant::now() >= deadline {
                        return Err("download timed out".to_string());
                    }
                    match tls.read(&mut chunk) {
                        Ok(0) => return Err("connection closed before headers".to_string()),
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => return Err("download timed out".to_string()),
                    }
                };

                let head = String::from_utf8_lossy(&buf[..header_end]);
                let initial_body = &buf[header_end + 4..];
                let parsed = ResponseHead::parse(&head)?;
                if matches!(parsed.status, 301 | 302 | 303 | 307 | 308) {
                    let location = parsed
                        .location
                        .ok_or_else(|| "redirect missing Location".to_string())?;
                    current = Self::parse_redirect(&current, &location)?;
                    continue;
                }
                if parsed.status == 404 {
                    return Err("release file not ready yet (HTTP 404)".to_string());
                }
                if parsed.status != 200 {
                    return Err(format!("download failed (HTTP {})", parsed.status));
                }

                let _ = tls.sock.set_read_timeout(Some(io_timeout));
                let reader = Cursor::new(initial_body).chain(tls);
                return if parsed.chunked {
                    BodyReader::copy_chunked(reader, sink, max_bytes, deadline, &mut on_progress)
                } else if let Some(len) = parsed.content_length {
                    if len > max_bytes {
                        return Err("download exceeds size limit".to_string());
                    }
                    BodyReader::copy_exact(reader, sink, len, deadline, &mut on_progress)
                } else {
                    BodyReader::copy_eof(reader, sink, max_bytes, deadline, &mut on_progress)
                };
            }
            Err("too many redirects".to_string())
        }
    }

    pub(super) struct ResponseHead {
        pub status: u16,
        pub location: Option<String>,
        pub content_length: Option<u64>,
        pub chunked: bool,
    }

    impl ResponseHead {
        pub(super) fn parse(head: &str) -> Result<Self, String> {
            let mut lines = head.split("\r\n");
            let status: u16 = lines
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "invalid HTTP response".to_string())?;
            let mut location = None;
            let mut content_length: Option<u64> = None;
            let mut chunked = false;
            for line in lines {
                if line.is_empty() {
                    break;
                }
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                let name = name.trim();
                let value = value.trim();
                if name.eq_ignore_ascii_case("location") {
                    location = Some(value.to_string());
                } else if name.eq_ignore_ascii_case("content-length") {
                    let len: u64 = value
                        .parse()
                        .map_err(|_| "invalid Content-Length".to_string())?;
                    if let Some(prev) = content_length
                        && prev != len
                    {
                        return Err("conflicting Content-Length".to_string());
                    }
                    content_length = Some(len);
                } else if name.eq_ignore_ascii_case("transfer-encoding")
                    && value
                        .split(',')
                        .any(|token| token.trim().eq_ignore_ascii_case("chunked"))
                {
                    chunked = true;
                }
            }
            Ok(Self {
                status,
                location,
                content_length,
                chunked,
            })
        }
    }

    pub(super) struct BodyReader;

    impl BodyReader {
        pub(super) fn copy_exact(
            mut reader: impl Read,
            sink: &mut impl Write,
            expected: u64,
            deadline: Instant,
            on_progress: &mut impl FnMut(u64, Option<u64>),
        ) -> Result<u64, String> {
            let mut buf = [0u8; 16 << 10];
            let mut done = 0u64;
            while done < expected {
                if Instant::now() >= deadline {
                    return Err("download timed out".to_string());
                }
                let want = (expected - done).min(buf.len() as u64) as usize;
                let n = reader
                    .read(&mut buf[..want])
                    .map_err(|_| "download interrupted".to_string())?;
                if n == 0 {
                    return Err("download ended early".to_string());
                }
                sink.write_all(&buf[..n])
                    .map_err(|_| "could not write update file".to_string())?;
                done += n as u64;
                on_progress(done, Some(expected));
            }
            Ok(done)
        }

        pub(super) fn copy_eof(
            mut reader: impl Read,
            sink: &mut impl Write,
            max_bytes: u64,
            deadline: Instant,
            on_progress: &mut impl FnMut(u64, Option<u64>),
        ) -> Result<u64, String> {
            let mut buf = [0u8; 16 << 10];
            let mut done = 0u64;
            loop {
                if Instant::now() >= deadline {
                    return Err("download timed out".to_string());
                }
                let n = reader
                    .read(&mut buf)
                    .map_err(|_| "download interrupted".to_string())?;
                if n == 0 {
                    return Ok(done);
                }
                done = done.saturating_add(n as u64);
                if done > max_bytes {
                    return Err("download exceeds size limit".to_string());
                }
                sink.write_all(&buf[..n])
                    .map_err(|_| "could not write update file".to_string())?;
                on_progress(done, None);
            }
        }

        pub(super) fn copy_chunked(
            reader: impl Read,
            sink: &mut impl Write,
            max_bytes: u64,
            deadline: Instant,
            on_progress: &mut impl FnMut(u64, Option<u64>),
        ) -> Result<u64, String> {
            let mut reader = BufReader::new(reader);
            let mut done = 0u64;
            let mut buf = [0u8; 16 << 10];
            loop {
                if Instant::now() >= deadline {
                    return Err("download timed out".to_string());
                }
                let line = Self::read_crlf_line(&mut reader, 256)?;
                let hex = line.split(';').next().unwrap_or("").trim();
                if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("malformed chunked response".to_string());
                }
                let size = u64::from_str_radix(hex, 16)
                    .map_err(|_| "malformed chunked response".to_string())?;
                if size == 0 {
                    return Ok(done);
                }
                if done.saturating_add(size) > max_bytes {
                    return Err("download exceeds size limit".to_string());
                }
                let mut left = size;
                while left > 0 {
                    if Instant::now() >= deadline {
                        return Err("download timed out".to_string());
                    }
                    let want = left.min(buf.len() as u64) as usize;
                    let n = reader
                        .read(&mut buf[..want])
                        .map_err(|_| "download interrupted".to_string())?;
                    if n == 0 {
                        return Err("download ended early".to_string());
                    }
                    sink.write_all(&buf[..n])
                        .map_err(|_| "could not write update file".to_string())?;
                    left -= n as u64;
                    done += n as u64;
                    on_progress(done, None);
                }
                let mut crlf = [0u8; 2];
                reader
                    .read_exact(&mut crlf)
                    .map_err(|_| "malformed chunked response".to_string())?;
                if &crlf != b"\r\n" {
                    return Err("malformed chunked response".to_string());
                }
            }
        }

        fn read_crlf_line(reader: &mut impl BufRead, max_len: usize) -> Result<String, String> {
            let mut raw = Vec::new();
            loop {
                let avail = reader
                    .fill_buf()
                    .map_err(|_| "download interrupted".to_string())?;
                if avail.is_empty() {
                    return Err("download ended early".to_string());
                }
                let take = match avail.iter().position(|&b| b == b'\n') {
                    Some(i) => i + 1,
                    None => avail.len(),
                };
                if raw.len() + take > max_len {
                    return Err("malformed chunked response".to_string());
                }
                raw.extend_from_slice(&avail[..take]);
                let done = raw.ends_with(b"\n");
                reader.consume(take);
                if done {
                    if !raw.ends_with(b"\r\n") {
                        return Err("malformed chunked response".to_string());
                    }
                    raw.truncate(raw.len() - 2);
                    return String::from_utf8(raw)
                        .map_err(|_| "malformed chunked response".to_string());
                }
            }
        }
    }

    pub(super) struct Checksum;

    impl Checksum {
        /// Parses a `sha256sum` file (`<64 hex>  <filename>`) for `expected_file`.
        pub(super) fn parse(text: &str, expected_file: &str) -> Option<[u8; 32]> {
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            for line in &lines {
                let mut parts = line.split_whitespace();
                let hex = parts.next()?;
                let file = parts.next();
                if parts.next().is_some() {
                    continue;
                }
                let file_ok = match file {
                    Some(name) => name.strip_prefix('*').unwrap_or(name) == expected_file,
                    None => lines.len() == 1,
                };
                if file_ok && let Some(digest) = Self::decode_hex(hex) {
                    return Some(digest);
                }
            }
            None
        }

        fn decode_hex(hex: &str) -> Option<[u8; 32]> {
            let bytes = hex.as_bytes();
            if bytes.len() != 64 {
                return None;
            }
            let nibble = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            let mut out = [0u8; 32];
            for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
                out[i] = (nibble(pair[0])? << 4) | nibble(pair[1])?;
            }
            Some(out)
        }

        /// Computes the SHA-256 digest of an already-open file from offset 0.
        #[cfg(any(all(windows, target_arch = "x86_64"), test))]
        pub(super) fn hash_file(file: &mut std::fs::File) -> io::Result<[u8; 32]> {
            use std::io::Seek;
            file.seek(io::SeekFrom::Start(0))?;
            let mut hasher = Crypto::sha256();
            let mut buf = [0u8; 16 << 10];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            let digest = hasher.finish();
            let mut out = [0u8; 32];
            out.copy_from_slice(digest.as_ref());
            Ok(out)
        }

        /// Writes bytes from `write_body` into a brand-new `dest` file while computing SHA-256,
        /// then verifies the digest against `manifest` for `expected_file`. Any failure or
        /// mismatch removes `dest` before returning `Err`.
        pub(super) fn write_verified_file(
            dest: &Path,
            manifest: &str,
            expected_file: &str,
            write_body: impl FnOnce(&mut HashingWriter<std::fs::File>) -> Result<(), String>,
        ) -> Result<[u8; 32], String> {
            let expected = Self::parse(manifest, expected_file)
                .ok_or_else(|| "could not parse release checksum".to_string())?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // Disallow concurrent writers or deletes while the installer is written.
                opts.share_mode(0);
            }
            let file = opts
                .open(dest)
                .map_err(|_| "could not create update file".to_string())?;
            let mut writer = HashingWriter::new(file);
            if let Err(e) = write_body(&mut writer) {
                drop(writer);
                let _ = std::fs::remove_file(dest);
                return Err(e);
            }
            let actual = match writer.finish() {
                Ok(digest) => digest,
                Err(_) => {
                    let _ = std::fs::remove_file(dest);
                    return Err("could not flush update file".to_string());
                }
            };
            if actual != expected {
                let _ = std::fs::remove_file(dest);
                return Err("download checksum mismatch".to_string());
            }
            Ok(expected)
        }
    }

    pub(super) struct HashingWriter<W> {
        inner: W,
        hasher: Box<dyn rustls::crypto::hash::Context>,
    }

    impl<W: Write> HashingWriter<W> {
        pub(super) fn new(inner: W) -> Self {
            Self {
                inner,
                hasher: Crypto::sha256(),
            }
        }

        pub(super) fn finish(mut self) -> io::Result<[u8; 32]> {
            self.inner.flush()?;
            let digest = self.hasher.finish();
            let mut out = [0u8; 32];
            out.copy_from_slice(digest.as_ref());
            Ok(out)
        }
    }

    impl<W: Write> Write for HashingWriter<W> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = self.inner.write(buf)?;
            self.hasher.update(&buf[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }
}

/// Downloads, verifies and applies a release, or opens the release page when self-update
/// does not apply (macOS, non-x86_64 or a custom Linux build path).
pub struct Updater;

impl Updater {
    const RELEASE_BASE: &str = "https://github.com/Filiposki54/akuku/releases/";
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const MARKER: &str = ".akuku-update";
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const MAX_CHECKSUM_BYTES: u64 = 4096;
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const MAX_ASSET_BYTES: u64 = 256 << 20;
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const CHECKSUM_TIMEOUT: Duration = Duration::from_secs(15);
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const ASSET_IO_TIMEOUT: Duration = Duration::from_secs(30);
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    const ASSET_MAX_DURATION: Duration = Duration::from_secs(10 * 60);

    pub fn release_page_url(version: &Version) -> String {
        format!("{}tag/v{version}", Self::RELEASE_BASE)
    }

    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn asset_url(version: &Version, file: &str) -> String {
        format!("{}download/v{version}/{file}", Self::RELEASE_BASE)
    }

    /// True when Akuku can download, verify and apply the release itself.
    pub fn can_self_update(shared: &Shared) -> bool {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let _ = shared;
            true
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let Some(app_dir) = Self::linux_app_dir() else {
                return false;
            };
            if shared
                .state_dir()
                .is_some_and(|state| Self::paths_overlap(&app_dir, state))
            {
                return false;
            }
            let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
                return false;
            };
            let Ok(installed) = std::fs::canonicalize(app_dir.join("akuku")) else {
                return false;
            };
            exe == installed
        }
        #[cfg(not(any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64")
        )))]
        {
            let _ = shared;
            false
        }
    }

    #[cfg(any(all(target_os = "linux", target_arch = "x86_64"), test))]
    fn paths_overlap(a: &Path, b: &Path) -> bool {
        let a = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
        let b = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
        a == b || a.starts_with(&b) || b.starts_with(&a)
    }

    /// Removes inactive updater staging directories left behind by a previous run or crash.
    /// Active staging directories hold an exclusive lock on `.akuku-update` and are skipped.
    pub fn cleanup_temp(state_dir: &Path) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let root = state_dir.join("updates");
            let Ok(entries) = std::fs::read_dir(&root) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("update-"))
                    || !entry.file_type().is_ok_and(|t| t.is_dir())
                {
                    continue;
                }
                let marker = path.join(Self::MARKER);
                if !marker.is_file() {
                    continue;
                }
                // On Windows, an active updater keeps `.akuku-update` open (exclusive) and a
                // running installer locks `AkukuSetup.exe`. Only clean up once both can be unlinked.
                if std::fs::remove_file(&marker).is_err() {
                    continue;
                }
                let setup = path.join("AkukuSetup.exe");
                if setup.exists() && std::fs::remove_file(&setup).is_err() {
                    let _ = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&marker);
                    continue;
                }
                let _ = std::fs::remove_dir_all(&path);
            }
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let _ = state_dir;
            let Some(data_dir) = Self::linux_data_dir() else {
                return;
            };
            let Ok(entries) = std::fs::read_dir(&data_dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with(".akuku-update-"))
                    || !entry.file_type().is_ok_and(|t| t.is_dir())
                {
                    continue;
                }
                let marker = path.join(Self::MARKER);
                if let Ok(lock) = std::fs::OpenOptions::new().read(true).open(&marker)
                    && Self::try_flock(&lock)
                {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
        #[cfg(not(any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64")
        )))]
        {
            let _ = state_dir;
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn try_flock(file: &std::fs::File) -> bool {
        use std::os::unix::io::AsRawFd;
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
    }

    /// Starts updating to `version` in a background thread, or opens the release page
    /// when in-app installation is not supported for this install.
    pub fn spawn(shared: Arc<Shared>, version: Version, notify: Notify, quit: Quit) {
        if !Self::can_self_update(&shared) {
            let url = Self::release_page_url(&version);
            if let Err(reason) = Self::open_url(&url) {
                shared.set_update_state(UpdateState::Failed {
                    version: Some(version),
                    reason,
                });
                notify();
            }
            return;
        }
        if !shared.begin_update_install(version.clone()) {
            return;
        }
        notify();
        let err_shared = shared.clone();
        let err_version = version.clone();
        let err_notify = notify.clone();
        let run = move || match Self::run_install(&shared, &version, &notify) {
            Ok(()) => quit(),
            Err(reason) => {
                shared.set_update_state(UpdateState::Failed {
                    version: Some(version),
                    reason,
                });
                notify();
            }
        };
        if thread::Builder::new()
            .name("update-install".into())
            .spawn(run)
            .is_err()
        {
            err_shared.set_update_state(UpdateState::Failed {
                version: Some(err_version),
                reason: "could not start update worker".into(),
            });
            err_notify();
        }
    }

    fn run_install(shared: &Arc<Shared>, version: &Version, notify: &Notify) -> Result<(), String> {
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            Self::install_windows(shared, version, notify)
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            Self::install_linux(shared, version, notify)
        }
        #[cfg(not(any(
            all(windows, target_arch = "x86_64"),
            all(target_os = "linux", target_arch = "x86_64")
        )))]
        {
            let _ = (shared, version, notify);
            Err("in-app update is not supported on this platform".to_string())
        }
    }

    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn fetch_verified(
        shared: &Arc<Shared>,
        version: &Version,
        asset: &str,
        dest: &Path,
        notify: &Notify,
    ) -> Result<[u8; 32], String> {
        let sum_url = Self::asset_url(version, &format!("{asset}.sha256"));
        let mut sum_buf = Vec::new();
        download::Transfer::get(
            &sum_url,
            Self::MAX_CHECKSUM_BYTES,
            Self::CHECKSUM_TIMEOUT,
            Self::CHECKSUM_TIMEOUT,
            &mut sum_buf,
            |_, _| {},
        )?;
        let sum_text = String::from_utf8(sum_buf)
            .map_err(|_| "checksum file is not valid UTF-8".to_string())?;

        let asset_url = Self::asset_url(version, asset);
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        download::Checksum::write_verified_file(dest, &sum_text, asset, |writer| {
            download::Transfer::get(
                &asset_url,
                Self::MAX_ASSET_BYTES,
                Self::ASSET_IO_TIMEOUT,
                Self::ASSET_MAX_DURATION,
                writer,
                |done, total| {
                    let complete = total.is_some_and(|t| done >= t);
                    if complete || last_emit.elapsed() >= Duration::from_millis(120) {
                        last_emit = Instant::now();
                        shared.set_update_state(UpdateState::Downloading {
                            version: version.clone(),
                            done,
                            total,
                        });
                        notify();
                    }
                },
            )?;
            Ok(())
        })
    }

    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    ))]
    fn random_suffix() -> Result<String, String> {
        let mut bytes = [0u8; 8];
        Crypto::fill(&mut bytes).map_err(|_| "no system randomness".to_string())?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn install_windows(
        shared: &Arc<Shared>,
        version: &Version,
        notify: &Notify,
    ) -> Result<(), String> {
        use std::os::windows::fs::OpenOptionsExt;

        let base = shared
            .state_dir()
            .cloned()
            .unwrap_or_else(std::env::temp_dir)
            .join("updates");
        std::fs::create_dir_all(&base).map_err(|_| "could not create update folder".to_string())?;
        let dir = {
            let mut created = None;
            for _ in 0..8 {
                let candidate = base.join(format!("update-{}", Self::random_suffix()?));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => {
                        created = Some(candidate);
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(_) => return Err("could not create update folder".to_string()),
                }
            }
            created.ok_or_else(|| "could not create update folder".to_string())?
        };
        // Hold `.akuku-update` with share_mode(0) for the entire download and handoff so
        // `cleanup_temp` in another instance never deletes an active staging folder.
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join(Self::MARKER))
            .map_err(|_| {
                let _ = std::fs::remove_dir_all(&dir);
                "could not lock update folder".to_string()
            })?;
        let setup_path = dir.join("AkukuSetup.exe");
        let expected_digest =
            match Self::fetch_verified(shared, version, "AkukuSetup.exe", &setup_path, notify) {
                Ok(digest) => digest,
                Err(e) => {
                    drop(lock);
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e);
                }
            };
        // Hold a FILE_SHARE_READ-only handle across re-hashing and ShellExecuteExW so no
        // unprivileged process can modify, rename, or replace AkukuSetup.exe before elevation.
        const FILE_SHARE_READ: u32 = 1;
        let mut pinned = match std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&setup_path)
        {
            Ok(file) => file,
            Err(_) => {
                drop(lock);
                let _ = std::fs::remove_dir_all(&dir);
                return Err("could not lock downloaded installer".to_string());
            }
        };
        let actual_digest = match download::Checksum::hash_file(&mut pinned) {
            Ok(digest) => digest,
            Err(_) => {
                drop(pinned);
                drop(lock);
                let _ = std::fs::remove_dir_all(&dir);
                return Err("could not verify downloaded installer".to_string());
            }
        };
        if actual_digest != expected_digest {
            drop(pinned);
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
            return Err("download checksum mismatch".to_string());
        }
        if !shared.begin_update_commit(version.clone()) {
            drop(pinned);
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
            return Err("update cancelled".to_string());
        }
        notify();
        if let Err(e) = Self::launch_windows_installer(&setup_path) {
            drop(pinned);
            drop(lock);
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        drop(pinned);
        drop(lock);
        Ok(())
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn launch_windows_installer(setup_path: &Path) -> Result<(), String> {
        use windows::Win32::Foundation::ERROR_CANCELLED;
        use windows::Win32::UI::Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{HRESULT, HSTRING, PCWSTR, w};

        let file = HSTRING::from(setup_path.as_os_str());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
            if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                "installer elevation cancelled".to_string()
            } else {
                format!("could not launch installer: {e}")
            }
        })
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn linux_data_dir() -> Option<PathBuf> {
        let valid_abs = |key: &str| -> Option<PathBuf> {
            let v = std::env::var_os(key).filter(|s| !s.is_empty())?;
            let p = PathBuf::from(v);
            p.is_absolute().then_some(p)
        };
        if let Some(xdg) = valid_abs("XDG_DATA_HOME") {
            return Some(xdg);
        }
        valid_abs("HOME").map(|h| h.join(".local/share"))
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn linux_app_dir() -> Option<PathBuf> {
        Self::linux_data_dir().map(|d| d.join("akuku"))
    }

    /// Atomically exchanges two directories on Linux using `renameat2(..., RENAME_EXCHANGE)`,
    /// leaving zero window where the install directory does not exist.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn exchange_dirs(a: &Path, b: &Path) -> io::Result<()> {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let a = CString::new(a.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
        let b = CString::new(b.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
        let ret = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                a.as_ptr(),
                libc::AT_FDCWD,
                b.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        if ret == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn install_linux(
        shared: &Arc<Shared>,
        version: &Version,
        notify: &Notify,
    ) -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt;

        struct DirGuard(PathBuf);
        impl Drop for DirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let data_dir =
            Self::linux_data_dir().ok_or_else(|| "could not locate install folder".to_string())?;
        let app_dir = data_dir.join("akuku");
        if shared
            .state_dir()
            .is_some_and(|state| Self::paths_overlap(&app_dir, state))
        {
            return Err("install folder overlaps state folder".to_string());
        }
        let stage = {
            let mut created = None;
            for _ in 0..8 {
                let candidate = data_dir.join(format!(".akuku-update-{}", Self::random_suffix()?));
                match std::fs::DirBuilder::new().mode(0o700).create(&candidate) {
                    Ok(()) => {
                        created = Some(candidate);
                        break;
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(_) => return Err("could not create staging folder".to_string()),
                }
            }
            created.ok_or_else(|| "could not create staging folder".to_string())?
        };
        let _guard = DirGuard(stage.clone());
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(stage.join(Self::MARKER))
            .map_err(|_| "could not lock staging folder".to_string())?;
        if !Self::try_flock(&lock) {
            return Err("could not lock staging folder".to_string());
        }

        let tarball = stage.join("akuku.tar.gz");
        Self::fetch_verified(shared, version, "akuku-linux-x64.tar.gz", &tarball, notify)?;

        if !shared.begin_update_commit(version.clone()) {
            return Err("update cancelled".to_string());
        }
        notify();

        let mut tar = crate::tools::command("tar");
        tar.arg("--no-same-owner")
            .arg("-xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(&stage);
        let out = crate::tools::run_output(&mut tar, Duration::from_secs(60))
            .map_err(|_| "could not extract update archive".to_string())?;
        if !out.status.success() {
            return Err("could not extract update archive".to_string());
        }

        let staged_app = stage.join("akuku");
        let staged_bin = staged_app.join("akuku");
        let meta = std::fs::symlink_metadata(&staged_bin)
            .map_err(|_| "update archive is missing akuku".to_string())?;
        if !meta.file_type().is_file() {
            return Err("update archive has invalid akuku binary".to_string());
        }

        let mut check = std::process::Command::new(&staged_bin);
        check.arg("--version");
        let out = crate::tools::run_output(&mut check, Duration::from_secs(5))
            .map_err(|_| "new Akuku build cannot run on this system".to_string())?;
        let expected_ver = format!("akuku {version}");
        if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != expected_ver {
            return Err("new Akuku build did not match expected version".to_string());
        }

        Self::exchange_dirs(&staged_app, &app_dir).map_err(|e| {
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
            ) {
                "filesystem does not support atomic update".to_string()
            } else {
                "could not swap new version into place".to_string()
            }
        })?;

        Self::refresh_linux_icons(&data_dir, &app_dir);
        shared.set_relaunch(app_dir.join("akuku"));
        drop(lock);
        Ok(())
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn refresh_linux_icons(data_dir: &Path, app_dir: &Path) {
        let icons = data_dir.join("icons/hicolor");
        for size in [48, 64, 128, 256, 512] {
            let rel = format!("{size}x{size}/apps/akuku.png");
            let src = app_dir.join("share/icons/hicolor").join(&rel);
            if src.is_file() {
                let dst = icons.join(&rel);
                if let Some(parent) = dst.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::copy(&src, &dst);
            }
        }
        let svg_src = app_dir.join("share/icons/hicolor/scalable/apps/akuku.svg");
        if svg_src.is_file() {
            let dst = icons.join("scalable/apps/akuku.svg");
            if let Some(parent) = dst.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::copy(&svg_src, &dst);
        }
        let mut cache = crate::tools::command("gtk-update-icon-cache");
        cache.args(["-q", "-t"]).arg(&icons);
        let _ = crate::tools::run_output(&mut cache, Duration::from_secs(5));
    }

    /// Replaces the current Linux process image with the newly installed binary after the
    /// event loop, tray and audio have shut down cleanly. Rust opens sockets with CLOEXEC,
    /// so port 8443 is released before the new binary starts.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub fn exec_relaunch(exe: &Path) {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .exec();
        eprintln!("Could not restart Akuku after update: {err}");
    }

    fn open_url(url: &str) -> Result<(), String> {
        if !url.starts_with(Self::RELEASE_BASE) {
            return Err("invalid release URL".to_string());
        }
        #[cfg(windows)]
        {
            use windows::Win32::UI::Shell::ShellExecuteW;
            use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
            use windows::core::{PCWSTR, w};
            let wide: Vec<u16> = url.encode_utf16().chain([0]).collect();
            let res = unsafe {
                ShellExecuteW(
                    None,
                    w!("open"),
                    PCWSTR(wide.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                )
            };
            if (res.0 as isize) <= 32 {
                return Err("could not open browser".to_string());
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let opener = if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let mut child = std::process::Command::new(opener)
                .arg(url)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|_| "could not open browser".to_string())?;
            let _ = thread::Builder::new()
                .name("open-url".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::download::{BodyReader, Checksum, HttpsUrl, ResponseHead, Transfer};
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap_or_else(|| panic!("{text} should parse"))
    }

    #[test]
    fn parses_versions_and_tags() {
        assert_eq!(v("0.5.1"), Version(0, 5, 1));
        for (input, canon) in [
            ("v0.5.1", "0.5.1"),
            ("V1.2.3", "1.2.3"),
            (" v0.5.1\n", "0.5.1"),
            ("v0.10.0", "0.10.0"),
        ] {
            assert_eq!(v(input).to_string(), canon, "{input:?}");
        }
        assert_eq!(Version::current().to_string(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn rejects_invalid_versions() {
        for bad in [
            "",
            "v",
            "0.5",
            "0.5.1.2",
            "0.5.x",
            "a.b.c",
            "-1.0.0",
            "+1.0.0",
            "0.5.1-rc.1",
            "1.0.0+build.7",
            "0. 5.1",
            "vv0.5.1",
            "99999999999999999999.0.0",
            "latest",
        ] {
            assert_eq!(Version::parse(bad), None, "expected None for {bad:?}");
        }
    }

    #[test]
    fn compares_release_versions() {
        for (newer, older) in [
            ("0.5.2", "0.5.1"),
            ("0.10.0", "0.5.1"),
            ("0.10.0", "0.9.9"),
            ("1.0.0", "0.99.99"),
            ("v0.5.2", "0.5.1"),
        ] {
            assert!(v(newer) > v(older), "{newer} > {older}");
        }
        assert_eq!(v("v0.5.1"), v("0.5.1"));
    }

    #[test]
    fn reads_tag_from_redirect() {
        let head = "HTTP/1.1 302 Found\r\nContent-Type: text/html\r\nlocation: https://github.com/Filiposki54/akuku/releases/tag/v0.5.2\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(UpdateCheck::tag_from_response(head), Some("v0.5.2"));
        let head = "HTTP/1.1 301 Moved Permanently\r\nLOCATION:https://github.com/Filiposki54/akuku/releases/tag/v1.0.0 \r\n\r\n";
        assert_eq!(UpdateCheck::tag_from_response(head), Some("v1.0.0"));

        for head in [
            "HTTP/1.1 200 OK\r\nLocation: https://github.com/Filiposki54/akuku/releases/tag/v0.5.2\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: https://github.com/Filiposki54/akuku/releases\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: https://evil.example/Filiposki54/akuku/releases/tag/v9.9.9\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: https://github.com/Filiposki54/akuku/releases/tag/\r\n\r\n",
            "HTTP/1.1 302 Found\r\nLocation: https://github.com/Filiposki54/akuku/releases/tag/v1.0.0/x\r\n\r\n",
            "HTTP/1.1 302 Found\r\n\r\nLocation: https://github.com/Filiposki54/akuku/releases/tag/v0.5.2\r\n",
            "HTTP/1.1 302 Found\r\n\r\n",
            "garbage",
            "",
        ] {
            assert_eq!(
                UpdateCheck::tag_from_response(head),
                None,
                "expected None for {head:?}"
            );
        }
    }

    #[test]
    fn hint_and_banner_name_the_version() {
        let latest = v("v0.6.0");
        assert!(UpdateCheck::hint(&latest).contains("Akuku 0.6.0 is available"));
        let view = UpdateState::Available(latest.clone())
            .banner(true, &crate::i18n::EN)
            .unwrap();
        assert!(view.text.starts_with("Update available: v0.6.0"));
        assert_eq!(
            view.button.map(|(_, action)| action),
            Some(BannerAction::Install(latest))
        );
    }

    #[test]
    fn rejects_untrusted_redirect_hosts_and_http_downgrade() {
        let current = HttpsUrl {
            host: "github.com".into(),
            path: "/Filiposki54/akuku/releases/download/v0.6.0/AkukuSetup.exe".into(),
        };
        for ok in [
            "https://github.com/Filiposki54/akuku/releases/download/v0.6.0/AkukuSetup.exe",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1?sig=abc",
            "https://objects.githubusercontent.com:443/path/file",
            "https://github-releases.githubusercontent.com/path/file",
            "/Filiposki54/akuku/releases/download/v0.6.0/AkukuSetup.exe",
        ] {
            assert!(
                Transfer::parse_redirect(&current, ok).is_ok(),
                "expected allowed redirect: {ok}"
            );
        }
        for bad in [
            "http://github.com/Filiposki54/akuku/releases/download/v0.6.0/AkukuSetup.exe",
            "http://release-assets.githubusercontent.com/file",
            "https://raw.githubusercontent.com/user/repo/main/file",
            "https://gist.githubusercontent.com/user/123/raw/file",
            "https://evil.example/AkukuSetup.exe",
            "https://github.com.evil.example/AkukuSetup.exe",
            "https://evilgithubusercontent.com/AkukuSetup.exe",
            "https://.githubusercontent.com/AkukuSetup.exe",
            "https://githubusercontent.com/AkukuSetup.exe",
            "https://127.0.0.1/AkukuSetup.exe",
            "https://github.com@evil.example/AkukuSetup.exe",
            "https://github.com:8443/AkukuSetup.exe",
            "//evil.example/AkukuSetup.exe",
            "https://github.com/path\r\nInjected: 1",
        ] {
            assert!(
                Transfer::parse_redirect(&current, bad).is_err(),
                "expected rejected redirect: {bad}"
            );
        }
    }

    #[test]
    fn verifies_sha256_and_rejects_mismatch_or_wrong_file() {
        // Standard SHA-256 hex for b"abc".
        let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let manifest = format!("{hex}  AkukuSetup.exe\n");
        let binary_manifest = format!("{} *AkukuSetup.exe\n", hex.to_ascii_uppercase());

        assert!(Checksum::parse(&manifest, "AkukuSetup.exe").is_some());
        assert_eq!(
            Checksum::parse(&binary_manifest, "AkukuSetup.exe"),
            Checksum::parse(&manifest, "AkukuSetup.exe")
        );
        assert_eq!(Checksum::parse(&manifest, "other.exe"), None);
        assert_eq!(
            Checksum::parse("not-a-hash  AkukuSetup.exe\n", "AkukuSetup.exe"),
            None
        );

        let mut suffix = [0u8; 8];
        Crypto::fill(&mut suffix).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "akuku-test-{}",
            suffix
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
        std::fs::create_dir(&dir).unwrap();

        // Matching payload succeeds and keeps the verified file on disk.
        let good = dir.join("good.bin");
        let digest = Checksum::write_verified_file(&good, &manifest, "AkukuSetup.exe", |w| {
            w.write_all(b"abc").map_err(|e| e.to_string())
        })
        .expect("matching checksum should pass");
        assert_eq!(std::fs::read(&good).unwrap(), b"abc");
        let mut reopened = std::fs::File::open(&good).unwrap();
        assert_eq!(Checksum::hash_file(&mut reopened).unwrap(), digest);
        std::fs::write(&good, b"tampered").unwrap();
        let mut tampered = std::fs::File::open(&good).unwrap();
        assert_ne!(Checksum::hash_file(&mut tampered).unwrap(), digest);

        // Tampered payload fails and deletes the unverified file before returning.
        let bad = dir.join("bad.bin");
        let err = Checksum::write_verified_file(&bad, &manifest, "AkukuSetup.exe", |w| {
            w.write_all(b"tampered").map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert!(err.contains("mismatch"), "{err}");
        assert!(!bad.exists(), "tampered file must be deleted on mismatch");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_chunked_and_enforces_length_and_size_cap() {
        let deadline = Instant::now() + Duration::from_secs(10);
        let wire = b"5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut out = Vec::new();
        let n = BodyReader::copy_chunked(Cursor::new(wire), &mut out, 64, deadline, &mut |_, _| {})
            .unwrap();
        assert_eq!(n, 11);
        assert_eq!(out, b"hello world");

        // Exceeding max_bytes fails before writing past the cap.
        let mut capped = Vec::new();
        assert!(
            BodyReader::copy_chunked(Cursor::new(wire), &mut capped, 8, deadline, &mut |_, _| {})
                .is_err()
        );

        // Truncated Content-Length fails.
        let mut short = Vec::new();
        assert!(
            BodyReader::copy_exact(Cursor::new(b"abc"), &mut short, 5, deadline, &mut |_, _| {})
                .is_err()
        );

        // Exact Content-Length succeeds.
        let mut exact = Vec::new();
        let n = BodyReader::copy_exact(
            Cursor::new(b"abcde"),
            &mut exact,
            5,
            deadline,
            &mut |_, _| {},
        )
        .unwrap();
        assert_eq!(n, 5);
        assert_eq!(exact, b"abcde");

        // Expired overall deadline fails immediately.
        let expired = Instant::now() - Duration::from_secs(1);
        let mut late = Vec::new();
        assert!(
            BodyReader::copy_exact(Cursor::new(b"abcde"), &mut late, 5, expired, &mut |_, _| {})
                .is_err()
        );

        // Conflicting Content-Length headers are rejected.
        assert!(
            ResponseHead::parse("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n")
                .is_err()
        );
    }

    #[test]
    fn detects_overlapping_install_and_state_paths() {
        assert!(Updater::paths_overlap(
            Path::new("/a/b/akuku"),
            Path::new("/a/b/akuku")
        ));
        assert!(Updater::paths_overlap(
            Path::new("/a/b/akuku"),
            Path::new("/a/b/akuku/sub")
        ));
        assert!(!Updater::paths_overlap(
            Path::new("/a/share/akuku"),
            Path::new("/a/state/akuku")
        ));
    }

    #[test]
    #[ignore = "needs the network"]
    fn fetches_the_latest_release() {
        let latest = UpdateCheck::latest().expect("latest release");
        assert!(latest >= v("0.5.1"), "{latest}");
    }
}
