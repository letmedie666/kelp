//! Hysteria 2 client: QUIC (quinn) + HTTP/3 auth, optional Salamander obfuscation.
use super::Outbound;
use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::crypto::random_u32;
use crate::stream::{BoxStream, SkipHeader};
use crate::util::{invalid, other};
use async_trait::async_trait;
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, Runtime, TokioRuntime, UdpPoller};
use std::fmt;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Mutex;

pub fn put_varint(out: &mut Vec<u8>, v: u64) {
    if v < 1 << 6 {
        out.push(v as u8);
    } else if v < 1 << 14 {
        out.extend_from_slice(&((v as u16) | 0x4000).to_be_bytes());
    } else if v < 1 << 30 {
        out.extend_from_slice(&((v as u32) | 0x8000_0000).to_be_bytes());
    } else {
        out.extend_from_slice(&(v | 0xc000_0000_0000_0000).to_be_bytes());
    }
}

/// Returns (value, bytes used) or None if more bytes are needed.
pub fn get_varint(b: &[u8]) -> Option<(u64, usize)> {
    let f = *b.first()?;
    let n = 1usize << (f >> 6);
    if b.len() < n {
        return None;
    }
    let mut v = (f & 0x3f) as u64;
    for x in &b[1..n] {
        v = (v << 8) | *x as u64;
    }
    Some((v, n))
}

fn padding(min: usize, max: usize) -> Vec<u8> {
    const CH: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let n = min + (random_u32() as usize) % (max - min + 1);
    (0..n).map(|_| CH[random_u32() as usize % CH.len()]).collect()
}

// ---------- Salamander obfuscation ----------

struct Salamander {
    inner: Arc<dyn AsyncUdpSocket>,
    key: Vec<u8>,
}

impl fmt::Debug for Salamander {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Salamander")
    }
}

impl Salamander {
    fn mask(&self, salt: &[u8], data: &mut [u8]) {
        use blake2::digest::consts::U32;
        use blake2::{Blake2b, Digest};
        let mut h = Blake2b::<U32>::new();
        h.update(&self.key);
        h.update(salt);
        let k = h.finalize();
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= k[i % 32];
        }
    }
}

impl AsyncUdpSocket for Salamander {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.inner.clone().create_io_poller()
    }
    fn try_send(&self, t: &Transmit) -> io::Result<()> {
        let seg = t.segment_size.unwrap_or(t.contents.len()).max(1);
        for chunk in t.contents.chunks(seg) {
            let salt = crate::crypto::random::<8>();
            let mut pkt = Vec::with_capacity(8 + chunk.len());
            pkt.extend_from_slice(&salt);
            pkt.extend_from_slice(chunk);
            self.mask(&salt, &mut pkt[8..]);
            self.inner.try_send(&Transmit { destination: t.destination, ecn: t.ecn, contents: &pkt, segment_size: None, src_ip: t.src_ip })?;
        }
        Ok(())
    }
    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        let n = ready!(self.inner.poll_recv(cx, bufs, meta))?;
        for i in 0..n {
            let m = &mut meta[i];
            let buf: &mut [u8] = &mut bufs[i];
            let stride = if m.stride == 0 { m.len } else { m.stride };
            let (mut rd, mut wr) = (0usize, 0usize);
            while rd < m.len {
                let end = (rd + stride).min(m.len);
                if end - rd > 8 {
                    let mut salt = [0u8; 8];
                    salt.copy_from_slice(&buf[rd..rd + 8]);
                    buf.copy_within(rd + 8..end, wr);
                    let l = end - rd - 8;
                    self.mask(&salt, &mut buf[wr..wr + l]);
                    wr += l;
                }
                rd = end;
            }
            m.len = wr;
            m.stride = stride.saturating_sub(8).max(1);
        }
        Poll::Ready(Ok(n))
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
    fn max_transmit_segments(&self) -> usize {
        1
    }
    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }
    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

// ---------- port hopping ----------

/// Sends to another port of the server from time to time, so that no single flow is long-lived (some
/// networks slow such ones down or cut them). QUIC never notices: it sees one address.
struct Hop {
    inner: Arc<dyn AsyncUdpSocket>,
    /// The address QUIC believes in.
    nominal: SocketAddr,
    ports: Vec<(u16, u16)>,
    every: Duration,
    now: std::sync::Mutex<(u16, std::time::Instant)>,
}

impl fmt::Debug for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hop")
    }
}

fn pick_port(ports: &[(u16, u16)]) -> u16 {
    let total: u32 = ports.iter().map(|(a, b)| (*b - *a) as u32 + 1).sum();
    let mut n = random_u32() % total.max(1);
    for (a, b) in ports {
        let len = (*b - *a) as u32 + 1;
        if n < len {
            return a + n as u16;
        }
        n -= len;
    }
    ports[0].0
}

impl Hop {
    fn new(inner: Arc<dyn AsyncUdpSocket>, nominal: SocketAddr, ports: Vec<(u16, u16)>, every: Duration) -> Self {
        let first = (pick_port(&ports), std::time::Instant::now());
        Hop { inner, nominal, ports, every, now: std::sync::Mutex::new(first) }
    }
    fn port(&self) -> u16 {
        let mut g = self.now.lock().unwrap();
        if g.1.elapsed() >= self.every {
            *g = (pick_port(&self.ports), std::time::Instant::now());
        }
        g.0
    }
}

impl AsyncUdpSocket for Hop {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.inner.clone().create_io_poller()
    }
    fn try_send(&self, t: &Transmit) -> io::Result<()> {
        let mut to = t.destination;
        to.set_port(self.port());
        self.inner.try_send(&Transmit { destination: to, ecn: t.ecn, contents: t.contents, segment_size: t.segment_size, src_ip: t.src_ip })
    }
    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        let n = ready!(self.inner.poll_recv(cx, bufs, meta))?;
        for m in &mut meta[..n] {
            let ip = match m.addr.ip() {
                std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped().map(Into::into).unwrap_or(m.addr.ip()),
                ip => ip,
            };
            let p = m.addr.port();
            // an answer may still come from the port before the last hop
            if ip == self.nominal.ip() && self.ports.iter().any(|(a, b)| (*a..=*b).contains(&p)) {
                m.addr = self.nominal;
            }
        }
        Poll::Ready(Ok(n))
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }
    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }
    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }
    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

// ---------- minimal HTTP/3 + QPACK for the auth request ----------

fn qpack_int(out: &mut Vec<u8>, flags: u8, prefix: u8, mut v: usize) {
    let max = (1usize << prefix) - 1;
    if v < max {
        out.push(flags | v as u8);
        return;
    }
    out.push(flags | max as u8);
    v -= max;
    while v >= 128 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn qpack_get_int(b: &[u8], prefix: u8) -> Option<(usize, usize)> {
    let max = (1usize << prefix) - 1;
    let mut v = (*b.first()? as usize) & max;
    if v < max {
        return Some((v, 1));
    }
    let mut shift = 0;
    for (i, x) in b[1..].iter().enumerate() {
        v += ((x & 0x7f) as usize) << shift;
        shift += 7;
        if x & 0x80 == 0 {
            return Some((v, i + 2));
        }
    }
    None
}

fn auth_request(auth: &str, rx_bps: u64) -> Vec<u8> {
    let mut f = vec![0, 0]; // required insert count, delta base
    f.push(0xc0 | 20); // :method POST
    f.push(0xc0 | 23); // :scheme https
    for (idx, val) in [(0usize, "hysteria"), (1, "/auth")] {
        qpack_int(&mut f, 0x50, 4, idx); // literal, static name ref
        qpack_int(&mut f, 0, 7, val.len());
        f.extend_from_slice(val.as_bytes());
    }
    let pad = padding(64, 512);
    let rx = rx_bps.to_string();
    for (k, v) in [("hysteria-auth", auth.as_bytes()), ("hysteria-cc-rx", rx.as_bytes()), ("hysteria-padding", &pad[..])] {
        qpack_int(&mut f, 0x20, 3, k.len()); // literal name
        f.extend_from_slice(k.as_bytes());
        qpack_int(&mut f, 0, 7, v.len());
        f.extend_from_slice(v);
    }
    let mut frame = Vec::new();
    put_varint(&mut frame, 1); // HEADERS
    put_varint(&mut frame, f.len() as u64);
    frame.extend_from_slice(&f);
    frame
}

/// Extracts the :status from an H3 response stream body (frames).
fn response_status(b: &[u8]) -> Option<String> {
    let mut p = 0;
    while p < b.len() {
        let (t, n) = get_varint(&b[p..])?;
        p += n;
        let (l, n) = get_varint(&b[p..])?;
        p += n;
        let payload = b.get(p..p + l as usize)?;
        p += l as usize;
        if t != 1 {
            continue;
        }
        // skip field section prefix
        let (_, n1) = qpack_get_int(payload, 8)?;
        let (_, n2) = qpack_get_int(&payload[n1..], 7)?;
        let fl = &payload[n1 + n2..];
        let first = *fl.first()?;
        const STATUS: [(usize, &str); 14] = [
            (24, "103"), (25, "200"), (26, "304"), (27, "404"), (28, "503"), (63, "100"), (64, "204"),
            (65, "206"), (66, "302"), (67, "400"), (68, "403"), (69, "421"), (70, "425"), (71, "500"),
        ];
        if first & 0x80 != 0 {
            let (idx, _) = qpack_get_int(fl, 6)?;
            return STATUS.iter().find(|s| s.0 == idx).map(|s| s.1.to_string());
        }
        if first & 0xc0 == 0x40 {
            let (_, n) = qpack_get_int(fl, 4)?;
            let v = &fl[n..];
            let huff = v.first()? & 0x80 != 0;
            let (len, n) = qpack_get_int(v, 7)?;
            let val = v.get(n..n + len)?;
            if !huff {
                return Some(String::from_utf8_lossy(val).into_owned());
            }
            // Huffman: only the statuses we care about
            return Some(match val {
                [0x13, 0x2c, 0xff] => "233".into(),
                _ => "huffman".into(),
            });
        }
        return None;
    }
    None
}

// ---------- outbound ----------

type Sessions = Arc<std::sync::Mutex<std::collections::HashMap<u32, tokio::sync::mpsc::Sender<(Addr, Vec<u8>)>>>>;

struct Conn {
    conn: quinn::Connection,
    /// The network it was made on (`net::generation`).
    network: u64,
    sessions: Sessions,
    /// Packets that had come in when it was looked at, and when that number last grew.
    heard: std::sync::Mutex<(u64, std::time::Instant)>,
    /// When the phone was awake last, in milliseconds of `sys::world` (looked at every ten seconds).
    awake: Arc<std::sync::atomic::AtomicU64>,
    _ctrl: quinn::SendStream,
    _ep: quinn::Endpoint,
}

impl Conn {
    /// Nothing comes in although something should (there is a keepalive every ten seconds): the
    /// path is dead, only QUIC does not say so for half a minute. Or the phone has slept, and the
    /// server has forgotten the connection.
    fn silent(&self) -> bool {
        if slept(self.awake.load(std::sync::atomic::Ordering::Relaxed)) {
            return true;
        }
        let n = self.conn.stats().udp_rx.datagrams;
        let mut g = self.heard.lock().unwrap();
        if n != g.0 {
            *g = (n, std::time::Instant::now());
        }
        g.1.elapsed() > Duration::from_secs(13)
    }
}

const AWAKE: Duration = Duration::from_secs(10);
const IDLE: Duration = Duration::from_secs(30);

fn world_ms() -> u64 {
    crate::sys::world().as_millis() as u64
}

/// The phone looked at the clock `since` and should have every `AWAKE`, but slept longer than
/// either side keeps a silent connection.
fn slept(since: u64) -> bool {
    world_ms().saturating_sub(since) > (AWAKE + IDLE).as_millis() as u64
}

impl Drop for Conn {
    fn drop(&mut self) {
        // The two tasks that read from it hold it too: it would never end by itself.
        self.conn.close(0u32.into(), b"");
    }
}

pub struct Hysteria2 {
    server: Addr,
    sni: String,
    auth: String,
    obfs: Option<Vec<u8>>,
    client: quinn::ClientConfig,
    down_bps: u64,
    hop: Option<(Vec<(u16, u16)>, Duration)>,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    conn: Option<Conn>,
    failed: crate::transport::Failure,
}

impl Hysteria2 {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        let mut tls = crate::transport::tls::client_config_pinned(c.tls.insecure, &c.tls.pin_sha256, &["h3".to_string()])?;
        tls.enable_early_data = false;
        let qc = quinn::crypto::rustls::QuicClientConfig::try_from(tls).map_err(other)?;
        let mut client = quinn::ClientConfig::new(Arc::new(qc));
        let mut tc = quinn::TransportConfig::default();
        tc.max_idle_timeout(Some(IDLE.try_into().unwrap()));
        tc.keep_alive_interval(Some(Duration::from_secs(10)));
        tc.stream_receive_window((2u32 << 20).into());
        // For all streams together there is no limit: a video on pause keeps what was sent to it, and
        // with a common limit three of them would stop everything else.
        tc.receive_window((1u32 << 30).into());
        tc.datagram_receive_buffer_size(Some(256 << 10));
        tc.congestion_controller_factory(Arc::new(quinn::congestion::BbrConfig::default()));
        client.transport_config(Arc::new(tc));
        let obfs = match c.obfs.as_str() {
            "" | "none" => None,
            "salamander" => Some(c.obfs_password.as_bytes().to_vec()),
            o => return Err(invalid(format!("hysteria2: unknown obfs {o}"))),
        };
        Ok(Hysteria2 {
            server: Addr::new(crate::addr::Host::parse(&c.server), c.port),
            sni: if c.tls.sni.is_empty() { c.server.clone() } else { c.tls.sni.clone() },
            auth: c.password.clone(),
            obfs,
            client,
            down_bps: c.down_mbps as u64 * 125_000,
            // one port is not a range
            hop: c.hop_ports.iter().any(|_| c.hop_ports.len() > 1 || c.hop_ports[0].0 != c.hop_ports[0].1).then(|| {
                let every = if c.hop_interval == 0 { 30 } else { c.hop_interval.clamp(5, 3600) };
                (c.hop_ports.clone(), Duration::from_secs(every))
            }),
            slot: Default::default(),
        })
    }

    async fn connect(&self) -> io::Result<Conn> {
        let network = crate::net::generation();
        let sa = crate::transport::resolve_cached(&self.server).await?;
        self.connect_to(sa, network).await.inspect_err(|e| {
            // of several addresses the next one gets its turn
            if e.kind() == io::ErrorKind::TimedOut {
                crate::transport::resolve_failed(&self.server, sa);
            }
        })
    }

    async fn connect_to(&self, sa: SocketAddr, network: u64) -> io::Result<Conn> {
        let sock = crate::sys::std_udp_socket_for(&sa)?;
        let rt = Arc::new(TokioRuntime);
        let mut socket = rt.wrap_udp_socket(sock)?;
        if let Some((ports, every)) = &self.hop {
            socket = Arc::new(Hop::new(socket, sa, ports.clone(), *every));
        }
        if let Some(key) = &self.obfs {
            socket = Arc::new(Salamander { inner: socket, key: key.clone() });
        }
        let ep = quinn::Endpoint::new_with_abstract_socket(quinn::EndpointConfig::default(), None, socket, rt)?;
        let conn = tokio::time::timeout(crate::transport::CONNECT_TIMEOUT, ep.connect_with(self.client.clone(), sa, &self.sni).map_err(other)?)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hysteria2: quic handshake timed out"))?
            .map_err(|e| match e {
                quinn::ConnectionError::TimedOut => io::Error::new(io::ErrorKind::TimedOut, "hysteria2: quic handshake timed out"),
                e => other(format!("hysteria2: {e}")),
            })?;
        crate::stats::ping(conn.rtt());
        crate::stats::stage(crate::stats::ENCRYPTED);
        // HTTP/3 control stream with empty SETTINGS; must stay open.
        let mut ctrl = conn.open_uni().await.map_err(other)?;
        ctrl.write_all(&[0x00, 0x04, 0x00]).await.map_err(other)?;
        let (mut s, mut r) = conn.open_bi().await.map_err(other)?;
        s.write_all(&auth_request(&self.auth, self.down_bps)).await.map_err(other)?;
        let _ = s.finish();
        let body = tokio::time::timeout(Duration::from_secs(10), r.read_to_end(64 * 1024))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hysteria2: auth timed out"))?
            .map_err(other)?;
        match response_status(&body).as_deref() {
            Some("233") => {}
            st => return Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("hysteria2: auth failed (status {:?})", st))),
        }
        // drain server-initiated unidirectional streams (control, qpack)
        let c2 = conn.clone();
        tokio::spawn(async move {
            while let Ok(mut u) = c2.accept_uni().await {
                tokio::spawn(async move {
                    let mut b = [0u8; 1024];
                    while let Ok(Some(_)) = u.read(&mut b).await {}
                });
            }
        });
        let sessions: Sessions = Default::default();
        let (c3, sess) = (conn.clone(), sessions.clone());
        tokio::spawn(async move {
            let mut frags: std::collections::HashMap<(u32, u16), Vec<Option<Vec<u8>>>> = Default::default();
            while let Ok(d) = c3.read_datagram().await {
                let Some((sid, pid, fid, fcnt, addr, payload)) = parse_udp_msg(&d) else { continue };
                let data = if fcnt <= 1 {
                    payload.to_vec()
                } else {
                    if frags.len() > 256 {
                        frags.clear();
                    }
                    let e = frags.entry((sid, pid)).or_insert_with(|| vec![None; fcnt as usize]);
                    if (fid as usize) < e.len() {
                        e[fid as usize] = Some(payload.to_vec());
                    }
                    if e.iter().any(|x| x.is_none()) {
                        continue;
                    }
                    frags.remove(&(sid, pid)).unwrap().into_iter().flatten().flatten().collect()
                };
                let tx = sess.lock().unwrap().get(&sid).cloned();
                if let Some(tx) = tx {
                    let _ = tx.try_send((addr, data));
                }
            }
        });
        let awake = Arc::new(std::sync::atomic::AtomicU64::new(world_ms()));
        let (c4, a2) = (conn.clone(), awake.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = c4.closed() => return,
                    _ = tokio::time::sleep(AWAKE) => {}
                }
                if slept(a2.swap(world_ms(), std::sync::atomic::Ordering::Relaxed)) {
                    // its tunnels end now, and the apps connect again, instead of hanging on it
                    log::info!("hysteria2: the device slept, the connection is gone");
                    return c4.close(0u32.into(), b"");
                }
            }
        });
        let heard = std::sync::Mutex::new((conn.stats().udp_rx.datagrams, std::time::Instant::now()));
        Ok(Conn { conn, network, sessions, heard, awake, _ctrl: ctrl, _ep: ep })
    }

    async fn get_conn(&self) -> io::Result<(quinn::Connection, Sessions)> {
        let came = std::time::Instant::now();
        let mut g = self.slot.lock().await;
        g.failed.since(came)?;
        if let Some(c) = g.conn.as_ref().filter(|c| c.network == crate::net::generation()) {
            if c.conn.close_reason().is_none() && !c.silent() {
                crate::stats::ping(c.conn.rtt());
                return Ok((c.conn.clone(), c.sessions.clone()));
            }
        }
        let c = match self.connect().await {
            Ok(c) => c,
            Err(e) => return Err(g.failed.set(e)),
        };
        let q = (c.conn.clone(), c.sessions.clone());
        // The old one is dead or was made on another network. Its end closes what still runs on it:
        // that would hang until QUIC gives up (30 s).
        g.conn = Some(c);
        Ok(q)
    }
}

/// TCPResponse: status(u8) msg_len(varint) msg pad_len(varint) pad.
fn parse_tcp_response(h: &[u8]) -> io::Result<Option<usize>> {
    if h.len() < 2 {
        return Ok(None);
    }
    // Lengths come from the server (or anyone in the middle with insecure=1): a few KB at most.
    // A huge one would make the reader try to buffer it (abort), or overflow on 32-bit phones.
    const MAX: u64 = 4096;
    let Some((ml, n1)) = get_varint(&h[1..]) else { return Ok(None) };
    if ml > MAX {
        return Err(invalid("hysteria2: bad response"));
    }
    let p = 1 + n1 + ml as usize;
    if h.len() < p + 1 {
        return Ok(if h.len() >= p { None } else { Some(p + 1) });
    }
    let Some((pl, n2)) = get_varint(&h[p..]) else { return Ok(None) };
    if pl > MAX {
        return Err(invalid("hysteria2: bad response"));
    }
    let total = p + n2 + pl as usize;
    if h[0] != 0 {
        let msg = String::from_utf8_lossy(&h[1 + n1..(1 + n1 + ml as usize).min(h.len())]).into_owned();
        return Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("hysteria2: {msg}")));
    }
    Ok(Some(total))
}

#[async_trait]
impl Outbound for Hysteria2 {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        let mut tries = 0;
        let (mut s, r) = loop {
            let (c, _) = self.get_conn().await?;
            match c.open_bi().await {
                Ok(x) => break x,
                Err(e) if tries == 0 => {
                    tries += 1;
                    log::debug!("hysteria2: reconnect after {e}");
                    self.slot.lock().await.conn = None;
                }
                Err(e) => return Err(other(e)),
            }
        };
        let a = dst.to_string();
        let mut req = Vec::with_capacity(64 + first.len());
        put_varint(&mut req, 0x401);
        put_varint(&mut req, a.len() as u64);
        req.extend_from_slice(a.as_bytes());
        let pad = padding(16, 256);
        put_varint(&mut req, pad.len() as u64);
        req.extend_from_slice(&pad);
        req.extend_from_slice(first);
        s.write_all(&req).await.map_err(other)?;
        Ok(Box::new(SkipHeader::new(QuicStream { s, r }, 2, parse_tcp_response)))
    }

    async fn connect_udp(&self, _dst: &Addr) -> io::Result<Box<dyn super::PacketConn>> {
        let (conn, sessions) = self.get_conn().await?;
        let id = random_u32();
        let (tx, rx) = tokio::sync::mpsc::channel(128);
        sessions.lock().unwrap().insert(id, tx);
        Ok(Box::new(Hy2Udp { conn, sessions, id, pid: std::sync::atomic::AtomicU16::new(0), rx: Mutex::new(rx) }))
    }
}

fn parse_udp_msg(d: &[u8]) -> Option<(u32, u16, u8, u8, Addr, &[u8])> {
    let sid = u32::from_be_bytes(d.get(0..4)?.try_into().ok()?);
    let pid = u16::from_be_bytes(d.get(4..6)?.try_into().ok()?);
    let (fid, fcnt) = (*d.get(6)?, *d.get(7)?);
    let (al, n) = get_varint(d.get(8..)?)?;
    let p = 8 + n;
    let a = std::str::from_utf8(d.get(p..p + al as usize)?).ok()?;
    let addr = Addr::parse(a).ok()?;
    Some((sid, pid, fid, fcnt, addr, &d[p + al as usize..]))
}

struct Hy2Udp {
    conn: quinn::Connection,
    sessions: Sessions,
    id: u32,
    pid: std::sync::atomic::AtomicU16,
    rx: Mutex<tokio::sync::mpsc::Receiver<(Addr, Vec<u8>)>>,
}

impl Drop for Hy2Udp {
    fn drop(&mut self) {
        self.sessions.lock().unwrap().remove(&self.id);
    }
}

#[async_trait]
impl super::PacketConn for Hy2Udp {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        let a = dst.to_string();
        let mut hdr = Vec::with_capacity(16 + a.len());
        hdr.extend_from_slice(&self.id.to_be_bytes());
        let pid = self.pid.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        hdr.extend_from_slice(&pid.to_be_bytes());
        hdr.extend_from_slice(&[0, 1]);
        put_varint(&mut hdr, a.len() as u64);
        hdr.extend_from_slice(a.as_bytes());
        let max = self.conn.max_datagram_size().ok_or_else(|| invalid("hysteria2: server has no UDP"))?;
        let room = max.saturating_sub(hdr.len()).max(1);
        let chunks: Vec<&[u8]> = if buf.is_empty() { vec![buf] } else { buf.chunks(room).collect() };
        for (i, c) in chunks.iter().enumerate() {
            let mut d = hdr.clone();
            d[6] = i as u8;
            d[7] = chunks.len() as u8;
            d.extend_from_slice(c);
            self.conn.send_datagram(bytes::Bytes::from(d)).map_err(other)?;
        }
        Ok(())
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        let (a, d) = self.rx.lock().await.recv().await.ok_or_else(|| io::Error::from(io::ErrorKind::ConnectionAborted))?;
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        Ok((n, a))
    }
}

struct QuicStream {
    s: quinn::SendStream,
    r: quinn::RecvStream,
}

impl AsyncRead for QuicStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        AsyncRead::poll_read(Pin::new(&mut self.get_mut().r), cx, buf)
    }
}

impl AsyncWrite for QuicStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.get_mut().s), cx, b).map_err(other)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.get_mut().s), cx).map_err(other)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.get_mut().s), cx).map_err(other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn varints() {
        for v in [0u64, 63, 64, 16383, 16384, 1 << 29, 1 << 40] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            assert_eq!(get_varint(&b), Some((v, b.len())));
        }
    }
    #[test]
    fn hop_ports_cover_the_range() {
        let ports = [(443, 443), (20000, 20003)];
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..500 {
            seen.insert(pick_port(&ports));
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [443, 20000, 20001, 20002, 20003]);
    }
    #[test]
    fn tcp_resp() {
        assert_eq!(parse_tcp_response(&[0, 0]).unwrap(), None);
        assert_eq!(parse_tcp_response(&[0, 0, 0]).unwrap(), Some(3));
        assert_eq!(parse_tcp_response(&[0, 0, 2]).unwrap(), Some(5));
        assert!(parse_tcp_response(&[1, 2, b'n', b'o', 0]).is_err());
    }
}
