pub mod direct;
pub mod hysteria2;
pub mod shadowsocks;
pub mod socks;
pub mod trojan;
pub mod udp_stream;
pub mod vision;
pub mod vless;
pub mod wireguard;

use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::stream::BoxStream;
use crate::util::invalid;
use async_trait::async_trait;
use std::io;
use std::sync::Arc;

/// Datagram socket through an outbound.
#[async_trait]
pub trait PacketConn: Send + Sync {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()>;
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)>;
}

#[async_trait]
pub trait Outbound: Send + Sync {
    /// Opens a TCP tunnel to `dst`; `first` is the client's first payload,
    /// sent together with the protocol header to save a round trip.
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream>;
    async fn connect_udp(&self, _dst: &Addr) -> io::Result<Box<dyn PacketConn>> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "udp not supported by this outbound"))
    }
    /// True for outbounds that can only reach IP addresses (WireGuard): given the original IP from
    /// the TUN, they need not look the name up on the local, unprotected DNS.
    fn needs_ip(&self) -> bool {
        false
    }
}

pub struct Block;

#[async_trait]
impl Outbound for Block {
    async fn connect_tcp(&self, dst: &Addr, _: &[u8]) -> io::Result<BoxStream> {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("blocked {dst}")))
    }
    async fn connect_udp(&self, dst: &Addr) -> io::Result<Box<dyn PacketConn>> {
        Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("blocked {dst}")))
    }
}

/// Proxy server address of an outbound config, if it has one.
pub fn server_addr(c: &OutboundConfig) -> Option<Addr> {
    let c = match &c.link {
        Some(l) => crate::link::parse(l).ok()?,
        None => c.clone(),
    };
    if c.server.is_empty() || c.port == 0 {
        return None;
    }
    Some(Addr::new(crate::addr::Host::parse(&c.server), c.port))
}

pub fn build(c: &OutboundConfig) -> io::Result<Arc<dyn Outbound>> {
    let c = match &c.link {
        Some(l) => {
            let mut p = crate::link::parse(l)?;
            p.tag = c.tag.clone();
            p
        }
        None => c.clone(),
    };
    Ok(match c.kind.as_str() {
        "direct" => Arc::new(direct::Direct),
        "block" | "reject" => Arc::new(Block),
        "vless" => Arc::new(vless::Vless::new(&c)?),
        "trojan" => Arc::new(trojan::Trojan::new(&c)?),
        "hysteria2" | "hy2" => Arc::new(hysteria2::Hysteria2::new(&c)?),
        "socks" | "socks5" => Arc::new(socks::Socks::new(&c)?),
        "wireguard" | "wg" => Arc::new(wireguard::WireGuard::new(&c)?),
        "shadowsocks" | "ss" => Arc::new(shadowsocks::Shadowsocks::new(&c)?),
        k => return Err(invalid(format!("outbound type {k:?} not supported"))),
    })
}
