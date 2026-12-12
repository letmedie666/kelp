//! Live counters for the app UI: traffic, connection stage, ping.
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering::Relaxed};
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub static UP: AtomicU64 = AtomicU64::new(0);
pub static DOWN: AtomicU64 = AtomicU64::new(0);
/// 0 idle, 10 starting, 35 server reached, 60 encrypted, 85 server answered, 100 tunnel up.
pub static STAGE: AtomicU8 = AtomicU8::new(0);
pub static PING_MS: AtomicU32 = AtomicU32::new(0);

pub const STARTING: u8 = 10;
pub const REACHED: u8 = 35;
pub const ENCRYPTED: u8 = 60;
pub const ANSWERED: u8 = 85;
pub const UP_STAGE: u8 = 100;

/// Raises the stage while connecting (never lowers it). A server test (`TEST_RTT` scope) leaves
/// it alone: the stage on screen belongs to the connection being made.
pub fn stage(s: u8) {
    if TEST_RTT.try_with(|_| ()).is_ok() {
        return;
    }
    STAGE.fetch_max(s, Relaxed);
}

tokio::task_local! {
    /// Set inside a URL test: the dialer records the handshake round trip here.
    pub static TEST_RTT: std::cell::Cell<u32>;
}

/// Latest round-trip time to the proxy server.
pub fn ping(d: std::time::Duration) {
    let ms = d.as_millis().clamp(1, u32::MAX as u128) as u32;
    // inside a server test the number is the test's, not the live connection's
    if TEST_RTT.try_with(|c| if c.get() == 0 { c.set(ms) }).is_err() {
        PING_MS.store(ms, Relaxed);
    }
}

pub fn reset() {
    UP.store(0, Relaxed);
    DOWN.store(0, Relaxed);
    STAGE.store(0, Relaxed);
    PING_MS.store(0, Relaxed);
}

/// Counts bytes of the client side: reads = upload, writes = download.
pub struct Counted<S>(pub S);

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let r = Pin::new(&mut self.get_mut().0).poll_read(cx, buf);
        UP.fetch_add((buf.filled().len() - before) as u64, Relaxed);
        r
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        let r = Pin::new(&mut self.get_mut().0).poll_write(cx, b);
        if let Poll::Ready(Ok(n)) = &r {
            DOWN.fetch_add(*n as u64, Relaxed);
        }
        r
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
    }
}
