use super::{Outbound, PacketConn};
use crate::addr::Addr;
use crate::stream::BoxStream;
use async_trait::async_trait;
use std::io;
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;

pub struct Direct;

#[async_trait]
impl Outbound for Direct {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        let mut s = crate::transport::tcp_connect(dst).await?;
        if !first.is_empty() {
            s.write_all(first).await?;
        }
        Ok(Box::new(s))
    }
    async fn connect_udp(&self, dst: &Addr) -> io::Result<Box<dyn PacketConn>> {
        // Windows sockets are v6-only by default: bind to the destination's family.
        let sa = dst.resolve().await?;
        let s = crate::sys::udp_socket_for(&sa)?;
        Ok(Box::new(DirectUdp(s)))
    }
}

struct DirectUdp(UdpSocket);

#[async_trait]
impl PacketConn for DirectUdp {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        let mut sa = dst.resolve().await?;
        if self.0.local_addr()?.is_ipv6() {
            if let std::net::IpAddr::V4(v4) = sa.ip() {
                sa.set_ip(v4.to_ipv6_mapped().into());
            }
        }
        self.0.send_to(buf, sa).await.map(|_| ())
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        let (n, mut sa) = self.0.recv_from(buf).await?;
        if let std::net::IpAddr::V6(v6) = sa.ip() {
            if let Some(v4) = v6.to_ipv4_mapped() {
                sa.set_ip(v4.into());
            }
        }
        Ok((n, Addr::from_socket(sa)))
    }
}
