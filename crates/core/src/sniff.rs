//! Domain sniffing from the first client bytes: TLS ClientHello SNI, HTTP Host.

pub fn sniff(b: &[u8]) -> Option<String> {
    tls_sni(b).or_else(|| http_host(b))
}

/// How many bytes of the TLS record that starts here are still to come; None if it is all there (or
/// not TLS at all).
pub fn hello_missing(b: &[u8]) -> Option<usize> {
    if b.first() != Some(&22) || b.get(1).is_some_and(|v| *v != 3) {
        return None;
    }
    if b.len() < 5 {
        return Some(5 - b.len());
    }
    let need = 5 + u16::from_be_bytes([b[3], b[4]]) as usize;
    (need > b.len() && need <= 5 + 16384).then(|| need - b.len())
}

pub fn tls_sni(b: &[u8]) -> Option<String> {
    // record header
    if b.len() < 5 || b[0] != 22 || b[1] != 3 {
        return None;
    }
    let mut p = 5;
    if *b.get(p)? != 1 {
        return None;
    }
    p += 4 + 2 + 32; // hs header, version, random
    let sid = *b.get(p)? as usize;
    p += 1 + sid;
    let cs = u16::from_be_bytes([*b.get(p)?, *b.get(p + 1)?]) as usize;
    p += 2 + cs;
    let cm = *b.get(p)? as usize;
    p += 1 + cm;
    let ext_end = p + 2 + u16::from_be_bytes([*b.get(p)?, *b.get(p + 1)?]) as usize;
    p += 2;
    while p + 4 <= ext_end.min(b.len()) {
        let t = u16::from_be_bytes([b[p], b[p + 1]]);
        let l = u16::from_be_bytes([b[p + 2], b[p + 3]]) as usize;
        if t == 0 {
            let d = b.get(p + 4..p + 4 + l)?;
            // list len(2) type(1) name len(2) name
            if d.len() < 5 || d[2] != 0 {
                return None;
            }
            let nl = u16::from_be_bytes([d[3], d[4]]) as usize;
            let name = std::str::from_utf8(d.get(5..5 + nl)?).ok()?;
            return valid(name);
        }
        p += 4 + l;
    }
    None
}

pub fn http_host(b: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(&b[..b.len().min(4096)]).ok().or_else(|| {
        let n = b.iter().take(4096).position(|&c| c >= 0x80).unwrap_or(b.len().min(4096));
        std::str::from_utf8(&b[..n]).ok()
    })?;
    let first = s.split("\r\n").next()?;
    let m = first.split(' ').next()?;
    if !matches!(m, "GET" | "POST" | "HEAD" | "PUT" | "DELETE" | "OPTIONS" | "PATCH" | "CONNECT") {
        return None;
    }
    for line in s.split("\r\n").skip(1) {
        if line.is_empty() {
            break; // end of the headers: the body is not looked at
        }
        // bytes, not str slicing: a multi-byte char across byte 5 would panic
        if line.len() > 5 && line.as_bytes()[..5].eq_ignore_ascii_case(b"host:") {
            let h = line[5..].trim();
            let h = match h.rfind(':') {
                Some(i) if !h.ends_with(']') && h[i + 1..].chars().all(|c| c.is_ascii_digit()) => &h[..i],
                _ => h,
            };
            return valid(h);
        }
    }
    None
}

fn valid(n: &str) -> Option<String> {
    let n = n.trim_end_matches('.').to_ascii_lowercase();
    if n.is_empty() || n.len() > 253 || n.parse::<std::net::IpAddr>().is_ok() || !n.contains('.') {
        return None;
    }
    if !n.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'-' || c == b'_') {
        return None;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http() {
        assert_eq!(http_host(b"GET / HTTP/1.1\r\nHost: Example.COM:8080\r\n\r\n").as_deref(), Some("example.com"));
        assert_eq!(http_host(b"\x16\x03\x01"), None);
        // a multi-byte char across byte 5 of a header line used to panic
        assert_eq!(http_host("GET / HTTP/1.1\r\nRe: Жx\r\nHost: a.example\r\n\r\n".as_bytes()).as_deref(), Some("a.example"));
        assert_eq!(http_host("POST / HTTP/1.0\r\n\r\nТело: Жжж\r\nHost: b.example\r\n".as_bytes()), None);
    }
    #[test]
    fn tls() {
        let ch = crate::transport::reality::test_client_hello("www.youtube.com");
        let mut rec = vec![22, 3, 1, (ch.len() >> 8) as u8, ch.len() as u8];
        rec.extend_from_slice(&ch);
        assert_eq!(tls_sni(&rec).as_deref(), Some("www.youtube.com"));
        assert_eq!(hello_missing(&rec), None);
        assert_eq!(hello_missing(&rec[..1400]), Some(rec.len() - 1400));
        assert_eq!(hello_missing(&rec[..3]), Some(2));
        assert_eq!(hello_missing(b"GET / HTTP/1.1"), None);
        assert_eq!(hello_missing(b""), None);
    }
}
