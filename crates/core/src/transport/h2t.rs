//! HTTP/2 based transports: gRPC ("gun", Xray-compatible) and XHTTP
//! (stream-one, stream-up, packet-up). One h2 connection carries many tunnels.
use super::BaseDialer;
use crate::config::TransportConfig;
use crate::stream::BoxStream;
use crate::util::{invalid, other};
use bytes::{Buf, Bytes, BytesMut};
use h2::client::{ResponseFuture, SendRequest};
use h2::{RecvStream, SendStream};
use http::{Method, Request};
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Mutex;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";
const MAX_STREAMS_PER_CONN: usize = 32;

struct Conn {
    send: SendRequest<Bytes>,
    streams: Arc<AtomicUsize>,
    live: Arc<Live>,
    /// The network it was made on (`net::generation`).
    network: u64,
}

/// Quiet this long, a connection is checked with a PING before it gets a new tunnel.
const IDLE_CHECK: Duration = Duration::from_secs(30);
/// With tunnels open, a PING goes out when nothing came in for this long.
const KEEPALIVE: Duration = Duration::from_secs(25);

/// A connection's pulse. A TCP link the NAT or the server dropped without a word (phone asleep,
/// network switch, a "frozen" flow, a rebooted VPS) still looks open to h2, and every tunnel put
/// on it would hang for many minutes. A PING that gets no PONG closes it, and the next tunnel
/// dials a fresh one.
struct Live {
    t0: std::time::Instant,
    last_rx: AtomicU64,
    ping: Mutex<Option<h2::PingPong>>,
    driver: std::sync::Mutex<Option<tokio::task::AbortHandle>>,
    dead: AtomicBool,
}

impl Live {
    fn touch(&self) {
        self.last_rx.store(self.t0.elapsed().as_millis() as u64, Ordering::Relaxed);
    }
    fn idle(&self) -> Duration {
        Duration::from_millis((self.t0.elapsed().as_millis() as u64).saturating_sub(self.last_rx.load(Ordering::Relaxed)))
    }
    fn dead(&self) -> bool {
        self.dead.load(Ordering::Relaxed)
    }
    /// PING, PONG within `wait`; otherwise the connection is closed (its tunnels end at once).
    async fn check(&self, wait: Duration) -> bool {
        let ok = match self.ping.lock().await.as_mut() {
            Some(p) => matches!(tokio::time::timeout(wait, p.ping(h2::Ping::opaque())).await, Ok(Ok(_))),
            None => true,
        };
        if ok {
            self.touch();
        } else {
            self.kill();
        }
        ok
    }
    fn kill(&self) {
        self.dead.store(true, Ordering::Relaxed);
        if let Some(h) = self.driver.lock().unwrap().take() {
            h.abort();
        }
    }
}

/// Shares h2 connections between tunnels.
pub struct H2Pool {
    base: Arc<BaseDialer>,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    conn: Option<Conn>,
    failed: crate::transport::Failure,
}

/// Decrements the per-connection stream counter when a tunnel ends; tells the connection's
/// pulse when data comes in.
struct StreamGuard(Arc<AtomicUsize>, Arc<Live>);
impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl H2Pool {
    pub fn new(base: Arc<BaseDialer>) -> Self {
        H2Pool { base, slot: Default::default() }
    }

    async fn get(&self) -> io::Result<(SendRequest<Bytes>, StreamGuard)> {
        let came = std::time::Instant::now();
        let mut g = self.slot.lock().await;
        g.failed.since(came)?;
        if let Some(c) = g.conn.as_ref().filter(|c| c.network == crate::net::generation()) {
            // quiet for a while: make sure the server is still there before adding a tunnel
            if !c.live.dead() && c.streams.load(Ordering::Relaxed) < MAX_STREAMS_PER_CONN && (c.live.idle() < IDLE_CHECK || c.live.check(Duration::from_secs(4)).await) {
                if let Ok(s) = c.send.clone().ready().await {
                    c.streams.fetch_add(1, Ordering::Relaxed);
                    return Ok((s, StreamGuard(c.streams.clone(), c.live.clone())));
                }
            }
        }
        let c = match self.dial().await {
            Ok(c) => c,
            Err(e) => return Err(g.failed.set(e)),
        };
        let guard = StreamGuard(c.streams.clone(), c.live.clone());
        let send = c.send.clone();
        g.conn = Some(c);
        drop(g);
        Ok((send.ready().await.map_err(other)?, guard))
    }

    /// A new connection, already counting the tunnel it was made for.
    async fn dial(&self) -> io::Result<Conn> {
        let network = crate::net::generation();
        let io = self.base.dial().await?;
        let (send, mut conn) = h2::client::Builder::new()
            // one download must not be held back by the window: 2 MB is 400 Mbit/s at 40 ms
            .initial_window_size(2 << 20)
            .initial_connection_window_size(4 << 20)
            .handshake::<_, Bytes>(io)
            .await
            .map_err(other)?;
        let live = Arc::new(Live {
            t0: std::time::Instant::now(),
            last_rx: AtomicU64::new(0),
            ping: Mutex::new(conn.ping_pong()),
            driver: std::sync::Mutex::new(None),
            dead: AtomicBool::new(false),
        });
        let l2 = live.clone();
        let driver = tokio::spawn(async move {
            if let Err(e) = conn.await {
                log::debug!("h2 connection closed: {e}");
            }
            l2.dead.store(true, Ordering::Relaxed);
        });
        *live.driver.lock().unwrap() = Some(driver.abort_handle());
        let streams = Arc::new(AtomicUsize::new(1));
        // Keepalive only while tunnels are open and the line is quiet: an idle phone stays asleep.
        let (l3, s3) = (live.clone(), streams.clone());
        tokio::spawn(async move {
            loop {
                let moved = tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(10)) => false,
                    // The network changed. If the old one is gone, its tunnels must end now, so that
                    // the apps connect again; if it still works for a while, they may finish.
                    _ = crate::net::on_change() => true,
                };
                if moved {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                if l3.dead() {
                    break;
                }
                let wait = if moved { Duration::from_secs(3) } else { Duration::from_secs(10) };
                if s3.load(Ordering::Relaxed) > 0 && (moved || l3.idle() >= KEEPALIVE) && !l3.check(wait).await {
                    log::warn!("h2: no answer from the server, connection dropped (its tunnels reconnect)");
                    break;
                }
            }
        });
        Ok(Conn { send, streams, live, network })
    }

    async fn open(&self, req: Request<()>, end: bool) -> io::Result<(ResponseFuture, SendStream<Bytes>, StreamGuard)> {
        let (mut s, guard) = self.get().await?;
        let (resp, send) = s.send_request(req, end).map_err(other)?;
        Ok((resp, send, guard))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum XhttpMode {
    StreamOne,
    StreamUp,
    PacketUp,
}

pub struct H2Transport(Arc<H2Inner>);

struct H2Inner {
    pool: H2Pool,
    authority: String,
    scheme: &'static str,
    kind: H2Kind,
    headers: Vec<(String, String)>,
}

enum H2Kind {
    Grpc { path: String },
    Xhttp { path: String, query: String, mode: XhttpMode },
}

impl H2Transport {
    pub fn new(base: Arc<BaseDialer>, t: &TransportConfig, sni: &str, secure: bool, reality: bool) -> io::Result<Self> {
        let authority = if t.host.is_empty() { sni.to_string() } else { t.host.clone() };
        let kind = match t.kind.as_str() {
            "grpc" => {
                let svc = if t.service_name.is_empty() { t.path.trim_matches('/') } else { t.service_name.as_str() };
                let path = if svc.starts_with('/') { svc.split('|').next().unwrap_or(svc).to_string() } else { format!("/{}/Tun", path_escape(svc)) };
                H2Kind::Grpc { path }
            }
            "xhttp" | "splithttp" => {
                let (p, q) = t.path.split_once('?').unwrap_or((t.path.as_str(), ""));
                let mut path = if p.starts_with('/') { p.to_string() } else { format!("/{p}") };
                if !path.ends_with('/') {
                    path.push('/');
                }
                let mode = match t.mode.as_str() {
                    "stream-one" => XhttpMode::StreamOne,
                    "stream-up" => XhttpMode::StreamUp,
                    "packet-up" => XhttpMode::PacketUp,
                    "" | "auto" => {
                        if reality {
                            XhttpMode::StreamOne
                        } else {
                            XhttpMode::PacketUp
                        }
                    }
                    m => return Err(invalid(format!("xhttp mode {m} not supported"))),
                };
                H2Kind::Xhttp { path, query: q.to_string(), mode }
            }
            k => return Err(invalid(format!("not an h2 transport: {k}"))),
        };
        let headers = t.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect();
        Ok(H2Transport(Arc::new(H2Inner { pool: H2Pool::new(base), authority, scheme: if secure { "https" } else { "http" }, kind, headers })))
    }

}

impl H2Inner {
    fn request(&self, method: Method, path: &str, query: &str) -> io::Result<http::request::Builder> {
        let uri = if query.is_empty() {
            format!("{}://{}{}", self.scheme, self.authority, path)
        } else {
            format!("{}://{}{}?{}", self.scheme, self.authority, path, query)
        };
        let mut b = Request::builder().method(method).uri(uri);
        let has = |k: &str| self.headers.iter().any(|(h, _)| h == k);
        for (k, v) in &self.headers {
            if k != "host" {
                b = b.header(k.as_str(), v.as_str());
            }
        }
        if !has("user-agent") {
            b = b.header("user-agent", UA);
        }
        Ok(b)
    }

    fn padding_referer(&self, path: &str) -> String {
        let n = 100 + (crate::crypto::random_u32() % 901) as usize;
        format!("https://{}{}?x_padding={}", self.authority, path, "X".repeat(n))
    }

}

impl H2Transport {
    pub async fn dial(&self) -> io::Result<BoxStream> {
        let me = &self.0;
        match &me.kind {
            H2Kind::Grpc { path } => {
                let req = me
                    .request(Method::POST, path, "")?
                    .header("content-type", "application/grpc")
                    .header("te", "trailers")
                    .body(())
                    .map_err(other)?;
                let (resp, send, guard) = me.pool.open(req, false).await?;
                Ok(Box::new(H2Stream::new(send, Some(resp), true, guard)))
            }
            H2Kind::Xhttp { path, query, mode } => {
                let post = |p: &str| -> io::Result<Request<()>> {
                    me.request(Method::POST, p, query)?
                        .header("referer", me.padding_referer(p))
                        .header("content-type", "application/grpc")
                        .body(())
                        .map_err(other)
                };
                match mode {
                    XhttpMode::StreamOne => {
                        let (resp, send, guard) = me.pool.open(post(path)?, false).await?;
                        Ok(Box::new(H2Stream::new(send, Some(resp), false, guard)))
                    }
                    XhttpMode::StreamUp | XhttpMode::PacketUp => {
                        let sid = session_id();
                        let sp = format!("{path}{sid}");
                        let get = me.request(Method::GET, &sp, query)?.header("referer", me.padding_referer(&sp)).body(()).map_err(other)?;
                        let (down, _, guard) = me.pool.open(get, true).await?;
                        if *mode == XhttpMode::StreamUp {
                            let (up_resp, send, guard2) = me.pool.open(post(&sp)?, false).await?;
                            tokio::spawn(async move {
                                let _g = guard2;
                                let _ = up_resp.await; // keep upload stream alive until server responds
                            });
                            Ok(Box::new(H2Stream::new(send, Some(down), false, guard)))
                        } else {
                            let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(16);
                            let up = PacketUploader { path: sp, query: query.clone(), referer: me.padding_referer(path) };
                            tokio::spawn(up.run(self.0.clone(), rx));
                            Ok(Box::new(PacketStream { down: H2Stream::new_recv_only(down, guard), tx: PollSender::new(tx) }))
                        }
                    }
                }
            }
        }
    }

}

/// A service name as one path segment (Go's url.PathEscape, which Xray uses).
fn path_escape(s: &str) -> String {
    s.bytes()
        .map(|c| if c.is_ascii_alphanumeric() || b"-_.~$&+=:@".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") })
        .collect()
}

fn session_id() -> String {
    let b = crate::crypto::random::<16>();
    let h = crate::util::hex_encode(&b);
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

// ---- packet-up uploader ----

struct PacketUploader {
    path: String,
    query: String,
    referer: String,
}

impl PacketUploader {
    async fn run(self, t: Arc<H2Inner>, mut rx: tokio::sync::mpsc::Receiver<Bytes>) {
        let mut seq: u64 = 0;
        while let Some(first) = rx.recv().await {
            let mut buf = BytesMut::from(&first[..]);
            while buf.len() < 512 * 1024 {
                match rx.try_recv() {
                    Ok(b) => buf.extend_from_slice(&b),
                    Err(_) => break,
                }
            }
            let p = format!("{}/{}", self.path, seq);
            seq += 1;
            let req = match t.request(Method::POST, &p, &self.query) {
                Ok(b) => {
                    let b = b.header("referer", &self.referer).header("content-length", buf.len().to_string());
                    match b.body(()) {
                        Ok(r) => r,
                        Err(_) => break,
                    }
                }
                Err(_) => break,
            };
            let Ok((resp, mut send, _g)) = t.pool.open(req, false).await else { break };
            if send.send_data(buf.freeze(), true).is_err() {
                break;
            }
            match resp.await {
                Ok(r) if r.status() == 200 => {}
                Ok(r) => {
                    log::debug!("xhttp packet-up: status {}", r.status());
                    break;
                }
                Err(e) => {
                    log::debug!("xhttp packet-up: {e}");
                    break;
                }
            }
        }
    }
}

use tokio_util::sync::PollSender;

struct PacketStream {
    down: H2Stream,
    tx: PollSender<Bytes>,
}

impl AsyncRead for PacketStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().down).poll_read(cx, buf)
    }
}

impl AsyncWrite for PacketStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if ready!(this.tx.poll_reserve(cx)).is_err() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let n = data.len().min(64 * 1024);
        this.tx.send_item(Bytes::copy_from_slice(&data[..n])).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

use std::future::Future;

// ---- h2 stream adapter ----

pub struct H2Stream {
    send: Option<SendStream<Bytes>>,
    resp: Option<ResponseFuture>,
    recv: Option<RecvStream>,
    grpc: bool,
    rbuf: Bytes,
    gbuf: BytesMut,
    _guard: StreamGuard,
}

impl H2Stream {
    fn new(send: SendStream<Bytes>, resp: Option<ResponseFuture>, grpc: bool, guard: StreamGuard) -> Self {
        H2Stream { send: Some(send), resp, recv: None, grpc, rbuf: Bytes::new(), gbuf: BytesMut::new(), _guard: guard }
    }
    fn new_recv_only(resp: ResponseFuture, guard: StreamGuard) -> Self {
        H2Stream { send: None, resp: Some(resp), recv: None, grpc: false, rbuf: Bytes::new(), gbuf: BytesMut::new(), _guard: guard }
    }

    /// Extracts payloads from complete gRPC messages in gbuf.
    fn decode_grpc(&mut self) -> io::Result<Option<Bytes>> {
        if self.gbuf.len() < 5 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.gbuf[1], self.gbuf[2], self.gbuf[3], self.gbuf[4]]) as usize;
        // gRPC's own default limit; more is a broken or hostile peer (and 5 + len overflows on 32-bit)
        if len > 4 << 20 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "grpc: message too large"));
        }
        if self.gbuf.len() < 5 + len {
            return Ok(None);
        }
        self.gbuf.advance(5);
        let mut msg = self.gbuf.split_to(len).freeze();
        // protobuf: field 1 (bytes) = data
        if msg.is_empty() {
            return Ok(Some(Bytes::new()));
        }
        if msg[0] != 0x0a {
            return Err(invalid("grpc: unexpected protobuf field"));
        }
        msg.advance(1);
        let (l, used) = read_varint(&msg).ok_or_else(|| invalid("grpc: bad varint"))?;
        msg.advance(used);
        if l > msg.len() as u64 {
            return Err(invalid("grpc: short message"));
        }
        Ok(Some(msg.slice(..l as usize)))
    }
}

fn read_varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, &x) in b.iter().enumerate().take(10) {
        v |= ((x & 0x7f) as u64) << (7 * i);
        if x & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

impl AsyncRead for H2Stream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.rbuf.is_empty() {
                let n = this.rbuf.len().min(buf.remaining());
                buf.put_slice(&this.rbuf[..n]);
                this.rbuf.advance(n);
                return Poll::Ready(Ok(()));
            }
            if this.grpc {
                if let Some(b) = this.decode_grpc()? {
                    this.rbuf = b;
                    continue;
                }
            }
            if let Some(f) = this.resp.as_mut() {
                let r = ready!(Pin::new(f).poll(cx)).map_err(other)?;
                this._guard.1.touch();
                this.resp = None;
                if r.status() != 200 {
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("http status {}", r.status()))));
                }
                this.recv = Some(r.into_body());
            }
            let Some(recv) = this.recv.as_mut() else { return Poll::Ready(Ok(())) };
            match ready!(recv.poll_data(cx)) {
                Some(Ok(b)) => {
                    this._guard.1.touch();
                    let _ = recv.flow_control().release_capacity(b.len());
                    if this.grpc {
                        this.gbuf.extend_from_slice(&b);
                    } else {
                        this.rbuf = b;
                    }
                }
                Some(Err(e)) => {
                    if e.reason() == Some(h2::Reason::NO_ERROR) || e.reason() == Some(h2::Reason::CANCEL) {
                        return Poll::Ready(Ok(()));
                    }
                    return Poll::Ready(Err(other(e)));
                }
                None => return Poll::Ready(Ok(())),
            }
        }
    }
}

impl AsyncWrite for H2Stream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let Some(send) = this.send.as_mut() else { return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())) };
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let n = data.len().min(16 * 1024);
        send.reserve_capacity(n + 16);
        match ready!(send.poll_capacity(cx)) {
            None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
            Some(Err(e)) => return Poll::Ready(Err(other(e))),
            Some(Ok(_)) => {}
        }
        let frame = if this.grpc {
            let mut proto = Vec::with_capacity(n + 4);
            proto.push(0x0a);
            put_varint(&mut proto, n as u64);
            proto.extend_from_slice(&data[..n]);
            let mut f = Vec::with_capacity(proto.len() + 5);
            f.push(0);
            f.extend_from_slice(&(proto.len() as u32).to_be_bytes());
            f.extend_from_slice(&proto);
            Bytes::from(f)
        } else {
            Bytes::copy_from_slice(&data[..n])
        };
        send.send_data(frame, false).map_err(other)?;
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Some(mut s) = this.send.take() {
            let _ = s.send_data(Bytes::new(), true);
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for H2Stream {
    fn drop(&mut self) {
        if let Some(mut s) = self.send.take() {
            s.send_reset(h2::Reason::CANCEL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_names() {
        assert_eq!(path_escape("grpc-service.v1"), "grpc-service.v1");
        assert_eq!(path_escape("a b/c"), "a%20b%2Fc");
    }
}
