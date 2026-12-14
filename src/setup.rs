#[cfg(any(target_os = "linux", all(test, unix)))]
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

use crate::nametag::NameTag;
use crate::shared::{Orientation, PageLink};

const DAY_SECS: u64 = 86_400;
const VALID_DAYS: u64 = 365;
const MAX_LIFETIME_SECS: i64 = 398 * 86_400;
const RENEW_MARGIN_SECS: i64 = 7 * 86_400;

pub struct Setup {
    pub token: String,
    pub wifi: Option<PageLink>,
    pub local: Option<PageLink>,
    pub rtc: Option<crate::rtc::Server>,
    pub tls: Option<Arc<ServerConfig>>,
    pub state_dir: PathBuf,
}

struct StateDir;

impl StateDir {
    #[cfg(any(target_os = "linux", all(test, unix)))]
    fn resolve_linux(xdg: Option<&OsStr>, home: Option<&OsStr>) -> io::Result<PathBuf> {
        let valid_abs = |v: Option<&OsStr>| -> Option<PathBuf> {
            let v = v.filter(|s| !s.is_empty())?;
            let p = Path::new(v);
            p.is_absolute().then(|| p.to_path_buf())
        };
        if let Some(base) = valid_abs(xdg) {
            return Ok(base.join("akuku"));
        }
        if let Some(home) = valid_abs(home) {
            return Ok(home.join(".local/state").join("akuku"));
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine state directory: XDG_STATE_HOME and HOME are unset or empty",
        ))
    }

    fn path() -> io::Result<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            let xdg = std::env::var_os("XDG_STATE_HOME");
            let home = std::env::var_os("HOME");
            Self::resolve_linux(xdg.as_deref(), home.as_deref())
        }
        #[cfg(not(target_os = "linux"))]
        {
            dirs::data_local_dir()
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        "could not determine local data directory",
                    )
                })
                .map(|p| p.join("akuku"))
        }
    }
}

struct TempGuard<'a> {
    path: &'a Path,
    active: bool,
}

impl Drop for TempGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(self.path);
        }
    }
}

struct CertStore;

impl CertStore {
    fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
        let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let m = i64::from(month);
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    fn civil_ymd(time: SystemTime) -> Option<(i32, u8, u8)> {
        let secs = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
        let z = i64::try_from(secs / DAY_SECS).ok()? + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = mp + if mp < 10 { 3 } else { -9 };
        let year = i32::try_from(y + if m <= 2 { 1 } else { 0 }).ok()?;
        Some((year, m as u8, d as u8))
    }

    fn generate(
        subject_alt_names: Vec<String>,
        now: SystemTime,
    ) -> Result<rcgen::CertifiedKey<rcgen::KeyPair>, Box<dyn std::error::Error>> {
        let before_time = now
            .checked_sub(Duration::from_secs(DAY_SECS))
            .unwrap_or(UNIX_EPOCH);
        let after_time = now + Duration::from_secs(DAY_SECS * VALID_DAYS);
        let (by, bm, bd) = Self::civil_ymd(before_time).ok_or("invalid certificate start date")?;
        let (ay, am, ad) = Self::civil_ymd(after_time).ok_or("invalid certificate expiry date")?;
        let mut params = rcgen::CertificateParams::new(subject_alt_names)?;
        params.not_before = rcgen::date_time_ymd(by, bm, bd);
        params.not_after = rcgen::date_time_ymd(ay, am, ad);
        let signing_key = rcgen::KeyPair::generate()?;
        let cert = params.self_signed(&signing_key)?;
        Ok(rcgen::CertifiedKey { cert, signing_key })
    }

    fn read_tlv<'a>(input: &mut &'a [u8]) -> Option<(u8, &'a [u8])> {
        let (&tag, rest) = input.split_first()?;
        if (tag & 0x1f) == 0x1f {
            return None;
        }
        let (&first_len, rest) = rest.split_first()?;
        let (len, after_len) = if first_len < 0x80 {
            (usize::from(first_len), rest)
        } else {
            let count = usize::from(first_len & 0x7f);
            if count == 0 || count > 4 || rest.len() < count {
                return None;
            }
            let (len_bytes, tail) = rest.split_at(count);
            if count > 1 && len_bytes[0] == 0 {
                return None;
            }
            let mut len = 0usize;
            for &b in len_bytes {
                len = (len << 8) | usize::from(b);
            }
            if len < 0x80 {
                return None;
            }
            (len, tail)
        };
        if after_len.len() < len {
            return None;
        }
        let (value, next) = after_len.split_at(len);
        *input = next;
        Some((tag, value))
    }

    fn parse_digits(bytes: &[u8]) -> Option<u32> {
        let mut val = 0u32;
        for &b in bytes {
            if !b.is_ascii_digit() {
                return None;
            }
            val = val * 10 + u32::from(b - b'0');
        }
        Some(val)
    }

    fn days_in_month(year: i32, month: u8) -> u8 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
                if leap { 29 } else { 28 }
            }
            _ => 0,
        }
    }

    fn parse_time(tag: u8, bytes: &[u8]) -> Option<i64> {
        let (year, rest) = match tag {
            0x17 if bytes.len() == 13 && bytes[12] == b'Z' => {
                let yy = Self::parse_digits(&bytes[0..2])? as i32;
                let year = if yy < 50 { 2000 + yy } else { 1900 + yy };
                (year, &bytes[2..12])
            }
            0x18 if bytes.len() == 15 && bytes[14] == b'Z' => {
                let year = Self::parse_digits(&bytes[0..4])? as i32;
                (year, &bytes[4..14])
            }
            _ => return None,
        };
        let month = u8::try_from(Self::parse_digits(&rest[0..2])?).ok()?;
        let day = u8::try_from(Self::parse_digits(&rest[2..4])?).ok()?;
        let hour = i64::from(Self::parse_digits(&rest[4..6])?);
        let min = i64::from(Self::parse_digits(&rest[6..8])?);
        let sec = i64::from(Self::parse_digits(&rest[8..10])?);
        if !(1..=12).contains(&month) || !(1..=Self::days_in_month(year, month)).contains(&day) {
            return None;
        }
        if hour > 23 || min > 59 || sec > 59 {
            return None;
        }
        Some(Self::days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec)
    }

    fn parse_validity(der: &[u8]) -> Option<(i64, i64)> {
        let mut outer = der;
        let (cert_tag, mut cert) = Self::read_tlv(&mut outer)?;
        if cert_tag != 0x30 || !outer.is_empty() {
            return None;
        }
        let (tbs_tag, mut tbs) = Self::read_tlv(&mut cert)?;
        if tbs_tag != 0x30 {
            return None;
        }
        let (first_tag, _) = Self::read_tlv(&mut tbs)?;
        let serial_tag = if first_tag == 0xA0 {
            Self::read_tlv(&mut tbs)?.0
        } else {
            first_tag
        };
        if serial_tag != 0x02 {
            return None;
        }
        if Self::read_tlv(&mut tbs)?.0 != 0x30 {
            return None;
        }
        if Self::read_tlv(&mut tbs)?.0 != 0x30 {
            return None;
        }
        let (val_tag, mut validity) = Self::read_tlv(&mut tbs)?;
        if val_tag != 0x30 {
            return None;
        }
        let (nb_tag, nb_bytes) = Self::read_tlv(&mut validity)?;
        let (na_tag, na_bytes) = Self::read_tlv(&mut validity)?;
        if !validity.is_empty() {
            return None;
        }
        let not_before = Self::parse_time(nb_tag, nb_bytes)?;
        let not_after = Self::parse_time(na_tag, na_bytes)?;
        Some((not_before, not_after))
    }

    fn unix_secs(now: SystemTime) -> Option<i64> {
        i64::try_from(now.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
    }

    fn is_unexpired(der: &[u8], now: SystemTime) -> bool {
        let Some(now_secs) = Self::unix_secs(now) else {
            return false;
        };
        let Some((not_before, not_after)) = Self::parse_validity(der) else {
            return false;
        };
        not_before <= now_secs && now_secs < not_after
    }

    fn is_valid_managed(der: &[u8], now: SystemTime) -> bool {
        let Some(now_secs) = Self::unix_secs(now) else {
            return false;
        };
        let Some((not_before, not_after)) = Self::parse_validity(der) else {
            return false;
        };
        not_before <= now_secs
            && now_secs.saturating_add(RENEW_MARGIN_SECS) < not_after
            && not_after.saturating_sub(not_before) <= MAX_LIFETIME_SECS
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    dir.mode(0o700);
    dir.create(path)?;
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid target file path"))?;
    let mut rand = [0u8; 8];
    crate::crypto::Crypto::fill(&mut rand).map_err(|_| io::Error::other("no system randomness"))?;
    let suffix: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            parent.join(format!(".{name}.{suffix}.tmp"))
        }
        _ => PathBuf::from(format!(".{name}.{suffix}.tmp")),
    };
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut f = options.open(&tmp)?;
    let mut guard = TempGuard {
        path: &tmp,
        active: true,
    };
    #[cfg(unix)]
    f.set_permissions(fs::Permissions::from_mode(0o600))?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    guard.active = false;
    Ok(())
}

/// Writes one file of the state directory, readable only by the user.
pub fn write_private_file(dir: &Path, name: &str, data: &[u8]) -> io::Result<()> {
    private_dir(dir)?;
    write_private(&dir.join(name), data)
}

pub struct PairingCode;

impl PairingCode {
    fn generate() -> io::Result<String> {
        let mut bytes = [0u8; 18];
        crate::crypto::Crypto::fill(&mut bytes)
            .map_err(|_| io::Error::other("no system randomness"))?;
        Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
    }

    fn load(dir: &Path) -> io::Result<String> {
        let path = dir.join("pairing");
        if let Ok(t) = fs::read_to_string(&path) {
            let t = t.trim();
            if t.len() >= 16
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Ok(t.to_string());
            }
        }
        Self::reset_in(dir)
    }

    fn reset_in(dir: &Path) -> io::Result<String> {
        let code = Self::generate()?;
        write_private(&dir.join("pairing"), code.as_bytes())?;
        Ok(code)
    }

    pub fn reset() -> io::Result<String> {
        let dir = StateDir::path()?;
        private_dir(&dir)?;
        Self::reset_in(&dir)
    }
}

fn lan_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

fn build_server_config(
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> Result<Arc<ServerConfig>, Box<dyn std::error::Error>> {
    let mut config =
        ServerConfig::builder_with_provider(Arc::new(crate::crypto::Crypto::provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn try_load_tls(
    cert_path: &Path,
    key_path: &Path,
    check_managed: bool,
    now: SystemTime,
) -> Option<Arc<ServerConfig>> {
    if !cert_path.exists() || !key_path.exists() {
        return None;
    }
    let certs = CertificateDer::pem_file_iter(cert_path)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let first = certs.first()?;
    let valid = if check_managed {
        CertStore::is_valid_managed(first.as_ref(), now)
    } else {
        CertStore::is_unexpired(first.as_ref(), now)
    };
    if !valid {
        return None;
    }
    let key = PrivateKeyDer::from_pem_file(key_path).ok()?;
    build_server_config(certs, key).ok()
}

fn tls_config(dir: &Path, ip: Ipv4Addr) -> Result<Arc<ServerConfig>, Box<dyn std::error::Error>> {
    let dir = dir.join(ip.to_string());
    private_dir(&dir)?;
    let now = SystemTime::now();
    let (mobile_cert, mobile_key) = (dir.join("mobile.pem"), dir.join("mobile.key"));
    if let Some(config) = try_load_tls(&mobile_cert, &mobile_key, false, now) {
        return Ok(config);
    }
    let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
    if let Some(config) = try_load_tls(&cert_path, &key_path, true, now) {
        return Ok(config);
    }
    let generated = CertStore::generate(vec![ip.to_string(), "127.0.0.1".into()], now)?;
    write_private(&key_path, generated.signing_key.serialize_pem().as_bytes())?;
    write_private(&cert_path, generated.cert.pem().as_bytes())?;
    let certs = CertificateDer::pem_file_iter(&cert_path)?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(&key_path)?;
    build_server_config(certs, key)
}

fn rtc_cert(dir: &Path) -> Result<crate::rtc::Cert, Box<dyn std::error::Error>> {
    let now = SystemTime::now();
    let (c, k) = (dir.join("rtc-cert.der"), dir.join("rtc-key.der"));
    if let (Ok(certificate), Ok(private_key)) = (fs::read(&c), fs::read(&k))
        && !private_key.is_empty()
        && CertStore::is_valid_managed(&certificate, now)
    {
        return Ok(crate::rtc::Cert {
            certificate,
            private_key,
        });
    }
    let pair = CertStore::generate(vec!["akuku".into()], now)?;
    let cert = crate::rtc::Cert {
        certificate: pair.cert.der().to_vec(),
        private_key: pair.signing_key.serialize_der(),
    };
    write_private(&k, &cert.private_key)?;
    write_private(&c, &cert.certificate)?;
    Ok(cert)
}

pub fn prepare(ip: Option<Ipv4Addr>) -> Result<Setup, Box<dyn std::error::Error>> {
    if let Some(explicit) = ip
        && !(explicit.is_private() || explicit.is_link_local() || explicit == Ipv4Addr::LOCALHOST)
    {
        eprintln!(
            "Warning: {explicit} is not a private, link-local, or loopback IPv4 address; the phone page will reject direct WebRTC links to it"
        );
    }
    let dir = StateDir::path()?;
    private_dir(&dir)?;
    let token = PairingCode::load(&dir)?;
    let ip = ip.or_else(lan_ip);
    let (local, tls) = match ip {
        Some(ip) => match tls_config(&dir, ip) {
            Ok(tls) => (Some(PageLink::Served { ip }), Some(tls)),
            Err(e) => {
                eprintln!("Wi-Fi fallback disabled, certificate problem: {e}");
                (None, None)
            }
        },
        None => (None, None),
    };
    let rtc = match rtc_cert(&dir) {
        Ok(cert) => Some(crate::rtc::Server::new(
            cert,
            ip.unwrap_or(Ipv4Addr::LOCALHOST),
        )),
        Err(e) => {
            eprintln!("Direct Wi-Fi disabled, certificate problem: {e}");
            None
        }
    };
    let wifi = ip
        .zip(rtc.as_ref())
        .map(|(ip, r)| r.link(ip))
        .or_else(|| local.clone());
    Ok(Setup {
        token,
        wifi,
        local,
        rtc,
        tls,
        state_dir: dir,
    })
}

pub const SIZES: [(u32, u32); 2] = [(1280, 720), (1920, 1080)];
pub const UHD: (u32, u32) = (3840, 2160);

pub fn saved_theme() -> String {
    StateDir::path()
        .ok()
        .and_then(|dir| fs::read_to_string(dir.join("theme")).ok())
        .unwrap_or_else(|| "system".into())
}

pub fn save_theme(choice: &str) -> io::Result<()> {
    write_private(&StateDir::path()?.join("theme"), choice.as_bytes())
}

pub fn saved_lang() -> crate::i18n::LangChoice {
    StateDir::path()
        .ok()
        .and_then(|dir| fs::read_to_string(dir.join("lang")).ok())
        .map(|text| crate::i18n::LangChoice::parse(&text))
        .unwrap_or_default()
}

pub fn save_lang(choice: crate::i18n::LangChoice) -> io::Result<()> {
    let dir = StateDir::path()?;
    private_dir(&dir)?;
    write_private(&dir.join("lang"), choice.id().as_bytes())
}

pub fn saved_size() -> Option<(u32, u32)> {
    let text = fs::read_to_string(StateDir::path().ok()?.join("size")).ok()?;
    let (w, h) = text.trim().split_once('x')?;
    let size = (w.parse().ok()?, h.parse().ok()?);
    SIZES.contains(&size).then_some(size)
}

pub fn save_size((w, h): (u32, u32)) {
    if let Ok(dir) = StateDir::path() {
        let _ = private_dir(&dir);
        let _ = write_private(&dir.join("size"), format!("{w}x{h}\n").as_bytes());
    }
}

pub fn read_orient(dir: &Path) -> Option<Orientation> {
    Orientation::parse(fs::read_to_string(dir.join("orient")).ok()?.trim())
}

pub fn write_orient(dir: &Path, orient: Orientation) {
    let _ = private_dir(dir);
    let _ = write_private(
        &dir.join("orient"),
        format!("{}\n", orient.encode()).as_bytes(),
    );
}

pub fn read_framing(dir: &Path) -> bool {
    fs::read_to_string(dir.join("framing")).is_ok_and(|text| text.trim() == "on")
}

pub fn write_framing(dir: &Path, on: bool) {
    let _ = private_dir(dir);
    let _ = write_private(&dir.join("framing"), if on { b"on\n" } else { b"off\n" });
}

pub fn read_name_tag(dir: &Path) -> NameTag {
    fs::read_to_string(dir.join("name-tag"))
        .map(|text| NameTag::parse(&text))
        .unwrap_or_default()
}

pub fn write_name_tag(dir: &Path, tag: &NameTag) {
    let _ = private_dir(dir);
    let _ = write_private(&dir.join("name-tag"), tag.encode().as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("akuku-setup-test-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect(label);
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    // The cases use Unix paths, which are not absolute on Windows.
    #[cfg(unix)]
    #[test]
    fn state_dir_rejects_empty_env() {
        for (xdg, home, want) in [
            (None, None, None),
            (Some(""), Some(""), None),
            (Some("relative/state"), None, None),
            (None, Some("relative/home"), None),
            (
                Some(""),
                Some("/var/tmp/test-home"),
                Some("/var/tmp/test-home/.local/state/akuku"),
            ),
            (
                Some("relative/xdg"),
                Some("/var/tmp/test-home"),
                Some("/var/tmp/test-home/.local/state/akuku"),
            ),
            (
                Some("/var/tmp/custom-xdg"),
                Some("/var/tmp/test-home"),
                Some("/var/tmp/custom-xdg/akuku"),
            ),
        ] {
            assert_eq!(
                StateDir::resolve_linux(xdg.map(OsStr::new), home.map(OsStr::new)).ok(),
                want.map(PathBuf::from),
                "xdg={xdg:?} home={home:?}"
            );
        }
    }

    #[test]
    fn write_private_mode_and_no_tmp_leftover() {
        let tmp = TempDir::new("write_private");
        let priv_dir = tmp.path.join("state");
        private_dir(&priv_dir).unwrap();
        #[cfg(unix)]
        {
            let mode = fs::metadata(&priv_dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }

        let target = priv_dir.join("pairing");
        write_private(&target, b"secret-1").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"secret-1");
        #[cfg(unix)]
        {
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        }

        write_private(&target, b"secret-2").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"secret-2");
        #[cfg(unix)]
        {
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Replacing a directory fails on rename; TempGuard must clean up the .tmp file.
        let sub_dir = priv_dir.join("dir_target");
        fs::create_dir(&sub_dir).unwrap();
        assert!(write_private(&sub_dir, b"fail").is_err());

        let leftovers: Vec<_> = fs::read_dir(&priv_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
    }

    #[test]
    fn reset_pairing_saves_a_new_code() {
        let tmp = TempDir::new("reset_pairing");
        let first = PairingCode::load(&tmp.path).unwrap();
        assert_eq!(PairingCode::load(&tmp.path).unwrap(), first);

        let second = PairingCode::reset_in(&tmp.path).unwrap();
        assert_ne!(second, first);
        assert_eq!(second.len(), 36);
        assert!(second.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(PairingCode::load(&tmp.path).unwrap(), second);
    }

    #[test]
    fn orient_roundtrips_through_a_given_state_dir() {
        let tmp = TempDir::new("orient");
        assert_eq!(read_orient(&tmp.path), None);
        write_orient(&tmp.path, Orientation::parse("90m").unwrap());
        assert_eq!(read_orient(&tmp.path), Orientation::parse("90m"));
        write_private(&tmp.path.join("orient"), b"bogus\n").unwrap();
        assert_eq!(
            read_orient(&tmp.path),
            None,
            "garbage on disk reads as unset"
        );
    }

    #[test]
    fn cert_validity_window_and_auto_renewal() {
        let now = UNIX_EPOCH + Duration::from_secs(1_760_000_000);
        let now_secs = CertStore::unix_secs(now).unwrap();
        let generated = CertStore::generate(vec!["akuku".into()], now).unwrap();
        let der = generated.cert.der().as_ref();

        let (nb, na) = CertStore::parse_validity(der).expect("validity parsed");
        assert!(nb <= now_secs);
        assert!(na > now_secs + 360 * 86_400);
        assert!(na - nb <= MAX_LIFETIME_SECS);
        assert!(CertStore::is_unexpired(der, now));
        assert!(CertStore::is_valid_managed(der, now));
        assert!(!CertStore::is_valid_managed(
            der,
            now + Duration::from_secs(360 * DAY_SECS)
        ));
        assert!(CertStore::is_unexpired(
            der,
            now + Duration::from_secs(360 * DAY_SECS)
        ));
        assert!(!CertStore::is_unexpired(
            der,
            now + Duration::from_secs(366 * DAY_SECS)
        ));

        // Legacy rcgen defaults (1975..4096) parse both UTCTime and GeneralizedTime, and trigger renewal.
        let legacy = rcgen::generate_simple_self_signed(vec!["akuku".into()]).unwrap();
        let legacy_der = legacy.cert.der().as_ref();
        assert!(CertStore::is_unexpired(legacy_der, now));
        assert!(!CertStore::is_valid_managed(legacy_der, now));

        let tmp = TempDir::new("cert_renew");
        let (c, k) = (tmp.path.join("rtc-cert.der"), tmp.path.join("rtc-key.der"));
        write_private(&c, legacy_der).unwrap();
        write_private(&k, &legacy.signing_key.serialize_der()).unwrap();

        let renewed = rtc_cert(&tmp.path).unwrap();
        assert_ne!(renewed.certificate, legacy_der);
        assert!(CertStore::is_valid_managed(
            &renewed.certificate,
            SystemTime::now()
        ));
        let reused = rtc_cert(&tmp.path).unwrap();
        assert_eq!(reused.certificate, renewed.certificate);

        let ip = Ipv4Addr::new(192, 0, 2, 10);
        let ip_dir = tmp.path.join(ip.to_string());
        private_dir(&ip_dir).unwrap();

        // Expired cert.pem is renewed automatically.
        let mut exp_params = rcgen::CertificateParams::new(vec![ip.to_string()]).unwrap();
        exp_params.not_before = rcgen::date_time_ymd(2020, 1, 1);
        exp_params.not_after = rcgen::date_time_ymd(2020, 2, 1);
        let exp_key = rcgen::KeyPair::generate().unwrap();
        let exp_cert = exp_params.self_signed(&exp_key).unwrap();
        write_private(&ip_dir.join("cert.pem"), exp_cert.pem().as_bytes()).unwrap();
        write_private(&ip_dir.join("key.pem"), exp_key.serialize_pem().as_bytes()).unwrap();

        assert!(tls_config(&tmp.path, ip).is_ok());
        let saved_certs = CertificateDer::pem_file_iter(ip_dir.join("cert.pem"))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(CertStore::is_valid_managed(
            saved_certs[0].as_ref(),
            SystemTime::now()
        ));

        // Valid user-provided mobile.pem is preserved, while expired mobile.pem is skipped.
        let (m_cert, m_key) = (ip_dir.join("mobile.pem"), ip_dir.join("mobile.key"));
        write_private(&m_cert, exp_cert.pem().as_bytes()).unwrap();
        write_private(&m_key, exp_key.serialize_pem().as_bytes()).unwrap();
        assert!(tls_config(&tmp.path, ip).is_ok());
        assert_eq!(fs::read_to_string(&m_cert).unwrap(), exp_cert.pem());

        write_private(&m_cert, legacy.cert.pem().as_bytes()).unwrap();
        write_private(&m_key, legacy.signing_key.serialize_pem().as_bytes()).unwrap();
        assert!(tls_config(&tmp.path, ip).is_ok());
        assert_eq!(fs::read_to_string(&m_cert).unwrap(), legacy.cert.pem());
    }
}
