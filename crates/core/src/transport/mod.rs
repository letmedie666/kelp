//! Connection layers under a proxy protocol: TCP -> TLS/REALITY -> WS/gRPC/XHTTP.
pub mod h2t;
pub mod reality;
pub mod records;
pub mod tls;
pub mod ws;

use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::stream::BoxStream;
use crate::util::invalid;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub async fn tcp_connect(addr: &Addr) -> io::Result<TcpStream> {
    Ok(tcp_dial(addr).await?.0)
}

/// Connects to a name or an address; also says how long the handshake took (one round trip).
/// A name with several addresses gets them tried in turn: the first may be IPv6 on a network that
/// has none, or one dead front of several.
pub async fn tcp_dial(addr: &Addr) -> io::Result<(TcpStream, Duration)> {
    let ips = resolve_all(addr).await?;
    let n = ips.len().min(4);
    let mut last = None;
    for (i, sa) in ips[..n].iter().enumerate() {
        // others are waiting behind it: a silent address gets less time
        let limit = if i + 1 < n { Duration::from_secs(3) } else { CONNECT_TIMEOUT };
        let r = tokio::time::timeout(limit, connect(*sa)).await;
        match r {
            Ok(Ok((s, took))) => {
                let _ = s.set_nodelay(true);
                return Ok((s, took));
            }
            Ok(Err(e)) => last = Some(e),
            Err(_) => last = Some(io::Error::new(io::ErrorKind::TimedOut, format!("connect {addr} timed out"))),
        }
        resolve_failed(addr, *sa);
    }
    Err(last.unwrap_or_else(|| io::ErrorKind::NotFound.into()))
}

/// One connection can get stuck on the way (a lost packet, a broken path) while another, from another
/// port, goes through. So after a second and a half without an answer one more starts beside it.
/// The time is that of the one that made it: one round trip.
async fn connect(sa: std::net::SocketAddr) -> io::Result<(TcpStream, Duration)> {
    let dial = || async move {
        let t0 = std::time::Instant::now();
        crate::sys::tcp_socket(&sa)?.connect(sa).await.map(|s| (s, t0.elapsed()))
    };
    let first = dial();
    tokio::pin!(first);
    tokio::select! {
        r = &mut first => return r,
        _ = tokio::time::sleep(Duration::from_millis(1500)) => {}
    }
    let second = dial();
    tokio::pin!(second);
    tokio::select! {
        r = &mut first => if r.is_ok() { r } else { second.await },
        r = &mut second => if r.is_ok() { r } else { first.await },
    }
}

/// A resolved name: its addresses (the first one is used) and when they were looked up.
struct Resolved {
    addr: Addr,
    ips: Vec<std::net::SocketAddr>,
    at: std::time::Instant,
    /// Look it up again at the next use, whatever its age (the network has changed).
    stale: bool,
    refreshing: bool,
}

static RESOLVED: std::sync::Mutex<Vec<Resolved>> = std::sync::Mutex::new(Vec::new());

/// How long a lookup is used before it is refreshed (in the background).
const FRESH: Duration = Duration::from_secs(600);

/// Forgets every lookup: a new connection resolves server names again (a server may have moved).
pub fn clear_resolved() {
    RESOLVED.lock().unwrap().clear();
}

/// Another network: the addresses keep working until a new lookup says otherwise.
pub fn expire_resolved() {
    RESOLVED.lock().unwrap().iter_mut().for_each(|e| e.stale = true);
}

/// The address to use for a name (or the address itself).
pub async fn resolve_cached(addr: &Addr) -> io::Result<std::net::SocketAddr> {
    resolve_all(addr).await.map(|v| v[0])
}

/// Server addresses are resolved once and remembered: in TUN mode the system resolver goes
/// through our own tunnel, which must not depend on itself. After `FRESH` the name is looked up
/// again in the background while the old address keeps working; a failed lookup keeps it.
async fn resolve_all(addr: &Addr) -> io::Result<Vec<std::net::SocketAddr>> {
    if let Some(ip) = addr.ip() {
        return Ok(vec![std::net::SocketAddr::new(ip, addr.port)]);
    }
    let hit = {
        let mut r = RESOLVED.lock().unwrap();
        r.iter_mut().find(|e| &e.addr == addr).map(|e| {
            let refresh = (e.stale || e.at.elapsed() >= FRESH) && !e.refreshing;
            if refresh {
                e.refreshing = true;
            }
            (e.ips.clone(), refresh)
        })
    };
    if let Some((ips, refresh)) = hit {
        if refresh {
            let a = addr.clone();
            tokio::spawn(async move {
                let got = lookup_all(&a).await;
                let mut r = RESOLVED.lock().unwrap();
                if let Some(e) = r.iter_mut().find(|e| e.addr == a) {
                    e.refreshing = false;
                    e.stale = false;
                    match got {
                        Ok(ips) => {
                            e.ips = ips;
                            e.at = std::time::Instant::now();
                        }
                        // keep the old address; try again in a minute
                        Err(_) => e.at = std::time::Instant::now().checked_sub(FRESH - Duration::from_secs(60)).unwrap_or(e.at),
                    }
                }
            });
        }
        return Ok(ips);
    }
    let ips = lookup_all(addr).await?;
    let mut r = RESOLVED.lock().unwrap();
    if !r.iter().any(|e| &e.addr == addr) {
        if r.len() >= 256 {
            r.remove(0);
        }
        r.push(Resolved { addr: addr.clone(), ips: ips.clone(), at: std::time::Instant::now(), stale: false, refreshing: false });
    }
    Ok(ips)
}

async fn lookup_all(addr: &Addr) -> io::Result<Vec<std::net::SocketAddr>> {
    let Some(d) = addr.domain() else { return Ok(vec![addr.resolve().await?]) };
    let ips: Vec<_> = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((d, addr.port)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("dns lookup of {d} timed out")))?
        .map_err(|e| io::Error::new(io::ErrorKind::NotFound, format!("dns lookup of {d}: {e}")))?
        .collect();
    if ips.is_empty() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("no address for {d}")));
    }
    Ok(ips)
}

/// Connecting to `sa` failed: the name's next address goes first (an IPv6 one after a move to a
/// network without IPv6, a dead one of several).
pub fn resolve_failed(addr: &Addr, sa: std::net::SocketAddr) {
    let mut r = RESOLVED.lock().unwrap();
    if let Some(e) = r.iter_mut().find(|e| &e.addr == addr) {
        if e.ips.len() > 1 && e.ips[0] == sa {
            e.ips.rotate_left(1);
        }
    }
}

/// The last failed attempt to reach a shared server connection. Tunnels that waited in line for it
/// get the same error at once; otherwise each would try again by itself, one after another, and an
/// app would wait for minutes.
#[derive(Default)]
pub struct Failure(Option<(std::time::Instant, io::ErrorKind, String)>);

impl Failure {
    /// Err if an attempt failed after `came` (the moment this caller got in line).
    pub fn since(&self, came: std::time::Instant) -> io::Result<()> {
        match &self.0 {
            Some((at, kind, text)) if *at > came => Err(io::Error::new(*kind, text.clone())),
            _ => Ok(()),
        }
    }
    /// Remembers `e` and gives it back.
    pub fn set(&mut self, e: io::Error) -> io::Error {
        self.0 = Some((std::time::Instant::now(), e.kind(), e.to_string()));
        e
    }
}

enum Security {
    None,
    Tls(tls::TlsClient),
    Reality(reality::RealityConfig),
}

/// Set by XTLS Vision when the server goes over to plain TCP under the outer TLS.
pub type Direct = Arc<std::sync::atomic::AtomicBool>;

/// TCP + optional TLS/REALITY.
pub struct BaseDialer {
    pub server: Addr,
    security: Security,
    /// The flow may switch to plain TCP (XTLS Vision).
    vision: bool,
}

impl BaseDialer {
    pub async fn dial(&self) -> io::Result<BoxStream> {
        Ok(self.dial_ctl().await?.0)
    }

    /// Like `dial`; also returns the switch Vision uses for direct mode, if this connection has one.
    pub async fn dial_ctl(&self) -> io::Result<(BoxStream, Option<Direct>)> {
        let (tcp, rtt) = tcp_dial(&self.server).await?;
        crate::stats::ping(rtt);
        crate::stats::stage(crate::stats::REACHED);
        let fut = async {
            Ok::<(BoxStream, Option<Direct>), io::Error>(match &self.security {
                Security::None => (Box::new(tcp), None),
                Security::Tls(t) if self.vision => {
                    let st = records::Switchable::new(t.connect(records::Records::new(tcp)).await?);
                    let flag = st.direct.clone();
                    (Box::new(st), Some(flag))
                }
                Security::Tls(t) => (Box::new(t.connect(tcp).await?), None),
                Security::Reality(r) => {
                    let st = reality::connect(r, tcp).await?;
                    let flag = st.direct.clone();
                    (Box::new(st), Some(flag))
                }
            })
        };
        let s = tokio::time::timeout(CONNECT_TIMEOUT, fut)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tls handshake timed out"))??;
        crate::stats::stage(crate::stats::ENCRYPTED);
        Ok(s)
    }
}

enum Kind {
    Raw,
    Ws { host: String, path: String, headers: Vec<(String, String)>, upgrade_only: bool },
    H2(h2t::H2Transport),
}

/// Builds the byte stream a proxy protocol runs over.
pub struct Dialer {
    base: Arc<BaseDialer>,
    kind: Kind,
}

impl Dialer {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        if c.server.is_empty() || c.port == 0 {
            return Err(invalid(format!("outbound {}: server/port missing", c.tag)));
        }
        let server = Addr::new(crate::addr::Host::parse(&c.server), c.port);
        let t = &c.transport;
        let h2 = matches!(t.kind.as_str(), "grpc" | "xhttp" | "splithttp");
        let reality = !c.tls.reality_public_key.is_empty();
        let is_ws = matches!(t.kind.as_str(), "ws" | "websocket" | "httpupgrade");
        let security = if reality {
            Security::Reality(reality::RealityConfig::new(&c.tls, &c.server, &["h2", "http/1.1"])?)
        } else if c.tls.enabled {
            // The transport decides ALPN, not the link: with "alpn=h2,http/1.1" (common in panel
            // links) the server picks h2 and a WebSocket upgrade dies; gRPC/XHTTP here speak h2 only.
            let mut tc = c.tls.clone();
            if is_ws {
                tc.alpn = vec!["http/1.1".into()];
            } else if h2 {
                tc.alpn = vec!["h2".into()];
            }
            Security::Tls(tls::TlsClient::new(&tc, &c.server, if h2 { &["h2"] } else { &["http/1.1"] })?)
        } else {
            Security::None
        };
        let sni = if c.tls.sni.is_empty() { c.server.clone() } else { c.tls.sni.clone() };
        let secure = !matches!(security, Security::None);
        let base = Arc::new(BaseDialer { server, security, vision: c.flow.starts_with("xtls-rprx-vision") });
        let headers: Vec<(String, String)> = t.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let kind = match t.kind.as_str() {
            "" | "tcp" | "raw" => Kind::Raw,
            "ws" | "websocket" | "httpupgrade" => Kind::Ws {
                host: if t.host.is_empty() { sni.clone() } else { t.host.clone() },
                path: if t.path.is_empty() { "/".into() } else { t.path.clone() },
                headers,
                upgrade_only: t.kind == "httpupgrade",
            },
            // without TLS this is HTTP/2 in the clear (h2c), which Xray's gRPC and XHTTP servers take
            _ if h2 => Kind::H2(h2t::H2Transport::new(base.clone(), t, &sni, secure, reality)?),
            k => return Err(invalid(format!("transport {k} not supported"))),
        };
        Ok(Dialer { base, kind })
    }

    pub async fn dial(&self) -> io::Result<BoxStream> {
        Ok(self.dial_ctl().await?.0)
    }

    /// Raw transport only: the stream plus the direct switch (for XTLS Vision).
    pub async fn dial_ctl(&self) -> io::Result<(BoxStream, Option<Direct>)> {
        match &self.kind {
            Kind::Raw => return self.base.dial_ctl().await,
            _ => {}
        }
        Ok((self.dial_inner().await?, None))
    }

    /// TLS or REALITY right over TCP: what XTLS Vision needs.
    pub fn takes_vision(&self) -> bool {
        matches!(self.kind, Kind::Raw) && !matches!(self.base.security, Security::None)
    }

    async fn dial_inner(&self) -> io::Result<BoxStream> {
        match &self.kind {
            Kind::Raw => self.base.dial().await,
            Kind::Ws { host, path, headers, upgrade_only } => {
                let mut s = self.base.dial().await?;
                // a server that accepts TCP but never answers the upgrade must not hang the tunnel
                let left = tokio::time::timeout(CONNECT_TIMEOUT, ws::upgrade(&mut s, host, path, headers, !upgrade_only))
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "websocket upgrade timed out"))??;
                Ok(if *upgrade_only { Box::new(ws::Prefixed::new(left, s)) } else { Box::new(ws::WsStream::new(s, left)) })
            }
            Kind::H2(h) => h.dial().await,
        }
    }
}
