//! Tiny HTTP/1.1 client (subscriptions, the free plan): https via rustls, chunked bodies, redirects.
use crate::addr::{Addr, Host};
use crate::util::invalid;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct Response {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

pub async fn get(url: &str, user_agent: &str) -> io::Result<Response> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let r = tokio::time::timeout(Duration::from_secs(20), request_once("GET", &url, user_agent, None))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "request timed out"))??;
        if matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = r.headers.get("location") {
                url = if loc.starts_with("http") { loc.clone() } else { format!("{}{}", origin(&url), loc) };
                continue;
            }
        }
        return Ok(r);
    }
    Err(invalid("too many redirects"))
}

/// One POST with a JSON body (no redirects followed).
pub async fn post_json(url: &str, user_agent: &str, json: &str) -> io::Result<Response> {
    tokio::time::timeout(Duration::from_secs(20), request_once("POST", url, user_agent, Some(json)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "request timed out"))?
}

fn origin(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("https", url));
    format!("{scheme}://{}", rest.split('/').next().unwrap_or(""))
}

async fn request_once(method: &str, url: &str, ua: &str, json: Option<&str>) -> io::Result<Response> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| invalid("bad url"))?;
    let tls = match scheme {
        "https" => true,
        "http" => false,
        _ => return Err(invalid("only http/https")),
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rfind(':').filter(|&i| !hostport[i..].contains(']')) {
        Some(i) => (&hostport[..i], hostport[i + 1..].parse().map_err(|_| invalid("bad port"))?),
        None => (hostport, if tls { 443 } else { 80 }),
    };
    let host_clean = host.trim_start_matches('[').trim_end_matches(']');
    let tcp = crate::transport::tcp_connect(&Addr::new(Host::parse(host_clean), port)).await?;
    let body = json.unwrap_or("");
    let ctype = if json.is_some() { format!("Content-Type: application/json\r\nContent-Length: {}\r\n", body.len()) } else { String::new() };
    let req = format!("{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nUser-Agent: {ua}\r\nAccept: */*\r\n{ctype}Connection: close\r\n\r\n{body}");
    let raw = if tls {
        let cfg = crate::transport::tls::client_config(false, &["http/1.1".to_string()])?;
        let name = rustls::pki_types::ServerName::try_from(host_clean.to_string()).map_err(|_| invalid("bad host"))?;
        let mut s = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await?;
        s.write_all(req.as_bytes()).await?;
        read_all(&mut s).await?
    } else {
        let mut s = tcp;
        s.write_all(req.as_bytes()).await?;
        read_all(&mut s).await?
    };
    parse(&raw)
}

async fn read_all<S: tokio::io::AsyncRead + Unpin>(s: &mut S) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut buf = [0u8; 16384];
    loop {
        match s.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            // many servers close TLS without close_notify
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof && !out.is_empty() => break,
            Err(e) => return Err(e),
        }
        if out.len() > 16 << 20 {
            return Err(invalid("response too large"));
        }
    }
    Ok(out)
}

fn parse(raw: &[u8]) -> io::Result<Response> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| invalid("bad http response"))?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or_else(|| invalid("bad status line"))?;
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())))
        .collect();
    let mut body = raw[end + 4..].to_vec();
    if headers.get("transfer-encoding").map_or(false, |v| v.eq_ignore_ascii_case("chunked")) {
        body = dechunk(&body)?;
    }
    Ok(Response { status, headers, body })
}

fn dechunk(b: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(b.len());
    let mut p = 0;
    loop {
        let rest = b.get(p..).ok_or_else(|| invalid("short chunk"))?; // the body may end right after a chunk
        let e = rest.windows(2).position(|w| w == b"\r\n").ok_or_else(|| invalid("bad chunk"))? + p;
        let size_s = String::from_utf8_lossy(&b[p..e]);
        let size = usize::from_str_radix(size_s.split(';').next().unwrap_or("").trim(), 16).map_err(|_| invalid("bad chunk size"))?;
        p = e + 2;
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(b.get(p..p + size).ok_or_else(|| invalid("short chunk"))?);
        p += size + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunked() {
        let r = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nProfile-Title: x\r\n\r\n4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"Wikipedia");
        assert_eq!(r.headers.get("profile-title").map(|s| s.as_str()), Some("x"));
    }
    #[test]
    fn chunked_cut_short() {
        // the body ends right after a chunk (TLS closed without close_notify): an error, not a panic
        let r = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki");
        assert!(r.is_err());
        let r = parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r");
        assert!(r.is_err());
    }
}
