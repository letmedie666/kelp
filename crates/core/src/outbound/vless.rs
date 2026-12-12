//! VLESS client (no flow). Header: ver(0) uuid(16) addons(0) cmd port atyp addr.
use super::Outbound;
use crate::addr::{Addr, VLESS_ATYP};
use crate::config::OutboundConfig;
use crate::stream::{BoxStream, SkipHeader};
use crate::transport::Dialer;
use crate::util::{invalid, parse_uuid};
use async_trait::async_trait;
use std::io;
use tokio::io::AsyncWriteExt;

pub const CMD_TCP: u8 = 1;
pub const CMD_UDP: u8 = 2;

pub struct Vless {
    uuid: [u8; 16],
    dialer: Dialer,
    vision: bool,
}

impl Vless {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        let vision = match c.flow.as_str() {
            "" | "none" => false,
            "xtls-rprx-vision" | "xtls-rprx-vision-udp443" => true,
            f => return Err(invalid(format!("vless flow {f} not supported"))),
        };
        let dialer = Dialer::new(c)?;
        if vision && (!dialer.is_raw() || c.tls.reality_public_key.is_empty()) {
            return Err(invalid("xtls-rprx-vision is supported over raw TCP + REALITY"));
        }
        Ok(Vless { uuid: parse_uuid(&c.uuid)?, dialer, vision })
    }

    pub fn header(&self, cmd: u8, dst: &Addr, out: &mut Vec<u8>) {
        self.header_flow(cmd, dst, out, false)
    }

    fn header_flow(&self, cmd: u8, dst: &Addr, out: &mut Vec<u8>, vision: bool) {
        out.push(0);
        out.extend_from_slice(&self.uuid);
        if vision {
            // addons protobuf: field 1 (flow) = "xtls-rprx-vision"
            const FLOW: &[u8] = b"xtls-rprx-vision";
            out.push((2 + FLOW.len()) as u8);
            out.push(0x0a);
            out.push(FLOW.len() as u8);
            out.extend_from_slice(FLOW);
        } else {
            out.push(0);
        }
        out.push(cmd);
        out.extend_from_slice(&dst.port.to_be_bytes());
        dst.write_host(out, VLESS_ATYP);
    }
}

/// Response: ver(1) addons_len(1) addons.
pub fn parse_response(h: &[u8]) -> io::Result<Option<usize>> {
    if h[0] != 0 {
        return Err(invalid("bad vless response version"));
    }
    Ok(Some(2 + h[1] as usize))
}

#[async_trait]
impl Outbound for Vless {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        if self.vision {
            let (mut s, direct) = self.dialer.dial_ctl().await?;
            let mut h = Vec::with_capacity(64 + first.len() + 1500);
            self.header_flow(CMD_TCP, dst, &mut h, true);
            let tls = super::vision::VisionStream::<()>::first_frame(&self.uuid, first, &mut h);
            s.write_all(&h).await?;
            s.flush().await?;
            let s: BoxStream = Box::new(SkipHeader::new(s, 2, parse_response));
            return Ok(Box::new(super::vision::VisionStream::new(s, self.uuid, tls, direct)));
        }
        let mut s = self.dialer.dial().await?;
        let mut h = Vec::with_capacity(64 + first.len());
        self.header(CMD_TCP, dst, &mut h);
        h.extend_from_slice(first);
        s.write_all(&h).await?;
        s.flush().await?;
        Ok(Box::new(SkipHeader::new(s, 2, parse_response)))
    }
    async fn connect_udp(&self, dst: &Addr) -> io::Result<Box<dyn super::PacketConn>> {
        let mut s = self.dialer.dial().await?;
        let mut h = Vec::with_capacity(64);
        self.header(CMD_UDP, dst, &mut h);
        s.write_all(&h).await?;
        s.flush().await?;
        let s: BoxStream = Box::new(SkipHeader::new(s, 2, parse_response));
        Ok(Box::new(super::udp_stream::StreamPacketConn::new(s, dst.clone(), super::udp_stream::Codec::Vless)))
    }
}
