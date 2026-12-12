//! Connection layers under a proxy protocol: TCP -> TLS/REALITY -> WS/gRPC/XHTTP.
pub mod h2t;
pub mod reality;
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
    let sa = tokio::time::timeout(CONNECT_TIMEOUT, resolve_cached(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("resolve {addr} timed out")))??;
    let fut = async {
        let s = crate::sys::tcp_socket(&sa)?.connect(sa).await?;
        let _ = s.set_nodelay(true);
        Ok::<_, io::Error>(s)
    };
    let r = tokio::time::timeout(CONNECT_TIMEOUT, fut)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("connect {addr} timed out")))
        .and_then(|r| r);
    if r.is_err() {
        resolve_failed(addr, sa);
    }
    r
}

/// A resolved name: its addresses (the first one is used) and when they were looked up.
struct Resolved {
    addr: Addr,
    ips: Vec<std::net::SocketAddr>,
    at: std::time::Instant,
    refreshing: bool,
}

static RESOLVED: std::sync::Mutex<Vec<Resolved>> = std::sync::Mutex::new(Vec::new());

/// How long a lookup is used before it is refreshed (in the background).
const FRESH: Duration = Duration::from_secs(600);

/// Forgets every lookup: a new connection resolves server names again (a server may have moved).
pub fn clear_resolved() {
    RESOLVED.lock().unwrap().clear();
}

/// Server addresses are resolved once and remembered: in TUN mode the system resolver goes
/// through our own tunnel, which must not depend on itself. After `FRESH` the name is looked up
/// again in the background while the old address keeps working; a failed lookup keeps it.
pub async fn resolve_cached(addr: &Addr) -> io::Result<std::net::SocketAddr> {
    if addr.ip().is_some() {
        return addr.resolve().await;
    }
    let hit = {
        let mut r = RESOLVED.lock().unwrap();
        r.iter_mut().find(|e| &e.addr == addr).map(|e| {
            let refresh = e.at.elapsed() >= FRESH && !e.refreshing;
            if refresh {
                e.refreshing = true;
            }
            (e.ips[0], refresh)
        })
    };
    if let Some((sa, refresh)) = hit {
        if refresh {
            let a = addr.clone();
            tokio::spawn(async move {
                let got = lookup_all(&a).await;
                let mut r = RESOLVED.lock().unwrap();
                if let Some(e) = r.iter_mut().find(|e| e.addr == a) {
                    e.refreshing = false;
                    match got {
                        Ok(ips) => {
                            e.ips = ips;
                            e.at = std::time::Instant::now();
                        }
                        // keep the old address; try again in a minute
                        Err(_) => e.at = std::time::Instant::now() - FRESH + Duration::from_secs(60),
                    }
                }
            });
        }
        return Ok(sa);
    }
    let ips = lookup_all(addr).await?;
    let sa = ips[0];
    let mut r = RESOLVED.lock().unwrap();
    if !r.iter().any(|e| &e.addr == addr) {
        if r.len() >= 256 {
            r.remove(0);
        }
        r.push(Resolved { addr: addr.clone(), ips, at: std::time::Instant::now(), refreshing: false });
    }
    Ok(sa)
}

async fn lookup_all(addr: &Addr) -> io::Result<Vec<std::net::SocketAddr>> {
    let Some(d) = addr.domain() else { return Ok(vec![addr.resolve().await?]) };
    let ips: Vec<_> = tokio::net::lookup_host((d, addr.port)).await?.collect();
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

enum Security {
    None,
    Tls(tls::TlsClient),
    Reality(reality::RealityConfig),
}

/// TCP + optional TLS/REALITY.
pub struct BaseDialer {
    pub server: Addr,
    security: Security,
}

impl BaseDialer {
    pub async fn dial(&self) -> io::Result<BoxStream> {
        Ok(self.dial_ctl().await?.0)
    }

    /// Like `dial`; for REALITY also returns the switch Vision uses for direct mode.
    pub async fn dial_ctl(&self) -> io::Result<(BoxStream, Option<Arc<std::sync::atomic::AtomicBool>>)> {
        // Resolve first so the ping is only the TCP handshake (one round trip).
        let sa = resolve_cached(&self.server).await?;
        let t0 = std::time::Instant::now();
        let tcp = tcp_connect(&Addr::from_socket(sa)).await.inspect_err(|_| resolve_failed(&self.server, sa))?;
        crate::stats::ping(t0.elapsed());
        crate::stats::stage(crate::stats::REACHED);
        let fut = async {
            Ok::<(BoxStream, Option<Arc<std::sync::atomic::AtomicBool>>), io::Error>(match &self.security {
                Security::None => (Box::new(tcp), None),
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
        let base = Arc::new(BaseDialer { server, security });
        let headers: Vec<(String, String)> = t.headers.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        let kind = match t.kind.as_str() {
            "" | "tcp" | "raw" => Kind::Raw,
            "ws" | "websocket" | "httpupgrade" => Kind::Ws {
                host: if t.host.is_empty() { sni.clone() } else { t.host.clone() },
                path: if t.path.is_empty() { "/".into() } else { t.path.clone() },
                headers,
                upgrade_only: t.kind == "httpupgrade",
            },
            _ if h2 => {
                if !c.tls.enabled && !reality {
                    return Err(invalid("grpc/xhttp without tls (h2c) is not supported"));
                }
                Kind::H2(h2t::H2Transport::new(base.clone(), t, &sni, reality)?)
            }
            k => return Err(invalid(format!("transport {k} not supported"))),
        };
        Ok(Dialer { base, kind })
    }

    pub async fn dial(&self) -> io::Result<BoxStream> {
        Ok(self.dial_ctl().await?.0)
    }

    /// Raw transport only: the stream plus the REALITY direct switch (for XTLS Vision).
    pub async fn dial_ctl(&self) -> io::Result<(BoxStream, Option<Arc<std::sync::atomic::AtomicBool>>)> {
        match &self.kind {
            Kind::Raw => return self.base.dial_ctl().await,
            _ => {}
        }
        Ok((self.dial_inner().await?, None))
    }

    pub fn is_raw(&self) -> bool {
        matches!(self.kind, Kind::Raw)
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
