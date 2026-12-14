//! Minimal DNS message helpers + an IP -> domain map learned from answers.
use crate::sys::world;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::Duration;

fn skip_name(b: &[u8], mut p: usize) -> Option<usize> {
    loop {
        let l = *b.get(p)? as usize;
        if l == 0 {
            return Some(p + 1);
        }
        if l & 0xc0 == 0xc0 {
            return Some(p + 2);
        }
        p += 1 + l;
    }
}

/// First question name of a DNS query.
pub fn query_name(b: &[u8]) -> Option<String> {
    if b.len() < 12 || u16::from_be_bytes([b[4], b[5]]) == 0 {
        return None;
    }
    let mut p = 12;
    let mut name = String::new();
    loop {
        let l = *b.get(p)? as usize;
        if l == 0 {
            break;
        }
        if l & 0xc0 != 0 || name.len() > 253 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(std::str::from_utf8(b.get(p + 1..p + 1 + l)?).ok()?);
        p += 1 + l;
    }
    if name.is_empty() {
        None
    } else {
        Some(name.to_ascii_lowercase())
    }
}

/// A/AAAA answers with TTLs.
pub fn answers(b: &[u8]) -> Vec<(IpAddr, u32)> {
    let mut out = Vec::new();
    let mut parse = || -> Option<()> {
        let qd = u16::from_be_bytes([*b.get(4)?, *b.get(5)?]);
        let an = u16::from_be_bytes([*b.get(6)?, *b.get(7)?]);
        let mut p = 12;
        for _ in 0..qd {
            p = skip_name(b, p)? + 4;
        }
        for _ in 0..an {
            p = skip_name(b, p)?;
            let t = u16::from_be_bytes([*b.get(p)?, *b.get(p + 1)?]);
            let ttl = u32::from_be_bytes(b.get(p + 4..p + 8)?.try_into().ok()?);
            let l = u16::from_be_bytes([*b.get(p + 8)?, *b.get(p + 9)?]) as usize;
            let d = b.get(p + 10..p + 10 + l)?;
            match (t, l) {
                (1, 4) => out.push((IpAddr::V4(Ipv4Addr::new(d[0], d[1], d[2], d[3])), ttl)),
                (28, 16) => out.push((IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(d).ok()?)), ttl)),
                _ => {}
            }
            p += 10 + l;
        }
        Some(())
    };
    let _ = parse();
    out
}

/// An answer from the cache: its records live only as long as it has left there. With the original
/// times every cache on the way would keep them as long again.
fn age(b: &mut [u8], left: u32) {
    let mut go = || -> Option<()> {
        let count = |i: usize| b.get(i..i + 2).map(|x| u16::from_be_bytes([x[0], x[1]]) as usize);
        let (questions, records) = (count(4)?, count(6)? + count(8)? + count(10)?);
        let mut p = 12;
        for _ in 0..questions {
            p = skip_name(b, p)? + 4;
        }
        for _ in 0..records {
            p = skip_name(b, p)?;
            let len = u16::from_be_bytes([*b.get(p + 8)?, *b.get(p + 9)?]) as usize;
            // (in an OPT record this place holds flags)
            if b.get(p..p + 2)? != [0, 41] {
                let t = b.get_mut(p + 4..p + 8)?;
                let was = u32::from_be_bytes([t[0], t[1], t[2], t[3]]);
                t.copy_from_slice(&was.min(left).to_be_bytes());
            }
            p += 10 + len;
        }
        Some(())
    };
    let _ = go();
}

/// Remembers which domain an IP came from (for routing TUN connections by name).
#[derive(Default)]
pub struct DnsMap {
    m: Mutex<HashMap<IpAddr, (String, Duration)>>,
}

impl DnsMap {
    pub fn learn(&self, name: &str, resp: &[u8]) {
        let ans = answers(resp);
        if ans.is_empty() {
            return;
        }
        let mut m = self.m.lock().unwrap();
        if m.len() > 8192 {
            let now = world();
            m.retain(|_, v| v.1 > now);
            if m.len() > 8192 {
                m.clear();
            }
        }
        for (ip, ttl) in ans {
            let ttl = Duration::from_secs((ttl as u64).clamp(60, 3600) + 300);
            m.insert(ip, (name.to_string(), world() + ttl));
        }
    }
    pub fn lookup(&self, ip: IpAddr) -> Option<String> {
        let m = self.m.lock().unwrap();
        m.get(&ip).filter(|v| v.1 > world()).map(|v| v.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse() {
        let q = b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01";
        assert_eq!(query_name(q).as_deref(), Some("example.com"));
        let mut r = q.to_vec();
        r[2] = 0x81;
        r[7] = 1;
        r.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 1, 0, 0, 4, 93, 184, 215, 14]);
        assert_eq!(answers(&r), vec![("93.184.215.14".parse().unwrap(), 256)]);
        assert_eq!(query_key(q), Some(("example.com".to_string(), 1)));
        let c = DnsCache::default();
        c.put(("example.com".into(), 1), &r);
        let hit = c.get(&("example.com".into(), 1), [0xab, 0xcd]).unwrap();
        assert_eq!(&hit[..2], &[0xab, 0xcd]);
        let ttl = answers(&hit)[0].1;
        assert!((250..=256).contains(&ttl), "what is left of 256 s: {ttl}");
        let mut old = r.clone();
        age(&mut old, 7);
        assert_eq!(answers(&old), vec![("93.184.215.14".parse().unwrap(), 7)]);
        assert_eq!((old.len(), &old[..q.len() - 1][12..]), (r.len(), &q[12..q.len() - 1]));
        assert!(c.get(&("example.com".into(), 28), [0, 0]).is_none());
        let m = DnsMap::default();
        m.learn("example.com", &r);
        assert_eq!(m.lookup("93.184.215.14".parse().unwrap()).as_deref(), Some("example.com"));
    }
}

/// Where the first question ends (name, type and class).
pub fn question_end(b: &[u8]) -> Option<usize> {
    query_name(b)?;
    let end = skip_name(b, 12)? + 4;
    (end <= b.len()).then_some(end)
}

/// (name, qtype) of the first question.
pub fn query_key(b: &[u8]) -> Option<(String, u16)> {
    let name = query_name(b)?;
    let end = skip_name(b, 12)?;
    let t = u16::from_be_bytes([*b.get(end)?, *b.get(end + 1)?]);
    Some((name, t))
}

/// Answer cache keyed by (name, qtype); stores the response with its own ID.
#[derive(Default)]
pub struct DnsCache {
    m: Mutex<HashMap<(String, u16), (Vec<u8>, Duration)>>,
}

impl DnsCache {
    pub fn get(&self, key: &(String, u16), id: [u8; 2]) -> Option<Vec<u8>> {
        let m = self.m.lock().unwrap();
        let (resp, exp) = m.get(key)?;
        let left = exp.checked_sub(world())?.as_secs() as u32;
        let mut r = resp.clone();
        r[0..2].copy_from_slice(&id);
        age(&mut r, left);
        Some(r)
    }
    pub fn put(&self, key: (String, u16), resp: &[u8]) {
        if resp.len() < 12 {
            return;
        }
        let rcode = resp[3] & 0x0f;
        if rcode != 0 && rcode != 3 {
            return; // don't cache SERVFAIL etc.
        }
        let ttl = answers(resp).iter().map(|a| a.1).min().unwrap_or(30).clamp(10, 600);
        let mut m = self.m.lock().unwrap();
        if m.len() > 4096 {
            let now = world();
            m.retain(|_, v| v.1 > now);
            if m.len() > 4096 {
                m.clear();
            }
        }
        m.insert(key, (resp.to_vec(), world() + Duration::from_secs(ttl as u64)));
    }
}
