//! Startup check for a newer Akuku release.
//!
//! It asks github.com where `releases/latest` redirects and reads the tag from the
//! `Location` header. That is one HEAD request with no cookies, no account and no
//! data about the computer, and the web redirect has no API rate limit. Any error
//! (offline, timeout, a changed page) ends the check without a message.

use std::cmp::Ordering;
use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;

use crate::shared::Shared;

/// A `MAJOR.MINOR.PATCH[-PRE][+BUILD]` version, compared by semver precedence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
}

impl Version {
    const MAX_LEN: usize = 64;

    /// Parses a version or a release tag such as `v0.5.1`. Build metadata is ignored.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.len() > Self::MAX_LEN {
            return None;
        }
        let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
        let text = text.split_once('+').map_or(text, |(core, _)| core);
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let mut number = || parts.next().and_then(Self::number);
        let (major, minor, patch) = (number()?, number()?, number()?);
        if parts.next().is_some() {
            return None;
        }
        let pre = match pre {
            None => Vec::new(),
            Some(pre) => {
                let ids: Vec<String> = pre.split('.').map(str::to_string).collect();
                let valid = |id: &String| {
                    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                };
                if !ids.iter().all(valid) {
                    return None;
                }
                ids
            }
        };
        Some(Version {
            major,
            minor,
            patch,
            pre,
        })
    }

    fn number(part: &str) -> Option<u64> {
        let leading_zero = part.len() > 1 && part.starts_with('0');
        if part.is_empty() || leading_zero || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    }

    /// The version of this build.
    pub fn current() -> Self {
        Self::parse(env!("CARGO_PKG_VERSION")).expect("CARGO_PKG_VERSION is semver")
    }

    fn compare_pre(a: &[String], b: &[String]) -> Ordering {
        match (a.is_empty(), b.is_empty()) {
            (true, true) => return Ordering::Equal,
            (true, false) => return Ordering::Greater,
            (false, true) => return Ordering::Less,
            _ => {}
        }
        for (x, y) in a.iter().zip(b) {
            let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(x), Ok(y)) => x.cmp(&y),
                (Ok(_), Err(_)) => Ordering::Less,
                (Err(_), Ok(_)) => Ordering::Greater,
                (Err(_), Err(_)) => x.cmp(y),
            };
            if order != Ordering::Equal {
                return order;
            }
        }
        a.len().cmp(&b.len())
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| Self::compare_pre(&self.pre, &other.pre))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            write!(f, "-{}", self.pre.join("."))?;
        }
        Ok(())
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
            rustls::crypto::ring::default_provider(),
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
        assert_eq!(
            v("0.5.1"),
            Version {
                major: 0,
                minor: 5,
                patch: 1,
                pre: vec![]
            }
        );
        for (input, canon) in [
            ("v0.5.1", "0.5.1"),
            ("V1.2.3", "1.2.3"),
            (" v0.5.1\n", "0.5.1"),
            ("1.0.0+build.7", "1.0.0"),
            ("v0.6.0-beta.2", "0.6.0-beta.2"),
            ("v0.10.0", "0.10.0"),
        ] {
            let parsed = v(input);
            assert_eq!(parsed, v(canon), "{input:?}");
            assert_eq!(parsed.to_string(), canon, "{input:?}");
        }
        assert_eq!(v("1.0.0-rc.1").pre, vec!["rc", "1"]);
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
            "01.5.1",
            "0.05.1",
            "-1.0.0",
            "+1.0.0",
            "0.5.1-",
            "0.5.1-rc..1",
            "0.5.1-rc_1",
            "0. 5.1",
            "vv0.5.1",
            "99999999999999999999.0.0",
            "latest",
            "1.0.0-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert_eq!(Version::parse(bad), None, "expected None for {bad:?}");
        }
    }

    #[test]
    fn compares_by_semver_precedence() {
        for (a, b, want) in [
            ("0.5.2", "0.5.1", Ordering::Greater),
            ("0.10.0", "0.5.1", Ordering::Greater),
            ("0.10.0", "0.9.9", Ordering::Greater),
            ("1.0.0", "0.99.99", Ordering::Greater),
            ("v0.5.2", "0.5.1", Ordering::Greater),
            ("v0.5.1", "0.5.1", Ordering::Equal),
            ("0.5.0", "0.5.1", Ordering::Less),
            ("0.6.0-rc.1", "0.6.0", Ordering::Less),
            ("0.6.0-rc.1", "0.5.1", Ordering::Greater),
        ] {
            assert_eq!(v(a).cmp(&v(b)), want, "{a} vs {b}");
        }
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for pair in chain.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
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
