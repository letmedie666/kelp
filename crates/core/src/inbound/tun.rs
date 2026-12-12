//! TUN inbound: whole-device traffic via a userspace TCP/IP stack (smoltcp).
use crate::addr::Addr;
use crate::config::InboundConfig;
use crate::engine::Engine;
use crate::outbound::PacketConn;
use crate::router::Network;
use crate::util::{invalid, other};
use futures::{SinkExt, StreamExt};
use log::{debug, info};
use netstack_smoltcp::StackBuilder;
use std::collections::HashMap;
use std::io;
#[allow(unused_imports)]
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const UDP_IDLE: Duration = Duration::from_secs(60);
const DNS_IDLE: Duration = Duration::from_secs(10);
/// DNS server address announced on the TUN; every port-53 packet is hijacked anyway.
#[allow(dead_code)]
const TUN_DNS: &str = "172.19.0.2";

fn open_device(ib: &InboundConfig) -> io::Result<tun_rs::AsyncDevice> {
    if let Some(fd) = ib.fd {
        #[cfg(unix)]
        {
            use std::os::fd::{BorrowedFd, IntoRawFd};
            // The caller (the Android JNI glue) keeps the VpnService fd and closes it after the run,
            // whatever happens; the device works on its own copy. So a run that fails before this
            // point never leaves the VPN interface up with nobody reading it.
            // SAFETY: the caller keeps fd open for the whole run.
            let own = unsafe { BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
            // SAFETY: a fresh duplicate that nothing else refers to; the device owns and closes it.
            return unsafe { tun_rs::AsyncDevice::from_fd(own.into_raw_fd()) };
        }
        #[cfg(not(unix))]
        {
            let _ = fd;
            return Err(invalid("tun fd is only supported on unix"));
        }
    }
    #[cfg(target_os = "android")]
    {
        return Err(invalid("tun: on Android the fd from VpnService is required"));
    }
    #[cfg(not(target_os = "android"))]
    {
    let mtu = if ib.mtu == 0 { 1500 } else { ib.mtu };
    let mut b = tun_rs::DeviceBuilder::new().mtu(mtu);
    // macOS names its tunnels utunN itself; elsewhere ours is called "kelp"
    #[cfg(not(target_os = "macos"))]
    {
        b = b.name(if ib.name.is_empty() { "kelp".to_string() } else { ib.name.clone() });
    }
    #[cfg(windows)]
    {
        // wintun.dll next to the executable
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            b = b.wintun_file(dir.join("wintun.dll").to_string_lossy().into_owned());
        }
    }
    let addrs = if ib.address.is_empty() { vec!["172.19.0.1/30".to_string(), "fdfe:dcba:9876::1/126".to_string()] } else { ib.address.clone() };
    for a in &addrs {
        let (ip, len) = a.split_once('/').unwrap_or((a.as_str(), "32"));
        let len: u8 = len.parse().map_err(|_| invalid("tun: bad prefix"))?;
        match ip.parse::<IpAddr>().map_err(|_| invalid("tun: bad address"))? {
            IpAddr::V4(v4) => b = b.ipv4(v4, len, None),
            IpAddr::V6(v6) => b = b.ipv6(v6, len),
        }
    }
    b.build_async()
    }
}

pub async fn serve(ib: InboundConfig, e: Arc<Engine>) -> io::Result<()> {
    let auto = ib.auto_route && ib.fd.is_none();
    if auto {
        let (idx, name) = crate::sys::default_interface()?;
        crate::sys::set_bind_interface(idx, &name);
        info!("outbound traffic bound to interface {idx} {name}");
        e.prime_servers().await;
    }
    // Whatever way this future ends (error, stop, drop), the "up" flag goes down.
    struct Down;
    impl Drop for Down {
        fn drop(&mut self) {
            crate::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
            crate::stats::STAGE.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let _down = Down;
    crate::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
    let dev = Arc::new(open_device(&ib)?);
    // From here the device (and on Android the VpnService fd) is ours: any early return closes it.
    let proxy = e.outbound(&e.router.final_tag())?;
    crate::stats::reset();
    crate::stats::stage(crate::stats::STARTING);
    // Pre-flight: never route the system into the tunnel if the server doesn't answer.
    if let Err(err) = crate::health::probe(&proxy).await {
        crate::stats::STAGE.store(0, std::sync::atomic::Ordering::Relaxed);
        log::error!("server check failed: {err} ({})", crate::tools::explain(&err));
        return Err(io::Error::new(io::ErrorKind::NotConnected, format!("server check failed, VPN not started: {}", crate::tools::explain(&err))));
    }
    info!("server check ok");
    crate::stats::stage(crate::stats::ANSWERED);
    #[cfg(target_os = "android")]
    let _routes: Option<()> = None;
    #[cfg(not(target_os = "android"))]
    let _routes = if auto {
        let idx = dev.if_index()?;
        let name = dev.name().unwrap_or_default();
        let v6 = ib.address.is_empty() || ib.address.iter().any(|a| a.contains(':'));
        let g = tokio::task::spawn_blocking(move || crate::sys::setup_routes(idx, &name, TUN_DNS, v6)).await.map_err(other)??;
        info!("routes set via tun (if {idx})");
        Some(g)
    } else {
        None
    };
    let mtu = if ib.mtu == 0 { 1500 } else { ib.mtu as usize };
    let (stack, runner, udp, tcp) = StackBuilder::default()
        .enable_tcp(true)
        .enable_udp(true)
        .enable_icmp(true)
        .mtu(mtu)
        // Inside the phone the RTT is ~0, so small windows cost no speed but save
        // ~1 MB per open connection (defaults are 320 KiB x4).
        .tcp_recv_buffer_size(128 * 1024)
        .tcp_send_buffer_size(64 * 1024)
        .build()?;
    info!("tun inbound up (mtu {mtu})");
    crate::engine::TUN_UP.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::stats::stage(crate::stats::UP_STAGE);
    let mut tasks = tokio::task::JoinSet::new();
    if let Some(r) = runner {
        tasks.spawn(async move { r.await });
    }
    let (mut sink, mut source) = stack.split();
    let d1 = dev.clone();
    tasks.spawn(async move {
        let mut buf = vec![0u8; 65536];
        loop {
            let n = d1.recv(&mut buf).await?;
            if n == 0 {
                continue;
            }
            if sink.send(buf[..n].to_vec()).await.is_err() {
                return Err(invalid("tun: stack closed"));
            }
        }
    });
    let d2 = dev.clone();
    tasks.spawn(async move {
        while let Some(pkt) = source.next().await {
            let pkt = pkt?;
            if let Err(err) = d2.send(&pkt).await {
                debug!("tun write: {err}");
            }
        }
        Ok(())
    });
    if let Some(mut tcp) = tcp {
        let e = e.clone();
        tasks.spawn(async move {
            while let Some((s, _local, remote)) = tcp.next().await {
                // Our DNS address only speaks plain DNS: refuse DoT (853) and the rest at once
                // instead of dialing a private address that does not exist (10 s timeouts).
                if remote.ip().to_string() == TUN_DNS {
                    debug!("tcp {remote} refused (dns address)");
                    continue;
                }
                let e = e.clone();
                tokio::spawn(async move {
                    if let Err(err) = e.handle_tcp_tun(s, remote).await {
                        debug!("tun tcp {remote}: {err}");
                    }
                });
            }
            Ok(())
        });
    }
    if let Some(udp) = udp {
        let e = e.clone();
        tasks.spawn(async move { udp_loop(udp, e).await });
    }
    let e2 = e.clone();
    tasks.spawn(async move { Err(crate::health::watchdog(&e2.health, proxy).await) });
    let r = match tasks.join_next().await {
        Some(Ok(r)) => r,
        Some(Err(err)) => Err(other(err)),
        None => Ok(()),
    };
    // Stop every pump before the routes guard and the device are dropped.
    tasks.shutdown().await;
    crate::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
    crate::stats::STAGE.store(0, std::sync::atomic::Ordering::Relaxed);
    if let Err(err) = &r {
        log::error!("tun stopped: {err}");
    }
    r
}

type Reply = tokio::sync::mpsc::Sender<(Vec<u8>, SocketAddr, SocketAddr)>;

struct Session {
    pc: Arc<dyn PacketConn>,
    target: Addr,
}

/// A UDP flow from the TUN. Its packets queue here while its outbound connects (for VLESS or
/// Trojan a whole TCP+TLS handshake), so one slow or dead server never holds up other flows or DNS.
struct Flow {
    tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    id: u64,
}

type Flows = Arc<Mutex<HashMap<(SocketAddr, SocketAddr), Flow>>>;

/// Removes a flow, unless a newer one has taken its key meanwhile.
fn remove_flow(flows: &Flows, key: &(SocketAddr, SocketAddr), id: u64) {
    let mut m = flows.lock().unwrap();
    if m.get(key).is_some_and(|f| f.id == id) {
        m.remove(key);
    }
}

async fn udp_loop(udp: netstack_smoltcp::UdpSocket, e: Arc<Engine>) -> io::Result<()> {
    let (mut rd, mut wr) = udp.split();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr, SocketAddr)>(256);
    tokio::spawn(async move {
        // one refused reply must not stop every later one (DNS included)
        let mut errors = 0u32;
        while let Some(m) = rx.recv().await {
            match wr.send(m).await {
                Ok(()) => errors = 0,
                Err(err) => {
                    errors += 1;
                    debug!("tun udp reply: {err}");
                    if errors >= 100 {
                        break;
                    }
                }
            }
        }
    });
    let flows: Flows = Default::default();
    let mut next_id = 0u64;
    let dns = Arc::new(DnsForwarder::default());
    while let Some((payload, src, dst)) = rd.next().await {
        if dst.port() == 53 {
            if let Some(q) = crate::dns::query_key(&payload) {
                let (dns, e, tx) = (dns.clone(), e.clone(), tx.clone());
                tokio::spawn(async move { dns.query(payload, q, src, dst, e, tx).await });
                continue;
            }
        }
        let key = (src, dst);
        let mut m = flows.lock().unwrap();
        if let Some(f) = m.get(&key) {
            // a full queue (still connecting, or a slow server) drops the packet, as UDP may
            let _ = f.tx.try_send(payload);
            continue;
        }
        let (ftx, frx) = tokio::sync::mpsc::channel(64);
        let _ = ftx.try_send(payload);
        next_id += 1;
        m.insert(key, Flow { tx: ftx, id: next_id });
        drop(m);
        tokio::spawn(run_flow(key, next_id, frx, flows.clone(), e.clone(), tx.clone()));
    }
    Ok(())
}

/// Routes and connects one UDP flow, then sends its packets until it ends.
async fn run_flow(key: (SocketAddr, SocketAddr), id: u64, mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>, flows: Flows, e: Arc<Engine>, reply: Reply) {
    let dst = key.1;
    let Some(first) = rx.recv().await else {
        remove_flow(&flows, &key, id);
        return;
    };
    let dns_name = if dst.port() == 53 { crate::dns::query_name(&first) } else { None };
    let route_addr = match &dns_name {
        Some(n) => Addr::new(crate::addr::Host::Domain(n.clone()), 53),
        None => e.addr_for_ip(dst),
    };
    let tag = if dns_name.is_some() {
        e.router.route_no_resolve(&route_addr, Network::Udp).await
    } else {
        e.router.route_known_ip(&route_addr, dst.ip(), Network::Udp).await
    };
    let Ok(ob) = e.outbound(&tag) else {
        remove_flow(&flows, &key, id);
        return;
    };
    // DNS is answered by the upstream that fits the route (proxy or direct).
    let target = if dns_name.is_some() { e.dns_upstream(&tag) } else { Addr::from_socket(dst) };
    if tag != "direct" && tag != "block" {
        e.health.attempt();
    }
    let pc: Arc<dyn PacketConn> = match ob.connect_udp(&target).await {
        Ok(pc) => Arc::from(pc),
        Err(err) => {
            debug!("tun udp {dst} via {tag}: {err}");
            // The failed flow stays a moment and swallows its packets: a dead server is not
            // dialled again for every packet.
            tokio::time::sleep(Duration::from_secs(3)).await;
            remove_flow(&flows, &key, id);
            return;
        }
    };
    debug!("udp {} -> {tag}", dns_name.as_deref().map(|n| format!("dns {n}")).unwrap_or_else(|| route_addr.to_string()));
    let s = Arc::new(Session { pc, target });
    spawn_reader(s.clone(), key, id, reply, flows.clone(), e.clone(), dns_name.is_some());
    let mut payload = first;
    loop {
        crate::stats::UP.fetch_add(payload.len() as u64, std::sync::atomic::Ordering::Relaxed);
        if let Err(err) = s.pc.send_to(&payload, &s.target).await {
            debug!("tun udp send {dst}: {err}");
            break;
        }
        match rx.recv().await {
            Some(p) => payload = p,
            None => break, // the reader ended the flow (idle or error)
        }
    }
    remove_flow(&flows, &key, id);
}

fn spawn_reader(s: Arc<Session>, key: (SocketAddr, SocketAddr), id: u64, tx: Reply, flows: Flows, e: Arc<Engine>, dns: bool) {
    tokio::spawn(async move {
        let mut buf = vec![0u8; 9 * 1024];
        let idle = if dns { DNS_IDLE } else { UDP_IDLE };
        loop {
            match tokio::time::timeout(idle, s.pc.recv_from(&mut buf)).await {
                Ok(Ok((n, from))) => {
                    e.health.ok();
                    crate::stats::DOWN.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                    let data = buf[..n].to_vec();
                    if dns {
                        if let Some(name) = crate::dns::query_name(&data) {
                            e.dns_map.learn(&name, &data);
                        }
                    }
                    // reply appears to come from the original destination (or the real sender for full-cone)
                    let from_sa = if dns {
                        key.1
                    } else {
                        match from.ip() {
                            Some(ip) => SocketAddr::new(ip, from.port),
                            None => key.1,
                        }
                    };
                    if tx.send((data, from_sa, key.0)).await.is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
        remove_flow(&flows, &key, id);
    });
}

/// Answers hijacked DNS: from cache when possible, otherwise through one long-lived
/// upstream connection per route (direct / proxy), matching replies by DNS ID.
#[derive(Default)]
struct DnsForwarder {
    cache: crate::dns::DnsCache,
    ups: tokio::sync::Mutex<HashMap<String, Arc<DnsUpstream>>>,
}

struct DnsUpstream {
    pc: Arc<dyn PacketConn>,
    target: Addr,
    next: std::sync::atomic::AtomicU16,
    pending: Mutex<HashMap<u16, tokio::sync::oneshot::Sender<Vec<u8>>>>,
    dead: std::sync::atomic::AtomicBool,
}

impl DnsForwarder {
    async fn upstream(&self, tag: &str, e: &Arc<Engine>) -> io::Result<Arc<DnsUpstream>> {
        let mut g = self.ups.lock().await;
        if let Some(u) = g.get(tag) {
            if !u.dead.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(u.clone());
            }
        }
        let target = e.dns_upstream(tag);
        let pc: Arc<dyn PacketConn> = Arc::from(e.outbound(tag)?.connect_udp(&target).await?);
        let u = Arc::new(DnsUpstream {
            pc,
            target,
            next: std::sync::atomic::AtomicU16::new(crate::crypto::random_u32() as u16),
            pending: Mutex::new(HashMap::new()),
            dead: Default::default(),
        });
        let r = u.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                match tokio::time::timeout(Duration::from_secs(120), r.pc.recv_from(&mut buf)).await {
                    Ok(Ok((n, _))) if n >= 12 => {
                        let id = u16::from_be_bytes([buf[0], buf[1]]);
                        if let Some(tx) = r.pending.lock().unwrap().remove(&id) {
                            let _ = tx.send(buf[..n].to_vec());
                        }
                    }
                    Ok(Ok(_)) => {}
                    _ => break,
                }
            }
            r.dead.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        g.insert(tag.to_string(), u.clone());
        Ok(u)
    }

    async fn query(&self, mut q: Vec<u8>, key: (String, u16), src: SocketAddr, dst: SocketAddr, e: Arc<Engine>, tx: Reply) {
        let id = [q[0], q[1]];
        if let Some(r) = self.cache.get(&key, id) {
            let _ = tx.send((r, dst, src)).await;
            return;
        }
        let route = Addr::new(crate::addr::Host::Domain(key.0.clone()), 53);
        let tag = e.router.route_no_resolve(&route, Network::Udp).await;
        if tag == "block" {
            return;
        }
        let tunnelled = tag != "direct";
        for attempt in 0..2 {
            let up = match self.upstream(&tag, &e).await {
                Ok(u) => u,
                Err(err) => {
                    debug!("dns upstream via {tag}: {err}");
                    return;
                }
            };
            if tunnelled {
                e.health.attempt();
            }
            let nid = up.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            q[0..2].copy_from_slice(&nid.to_be_bytes());
            let (otx, orx) = tokio::sync::oneshot::channel();
            {
                let mut p = up.pending.lock().unwrap();
                if p.len() > 1024 {
                    p.clear();
                }
                p.insert(nid, otx);
            }
            if up.pc.send_to(&q, &up.target).await.is_err() {
                up.dead.store(true, std::sync::atomic::Ordering::Relaxed);
                continue;
            }
            match tokio::time::timeout(Duration::from_secs(if attempt == 0 { 3 } else { 5 }), orx).await {
                Ok(Ok(mut resp)) => {
                    e.health.ok();
                    crate::stats::DOWN.fetch_add(resp.len() as u64, std::sync::atomic::Ordering::Relaxed);
                    e.dns_map.learn(&key.0, &resp);
                    self.cache.put(key.clone(), &resp);
                    resp[0..2].copy_from_slice(&id);
                    let _ = tx.send((resp, dst, src)).await;
                    return;
                }
                _ => {
                    up.pending.lock().unwrap().remove(&nid);
                    // stale connection? rebuild once
                    up.dead.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
    }
}
