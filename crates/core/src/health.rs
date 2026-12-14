//! Connectivity watchdog: if tunnelled connections keep failing for `LIMIT` and then
//! `MISSES` server checks in a row fail too, the VPN is turned off, so the device is
//! never left without internet. A short drop (lift, tunnel, Wi-Fi to LTE) or no network
//! at all does not turn it off.
use crate::addr::{Addr, Host};
use crate::outbound::Outbound;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
// tokio's clock: the same as std in the app, controllable in tests
use tokio::time::Instant;
use tokio::io::{AsyncReadExt, ReadBuf};

pub const LIMIT: Duration = Duration::from_secs(20);
/// Server checks that must fail in a row, `RETRY` apart, before giving up.
const MISSES: u32 = 3;
const RETRY: Duration = Duration::from_secs(5);

/// Milliseconds since `start` of the first connection attempt that has not seen
/// a success since (0 = nothing pending).
pub struct Health {
    start: Instant,
    pending_since: AtomicU64,
    /// Rings when something starts to wait for the server; the watchdog sleeps until then.
    waiting: tokio::sync::Notify,
}

impl Default for Health {
    fn default() -> Self {
        Health { start: Instant::now(), pending_since: AtomicU64::new(0), waiting: Default::default() }
    }
}

impl Health {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }
    /// A tunnelled connection is being attempted.
    pub fn attempt(&self) {
        if self.pending_since.compare_exchange(0, self.now(), Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            self.waiting.notify_one();
        }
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

/// A connection to the server that tells `Health` when something has really come back. That it
/// opened proves nothing: one more tunnel on a shared connection (HTTP/2, QUIC) opens without a word
/// from the server.
pub struct Heard<'a, S> {
    pub stream: S,
    pub health: Option<&'a Health>,
}

impl<S: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for Heard<'_, S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let r = Pin::new(&mut this.stream).poll_read(cx, buf);
        if buf.filled().len() > before {
            if let Some(h) = this.health.take() {
                h.ok();
            }
        }
        r
    }
}

impl<S: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for Heard<'_, S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(cx, b)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

/// Real request through the outbound: HTTP 204 check. Ok(()) if any response bytes arrive.
pub async fn probe(ob: &Arc<dyn Outbound>) -> io::Result<()> {
    probe_for(ob, Duration::from_secs(4)).await
}

/// The check before the VPN is announced: a slow mobile network gets a second, longer try, a
/// server that refuses does not.
pub async fn first_check(ob: &Arc<dyn Outbound>) -> io::Result<()> {
    let mut r = probe_for(ob, Duration::from_secs(5)).await;
    if r.as_ref().is_err_and(|e| e.kind() == io::ErrorKind::TimedOut) {
        log::info!("server check: no answer in 5 s, once more");
        r = probe_for(ob, Duration::from_secs(8)).await;
    }
    match r {
        Ok(()) => {
            log::info!("server check ok");
            Ok(())
        }
        Err(e) => {
            log::error!("server check failed: {e} ({})", crate::tools::explain(&e));
            Err(io::Error::new(io::ErrorKind::NotConnected, format!("server check failed [{}]: {e}", crate::tools::cause(&e))))
        }
    }
}

async fn probe_for(ob: &Arc<dyn Outbound>, limit: Duration) -> io::Result<()> {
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
    tokio::time::timeout(limit, fut)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "probe timed out"))?
}

/// Runs until connectivity is lost for good; returns the reason.
pub async fn watchdog(h: &Health, ob: Arc<dyn Outbound>) -> io::Error {
    watch(h, ob, crate::net::online).await
}

async fn watch(h: &Health, ob: Arc<dyn Outbound>, online: fn() -> bool) -> io::Error {
    let mut misses = 0u32;
    let mut network = crate::net::generation();
    loop {
        let Some(f) = h.failing_for() else {
            misses = 0;
            h.waiting.notified().await;
            continue;
        };
        if crate::net::generation() != network {
            // another network: what failed on the old one does not count
            network = crate::net::generation();
            misses = 0;
            h.ok();
            h.attempt();
            continue;
        }
        if f < LIMIT {
            tokio::time::sleep(LIMIT - f).await;
            continue;
        }
        match probe(&ob).await {
            Ok(()) => {
                h.ok();
                misses = 0;
            }
            // The device has no network at all: nothing to fall back to, nothing leaks. Wait for it.
            Err(e) if offline(&e) || !online() => {
                misses = 0;
                tokio::time::sleep(RETRY).await;
            }
            Err(e) => {
                misses += 1;
                if misses < MISSES {
                    log::warn!("server check {misses}/{MISSES} failed: {e} ({})", crate::tools::explain(&e));
                    if misses == 1 {
                        // Maybe only the connections are dead, not the server (a frozen flow, a server
                        // that was restarted): the next try makes a new one.
                        crate::net::renew();
                        network = crate::net::generation();
                    } else {
                        tokio::time::sleep(RETRY).await;
                    }
                    continue;
                }
                let secs = h.failing_for().unwrap_or(f).as_secs();
                log::error!("no connection for {secs}s: {e} ({}), turning the VPN off", crate::tools::explain(&e));
                return io::Error::new(io::ErrorKind::NotConnected, format!("no connection for {secs}s [{}], VPN turned off", crate::tools::cause(&e)));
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
        let e = watch(&h, Arc::new(Dead), || true).await;
        assert_eq!(e.kind(), io::ErrorKind::NotConnected);
        let t = t0.elapsed();
        assert!(t >= LIMIT && t < Duration::from_secs(60), "after {t:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn watchdog_sleeps_while_all_is_well() {
        let h = Health::default();
        for _ in 0..50 {
            h.attempt();
            h.ok();
        }
        let r = tokio::time::timeout(Duration::from_secs(86_400), watch(&h, Arc::new(Dead), || true)).await;
        assert!(r.is_err(), "a day without trouble and it gave up");
    }

    /// Protocols over UDP (and a call's local port) only time out when the phone has no network.
    /// That must not turn the VPN off: the traffic would go around it once the network is back.
    #[tokio::test(start_paused = true)]
    async fn watchdog_waits_without_a_network() {
        struct Silent;
        #[async_trait::async_trait]
        impl Outbound for Silent {
            async fn connect_tcp(&self, _: &Addr, _: &[u8]) -> io::Result<crate::stream::BoxStream> {
                std::future::pending().await
            }
        }
        let h = Health::default();
        h.attempt();
        let r = tokio::time::timeout(Duration::from_secs(3600), watch(&h, Arc::new(Silent), || false)).await;
        assert!(r.is_err(), "an hour in the underground and it gave up");
    }
}
