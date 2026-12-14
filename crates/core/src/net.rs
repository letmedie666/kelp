//! What network the device is on. The app says when it changes (Wi-Fi to mobile data and back);
//! connections made on the old one are not used for anything new from that moment, instead of being
//! found dead half a minute later.
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

static GENERATION: AtomicU64 = AtomicU64::new(1);
static CHANGED: Notify = Notify::const_new();
/// DNS servers of the network itself (the provider's or the router's).
static DNS: Mutex<Vec<IpAddr>> = Mutex::new(Vec::new());
static IPV6: Mutex<Option<(u64, Instant, bool)>> = Mutex::new(None);

/// Grows with every change of network.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The device moved to another network, which has these DNS servers.
pub fn changed(dns: Vec<IpAddr>) {
    set_dns(dns);
    renew();
    log::info!("network changed: new connections from here on");
}

/// The connections made so far are not trusted any more: everything new starts afresh.
pub fn renew() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
    crate::transport::expire_resolved();
    CHANGED.notify_waiters();
}

/// Resolves at the next `changed`.
pub async fn on_change() {
    CHANGED.notified().await
}

pub fn set_dns(dns: Vec<IpAddr>) {
    *DNS.lock().unwrap() = dns;
}

pub fn dns() -> Vec<IpAddr> {
    DNS.lock().unwrap().clone()
}

/// Whether there is a way out at all (no Wi-Fi, no mobile data: there is none). Asks the routing
/// table, sends nothing. Protocols over UDP do not notice it by themselves: they just hear nothing.
pub fn online() -> bool {
    ["1.1.1.1:53", "[2001:4860:4860::8888]:53"].iter().any(|a| {
        let far: SocketAddr = a.parse().unwrap();
        crate::sys::std_udp_socket(far.is_ipv6()).and_then(|s| s.connect(far)).is_ok()
    })
}

/// Whether this network has IPv6 at all. Asks the routing table, sends nothing.
pub fn has_ipv6() -> bool {
    let mut g = IPV6.lock().unwrap();
    if let Some((gen, at, v)) = *g {
        if gen == generation() && at.elapsed() < Duration::from_secs(60) {
            return v;
        }
    }
    let far: SocketAddr = "[2001:4860:4860::8888]:53".parse().unwrap();
    let v = crate::sys::std_udp_socket(true).and_then(|s| s.connect(far)).is_ok();
    *g = Some((generation(), Instant::now(), v));
    v
}
