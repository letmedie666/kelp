//! UDP in raw IP packets: reading what apps send into the TUN (put together again when a datagram
//! was larger than the MTU) and building the answers.
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

const UDP: u8 = 17;

pub enum Packet<'a> {
    Udp { src: SocketAddr, dst: SocketAddr, data: std::borrow::Cow<'a, [u8]> },
    /// TCP, ICMP and the rest: for the TCP/IP stack.
    Other,
    /// A piece of a datagram that is not complete yet, or garbage.
    Nothing,
}

struct Ip<'a> {
    src: IpAddr,
    dst: IpAddr,
    proto: u8,
    payload: &'a [u8],
    /// (id, offset, more fragments follow)
    frag: Option<(u32, usize, bool)>,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]) as usize)
}

fn ip(b: &[u8]) -> Option<Ip<'_>> {
    match b.first()? >> 4 {
        4 => {
            let hl = (b[0] & 15) as usize * 4;
            let total = be16(b, 2)?;
            if hl < 20 || total < hl {
                return None;
            }
            let payload = b.get(hl..total)?;
            let f = be16(b, 6)?;
            let (off, more) = ((f & 0x1fff) * 8, f & 0x2000 != 0);
            Some(Ip {
                src: Ipv4Addr::new(b[12], b[13], b[14], b[15]).into(),
                dst: Ipv4Addr::new(b[16], b[17], b[18], b[19]).into(),
                proto: b[9],
                payload,
                frag: (off > 0 || more).then_some((be16(b, 4)? as u32, off, more)),
            })
        }
        6 => {
            let a = |i: usize| -> Option<IpAddr> { Some(Ipv6Addr::from(<[u8; 16]>::try_from(b.get(i..i + 16)?).ok()?).into()) };
            let mut r = Ip { src: a(8)?, dst: a(24)?, proto: *b.get(6)?, payload: b.get(40..40 + be16(b, 4)?)?, frag: None };
            // step over the extension headers
            for _ in 0..8 {
                let p = r.payload;
                match r.proto {
                    0 | 43 | 60 => {
                        r.proto = *p.first()?;
                        r.payload = p.get((*p.get(1)? as usize + 1) * 8..)?;
                    }
                    44 => {
                        let f = be16(p, 2)?;
                        r.frag = Some((u32::from_be_bytes(p.get(4..8)?.try_into().ok()?), f & 0xfff8, f & 1 != 0));
                        r.proto = *p.first()?;
                        r.payload = p.get(8..)?;
                    }
                    _ => break,
                }
            }
            Some(r)
        }
        _ => None,
    }
}

/// (source port, destination port, data) of a UDP header and what follows it.
fn udp(b: &[u8]) -> Option<(u16, u16, &[u8])> {
    let len = be16(b, 4)?;
    if len < 8 {
        return None;
    }
    Some((be16(b, 0)? as u16, be16(b, 2)? as u16, b.get(8..len)?))
}

#[derive(Default)]
struct Partial {
    parts: Vec<(usize, Vec<u8>)>,
    total: Option<usize>,
    at: Option<Instant>,
}

/// Datagrams whose pieces are still coming.
#[derive(Default)]
pub struct Reassembly(HashMap<(IpAddr, IpAddr, u32), Partial>);

impl Reassembly {
    const KEEP: Duration = Duration::from_secs(10);

    fn push(&mut self, p: &Ip, (id, off, more): (u32, usize, bool)) -> Option<Vec<u8>> {
        if off + p.payload.len() > 65535 {
            return None;
        }
        if self.0.len() >= 64 {
            self.0.retain(|_, v| v.at.is_some_and(|t| t.elapsed() < Self::KEEP));
            if self.0.len() >= 64 {
                self.0.clear();
            }
        }
        let key = (p.src, p.dst, id);
        let e = self.0.entry(key).or_default();
        if e.at.is_some_and(|t| t.elapsed() >= Self::KEEP) {
            *e = Partial::default();
        }
        e.at.get_or_insert_with(Instant::now);
        if !more {
            e.total = Some(off + p.payload.len());
        }
        if !e.parts.iter().any(|(o, _)| *o == off) {
            e.parts.push((off, p.payload.to_vec()));
        }
        let total = e.total?;
        e.parts.sort_by_key(|(o, _)| *o);
        let mut out = Vec::with_capacity(total);
        for (o, d) in &e.parts {
            if *o != out.len() {
                return None; // a piece in the middle is missing (or overlaps: not from a sane sender)
            }
            out.extend_from_slice(d);
        }
        if out.len() != total {
            return None;
        }
        self.0.remove(&key);
        Some(out)
    }
}

fn unicast(a: IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => !(v.is_broadcast() || v.is_multicast() || v.is_unspecified()),
        IpAddr::V6(v) => !(v.is_multicast() || v.is_unspecified()),
    }
}

/// What a packet from the TUN is.
pub fn read<'a>(b: &'a [u8], pieces: &mut Reassembly) -> Packet<'a> {
    let Some(p) = ip(b) else { return Packet::Nothing };
    if !unicast(p.src) || !unicast(p.dst) {
        return Packet::Nothing;
    }
    if p.proto != UDP {
        return if p.frag.is_some() { Packet::Nothing } else { Packet::Other };
    }
    let whole = |data: &[u8]| udp(data).map(|(s, d, x)| (SocketAddr::new(p.src, s), SocketAddr::new(p.dst, d), x.to_vec()));
    match p.frag {
        None => match udp(p.payload) {
            Some((s, d, data)) => Packet::Udp { src: SocketAddr::new(p.src, s), dst: SocketAddr::new(p.dst, d), data: data.into() },
            None => Packet::Nothing,
        },
        Some(f) => match pieces.push(&p, f).and_then(|d| whole(&d)) {
            Some((src, dst, data)) => Packet::Udp { src, dst, data: data.into() },
            None => Packet::Nothing,
        },
    }
}

fn sum(mut s: u32, b: &[u8]) -> u32 {
    let mut it = b.chunks_exact(2);
    for c in &mut it {
        s += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if let [x] = it.remainder() {
        s += (*x as u32) << 8;
    }
    // folded here, so 64 KB never overflow
    (s & 0xffff) + (s >> 16)
}

fn finish(mut s: u32) -> u16 {
    while s >> 16 != 0 {
        s = (s & 0xffff) + (s >> 16);
    }
    !(s as u16)
}

/// An IP packet with a UDP datagram from `src` to `dst`; None if the addresses do not fit together.
pub fn build(src: SocketAddr, dst: SocketAddr, data: &[u8]) -> Option<Vec<u8>> {
    let ulen = data.len() + 8;
    let mut out;
    let pseudo;
    match (src.ip(), dst.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            if ulen + 20 > 65535 {
                return None;
            }
            out = Vec::with_capacity(20 + ulen);
            out.extend_from_slice(&[0x45, 0]);
            out.extend_from_slice(&((20 + ulen) as u16).to_be_bytes());
            out.extend_from_slice(&[0, 0, 0x40, 0, 64, UDP, 0, 0]);
            out.extend_from_slice(&s.octets());
            out.extend_from_slice(&d.octets());
            let c = finish(sum(0, &out));
            out[10..12].copy_from_slice(&c.to_be_bytes());
            pseudo = sum(sum(UDP as u32 + ulen as u32, &s.octets()), &d.octets());
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            if ulen > 65535 {
                return None;
            }
            out = Vec::with_capacity(40 + ulen);
            out.extend_from_slice(&[0x60, 0, 0, 0]);
            out.extend_from_slice(&(ulen as u16).to_be_bytes());
            out.extend_from_slice(&[UDP, 64]);
            out.extend_from_slice(&s.octets());
            out.extend_from_slice(&d.octets());
            pseudo = sum(sum(UDP as u32 + ulen as u32, &s.octets()), &d.octets());
        }
        _ => return None,
    }
    let at = out.len();
    out.extend_from_slice(&src.port().to_be_bytes());
    out.extend_from_slice(&dst.port().to_be_bytes());
    out.extend_from_slice(&(ulen as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(data);
    let c = match finish(sum(pseudo, &out[at..])) {
        0 => 0xffff,
        c => c,
    };
    out[at + 6..at + 8].copy_from_slice(&c.to_be_bytes());
    Some(out)
}

/// "Port unreachable" for a datagram an app sent from `src` to `dst`.
pub fn unreachable(src: SocketAddr, dst: SocketAddr) -> Option<Vec<u8>> {
    let sent = build(src, dst, &[])?;
    let v4 = src.is_ipv4();
    // type, code, checksum, unused, then the start of the packet this is about
    let mut body = vec![if v4 { 3 } else { 1 }, if v4 { 3 } else { 4 }, 0, 0, 0, 0, 0, 0];
    body.extend_from_slice(&sent);
    let mut out;
    let start;
    match (dst.ip(), src.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            out = vec![0x45, 0, 0, (20 + body.len()) as u8, 0, 0, 0x40, 0, 64, 1, 0, 0];
            out.extend_from_slice(&s.octets());
            out.extend_from_slice(&d.octets());
            let c = finish(sum(0, &out));
            out[10..12].copy_from_slice(&c.to_be_bytes());
            start = 0;
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            out = vec![0x60, 0, 0, 0, 0, body.len() as u8, 58, 64];
            out.extend_from_slice(&s.octets());
            out.extend_from_slice(&d.octets());
            start = sum(sum(58 + body.len() as u32, &s.octets()), &d.octets());
        }
        _ => return None,
    }
    let c = finish(sum(start, &body));
    body[2..4].copy_from_slice(&c.to_be_bytes());
    out.extend_from_slice(&body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoltcp::phy::ChecksumCapabilities;
    use smoltcp::wire::{Ipv4Packet, Ipv6Packet, UdpPacket, UdpRepr};

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn built_packets_are_valid() {
        let data: Vec<u8> = (0..1201u32).map(|i| i as u8).collect();
        let b = build(a("1.2.3.4:53"), a("172.19.0.1:40000"), &data).unwrap();
        let ip = Ipv4Packet::new_checked(&b[..]).unwrap();
        assert!(ip.verify_checksum());
        let u = UdpPacket::new_checked(ip.payload()).unwrap();
        let r = UdpRepr::parse(&u, &ip.src_addr().into(), &ip.dst_addr().into(), &ChecksumCapabilities::default()).unwrap();
        assert_eq!((r.src_port, r.dst_port, u.payload()), (53, 40000, &data[..]));
        let b = build(a("[2001:db8::1]:443"), a("[fdfe::1]:5"), b"hi").unwrap();
        let ip = Ipv6Packet::new_checked(&b[..]).unwrap();
        let u = UdpPacket::new_checked(ip.payload()).unwrap();
        assert!(UdpRepr::parse(&u, &ip.src_addr().into(), &ip.dst_addr().into(), &ChecksumCapabilities::default()).is_ok());
        assert!(build(a("1.2.3.4:1"), a("[::1]:1"), b"").is_none());
        // and an empty datagram is a datagram
        let b = build(a("1.2.3.4:1"), a("5.6.7.8:2"), b"").unwrap();
        assert!(matches!(read(&b, &mut Default::default()), Packet::Udp { data, .. } if data.is_empty()));
    }

    #[test]
    fn unreachable_is_valid_icmp() {
        use smoltcp::wire::{Icmpv4Packet, Icmpv4Repr, Icmpv6Packet, Icmpv6Repr};
        let b = unreachable(a("172.19.0.1:999"), a("8.8.4.4:443")).unwrap();
        let ip = Ipv4Packet::new_checked(&b[..]).unwrap();
        assert!(ip.verify_checksum());
        assert_eq!((ip.src_addr().to_string(), ip.dst_addr().to_string()), ("8.8.4.4".into(), "172.19.0.1".into()));
        let i = Icmpv4Packet::new_checked(ip.payload()).unwrap();
        assert!(matches!(Icmpv4Repr::parse(&i, &ChecksumCapabilities::default()), Ok(Icmpv4Repr::DstUnreachable { .. })));
        let b = unreachable(a("[fdfe::1]:999"), a("[2001:db8::1]:443")).unwrap();
        let ip = Ipv6Packet::new_checked(&b[..]).unwrap();
        let i = Icmpv6Packet::new_checked(ip.payload()).unwrap();
        assert!(matches!(Icmpv6Repr::parse(&ip.src_addr(), &ip.dst_addr(), &i, &ChecksumCapabilities::default()), Ok(Icmpv6Repr::DstUnreachable { .. })));
    }

    /// Cuts a packet the way a kernel does for a small MTU.
    fn fragments(b: &[u8], mtu: usize) -> Vec<Vec<u8>> {
        let step = (mtu - 20) / 8 * 8;
        let body = &b[20..];
        (0..body.len())
            .step_by(step)
            .map(|o| {
                let d = &body[o..(o + step).min(body.len())];
                let mut f = b[..20].to_vec();
                f[2..4].copy_from_slice(&((20 + d.len()) as u16).to_be_bytes());
                f[4..6].copy_from_slice(&[7, 7]);
                let more = if o + step < body.len() { 0x2000 } else { 0 };
                f[6..8].copy_from_slice(&((o / 8) as u16 | more).to_be_bytes());
                f.extend_from_slice(d);
                f
            })
            .collect()
    }

    #[test]
    fn large_datagrams_are_put_together() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i % 253) as u8).collect();
        let b = build(a("172.19.0.1:999"), a("8.8.4.4:1234"), &data).unwrap();
        let mut fr = fragments(&b, 1500);
        assert_eq!(fr.len(), 4);
        fr.swap(0, 2); // any order
        fr.insert(1, fr[0].clone()); // and a repeat
        let mut r = Reassembly::default();
        let mut whole = 0;
        for f in &fr {
            match read(f, &mut r) {
                Packet::Udp { src, dst, data: d } => {
                    whole += 1;
                    assert_eq!((src, dst), (a("172.19.0.1:999"), a("8.8.4.4:1234")));
                    assert!(d[..] == data[..]);
                }
                Packet::Other => panic!("a fragment went to the TCP stack"),
                Packet::Nothing => {}
            }
        }
        assert_eq!(whole, 1);
        assert!(r.0.is_empty());
    }

    #[test]
    fn garbage_is_nothing() {
        let mut r = Reassembly::default();
        let good = build(a("172.19.0.1:999"), a("8.8.4.4:1234"), b"hello").unwrap();
        for n in 0..good.len() {
            let _ = read(&good[..n], &mut r); // cut anywhere
        }
        for i in 0..good.len() {
            for v in [0, 1, 0x45, 0x7f, 0xff] {
                let mut g = good.clone();
                g[i] = v;
                let _ = read(&g, &mut r);
            }
        }
        // to everyone at once: not for the tunnel
        let b = build(a("172.19.0.1:5353"), a("224.0.0.251:5353"), b"x").unwrap();
        assert!(matches!(read(&b, &mut r), Packet::Nothing));
    }
}
