use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

pub struct Setup {
    pub token: String,
    pub wifi_url: Option<String>,
    pub local_url: Option<String>,
    pub rtc: Option<crate::rtc::Server>,
    pub tls: Option<Arc<ServerConfig>>,
}

#[cfg(target_os = "linux")]
fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    base.join("akuku")
}

#[cfg(not(target_os = "linux"))]
fn state_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".")).join("akuku")
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    dir.mode(0o700);
    dir.create(path)
}

fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut f = options.open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    fs::rename(tmp, path)
}

fn token(dir: &Path) -> io::Result<String> {
    let path = dir.join("pairing");
    if let Ok(t) = fs::read_to_string(&path) {
        let t = t.trim();
        if t.len() >= 16 && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Ok(t.to_string());
        }
    }
    let mut bytes = [0u8; 18];
    rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("no system randomness"))?;
    let t: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_private(&path, t.as_bytes())?;
    Ok(t)
}

fn lan_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

fn tls_config(dir: &Path, ip: Ipv4Addr) -> Result<Arc<ServerConfig>, Box<dyn std::error::Error>> {
    let dir = dir.join(ip.to_string());
    private_dir(&dir)?;
    let pairs = [("mobile.pem", "mobile.key"), ("cert.pem", "key.pem")];
    let found = pairs.iter().map(|(c, k)| (dir.join(c), dir.join(k))).find(|(c, k)| c.exists() && k.exists());
    let (cert, key) = match found {
        Some(pair) => pair,
        None => {
            let generated = rcgen::generate_simple_self_signed(vec![ip.to_string(), "127.0.0.1".into()])?;
            let (c, k) = (dir.join("cert.pem"), dir.join("key.pem"));
            write_private(&k, generated.signing_key.serialize_pem().as_bytes())?;
            write_private(&c, generated.cert.pem().as_bytes())?;
            (c, k)
        }
    };
    let certs = CertificateDer::pem_file_iter(&cert)?.collect::<Result<Vec<_>, _>>()?;
    let key = PrivateKeyDer::from_pem_file(&key)?;
    let mut config = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn rtc_cert(dir: &Path) -> Result<crate::rtc::Cert, Box<dyn std::error::Error>> {
    let (c, k) = (dir.join("rtc-cert.der"), dir.join("rtc-key.der"));
    if let (Ok(certificate), Ok(private_key)) = (fs::read(&c), fs::read(&k)) {
        return Ok(crate::rtc::Cert { certificate, private_key });
    }
    let pair = rcgen::generate_simple_self_signed(vec!["akuku".into()])?;
    let cert = crate::rtc::Cert { certificate: pair.cert.der().to_vec(), private_key: pair.signing_key.serialize_der() };
    write_private(&k, &cert.private_key)?;
    write_private(&c, &cert.certificate)?;
    Ok(cert)
}

pub fn prepare(ip: Option<Ipv4Addr>) -> Result<Setup, Box<dyn std::error::Error>> {
    let dir = state_dir();
    private_dir(&dir)?;
    let token = token(&dir)?;
    let ip = ip.or_else(lan_ip);
    let (local_url, tls) = match ip {
        Some(ip) => match tls_config(&dir, ip) {
            Ok(tls) => (Some(format!("https://{ip}:{}/#t={token}", crate::WIFI_PORT)), Some(tls)),
            Err(e) => {
                eprintln!("Wi-Fi fallback disabled, certificate problem: {e}");
                (None, None)
            }
        },
        None => (None, None),
    };
    let rtc = ip.and_then(|ip| match rtc_cert(&dir) {
        Ok(cert) => Some(crate::rtc::Server::new(cert, ip, token.clone())),
        Err(e) => {
            eprintln!("Direct Wi-Fi disabled, certificate problem: {e}");
            None
        }
    });
    let wifi_url = rtc.as_ref().map(|r| format!("{}#{}", crate::PAGE, r.fragment(crate::WIFI_PORT))).or_else(|| local_url.clone());
    Ok(Setup { token, wifi_url, local_url, rtc, tls })
}

pub const SIZES: [(u32, u32); 2] = [(1280, 720), (1920, 1080)];
pub const UHD: (u32, u32) = (3840, 2160);

pub fn saved_size() -> Option<(u32, u32)> {
    let text = fs::read_to_string(state_dir().join("size")).ok()?;
    let (w, h) = text.trim().split_once('x')?;
    let size = (w.parse().ok()?, h.parse().ok()?);
    SIZES.contains(&size).then_some(size)
}

pub fn save_size((w, h): (u32, u32)) {
    let _ = fs::write(state_dir().join("size"), format!("{w}x{h}\n"));
}
