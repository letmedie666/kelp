//! URL test (delay through a server) and speed test (through the running tunnel).
use crate::addr::{Addr, Host};
use crate::outbound::Outbound;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Delay of a real HTTP request through the outbound (like NekoBox "URL test").
/// A fresh connection each time: handshake + request + first response bytes.
pub async fn url_test(ob: &Arc<dyn Outbound>) -> io::Result<Duration> {
    let t0 = Instant::now();
    crate::health::probe(ob).await?;
    Ok(t0.elapsed())
}

/// Server check that reports the real ping: a full request through the server must succeed,
/// the value is one round trip to it (TCP handshake, or QUIC's RTT for Hysteria 2).
pub async fn ping_test(ob: &Arc<dyn Outbound>) -> io::Result<Duration> {
    let ob = ob.clone();
    crate::stats::TEST_RTT
        .scope(std::cell::Cell::new(0), async move {
            let total = url_test(&ob).await?;
            let rtt = crate::stats::TEST_RTT.with(|c| c.get());
            Ok(if rtt > 0 { Duration::from_millis(rtt as u64) } else { total })
        })
        .await
}

/// Builds a one-off outbound from a share link (for testing servers without connecting).
pub fn outbound_from_link(link: &str) -> io::Result<Arc<dyn Outbound>> {
    let mut c = crate::link::parse(link)?;
    c.tag = "test".into();
    crate::outbound::build(&c)
}

/// Human-readable reason for common failures, shown to users.
pub fn explain(e: &io::Error) -> &'static str {
    let s = e.to_string().to_ascii_lowercase();
    if s.contains("reality") {
        "server key mismatch (REALITY): the config is outdated, update the subscription"
    } else if s.contains("auth failed") || s.contains("decryption failed") || s.contains("wrong password") {
        "the server rejected the password or key: update the subscription"
    } else if s.contains("timed out") || e.kind() == io::ErrorKind::TimedOut {
        "the server does not answer in time"
    } else if s.contains("refused") || e.kind() == io::ErrorKind::ConnectionRefused {
        "the server refused the connection"
    } else if s.contains("no address") || s.contains("dns") || s.contains("lookup") || e.kind() == io::ErrorKind::NotFound {
        "could not resolve the server address (DNS)"
    } else if s.contains("network is unreachable") || s.contains("no route") {
        "no internet connection"
    } else if s.contains("tls") || s.contains("certificate") {
        "TLS handshake with the server failed"
    } else if s.contains("eof") || s.contains("reset") || e.kind() == io::ErrorKind::UnexpectedEof {
        "the server closed the connection (blocked or wrong settings)"
    } else {
        "connection failed"
    }
}

const HOST: &str = "speed.cloudflare.com";

/// Download test endpoints: (host, path). The first that answers 200 is used.
const DOWN: &[(&str, &str)] = &[("speed.cloudflare.com", "/__down?bytes=200000000"), ("proof.ovh.net", "/files/100Mb.dat")];

async fn tls_to(ob: &Arc<dyn Outbound>, host: &str) -> io::Result<tokio_rustls::client::TlsStream<crate::stream::BoxStream>> {
    let s = ob.connect_tcp(&Addr::new(Host::Domain(host.into()), 443), &[]).await?;
    let cfg = crate::transport::tls::client_config(false, &["http/1.1".to_string()])?;
    let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(crate::util::invalid)?;
    tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, s).await
}

async fn tls_through(ob: &Arc<dyn Outbound>) -> io::Result<tokio_rustls::client::TlsStream<crate::stream::BoxStream>> {
    tls_to(ob, HOST).await
}

/// Download speed in bits/s, measured for up to `secs` seconds.
pub async fn download(ob: &Arc<dyn Outbound>, secs: u64) -> io::Result<f64> {
    let mut last = io::Error::new(io::ErrorKind::Other, "speed test: no server answered");
    for (host, path) in DOWN {
        match download_from(ob, host, path, secs).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                log::info!("speed test via {host}: {e}");
                last = e;
            }
        }
    }
    Err(last)
}

async fn download_from(ob: &Arc<dyn Outbound>, host: &str, path: &str, secs: u64) -> io::Result<f64> {
    let mut s = tls_to(ob, host).await?;
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Kelp\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    let mut buf = vec![0u8; 64 * 1024];
    // headers first: only a 200 counts
    let mut head = Vec::new();
    let body_start = loop {
        let n = tokio::time::timeout(Duration::from_secs(8), s.read(&mut buf)).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no response"))??;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "closed before response"));
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if head.len() > 16384 {
            return Err(crate::util::invalid("bad response"));
        }
    };
    let status = String::from_utf8_lossy(&head[..head.iter().position(|&c| c == b'\r').unwrap_or(0)]).into_owned();
    if !status.contains(" 200") {
        return Err(io::Error::new(io::ErrorKind::Other, format!("test server answered: {status}")));
    }
    let t0 = Instant::now();
    let mut total = (head.len() - body_start) as u64;
    let deadline = Duration::from_secs(secs);
    while t0.elapsed() < deadline {
        match tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => total += n as u64,
            Ok(Err(e)) => {
                if total > 0 {
                    break;
                }
                return Err(e);
            }
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    if secs <= 0.0 || total < 100_000 {
        return Err(io::Error::new(io::ErrorKind::Other, "speed test: no data"));
    }
    Ok(total as f64 * 8.0 / secs)
}

/// Upload speed in bits/s.
pub async fn upload(ob: &Arc<dyn Outbound>, secs: u64) -> io::Result<f64> {
    let mut s = tls_through(ob).await?;
    let size = 200_000_000u64;
    s.write_all(format!("POST /__up HTTP/1.1\r\nHost: {HOST}\r\nUser-Agent: Kelp\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
    let chunk = vec![0x5au8; 64 * 1024];
    let t0 = Instant::now();
    let mut total = 0u64;
    while t0.elapsed() < Duration::from_secs(secs) && total < size {
        match tokio::time::timeout(Duration::from_secs(5), s.write_all(&chunk)).await {
            Ok(Ok(())) => total += chunk.len() as u64,
            _ => break,
        }
    }
    let _ = s.flush().await;
    let el = t0.elapsed().as_secs_f64();
    if total < 100_000 {
        return Err(io::Error::new(io::ErrorKind::Other, "speed test: upload failed"));
    }
    Ok(total as f64 * 8.0 / el)
}
