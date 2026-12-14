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
    let Ok(_turn) = TURNS.acquire().await else { return false };
    let ok = tokio::task::spawn_blocking(move || check(net, src, dst)).await.unwrap_or(false);
    if !ok {
        log::debug!("{} {dst}: not from an app in the VPN, dropped", if net == Network::Tcp { "tcp" } else { "udp" });
    }
    ok
}
