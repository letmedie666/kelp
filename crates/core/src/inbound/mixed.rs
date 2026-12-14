//! Local proxy port speaking SOCKS5 and HTTP (CONNECT and plain requests).
use crate::addr::{read_socks_addr, Addr, Host};
use crate::engine::Engine;
use crate::util::invalid;
use log::{debug, info};
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub async fn serve(listen: &str, engine: Arc<Engine>) -> io::Result<()> {
    let l = TcpListener::bind(listen).await?;
    info!("mixed inbound on {}", l.local_addr()?);
    loop {
        let (s, peer) = match l.accept().await {
            Ok(x) => x,
            Err(e) => {
                debug!("accept: {e}");
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                continue;
            }
        };
        let e = engine.clone();
        tokio::spawn(async move {
            if let Err(err) = handle(s, e).await {
                debug!("{peer}: {err}");
            }
        });
    }
}

async fn handle(s: TcpStream, e: Arc<Engine>) -> io::Result<()> {
    let _ = s.set_nodelay(true);
    let mut b = [0u8; 1];
    if s.peek(&mut b).await? == 0 {
        return Ok(());
    }
    if b[0] == 5 {
        socks5(s, e).await
    } else {
        http(s, e).await
    }
}

async fn socks5(mut s: TcpStream, e: Arc<Engine>) -> io::Result<()> {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).await?;
    let mut m = vec![0u8; h[1] as usize];
    s.read_exact(&mut m).await?;
    if !m.contains(&0) {
        s.write_all(&[5, 0xff]).await?;
        return Err(invalid("socks: no acceptable auth"));
    }
    s.write_all(&[5, 0]).await?;
    let mut r = [0u8; 3];
    s.read_exact(&mut r).await?;
    let dst = read_socks_addr(&mut s).await?;
    match r[1] {
        1 => {
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            e.handle_tcp(s, dst, Vec::new()).await
        }
        3 => crate::engine::socks_udp_associate(s, e).await,
        _ => {
            s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            Err(invalid("socks: unsupported command"))
        }
    }
}

async fn http(mut s: TcpStream, e: Arc<Engine>) -> io::Result<()> {
    let mut buf = Vec::with_capacity(1024);
    let end = loop {
        let mut chunk = [0u8; 1024];
        let n = match tokio::time::timeout(std::time::Duration::from_secs(60), s.read(&mut chunk)).await {
            Ok(r) => r?,
            Err(_) => 0,
        };
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i + 4;
        }
        if buf.len() > 16 * 1024 {
            return Err(invalid("http header too large"));
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let rest = buf[end..].to_vec();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split(' ');
    let (method, target, ver) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or("HTTP/1.1"));
    if method.eq_ignore_ascii_case("CONNECT") {
        let dst = Addr::parse(target)?;
        s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
        return e.handle_tcp(s, dst, rest).await;
    }
    let url = target.strip_prefix("http://").ok_or_else(|| invalid("http: absolute url required"))?;
    let (hostport, path) = match url.find('/') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, "/"),
    };
    let dst = if hostport.rfind(':').map_or(false, |i| !hostport[i..].contains(']')) {
        Addr::parse(hostport)?
    } else {
        Addr::new(Host::parse(hostport), 80)
    };
    let mut req = format!("{method} {path} {ver}\r\n");
    let upgrade = lines.clone().any(|l| l.to_ascii_lowercase().starts_with("upgrade:"));
    for l in lines {
        let lower = l.to_ascii_lowercase();
        if l.is_empty() || lower.starts_with("proxy-connection:") || lower.starts_with("proxy-authorization:") || (lower.starts_with("connection:") && !upgrade) {
            continue;
        }
        req.push_str(l);
        req.push_str("\r\n");
    }
    // One request per connection: the rest of it is passed on as it is, and the next request of a
    // browser (Firefox does this) may be for another site.
    req.push_str(if upgrade { "\r\n" } else { "Connection: close\r\n\r\n" });
    let mut initial = req.into_bytes();
    initial.extend_from_slice(&rest);
    e.handle_tcp(s, dst, initial).await
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}
