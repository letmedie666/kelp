//! Trojan client: hex(sha224(password)) CRLF cmd socks-addr CRLF payload.
use super::Outbound;
use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::stream::BoxStream;
use crate::transport::Dialer;
use crate::util::hex_encode;
use async_trait::async_trait;
use sha2::{Digest, Sha224};
use std::io;
use tokio::io::AsyncWriteExt;

pub struct Trojan {
    key: String,
    dialer: Dialer,
}

impl Trojan {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        let mut c = c.clone();
        c.tls.enabled = true; // trojan always runs over TLS
        Ok(Trojan { key: hex_encode(&Sha224::digest(c.password.as_bytes())), dialer: Dialer::new(&c)? })
    }
    pub fn header(&self, cmd: u8, dst: &Addr, out: &mut Vec<u8>) {
        out.extend_from_slice(self.key.as_bytes());
        out.extend_from_slice(b"\r\n");
        out.push(cmd);
        dst.write_socks(out);
        out.extend_from_slice(b"\r\n");
    }
}

#[async_trait]
impl Outbound for Trojan {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        let mut s = self.dialer.dial().await?;
        let mut h = Vec::with_capacity(128 + first.len());
        self.header(1, dst, &mut h);
        h.extend_from_slice(first);
        s.write_all(&h).await?;
        s.flush().await?;
        Ok(s)
    }
    async fn connect_udp(&self, dst: &Addr) -> io::Result<Box<dyn super::PacketConn>> {
        let mut s = self.dialer.dial().await?;
        let mut h = Vec::with_capacity(128);
        self.header(3, dst, &mut h);
        s.write_all(&h).await?;
        s.flush().await?;
        Ok(Box::new(super::udp_stream::StreamPacketConn::new(s, dst.clone(), super::udp_stream::Codec::Trojan)))
    }
}
