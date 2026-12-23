use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rustls::ServerConfig;
use tokio::sync::watch;

use crate::iphone::Hotspot;
use crate::rtc;
use crate::shared::{PageLink, Shared};

/// The computer's address on the local network. It appears when Wi-Fi comes up after Akuku and
/// changes with the network, and the QR code has to follow it.
pub struct Network {
    pub state_dir: PathBuf,
    pub rtc: Option<Arc<rtc::Server>>,
}

/// How a phone reaches Akuku at one address.
pub struct Reach {
    /// The link in the QR code.
    pub wifi: Option<PageLink>,
    /// The page served by this computer, for a network without internet.
    local: Option<PageLink>,
    pub tls: Option<Arc<ServerConfig>>,
}

impl Network {
    /// The private address of the default route. Connecting a UDP socket sends nothing.
    pub fn address() -> Option<Ipv4Addr> {
        let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
        sock.connect("192.0.2.1:9").ok()?;
        match sock.local_addr().ok()?.ip() {
            IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        }
    }

    /// Only an address of this computer can be bound.
    fn is_ours(ip: Ipv4Addr) -> bool {
        UdpSocket::bind((ip, 0)).is_ok()
    }

    /// Keeps the address while the computer has it: a VPN that takes over the default route does
    /// not break the code on the screen. An iPhone hotspot gives way, because it has its own code.
    /// Without looking at the adapters it cannot tell a VPN from a network: when the VPN's address
    /// is the only one left, that one is taken and kept.
    fn next(
        current: Option<Ipv4Addr>,
        is_ours: impl Fn(Ipv4Addr) -> bool,
        address: impl Fn() -> Option<Ipv4Addr>,
    ) -> Option<Ipv4Addr> {
        current
            .filter(|&ip| !Hotspot::is_hotspot(ip.into()) && is_ours(ip))
            .or_else(address)
    }

    pub fn reach(&self, ip: Option<Ipv4Addr>) -> Reach {
        let tls = ip.and_then(|ip| {
            crate::setup::tls_config(&self.state_dir, ip)
                .inspect_err(|e| eprintln!("Wi-Fi fallback disabled, certificate problem: {e}"))
                .ok()
        });
        let local = ip
            .filter(|_| tls.is_some())
            .map(|ip| PageLink::Served { ip });
        let wifi = ip
            .zip(self.rtc.as_ref())
            .map(|(ip, rtc)| rtc.link(ip))
            .or_else(|| local.clone());
        Reach { wifi, local, tls }
    }

    pub fn watch(
        self,
        shared: Arc<Shared>,
        mut ip: Option<Ipv4Addr>,
        tls: watch::Sender<Option<Arc<ServerConfig>>>,
    ) {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let next = Self::next(ip, Self::is_ours, Self::address);
            if next == ip {
                continue;
            }
            ip = next;
            let reach = self.reach(ip);
            if reach.tls.is_some() {
                tls.send_replace(reach.tls.clone());
            }
            reach.print(&shared.pairing().token);
            shared.set_wifi_link(reach.wifi);
        }
    }
}

impl Reach {
    pub fn print(&self, token: &str) {
        match &self.wifi {
            Some(link) => println!(
                "Wi-Fi: scan the code in the window or open on the phone:\n       {}",
                link.url(token)
            ),
            None => println!(
                "Wi-Fi: no local network address found, waiting for a network (or use --ip)"
            ),
        }
        if let Some(link) = self
            .local
            .as_ref()
            .filter(|l| Some(*l) != self.wifi.as_ref())
        {
            println!(
                "       without internet (the browser will warn about the certificate):\n       {}",
                link.url(token)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_network_but_keeps_an_address_that_still_works() {
        const WIFI: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 10);
        const OTHER: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 7);
        const HOTSPOT: Ipv4Addr = Ipv4Addr::new(172, 20, 10, 2);
        for (what, current, ours, route, want) in [
            ("Wi-Fi came up", None, vec![WIFI], Some(WIFI), Some(WIFI)),
            ("no network yet", None, vec![], None, None),
            (
                "joined another network",
                Some(WIFI),
                vec![OTHER],
                Some(OTHER),
                Some(OTHER),
            ),
            ("Wi-Fi is gone", Some(WIFI), vec![], None, None),
            (
                "a VPN took the route",
                Some(WIFI),
                vec![WIFI, OTHER],
                Some(OTHER),
                Some(WIFI),
            ),
            (
                "Wi-Fi after a hotspot",
                Some(HOTSPOT),
                vec![HOTSPOT, WIFI],
                Some(WIFI),
                Some(WIFI),
            ),
        ] {
            let got = Network::next(current, |ip| ours.contains(&ip), || route);
            assert_eq!(got, want, "{what}");
        }
    }
}
