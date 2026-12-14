//! Whose connection is it? On Android an app the user excluded from the VPN can still bind a socket
//! to the TUN interface by name (no permission needed), and its packets look like everyone else's.
//! That way it would learn the address of the VPN server. The system knows the owner of every
//! connection, so each one is checked before anything is sent on its behalf.
use crate::router::Network;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

/// (protocol, the app's address, where it goes) -> may it use the VPN.
pub type Check = Arc<dyn Fn(Network, SocketAddr, SocketAddr) -> bool + Send + Sync>;

static CHECK: Mutex<Option<Check>> = Mutex::new(None);
/// A lookup blocks for about a millisecond; a burst of connections must not start a burst of threads.
static TURNS: Semaphore = Semaphore::const_new(8);

/// None: no check (platforms where nobody can get in from the side).
pub fn set_check(c: Option<Check>) {
    *CHECK.lock().unwrap() = c;
}

pub async fn allowed(net: Network, src: SocketAddr, dst: SocketAddr) -> bool {
    let Some(check) = CHECK.lock().unwrap().clone() else { return true };
    // mDNS and SSDP are for the local network. Many apps share their ports, the system's own services
    // among them, so whose a packet from one is cannot be told.
    if net == Network::Udp && matches!(src.port(), 5353 | 1900) && crate::util::is_public(dst.ip()) {
        return false;
    }
    let Ok(_turn) = TURNS.acquire().await else { return false };
    let ok = tokio::task::spawn_blocking(move || !hides(net, src) && check(net, src, dst)).await.unwrap_or(false);
    if !ok {
        log::debug!("{} {dst}: not from an app in the VPN, dropped", if net == Network::Tcp { "tcp" } else { "udp" });
    }
    ok
}

/// Whether the socket behind a connection is tied to one network interface.
///
/// The system does not find such a socket by its addresses, so it looks for any socket with the same
/// port. An app from outside could pick a port that an app in the VPN uses for the other version of
/// IP, and pass for it. Ordinary apps never tie a socket to an interface, and it shows: a port of an
/// ordinary socket is taken on every interface, a port of a tied one is free on all the others.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn hides(net: Network, src: SocketAddr) -> bool {
    use socket2::{Domain, Protocol, Socket, Type};
    let free_elsewhere = || -> std::io::Result<()> {
        let (ty, proto) = if net == Network::Tcp { (Type::STREAM, Protocol::TCP) } else { (Type::DGRAM, Protocol::UDP) };
        let s = Socket::new(Domain::for_address(src), ty, Some(proto))?;
        if src.is_ipv6() {
            s.set_only_v6(true)?;
        }
        // older kernels do not let ordinary apps do it: neither us nor anybody else
        s.bind_device(Some(b"lo"))?;
        let any: std::net::IpAddr = if src.is_ipv6() { std::net::Ipv6Addr::UNSPECIFIED.into() } else { std::net::Ipv4Addr::UNSPECIFIED.into() };
        s.bind(&SocketAddr::new(any, src.port()).into())
    };
    free_elsewhere().is_ok()
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn hides(_: Network, _: SocketAddr) -> bool {
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use socket2::{Domain, Socket, Type};

    #[test]
    fn tied_sockets_show() {
        for (addr, net) in [("127.0.0.1:0", Network::Udp), ("[::1]:0", Network::Udp), ("127.0.0.1:0", Network::Tcp), ("[::1]:0", Network::Tcp)] {
            let a: SocketAddr = addr.parse().unwrap();
            let ty = if net == Network::Tcp { Type::STREAM } else { Type::DGRAM };
            let plain = Socket::new(Domain::for_address(a), ty, None).unwrap();
            plain.bind(&a.into()).unwrap();
            let src = plain.local_addr().unwrap().as_socket().unwrap();
            assert!(!hides(net, src), "an ordinary socket {src}");
        }
        // Tied to an interface other than "lo" (there is always one on a test machine).
        let Some(dev) = std::fs::read_dir("/sys/class/net").unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok()).find(|n| n != "lo") else { return };
        let tied = Socket::new(Domain::IPV4, Type::DGRAM, None).unwrap();
        if tied.bind_device(Some(dev.as_bytes())).is_err() {
            return; // an old kernel
        }
        tied.bind(&"0.0.0.0:0".parse::<SocketAddr>().unwrap().into()).unwrap();
        let src = tied.local_addr().unwrap().as_socket().unwrap();
        assert!(hides(Network::Udp, src), "a socket tied to {dev}");
    }
}
