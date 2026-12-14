use std::io;

pub fn other<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.to_string())
}

pub fn invalid<E: std::fmt::Display>(e: E) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

/// An address out on the internet, as opposed to the local network, this machine, or a group.
pub fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr::*;
    match ip {
        V4(a) => {
            let o = a.octets();
            let shared = o[0] == 100 && o[1] & 0xC0 == 64; // the provider's own, 100.64.0.0/10
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_multicast() || a.is_broadcast() || a.is_unspecified() || shared)
        }
        V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => is_public(V4(v4)),
            None => !(a.is_loopback() || a.is_unspecified() || a.is_multicast() || a.segments()[0] & 0xFE00 == 0xFC00 || a.segments()[0] & 0xFFC0 == 0xFE80),
        },
    }
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

pub fn hex_encode(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

pub fn parse_uuid(s: &str) -> io::Result<[u8; 16]> {
    let h: String = s.chars().filter(|c| *c != '-').collect();
    let v = hex_decode(&h).filter(|v| v.len() == 16).ok_or_else(|| invalid("bad uuid"))?;
    let mut out = [0u8; 16];
    out.copy_from_slice(&v);
    Ok(out)
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        // hex digits read as bytes: slicing the str here would panic on "%" next to a multi-byte char
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Standard or URL-safe base64, padding optional.
pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.trim().bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub fn b64_encode_url(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for ch in b.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..=ch.len() {
            s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_addresses() {
        for a in ["8.8.8.8", "100.128.0.1", "2001:4860:4860::8888", "::ffff:8.8.8.8"] {
            assert!(is_public(a.parse().unwrap()), "{a}");
        }
        for a in ["192.168.1.1", "10.0.0.1", "172.19.0.1", "127.0.0.1", "169.254.1.1", "224.0.0.251", "255.255.255.255", "100.64.0.1", "::1", "fe80::1", "fdfe::1", "ff02::fb", "::ffff:10.0.0.1"] {
            assert!(!is_public(a.parse().unwrap()), "{a}");
        }
    }
    #[test]
    fn b64_roundtrip() {
        let d = b"hello world!?";
        assert_eq!(b64_decode(&b64_encode_url(d)).unwrap(), d);
        assert_eq!(b64_decode("aGk=").unwrap(), b"hi");
    }
    #[test]
    fn pct() {
        assert_eq!(percent_decode("a%2Fb%20c"), "a/b c");
        assert_eq!(percent_decode("x%2"), "x%2");
        // "%" next to multi-byte chars (raw names in subscriptions) used to panic
        assert_eq!(percent_decode("Speed-100%🚀"), "Speed-100%🚀");
        assert_eq!(percent_decode("Скидка 20%ы"), "Скидка 20%ы");
        assert_eq!(percent_decode("a%Жb"), "a%Жb");
        assert_eq!(percent_decode("%D0%96"), "Ж");
    }
}

pub fn b64_encode_std(b: &[u8]) -> String {
    let mut s = b64_encode_url(b).replace('-', "+").replace('_', "/");
    while s.len() % 4 != 0 {
        s.push('=');
    }
    s
}
