use crate::addr::Addr;
use crate::config::Config;
use crate::outbound::{self, Outbound};
use crate::router::{Network, Router};
use crate::stream::AsyncStream;
use crate::util::invalid;
use log::{debug, info, warn};
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// True while a TUN inbound is up and serving (for app status).
pub static TUN_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Engine {
    pub router: Router,
    pub dns_map: crate::dns::DnsMap,
    dns_remote: Addr,
    dns_direct: Addr,
    servers: Vec<Addr>,
    pub health: crate::health::Health,
    outbounds: HashMap<String, Arc<dyn Outbound>>,
}

impl Engine {
    pub fn new(cfg: &Config) -> io::Result<Arc<Self>> {
        let mut outbounds: HashMap<String, Arc<dyn Outbound>> = HashMap::new();
        for o in &cfg.outbounds {
            let ob = outbound::build(o).map_err(|e| invalid(format!("outbound {}: {e}", o.tag)))?;
            outbounds.insert(o.tag.clone(), ob);
        }
        outbounds.entry("direct".into()).or_insert_with(|| Arc::new(outbound::direct::Direct));
        outbounds.entry("block".into()).or_insert_with(|| Arc::new(outbound::Block));
        if !outbounds.contains_key("proxy") {
            // first configured non-builtin outbound acts as "proxy"
            if let Some(o) = cfg.outbounds.iter().find(|o| !matches!(o.kind.as_str(), "direct" | "block")) {
                let ob = outbounds[&o.tag].clone();
                outbounds.insert("proxy".into(), ob);
            }
        }
        let dns_addr = |s: &str, def: &str| -> io::Result<Addr> {
            let s = if s.trim().is_empty() { def } else { s.trim() };
            // A bare IP first: "2606:4700:4700::1111" would otherwise read as host "2606:4700:4700:", port 1111.
            if let Ok(ip) = s.parse::<std::net::IpAddr>() {
                return Ok(Addr::from_socket(std::net::SocketAddr::new(ip, 53)));
            }
            if let Ok(sa) = s.parse::<std::net::SocketAddr>() {
                return Ok(Addr::from_socket(sa));
            }
            Addr::parse(s).or_else(|_| Addr::parse(&format!("{s}:53")))
        };
        let servers = cfg.outbounds.iter().filter_map(outbound::server_addr).collect();
        Ok(Arc::new(Engine {
            router: Router::new(&cfg.route),
            dns_map: Default::default(),
            dns_remote: dns_addr(&cfg.dns.remote, "1.1.1.1:53")?,
            dns_direct: dns_addr(&cfg.dns.direct, "77.88.8.8:53")?,
            servers,
            health: Default::default(),
            outbounds,
        }))
    }

    pub fn outbound(&self, tag: &str) -> io::Result<Arc<dyn Outbound>> {
        self.outbounds.get(tag).cloned().ok_or_else(|| invalid(format!("no outbound {tag:?}")))
    }

    pub fn dns_upstream(&self, tag: &str) -> Addr {
        if tag == "direct" { self.dns_direct.clone() } else { self.dns_remote.clone() }
    }

    /// Resolves proxy server names before the TUN takes over system DNS.
    pub async fn prime_servers(&self) {
        for a in &self.servers {
            if let Err(e) = crate::transport::resolve_cached(a).await {
                warn!("resolve {a}: {e}");
            }
        }
    }

    /// Address used for routing an IP destination: the domain learned from DNS, if any.
    pub fn addr_for_ip(&self, sa: std::net::SocketAddr) -> Addr {
        match self.dns_map.lookup(sa.ip()) {
            Some(d) => Addr::new(crate::addr::Host::Domain(d), sa.port()),
            None => Addr::from_socket(sa),
        }
    }

    /// TCP from TUN: sniff the domain (TLS SNI / HTTP Host / DNS map) for routing.
    pub async fn handle_tcp_tun<S: AsyncStream>(&self, client: S, dst: std::net::SocketAddr) -> io::Result<()> {
        self.relay(client, Addr::from_socket(dst), Vec::new(), true).await
    }

    /// Relays a client TCP connection. `initial` holds bytes already read.
    pub async fn handle_tcp<S: AsyncStream>(&self, client: S, dst: Addr, initial: Vec<u8>) -> io::Result<()> {
        self.relay(client, dst, initial, false).await
    }

    async fn relay<S: AsyncStream>(&self, client: S, dst: Addr, initial: Vec<u8>, sniff: bool) -> io::Result<()> {
        crate::stats::UP.fetch_add(initial.len() as u64, std::sync::atomic::Ordering::Relaxed);
        self.relay_inner(crate::stats::Counted(client), dst, initial, sniff).await
    }

    async fn relay_inner<S: AsyncStream>(&self, mut client: S, dst: Addr, mut initial: Vec<u8>, sniff: bool) -> io::Result<()> {
        if initial.is_empty() {
            // Wait briefly for the client's first bytes (e.g. TLS ClientHello) so they
            // go out with the protocol header; server-first protocols just wait 50 ms.
            let mut b = vec![0u8; 16 * 1024];
            if let Ok(r) = tokio::time::timeout(Duration::from_millis(50), client.read(&mut b)).await {
                let n = r?;
                if n == 0 {
                    return Ok(());
                }
                b.truncate(n);
                initial = b;
            }
        }
        // Routing address: sniffed/learned domain for IP destinations (TUN).
        let mut route_addr = dst.clone();
        if sniff {
            if let Some(ip) = dst.ip() {
                let name = crate::sniff::sniff(&initial).or_else(|| self.dns_map.lookup(ip));
                if let Some(n) = name {
                    route_addr = Addr::new(crate::addr::Host::Domain(n), dst.port);
                }
            }
        }
        let tag = match (sniff, dst.ip()) {
            (true, Some(ip)) => self.router.route_known_ip(&route_addr, ip, Network::Tcp).await,
            _ => self.router.route(&route_addr, Network::Tcp).await,
        };
        let ob = self.outbound(&tag)?;
        // Direct keeps the original IP; proxies get the domain (avoids poisoned local DNS), except
        // the ones that can only reach IPs (WireGuard): they get the original IP for the same reason.
        let target = if tag == "direct" || (ob.needs_ip() && dst.ip().is_some()) { &dst } else { &route_addr };
        debug!("tcp {route_addr} -> {}", if tag == "direct" { "direct" } else { tag.as_str() });
        let tunnelled = tag != "direct" && tag != "block";
        if tunnelled {
            self.health.attempt();
        }
        let mut remote = match ob.connect_tcp(target, &initial).await {
            Ok(r) => {
                if tunnelled {
                    self.health.ok();
                }
                r
            }
            Err(e) => {
                warn!("tcp {route_addr} via {tag}: {e} ({})", crate::tools::explain(&e));
                return Err(e);
            }
        };
        let r = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
        let _ = client.shutdown().await;
        r.map(|_| ())
    }
}

/// SOCKS5 UDP ASSOCIATE: relay datagrams while the control connection lives.
pub async fn socks_udp_associate(mut ctrl: TcpStream, e: Arc<Engine>) -> io::Result<()> {
    use crate::addr::parse_socks_addr;
    use tokio::net::UdpSocket;
    let ip = ctrl.local_addr()?.ip();
    let sock = Arc::new(UdpSocket::bind((ip, 0)).await?);
    let bound = sock.local_addr()?;
    let mut rep = vec![5, 0, 0];
    Addr::from_socket(bound).write_socks(&mut rep);
    ctrl.write_all(&rep).await?;

    let mut sessions: HashMap<String, Arc<dyn outbound::PacketConn>> = HashMap::new();
    let mut client: Option<std::net::SocketAddr> = None;
    let mut buf = vec![0u8; 65536];
    let mut ctrl_buf = [0u8; 1];
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, Addr)>(64);
    let mut tasks = Vec::new();
    loop {
        tokio::select! {
            r = ctrl.read(&mut ctrl_buf) => { if matches!(r, Ok(0) | Err(_)) { break; } }
            r = sock.recv_from(&mut buf) => {
                let (n, from) = r?;
                client = Some(from);
                let p = &buf[..n];
                if n < 4 || p[2] != 0 { continue; } // fragments not supported
                let (dst, used) = match parse_socks_addr(&p[3..]) { Ok(x) => x, Err(_) => continue };
                let payload = &p[3 + used..];
                let tag = e.router.route(&dst, Network::Udp).await;
                let key = format!("{tag}|{dst}");
                let pc = match sessions.get(&key) {
                    Some(pc) => pc.clone(),
                    None => {
                        let ob = e.outbound(&tag)?;
                        let pc: Arc<dyn outbound::PacketConn> = match ob.connect_udp(&dst).await {
                            Ok(pc) => Arc::from(pc),
                            Err(err) => { debug!("udp {dst} via {tag}: {err}"); continue; }
                        };
                        let (pc2, tx2) = (pc.clone(), tx.clone());
                        tasks.push(tokio::spawn(async move {
                            let mut b = vec![0u8; 65536];
                            while let Ok((n, from)) = pc2.recv_from(&mut b).await {
                                if tx2.send((b[..n].to_vec(), from)).await.is_err() { break; }
                            }
                        }));
                        sessions.insert(key, pc.clone());
                        pc
                    }
                };
                if let Err(err) = pc.send_to(payload, &dst).await { debug!("udp send {dst}: {err}"); }
            }
            Some((data, from)) = rx.recv() => {
                if let Some(c) = client {
                    let mut out = vec![0, 0, 0];
                    from.write_socks(&mut out);
                    out.extend_from_slice(&data);
                    let _ = sock.send_to(&out, c).await;
                }
            }
        }
    }
    for t in tasks {
        t.abort();
    }
    Ok(())
}

/// Starts all inbounds and runs until one fails.
pub async fn run(cfg: Config) -> io::Result<()> {
    let engine = Engine::new(&cfg)?;
    run_engine(engine, &cfg).await
}

/// The running engine (for in-app tests while connected).
pub static CURRENT: std::sync::Mutex<Option<(Arc<Engine>, tokio::runtime::Handle)>> = std::sync::Mutex::new(None);

/// Like `run`, for callers that keep a handle on the engine (stats, health watchdog).
pub async fn run_engine(engine: Arc<Engine>, cfg: &Config) -> io::Result<()> {
    // server names are looked up afresh for every connection (a server may have moved)
    crate::transport::clear_resolved();
    *CURRENT.lock().unwrap() = Some((engine.clone(), tokio::runtime::Handle::current()));
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            *CURRENT.lock().unwrap() = None;
        }
    }
    let _clear = Clear;
    if let Some(o) = cfg.outbounds.iter().find(|o| o.tag == "proxy").or(cfg.outbounds.first()) {
        let desc = match &o.link {
            Some(l) => crate::link::parse(l).map(|p| format!("{} {}:{} {}{}", p.kind, p.server, p.port,
                if p.transport.kind.is_empty() { "tcp".to_string() } else { p.transport.kind.clone() },
                if !p.tls.reality_public_key.is_empty() { " reality" } else if p.tls.enabled { " tls" } else { "" })).unwrap_or_default(),
            None => format!("{} {}:{}", o.kind, o.server, o.port),
        };
        info!("server: {} ({desc})", if o.tag.is_empty() { "proxy" } else { &o.tag });
    }
    info!("routing: {}", if cfg.route.presets.is_empty() { "everything through the VPN".to_string() } else { cfg.route.presets.join(", ") });
    let mut set = tokio::task::JoinSet::new();
    for ib in &cfg.inbounds {
        let e = engine.clone();
        match ib.kind.as_str() {
            "mixed" | "socks" | "http" => {
                let listen = if ib.listen.is_empty() { "127.0.0.1:2080".to_string() } else { ib.listen.clone() };
                set.spawn(async move { crate::inbound::mixed::serve(&listen, e).await });
            }
            "tun" => {
                let ib = ib.clone();
                set.spawn(async move { crate::inbound::tun::serve(ib, e).await });
            }
            k => return Err(invalid(format!("inbound type {k:?} not supported"))),
        }
    }
    info!("started: {} inbound(s), {} outbound(s)", cfg.inbounds.len(), engine.outbounds.len());
    match set.join_next().await {
        Some(Ok(r)) => r,
        Some(Err(e)) => Err(crate::util::other(e)),
        None => Err(invalid("no inbounds configured")),
    }
}
