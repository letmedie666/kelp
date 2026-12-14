//! WireGuard outbound: boringtun (noise) + smoltcp (userspace TCP/UDP inside the tunnel).
use super::{Outbound, PacketConn};
use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::stream::BoxStream;
use crate::util::{b64_decode, invalid};
use async_trait::async_trait;
use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519;
use smoltcp::iface::{Config as IfConfig, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant as SInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr, IpEndpoint};
use std::collections::VecDeque;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::Notify;

const TCP_RX: usize = 256 * 1024;
const TCP_TX: usize = 128 * 1024;

struct VirtDev {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
    mtu: usize,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);

impl smoltcp::phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl<'a> smoltcp::phy::TxToken for Tx<'a> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0u8; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}

impl Device for VirtDev {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: SInstant) -> Option<(Rx, Tx<'_>)> {
        let p = self.rx.pop_front()?;
        Some((Rx(p), Tx(&mut self.tx)))
    }
    fn transmit(&mut self, _: SInstant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ip;
        c.max_transmission_unit = self.mtu;
        c
    }
}

/// smoltcp's clock. It stands still while the phone sleeps, like the timers: by the wall clock every
/// idle connection would be found dead the moment the phone wakes up.
fn clock() -> SInstant {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    SInstant::from_micros(START.elapsed().as_micros() as i64)
}

struct Net {
    iface: Interface,
    sockets: SocketSet<'static>,
    dev: VirtDev,
    closing: Vec<(SocketHandle, std::time::Instant)>,
}

impl Net {
    fn poll(&mut self) {
        self.iface.poll(clock(), &mut self.dev, &mut self.sockets);
    }
}

struct Inner {
    net: Mutex<Net>,
    tunn: Mutex<Tunn>,
    notify: Notify,
    endpoint: Addr,
    reserved: Option<[u8; 3]>,
    v4: Option<IpAddr>,
    v6: Option<IpAddr>,
    port: AtomicU16,
    started: tokio::sync::OnceCell<()>,
}

pub struct WireGuard(Arc<Inner>);

impl Drop for WireGuard {
    fn drop(&mut self) {
        self.0.notify.notify_one(); // the driver looks whether anybody is left
    }
}

fn key32(s: &str, what: &str) -> io::Result<[u8; 32]> {
    b64_decode(s).and_then(|v| <[u8; 32]>::try_from(v).ok()).ok_or_else(|| invalid(format!("wireguard: bad {what}")))
}

impl WireGuard {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        let sk = x25519::StaticSecret::from(key32(&c.private_key, "private key")?);
        let pk = x25519::PublicKey::from(key32(&c.peer_public_key, "peer public key")?);
        let psk = if c.pre_shared_key.is_empty() { None } else { Some(key32(&c.pre_shared_key, "pre-shared key")?) };
        let keepalive = if c.keepalive == 0 { Some(25) } else { Some(c.keepalive) };
        let tunn = Tunn::new(sk, pk, psk, keepalive, crate::crypto::random_u32() >> 8, None);
        let mtu = if c.mtu == 0 { 1408 } else { c.mtu as usize };
        let mut dev = VirtDev { rx: VecDeque::new(), tx: VecDeque::new(), mtu };
        let mut iface = Interface::new(IfConfig::new(HardwareAddress::Ip), &mut dev, clock());
        iface.set_any_ip(false);
        let (mut v4, mut v6) = (None, None);
        if c.local_address.is_empty() {
            return Err(invalid("wireguard: local_address required"));
        }
        for a in &c.local_address {
            let (ip, _) = a.split_once('/').unwrap_or((a.as_str(), ""));
            let ip: IpAddr = ip.trim().parse().map_err(|_| invalid(format!("wireguard: bad address {a}")))?;
            iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(IpCidr::new(ip.into(), if ip.is_ipv4() { 32 } else { 128 }));
            });
            match ip {
                IpAddr::V4(x) => {
                    v4 = Some(ip);
                    let _ = iface.routes_mut().add_default_ipv4_route(x);
                }
                IpAddr::V6(x) => {
                    v6 = Some(ip);
                    let _ = iface.routes_mut().add_default_ipv6_route(x);
                }
            }
        }
        let reserved = match c.reserved.as_slice() {
            [] => None,
            [a, b, cc] => Some([*a, *b, *cc]),
            _ => return Err(invalid("wireguard: reserved must be 3 bytes")),
        };
        Ok(WireGuard(Arc::new(Inner {
            net: Mutex::new(Net { iface, sockets: SocketSet::new(vec![]), dev, closing: Vec::new() }),
            tunn: Mutex::new(tunn),
            notify: Notify::new(),
            endpoint: Addr::new(crate::addr::Host::parse(&c.server), c.port),
            reserved,
            v4,
            v6,
            port: AtomicU16::new(10000 + (crate::crypto::random_u32() % 40000) as u16),
            started: tokio::sync::OnceCell::new(),
        })))
    }

    async fn start(&self) -> io::Result<()> {
        let inner = self.0.clone();
        self.0
            .started
            .get_or_try_init(|| async move {
                let sock = bind_endpoint(&inner).await?;
                tokio::spawn(driver(inner, sock));
                Ok::<(), io::Error>(())
            })
            .await
            .map(|_| ())
    }

    fn next_port(&self) -> u16 {
        let p = self.0.port.fetch_add(1, Ordering::Relaxed);
        if p >= 65000 {
            self.0.port.store(10000, Ordering::Relaxed);
        }
        p
    }

    /// An IP of `dst` the tunnel can reach. A name (proxy mode only: in TUN mode the engine passes
    /// the original IP) is looked up and the address family the config has is picked, so an AAAA
    /// answer that comes first does not fail a v4-only tunnel.
    async fn resolve(&self, dst: &Addr) -> io::Result<IpAddr> {
        let fix = |ip: IpAddr| match ip {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(IpAddr::V6(v6)),
            x => x,
        };
        let ok = |ip: &IpAddr| if ip.is_ipv4() { self.0.v4.is_some() } else { self.0.v6.is_some() };
        let ips: Vec<IpAddr> = match dst.ip() {
            Some(ip) => vec![fix(ip)],
            None => tokio::net::lookup_host((dst.domain().unwrap_or_default(), dst.port)).await?.map(|sa| fix(sa.ip())).collect(),
        };
        ips.iter().copied().find(ok).ok_or_else(|| {
            if ips.iter().all(|i| i.is_ipv6()) && !ips.is_empty() {
                invalid("wireguard: no IPv6 address configured")
            } else {
                invalid(format!("wireguard: no usable address for {dst}"))
            }
        })
    }
}

/// A UDP socket to the server, on whatever network the device uses right now.
async fn bind_endpoint(inner: &Inner) -> io::Result<tokio::net::UdpSocket> {
    let sa = crate::transport::resolve_cached(&inner.endpoint).await?;
    let sock = crate::sys::udp_socket_for(&sa)?;
    sock.connect(sa).await?;
    Ok(sock)
}

/// The driver's socket and what it saw. A connected UDP socket stays on the network it was made
/// on: after Wi-Fi to LTE nothing comes back, so a new socket is made (and a fresh handshake sent).
struct Link {
    sock: tokio::net::UdpSocket,
    last_rx: std::time::Instant,
    last_tx: Option<std::time::Instant>,
    errors: u32,
    rebound: std::time::Instant,
    /// The network it was made on (`net::generation`).
    network: u64,
}

impl Link {
    fn new(sock: tokio::net::UdpSocket) -> Self {
        let now = std::time::Instant::now();
        Link { sock, last_rx: now, last_tx: None, errors: 0, rebound: now, network: crate::net::generation() }
    }
    /// Data or a handshake: something the server answers.
    async fn send(&mut self, p: &[u8]) {
        match self.sock.send(p).await {
            Ok(_) => self.last_tx = Some(std::time::Instant::now()),
            Err(_) => self.errors += 1,
        }
    }
    /// A keepalive: the server need not answer it.
    async fn send_quiet(&mut self, p: &[u8]) {
        if self.sock.send(p).await.is_err() {
            self.errors += 1;
        }
    }
    fn got(&mut self) {
        self.last_rx = std::time::Instant::now();
        self.errors = 0;
    }
    fn stuck(&self) -> bool {
        if self.network != crate::net::generation() && self.rebound.elapsed() > Duration::from_secs(1) {
            return true;
        }
        let silent = self.last_tx.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) && self.last_rx.elapsed() > Duration::from_secs(15);
        self.rebound.elapsed() > Duration::from_secs(10) && (self.errors >= 3 || silent)
    }
}

fn mark(buf: &mut [u8], reserved: Option<[u8; 3]>) {
    if let Some(r) = reserved {
        if buf.len() > 4 {
            buf[1..4].copy_from_slice(&r);
        }
    }
}

/// Decrypts one packet from the server: its contents go to the stack, answers of the protocol
/// itself (handshakes, cookies) to `to_send`.
fn open(inner: &Inner, packet: &[u8], out: &mut [u8], to_send: &mut Vec<Vec<u8>>) {
    let mut t = inner.tunn.lock().unwrap();
    let mut src = packet;
    loop {
        match t.decapsulate(None, src, out) {
            TunnResult::WriteToNetwork(p) => {
                mark(p, inner.reserved);
                to_send.push(p.to_vec());
                src = &[]; // more may be queued behind a handshake
            }
            TunnResult::WriteToTunnelV4(p, _) | TunnResult::WriteToTunnelV6(p, _) => {
                inner.net.lock().unwrap().dev.rx.push_back(p.to_vec());
                return;
            }
            _ => return,
        }
    }
}

async fn driver(inner: Arc<Inner>, sock: tokio::net::UdpSocket) {
    let mut link = Link::new(sock);
    let mut rbuf = vec![0u8; 65536];
    let mut out = vec![0u8; 65536 + 32];
    // rekeying and the like, nothing finer than seconds
    let mut timer = tokio::time::interval(Duration::from_secs(1));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut awake = crate::sys::world();
    // Kick off the handshake. Waits until the socket can send: a fresh one says "not now" to
    // `try_send`, and the next attempt would come only five seconds later.
    let hello = {
        let mut t = inner.tunn.lock().unwrap();
        match t.format_handshake_initiation(&mut out, false) {
            TunnResult::WriteToNetwork(p) => {
                mark(p, inner.reserved);
                Some(p.to_vec())
            }
            _ => None,
        }
    };
    if let Some(p) = hello {
        link.send(&p).await;
    }
    loop {
        // The outbound and all its connections are gone. Without this a server test would go on
        // shaking hands for ever, and the server would mistake it for the real tunnel.
        if Arc::strong_count(&inner) == 1 {
            return;
        }
        // flush packets produced by the stack
        loop {
            let pkt = inner.net.lock().unwrap().dev.tx.pop_front();
            let Some(pkt) = pkt else { break };
            let enc = {
                let mut t = inner.tunn.lock().unwrap();
                match t.encapsulate(&pkt, &mut out) {
                    TunnResult::WriteToNetwork(p) => {
                        mark(p, inner.reserved);
                        Some(p.to_vec())
                    }
                    _ => None,
                }
            };
            if let Some(p) = enc {
                link.send(&p).await;
            }
        }
        let delay = {
            let mut n = inner.net.lock().unwrap();
            let Net { iface, sockets, .. } = &mut *n;
            iface.poll_delay(clock(), sockets).map_or(Duration::from_secs(60), |d| Duration::from_micros(d.total_micros()))
        };
        tokio::select! {
            r = link.sock.recv(&mut rbuf) => {
                let Ok(mut n) = r else {
                    link.errors += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                link.got();
                // everything that has arrived by now in one go: the stack is asked once, not per packet
                let mut to_send = Vec::new();
                for _ in 0..128 {
                    if inner.reserved.is_some() && n > 4 {
                        rbuf[1..4].fill(0);
                    }
                    open(&inner, &rbuf[..n], &mut out, &mut to_send);
                    match link.sock.try_recv(&mut rbuf) {
                        Ok(m) => n = m,
                        Err(_) => break,
                    }
                }
                for p in to_send {
                    link.send(&p).await;
                }
                inner.net.lock().unwrap().poll();
            }
            _ = inner.notify.notified() => {
                inner.net.lock().unwrap().poll();
            }
            // a timer waits for at least a tick (15 ms on Windows) even when asked for nothing
            _ = tokio::task::yield_now(), if delay.is_zero() => {
                inner.net.lock().unwrap().poll();
            }
            _ = tokio::time::sleep(delay), if !delay.is_zero() => {
                inner.net.lock().unwrap().poll();
            }
            _ = timer.tick() => {
                // After a sleep the server may not accept the old keys any more: new ones at once,
                // instead of finding out by its silence.
                let slept = crate::sys::world().saturating_sub(std::mem::replace(&mut awake, crate::sys::world())) > Duration::from_secs(60);
                let p = {
                    let mut t = inner.tunn.lock().unwrap();
                    match if slept { t.format_handshake_initiation(&mut out, true) } else { t.update_timers(&mut out) } {
                        TunnResult::WriteToNetwork(p) => { mark(p, inner.reserved); Some(p.to_vec()) }
                        _ => None,
                    }
                };
                if let Some(p) = p {
                    link.send_quiet(&p).await;
                }
                if link.stuck() {
                    link.rebound = std::time::Instant::now();
                    match bind_endpoint(&inner).await {
                        Ok(s) => {
                            log::info!("wireguard: no answer on this network, new socket and handshake");
                            link = Link::new(s);
                            let p = {
                                let mut t = inner.tunn.lock().unwrap();
                                match t.format_handshake_initiation(&mut out, true) {
                                    TunnResult::WriteToNetwork(p) => { mark(p, inner.reserved); Some(p.to_vec()) }
                                    _ => None,
                                }
                            };
                            if let Some(p) = p {
                                link.send(&p).await;
                            }
                        }
                        Err(e) => log::debug!("wireguard: new socket: {e}"),
                    }
                }
                let mut n = inner.net.lock().unwrap();
                let now = std::time::Instant::now();
                let Net { sockets, closing, .. } = &mut *n;
                closing.retain(|(h, t)| {
                    let done = sockets.get::<tcp::Socket>(*h).state() == tcp::State::Closed || now.duration_since(*t) > Duration::from_secs(120);
                    if done {
                        sockets.remove(*h);
                    }
                    !done
                });
                n.poll();
            }
        }
    }
}

#[async_trait]
impl Outbound for WireGuard {
    fn needs_ip(&self) -> bool {
        true
    }
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        self.start().await?;
        let ip = self.resolve(dst).await?;
        let handle = {
            let mut n = self.0.net.lock().unwrap();
            let mut s = tcp::Socket::new(tcp::SocketBuffer::new(vec![0; TCP_RX]), tcp::SocketBuffer::new(vec![0; TCP_TX]));
            s.set_nagle_enabled(false);
            let Net { iface, sockets, .. } = &mut *n;
            let port = self.next_port();
            s.connect(iface.context(), (IpAddress::from(ip), dst.port), port).map_err(|e| invalid(format!("wireguard connect: {e}")))?;
            sockets.add(s)
        };
        self.0.notify.notify_one();
        let mut st = WgTcp { inner: self.0.clone(), h: handle, closed: false };
        // wait for the handshake
        let est = tokio::time::timeout(crate::transport::CONNECT_TIMEOUT, std::future::poll_fn(|cx| st.poll_established(cx))).await;
        match est {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, format!("wireguard: connect {dst} timed out"))),
        }
        crate::stats::stage(crate::stats::ENCRYPTED);
        if !first.is_empty() {
            tokio::io::AsyncWriteExt::write_all(&mut st, first).await?;
        }
        Ok(Box::new(st))
    }

    async fn connect_udp(&self, dst: &Addr) -> io::Result<Box<dyn PacketConn>> {
        self.start().await?;
        let ip = self.resolve(dst).await?;
        let local = if ip.is_ipv4() { self.0.v4 } else { self.0.v6 }.ok_or_else(|| invalid("wireguard: no local address"))?;
        let handle = {
            let mut n = self.0.net.lock().unwrap();
            let mut s = udp::Socket::new(
                udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 64], vec![0; 256 * 1024]),
                udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 64], vec![0; 128 * 1024]),
            );
            s.bind((IpAddress::from(local), self.next_port())).map_err(|e| invalid(format!("wireguard udp bind: {e}")))?;
            n.sockets.add(s)
        };
        Ok(Box::new(WgUdp { inner: self.0.clone(), h: handle }))
    }
}

struct WgTcp {
    inner: Arc<Inner>,
    h: SocketHandle,
    closed: bool,
}

impl WgTcp {
    fn poll_established(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut n = self.inner.net.lock().unwrap();
        let s = n.sockets.get_mut::<tcp::Socket>(self.h);
        match s.state() {
            // (CloseWait: the server has said all it had to say already)
            tcp::State::Established | tcp::State::CloseWait => Poll::Ready(Ok(())),
            tcp::State::Closed | tcp::State::TimeWait | tcp::State::Closing => {
                Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionRefused, "wireguard: connection refused")))
            }
            _ => {
                s.register_send_waker(cx.waker());
                Poll::Pending
            }
        }
    }
}

impl AsyncRead for WgTcp {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let mut n = this.inner.net.lock().unwrap();
        let s = n.sockets.get_mut::<tcp::Socket>(this.h);
        if s.can_recv() {
            let k = s.recv_slice(buf.initialize_unfilled()).map_err(|e| invalid(format!("{e}")))?;
            buf.advance(k);
            drop(n);
            this.inner.notify.notify_one(); // window update
            return Poll::Ready(Ok(()));
        }
        if !s.may_recv() {
            // a connection that broke off must not look like one that ended
            return Poll::Ready(match s.recv(|_| (0, ())) {
                Err(tcp::RecvError::Finished) => Ok(()),
                _ => Err(io::ErrorKind::ConnectionReset.into()),
            });
        }
        s.register_recv_waker(cx.waker());
        Poll::Pending
    }
}

impl AsyncWrite for WgTcp {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let mut n = this.inner.net.lock().unwrap();
        let s = n.sockets.get_mut::<tcp::Socket>(this.h);
        if !s.may_send() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if s.can_send() {
            let k = s.send_slice(data).map_err(|e| invalid(format!("{e}")))?;
            drop(n);
            this.inner.notify.notify_one();
            return Poll::Ready(Ok(k));
        }
        s.register_send_waker(cx.waker());
        Poll::Pending
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.closed {
            this.closed = true;
            this.inner.net.lock().unwrap().sockets.get_mut::<tcp::Socket>(this.h).close();
            this.inner.notify.notify_one();
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for WgTcp {
    fn drop(&mut self) {
        let mut n = self.inner.net.lock().unwrap();
        n.sockets.get_mut::<tcp::Socket>(self.h).close();
        n.closing.push((self.h, std::time::Instant::now()));
        drop(n);
        self.inner.notify.notify_one();
    }
}

struct WgUdp {
    inner: Arc<Inner>,
    h: SocketHandle,
}

impl Drop for WgUdp {
    fn drop(&mut self) {
        self.inner.net.lock().unwrap().sockets.remove(self.h);
    }
}

#[async_trait]
impl PacketConn for WgUdp {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        let sa: SocketAddr = dst.resolve().await?;
        let ep = IpEndpoint::new(IpAddress::from(sa.ip()), sa.port());
        std::future::poll_fn(|cx| {
            let mut n = self.inner.net.lock().unwrap();
            let s = n.sockets.get_mut::<udp::Socket>(self.h);
            if s.can_send() {
                return Poll::Ready(s.send_slice(buf, ep).map_err(|e| invalid(format!("{e}"))));
            }
            s.register_send_waker(cx.waker());
            Poll::Pending
        })
        .await?;
        self.inner.notify.notify_one();
        Ok(())
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        std::future::poll_fn(|cx| {
            let mut n = self.inner.net.lock().unwrap();
            let s = n.sockets.get_mut::<udp::Socket>(self.h);
            if s.can_recv() {
                let (k, meta) = s.recv_slice(buf).map_err(|e| invalid(format!("{e}")))?;
                let ip: IpAddr = meta.endpoint.addr.into();
                return Poll::Ready(Ok((k, Addr::from_socket(SocketAddr::new(ip, meta.endpoint.port)))));
            }
            s.register_recv_waker(cx.waker());
            Poll::Pending
        })
        .await
    }
}
