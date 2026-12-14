//! SOCKS5 outbound (CONNECT + UDP ASSOCIATE), e.g. to a local olcRTC engine.
use super::{Outbound, PacketConn};
use crate::addr::{parse_socks_addr, read_socks_addr, Addr};
use crate::config::OutboundConfig;
use crate::stream::BoxStream;
use crate::util::invalid;
use async_trait::async_trait;
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

pub struct Socks {
    server: Addr,
    user: String,
    pass: String,
}

impl Socks {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        if c.server.is_empty() || c.port == 0 {
            return Err(invalid("socks: server/port missing"));
        }
        if c.username.len() > 255 || c.password.len() > 255 {
            return Err(invalid("socks: login too long"));
        }
        Ok(Socks { server: Addr::new(crate::addr::Host::parse(&c.server), c.port), user: c.username.clone(), pass: c.password.clone() })
    }

    /// A proxy that takes the connection and then says nothing must not hold the app for ever.
    async fn handshake(&self, cmd: u8, dst: &Addr) -> io::Result<(TcpStream, Addr)> {
        tokio::time::timeout(std::time::Duration::from_secs(20), self.talk(cmd, dst))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "socks: the proxy timed out"))?
    }

    async fn talk(&self, cmd: u8, dst: &Addr) -> io::Result<(TcpStream, Addr)> {
        let mut s = crate::transport::tcp_connect(&self.server).await?;
        let auth = !self.user.is_empty();
        s.write_all(if auth { &[5, 1, 2] } else { &[5, 1, 0] }).await?;
        let mut r = [0u8; 2];
        s.read_exact(&mut r).await?;
        match r[1] {
            0 => {}
            2 if auth => {
                let mut a = vec![1, self.user.len() as u8];
                a.extend_from_slice(self.user.as_bytes());
                a.push(self.pass.len() as u8);
                a.extend_from_slice(self.pass.as_bytes());
                s.write_all(&a).await?;
                s.read_exact(&mut r).await?;
                if r[1] != 0 {
                    return Err(io::Error::new(io::ErrorKind::PermissionDenied, "socks: auth failed"));
                }
            }
            _ => return Err(invalid("socks: no acceptable auth method")),
        }
        let mut req = vec![5, cmd, 0];
        dst.write_socks(&mut req);
        s.write_all(&req).await?;
        let mut h = [0u8; 3];
        s.read_exact(&mut h).await?;
        if h[1] != 0 {
            return Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("socks: request failed ({})", h[1])));
        }
        let bound = read_socks_addr(&mut s).await?;
        Ok((s, bound))
    }
}

#[async_trait]
impl Outbound for Socks {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        let (mut s, _) = self.handshake(1, dst).await?;
        crate::stats::stage(crate::stats::ENCRYPTED);
        if !first.is_empty() {
            s.write_all(first).await?;
        }
        Ok(Box::new(s))
    }

    async fn connect_udp(&self, _dst: &Addr) -> io::Result<Box<dyn PacketConn>> {
        let any = Addr::parse("0.0.0.0:0")?;
        let (ctrl, mut relay) = self.handshake(3, &any).await?;
        // "0.0.0.0" in the reply means: same host as the SOCKS server.
        if relay.ip().map_or(false, |ip| ip.is_unspecified()) {
            relay.host = self.server.host.clone();
        }
        let ra = relay.resolve().await?;
        let sock = crate::sys::udp_socket_for(&ra)?;
        sock.connect(ra).await?;
        Ok(Box::new(SocksUdp { sock, rbuf: tokio::sync::Mutex::new(vec![0u8; 65536]), _ctrl: ctrl }))
    }
}

struct SocksUdp {
    sock: UdpSocket,
    rbuf: tokio::sync::Mutex<Vec<u8>>,
    _ctrl: TcpStream, // the association lives as long as this connection
}

#[async_trait]
impl PacketConn for SocksUdp {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        let mut p = vec![0, 0, 0];
        dst.write_socks(&mut p);
        p.extend_from_slice(buf);
        self.sock.send(&p).await.map(|_| ())
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        let mut pkt = self.rbuf.lock().await;
        loop {
            let n = self.sock.recv(&mut pkt).await?;
            if n < 4 || pkt[2] != 0 {
                continue;
            }
            let Ok((from, used)) = parse_socks_addr(&pkt[3..n]) else { continue };
            let data = &pkt[3 + used..n];
            let k = data.len().min(buf.len());
            buf[..k].copy_from_slice(&data[..k]);
            return Ok((k, from));
        }
    }
}
