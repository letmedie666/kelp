//! Answers the DNS of everything in the TUN: from a cache when possible, otherwise through one
//! long-lived connection per server. Names that go around the VPN are asked both at the network's
//! own DNS and at the configured one, the first answer wins: one of the two may not work here
//! (mobile networks that let only listed addresses through).
use crate::addr::{Addr, Host};
use crate::dns::{query_key, DnsCache};
use crate::engine::Engine;
use crate::net;
use crate::outbound::PacketConn;
use crate::router::Network;
use futures::stream::{FuturesUnordered, StreamExt};
use log::debug;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

/// (name, query type)
type Key = (String, u16);
type Slot = Arc<tokio::sync::Mutex<Option<Arc<Upstream>>>>;

const AAAA: u16 = 28;
const SERVFAIL: u8 = 2;
const NXDOMAIN: u8 = 3;

#[derive(Default)]
pub struct Forwarder {
    cache: DnsCache,
    /// One slot per server: a slow one holds up only its own queries.
    ups: Mutex<HashMap<(String, Addr), Slot>>,
}

struct Upstream {
    pc: Arc<dyn PacketConn>,
    network: u64,
    next: AtomicU16,
    pending: Mutex<HashMap<u16, (Key, oneshot::Sender<Vec<u8>>)>>,
    dead: AtomicBool,
}

/// An answer without records: "no such name", "failed" or just "nothing of this type".
pub fn empty_reply(q: &[u8], rcode: u8) -> Option<Vec<u8>> {
    let end = crate::dns::question_end(q)?;
    let mut r = q[..end].to_vec();
    r[2] = 0x80 | (q[2] & 0x79); // an answer; opcode and "recursion desired" as asked
    r[3] = 0x80 | rcode;
    r[4..12].copy_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    Some(r)
}

fn truncated(r: &[u8]) -> bool {
    r.len() > 2 && r[2] & 2 != 0
}

fn rcode(r: &[u8]) -> u8 {
    r.get(3).map_or(SERVFAIL, |b| b & 15)
}

impl Forwarder {
    /// The answer to a query, with the query's id. None only for garbage.
    pub async fn answer(&self, q: &[u8], e: &Arc<Engine>) -> Option<Vec<u8>> {
        let key = query_key(q)?;
        let id = [q[0], q[1]];
        if let Some(r) = self.cache.get(&key, id) {
            return Some(r);
        }
        let tag = e.router.route_no_resolve(&Addr::new(Host::Domain(key.0.clone()), 53), Network::Udp).await;
        if tag == "block" {
            return empty_reply(q, NXDOMAIN);
        }
        // Goes around the VPN, and this network has no IPv6: an IPv6 address would only lead the app
        // into a dead end (its connection is accepted here first, so it would not try IPv4).
        if tag == "direct" && key.1 == AAAA && !net::has_ipv6() {
            return empty_reply(q, 0);
        }
        let got = if tag == "direct" {
            let mut all: FuturesUnordered<_> = e.direct_dns().into_iter().map(|s| self.ask(q, &key, "direct", s, e, &[1, 2, 3])).collect();
            let mut worst = None;
            loop {
                match all.next().await {
                    Some(Some(r)) if matches!(rcode(&r), 0 | NXDOMAIN) => break Some(r),
                    Some(r) => worst = r.or(worst),
                    None => break worst,
                }
            }
        } else {
            self.ask(q, &key, &tag, e.dns_upstream(&tag), e, &[3, 5]).await
        };
        let Some(mut r) = got else { return empty_reply(q, SERVFAIL) };
        e.dns_map.learn(&key.0, &r);
        if !truncated(&r) {
            self.cache.put(key, &r);
        }
        r[..2].copy_from_slice(&id);
        Some(r)
    }

    /// Sends the query to one server, again after each of `waits` (seconds) without an answer.
    async fn ask(&self, q: &[u8], key: &Key, tag: &str, server: Addr, e: &Arc<Engine>, waits: &[u64]) -> Option<Vec<u8>> {
        let tunnelled = tag != "direct";
        let mut q = q.to_vec();
        for w in waits {
            let up = match self.upstream(tag, &server, e).await {
                Ok(u) => u,
                Err(err) => {
                    debug!("dns {server} via {tag}: {err}");
                    return None;
                }
            };
            if tunnelled {
                e.health.attempt();
            }
            let id = up.next.fetch_add(1, Relaxed);
            q[..2].copy_from_slice(&id.to_be_bytes());
            let (tx, rx) = oneshot::channel();
            {
                let mut p = up.pending.lock().unwrap();
                if p.len() > 1024 {
                    p.clear();
                }
                p.insert(id, (key.clone(), tx));
            }
            crate::stats::UP.fetch_add(q.len() as u64, Relaxed);
            if up.pc.send_to(&q, &server).await.is_err() {
                up.dead.store(true, Relaxed);
                continue;
            }
            match tokio::time::timeout(Duration::from_secs(*w), rx).await {
                Ok(Ok(r)) => {
                    if tunnelled {
                        e.health.ok();
                    }
                    crate::stats::DOWN.fetch_add(r.len() as u64, Relaxed);
                    return Some(r);
                }
                _ => {
                    up.pending.lock().unwrap().remove(&id);
                    if tunnelled {
                        up.dead.store(true, Relaxed); // a stale connection? the next try makes a new one
                    }
                }
            }
        }
        None
    }

    async fn upstream(&self, tag: &str, server: &Addr, e: &Arc<Engine>) -> io::Result<Arc<Upstream>> {
        let slot = self.ups.lock().unwrap().entry((tag.to_string(), server.clone())).or_default().clone();
        let mut g = slot.lock().await;
        if let Some(u) = g.as_ref().filter(|u| !u.dead.load(Relaxed) && u.network == net::generation()) {
            return Ok(u.clone());
        }
        let pc: Arc<dyn PacketConn> = Arc::from(e.outbound(tag)?.connect_udp(server).await?);
        let u = Arc::new(Upstream {
            pc,
            network: net::generation(),
            next: AtomicU16::new(crate::crypto::random_u32() as u16),
            pending: Mutex::new(HashMap::new()),
            dead: Default::default(),
        });
        let r = u.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(Ok((n, _))) = tokio::time::timeout(Duration::from_secs(120), r.pc.recv_from(&mut buf)).await {
                if n < 12 {
                    continue;
                }
                let id = u16::from_be_bytes([buf[0], buf[1]]);
                let mut p = r.pending.lock().unwrap();
                // the id alone is easy to guess: the question must be the one that was asked
                if p.get(&id).is_some_and(|(k, _)| query_key(&buf[..n]).as_ref() == Some(k)) {
                    if let Some((_, tx)) = p.remove(&id) {
                        let _ = tx.send(buf[..n].to_vec());
                    }
                }
            }
            r.dead.store(true, Relaxed);
        });
        *g = Some(u.clone());
        Ok(u)
    }

    /// DNS over TCP on the TUN's own DNS address: apps come here when an answer did not fit into a
    /// datagram.
    pub async fn serve_tcp<S: crate::stream::AsyncStream>(&self, s: &mut S, e: &Arc<Engine>) -> io::Result<()> {
        loop {
            let len = match tokio::time::timeout(Duration::from_secs(30), s.read_u16()).await {
                Ok(Ok(n)) => n as usize,
                _ => return Ok(()),
            };
            let mut q = vec![0u8; len];
            s.read_exact(&mut q).await?;
            let Some(mut r) = self.answer(&q, e).await else { return Ok(()) };
            if truncated(&r) {
                if let Some(full) = self.ask_tcp(&q, e).await {
                    r = full;
                }
            }
            let mut out = (r.len() as u16).to_be_bytes().to_vec();
            out.extend_from_slice(&r);
            s.write_all(&out).await?;
        }
    }

    async fn ask_tcp(&self, q: &[u8], e: &Arc<Engine>) -> Option<Vec<u8>> {
        let key = query_key(q)?;
        let tag = e.router.route_no_resolve(&Addr::new(Host::Domain(key.0), 53), Network::Udp).await;
        let server = if tag == "direct" { e.direct_dns().into_iter().next()? } else { e.dns_upstream(&tag) };
        let mut req = (q.len() as u16).to_be_bytes().to_vec();
        req.extend_from_slice(q);
        let go = async {
            let mut s = e.outbound(&tag)?.connect_tcp(&server, &req).await?;
            let mut r = vec![0u8; s.read_u16().await? as usize];
            s.read_exact(&mut r).await?;
            Ok::<_, io::Error>(r)
        };
        tokio::time::timeout(Duration::from_secs(8), go).await.ok()?.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_answers_parse() {
        let q = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x01\x07example\x03com\x00\x00\x1c\x00\x01\x00\x00\x29\x10\x00\x00\x00\x00\x00\x00\x00";
        let r = empty_reply(q, 0).unwrap();
        assert_eq!(&r[..12], &[0x12, 0x34, 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(query_key(&r), query_key(q));
        assert_eq!(r.len(), 12 + 13 + 4);
        assert_eq!(rcode(&empty_reply(q, SERVFAIL).unwrap()), SERVFAIL);
        assert!(empty_reply(&q[..20], 0).is_none());
    }
}
