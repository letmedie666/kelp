//! Connectivity watchdog: if tunnelled connections keep failing for `LIMIT` and then
//! `MISSES` server checks in a row fail too, the VPN is turned off, so the device is
//! never left without internet. A short drop (lift, tunnel, Wi-Fi to LTE) or no network
//! at all does not turn it off.
use crate::addr::{Addr, Host};
use crate::outbound::Outbound;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
// tokio's clock: the same as std in the app, controllable in tests
use tokio::time::Instant;
use tokio::io::AsyncReadExt;

pub const LIMIT: Duration = Duration::from_secs(20);
/// Server checks that must fail in a row, `RETRY` apart, before giving up.
const MISSES: u32 = 3;
const RETRY: Duration = Duration::from_secs(5);

/// Milliseconds since `start` of the first connection attempt that has not seen
/// a success since (0 = nothing pending).
pub struct Health {
    start: Instant,
    pending_since: AtomicU64,
}

impl Default for Health {
    fn default() -> Self {
        Health { start: Instant::now(), pending_since: AtomicU64::new(0) }
    }
}

impl Health {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }
    /// A tunnelled connection is being attempted.
    pub fn attempt(&self) {
        let _ = self.pending_since.compare_exchange(0, self.now(), Ordering::Relaxed, Ordering::Relaxed);
    }
    /// Something worked: traffic flows.
    pub fn ok(&self) {
        self.pending_since.store(0, Ordering::Relaxed);
    }
    /// How long attempts have been failing (None if all fine / idle).
    pub fn failing_for(&self) -> Option<Duration> {
        match self.pending_since.load(Ordering::Relaxed) {
            0 => None,
            t => Some(Duration::from_millis(self.now().saturating_sub(t))),
        }
    }
}

/// Real request through the outbound: HTTP 204 check. Ok(()) if any response bytes arrive.
pub async fn probe(ob: &Arc<dyn Outbound>) -> io::Result<()> {
    let dst = Addr::new(Host::Domain("cp.cloudflare.com".into()), 80);
    let req = b"GET /generate_204 HTTP/1.1\r\nHost: cp.cloudflare.com\r\nConnection: close\r\n\r\n";
    let fut = async {
        let mut s = ob.connect_tcp(&dst, req).await?;
        let mut b = [0u8; 16];
        let n = s.read(&mut b).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "probe: empty reply"));
        }
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(4), fut)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "probe timed out"))?
}

/// Runs until connectivity is lost for good; returns the reason.
pub async fn watchdog(h: &Health, ob: Arc<dyn Outbound>) -> io::Error {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut misses = 0u32;
    loop {
        tick.tick().await;
        let Some(f) = h.failing_for() else {
            misses = 0;
            continue;
        };
        if f < LIMIT {
            continue;
        }
        match probe(&ob).await {
            Ok(()) => {
                h.ok();
                misses = 0;
            }
            // The device has no network at all: nothing to fall back to, nothing leaks. Wait for it.
            Err(e) if offline(&e) => {
                misses = 0;
                tokio::time::sleep(RETRY).await;
            }
            Err(e) => {
                misses += 1;
                if misses < MISSES {
                    log::warn!("server check {misses}/{MISSES} failed: {e} ({})", crate::tools::explain(&e));
                    tokio::time::sleep(RETRY).await;
                    continue;
                }
                let secs = h.failing_for().unwrap_or(f).as_secs();
                log::error!("no connection for {secs}s: {e} ({}), turning the VPN off", crate::tools::explain(&e));
                return io::Error::new(io::ErrorKind::NotConnected, format!("no connection for {secs}s, VPN turned off"));
            }
        }
    }
}

/// No route out at all (the phone or PC lost its network), as opposed to a dead server.
fn offline(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NetworkUnreachable | io::ErrorKind::NetworkDown)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracking() {
        let h = Health::default();
        assert!(h.failing_for().is_none());
        h.attempt();
        std::thread::sleep(Duration::from_millis(20));
        h.attempt(); // keeps the first timestamp
        assert!(h.failing_for().unwrap() >= Duration::from_millis(20));
        h.ok();
        assert!(h.failing_for().is_none());
    }

    struct Dead;
    #[async_trait::async_trait]
    impl Outbound for Dead {
        async fn connect_tcp(&self, _: &Addr, _: &[u8]) -> io::Result<crate::stream::BoxStream> {
            Err(io::ErrorKind::ConnectionRefused.into())
        }
    }

    #[test]
    fn offline_is_not_a_dead_server() {
        assert!(offline(&io::ErrorKind::NetworkUnreachable.into()));
        assert!(!offline(&io::ErrorKind::ConnectionRefused.into()));
        assert!(!offline(&io::ErrorKind::TimedOut.into()));
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_fires_after_limit() {
        let h = Health::default();
        h.attempt();
        let t0 = tokio::time::Instant::now();
        let e = watchdog(&h, Arc::new(Dead)).await;
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        let _ = t0;
    }
}
