//! Startup check for a newer Akuku release.
//!
//! It asks github.com where `releases/latest` redirects and reads the tag from the
//! `Location` header. That is one HEAD request with no cookies, no account and no
//! data about the computer, and the web redirect has no API rate limit. Any error
//! (offline, timeout, a changed page) ends the check without a message.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;

use crate::shared::Shared;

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

    /// Checks in the background. When a newer release exists it prints a hint and
    /// stores the version in `shared` for the window.
    pub fn spawn(shared: Arc<Shared>) {
        let check = move || {
            let Some(latest) = Self::latest() else { return };
            if latest > Version::current() {
                println!("{}", Self::hint(&latest));
                shared.set_update(Some(latest.to_string()));
            }
        };
        let _ = thread::Builder::new()
            .name("update-check".into())
            .spawn(check);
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

    /// The short notice for the window.
    pub fn banner(latest: &str) -> String {
        let how = if cfg!(windows) {
            "download the new AkukuSetup.exe from the Akuku releases page"
        } else if cfg!(target_os = "linux") {
            "run the install command again"
        } else {
            "see the Akuku releases page"
        };
        format!("Update available: v{latest} · to update, {how}")
    }

    fn latest() -> Option<Version> {
        let head = Self::request().ok()?;
        let tag = Self::tag_from_response(&head)?;
        Version::parse(tag)
    }

    fn request() -> std::io::Result<String> {
        let deadline = Instant::now() + Self::TIMEOUT;
        let left = || {
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1))
        };
        let addrs = (Self::HOST, 443).to_socket_addrs()?;
        let mut tcp = Err(std::io::ErrorKind::NotFound.into());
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
        let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(
            crate::crypto::Crypto::provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(std::io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let name = ServerName::try_from(Self::HOST).map_err(std::io::Error::other)?;
        let conn =
            rustls::ClientConnection::new(Arc::new(config), name).map_err(std::io::Error::other)?;
        let mut tls = rustls::StreamOwned::new(conn, tcp);

        let request = format!(
            "HEAD {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: akuku\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            Self::PATH,
            Self::HOST
        );
        tls.write_all(request.as_bytes())?;
        tls.flush()?;

        let mut head = Vec::new();
        let mut chunk = [0u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            if head.len() > Self::MAX_HEAD || Instant::now() >= deadline {
                return Err(std::io::ErrorKind::TimedOut.into());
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

#[cfg(test)]
mod tests {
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
        assert!(UpdateCheck::banner("0.6.0").starts_with("Update available: v0.6.0"));
    }

    #[test]
    #[ignore = "needs the network"]
    fn fetches_the_latest_release() {
        let latest = UpdateCheck::latest().expect("latest release");
        assert!(latest >= v("0.5.1"), "{latest}");
    }
}
