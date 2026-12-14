//! UDP of the TUN: every (app, destination) pair is a flow with its own connection through the
//! chosen outbound. DNS is answered by the forwarder instead.
use crate::addr::Addr;
use crate::dnsfwd::Forwarder;
use crate::engine::Engine;
use crate::outbound::PacketConn;
use crate::router::Network;
use crate::{owner, packet};
use log::debug;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Semaphore};

/// A flow with no packets either way for this long is over.
const IDLE: Duration = Duration::from_secs(60);
/// The port may go to another app while a flow lives: its owner is looked up again this often.
const RECHECK: Duration = Duration::from_secs(10);
/// Beyond this the quietest flow makes room (torrents talk to thousands of peers).
const MAX_FLOWS: usize = 512;
const MAX_DNS: usize = 256;

type Key = (SocketAddr, SocketAddr);

/// Its packets queue here while its outbound connects (for VLESS or Trojan a whole TCP and TLS
/// handshake), so one slow or dead server never holds up other flows or DNS.
struct Flow {
    tx: mpsc::Sender<Vec<u8>>,
    id: u64,
    /// When it last carried something, in ms since `t0`.
    used: Arc<AtomicU64>,
}

type Table = Arc<Mutex<HashMap<Key, Flow>>>;

pub struct Flows {
    table: Table,
    next: u64,
    t0: Instant,
    e: Arc<Engine>,
    pub dns: Arc<Forwarder>,
    dns_turns: Arc<Semaphore>,
    /// Packets for the TUN.
    out: mpsc::Sender<Vec<u8>>,
}

impl Flows {
    pub fn new(e: Arc<Engine>, out: mpsc::Sender<Vec<u8>>) -> Self {
        Flows {
            table: Default::default(),
            next: 0,
            t0: Instant::now(),
            e,
            dns: Default::default(),
            dns_turns: Arc::new(Semaphore::new(MAX_DNS)),
            out,
        }
    }

    /// A datagram from an app.
    pub fn packet(&mut self, src: SocketAddr, dst: SocketAddr, data: &[u8]) {
        if dst.port() == 53 && crate::dns::query_key(data).is_some() {
            let Ok(turn) = self.dns_turns.clone().try_acquire_owned() else { return };
            let (q, dns, e, out) = (data.to_vec(), self.dns.clone(), self.e.clone(), self.out.clone());
            tokio::spawn(async move {
                let _turn = turn;
                if !owner::allowed(Network::Udp, src, dst).await {
                    return;
                }
                if let Some(p) = dns.answer(&q, &e).await.and_then(|r| packet::build(dst, src, &r)) {
                    let _ = out.send(p).await;
                }
            });
            return;
        }
        let key = (src, dst);
        let now = self.t0.elapsed().as_millis() as u64;
        let mut t = self.table.lock().unwrap();
        if let Some(f) = t.get(&key) {
            f.used.store(now, Relaxed);
            // a full queue (still connecting, or a slow server) drops the packet, as UDP may
            let _ = f.tx.try_send(data.to_vec());
            return;
        }
        if t.len() >= MAX_FLOWS {
            if let Some(k) = t.iter().min_by_key(|(_, f)| f.used.load(Relaxed)).map(|(k, _)| *k) {
                t.remove(&k);
            }
        }
        let (tx, rx) = mpsc::channel(64);
        let _ = tx.try_send(data.to_vec());
        self.next += 1;
        let used = Arc::new(AtomicU64::new(now));
        t.insert(key, Flow { tx, id: self.next, used: used.clone() });
        drop(t);
        let run = Run { key, used, t0: self.t0, e: self.e.clone(), out: self.out.clone() };
        let (id, table) = (self.next, self.table.clone());
        tokio::spawn(async move {
            run.go(rx).await;
            // unless a newer flow has taken the key meanwhile
            let mut t = table.lock().unwrap();
            if t.get(&key).is_some_and(|f| f.id == id) {
                t.remove(&key);
            }
        });
    }
}

struct Run {
    key: Key,
    used: Arc<AtomicU64>,
    t0: Instant,
    e: Arc<Engine>,
    out: mpsc::Sender<Vec<u8>>,
}

impl Run {
    fn quiet(&self) -> Duration {
        self.t0.elapsed().saturating_sub(Duration::from_millis(self.used.load(Relaxed)))
    }

    /// Routes and connects the flow, then carries its packets until it goes quiet, fails or is
    /// pushed out (its sender is dropped then).
    async fn go(self, mut rx: mpsc::Receiver<Vec<u8>>) {
        let (src, dst) = self.key;
        if !owner::allowed(Network::Udp, src, dst).await {
            // stays a moment and swallows what follows: no lookup for every packet
            tokio::time::sleep(Duration::from_secs(3)).await;
            return;
        }
        let e = &self.e;
        let name = e.addr_for_ip(dst);
        let tag = e.router.route_known_ip(&name, dst.ip(), Network::Udp).await;
        let Ok(ob) = e.outbound(&tag) else { return };
        let tunnelled = tag != "direct" && tag != "block";
        if tunnelled {
            e.health.attempt();
        }
        let target = Addr::from_socket(dst);
        let pc: Arc<dyn PacketConn> = match ob.connect_udp(&target).await {
            Ok(pc) => Arc::from(pc),
            Err(err) => {
                debug!("udp {name} via {tag}: {err}");
                // The app hears "unreachable" at once and takes another way (a browser goes from
                // QUIC to TCP) instead of waiting for an answer that cannot come.
                if let Some(p) = packet::unreachable(src, dst) {
                    let _ = self.out.send(p).await;
                }
                // a dead server is not dialled again for every packet
                tokio::time::sleep(Duration::from_secs(3)).await;
                return;
            }
        };
        debug!("udp {name} -> {tag}");
        let send = async {
            let mut checked = Instant::now();
            while let Some(p) = rx.recv().await {
                if checked.elapsed() > RECHECK {
                    if !owner::allowed(Network::Udp, src, dst).await {
                        return;
                    }
                    checked = Instant::now();
                }
                crate::stats::UP.fetch_add(p.len() as u64, Relaxed);
                if let Err(err) = pc.send_to(&p, &target).await {
                    debug!("udp {name}: {err}");
                    return;
                }
            }
        };
        let receive = async {
            let mut buf = vec![0u8; 65535];
            loop {
                let (n, from) = {
                    // never dropped half-way: some connections would lose their place in the stream
                    let mut next = std::pin::pin!(pc.recv_from(&mut buf));
                    loop {
                        tokio::select! {
                            r = &mut next => match r {
                                Ok(x) => break x,
                                Err(_) => return,
                            },
                            _ = tokio::time::sleep(IDLE.saturating_sub(self.quiet()) + Duration::from_millis(50)) => {
                                if self.quiet() >= IDLE {
                                    return;
                                }
                            }
                        }
                    }
                };
                if tunnelled {
                    e.health.ok();
                }
                self.used.store(self.t0.elapsed().as_millis() as u64, Relaxed);
                crate::stats::DOWN.fetch_add(n as u64, Relaxed);
                // from whoever really sent it; a server that answers with a name means the one asked
                let from = from.ip().map_or(dst, |ip| SocketAddr::new(ip, from.port));
                if let Some(p) = packet::build(from, src, &buf[..n]) {
                    if self.out.send(p).await.is_err() {
                        return;
                    }
                }
            }
        };
        tokio::select! {
            _ = send => {}
            _ = receive => {}
        }
    }
}
