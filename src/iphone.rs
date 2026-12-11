use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use crate::rtc;
use crate::shared::Shared;

/// An iPhone with Personal Hotspot on keeps 172.20.10.1 and gives the computer an address
/// in 172.20.10.0/28, also over a USB cable. The phone page then reaches Akuku at that
/// address and the video stays on the cable.
pub struct Hotspot;

impl Hotspot {
    const PHONE: Ipv4Addr = Ipv4Addr::new(172, 20, 10, 1);

    pub fn is_hotspot(ip: IpAddr) -> bool {
        matches!(ip, IpAddr::V4(v4) if matches!(v4.octets(), [172, 20, 10, 0..=15]))
    }

    fn is_client(ip: Ipv4Addr) -> bool {
        matches!(ip.octets(), [172, 20, 10, 2..=14])
    }

    fn address() -> Option<Ipv4Addr> {
        let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
        sock.connect((Self::PHONE, 9)).ok()?;
        match sock.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if Self::is_client(ip) => Some(ip),
            _ => None,
        }
    }

    pub fn watch(shared: Arc<Shared>, rtc: Arc<rtc::Server>) {
        let mut last = None;
        loop {
            let ip = Self::address();
            if ip != last {
                last = ip;
                let link = ip.map(|ip| rtc.link(ip));
                match &link {
                    Some(link) => println!(
                        "iPhone: Personal Hotspot found, scan the code in the window or open on the iPhone:\n       {}",
                        link.url(&shared.pairing().token)
                    ),
                    None => println!("iPhone: Personal Hotspot gone"),
                }
                shared.set_iphone_link(link);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hotspot_clients_count() {
        assert!(Hotspot::is_client(Ipv4Addr::new(172, 20, 10, 2)));
        assert!(Hotspot::is_client(Ipv4Addr::new(172, 20, 10, 14)));
        assert!(!Hotspot::is_client(Hotspot::PHONE));
        assert!(!Hotspot::is_client(Ipv4Addr::new(172, 20, 10, 15)));
        assert!(!Hotspot::is_client(Ipv4Addr::new(172, 20, 11, 2)));
        assert!(!Hotspot::is_client(Ipv4Addr::new(192, 168, 1, 20)));
        assert!(Hotspot::is_hotspot(IpAddr::V4(Hotspot::PHONE)));
        assert!(!Hotspot::is_hotspot(IpAddr::V4(Ipv4Addr::new(
            172, 20, 10, 16
        ))));
    }
}
