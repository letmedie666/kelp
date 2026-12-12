//! UDP carried inside a stream tunnel (VLESS cmd=UDP, Trojan UDP ASSOCIATE).
use super::PacketConn;
use crate::addr::{parse_socks_addr, Addr};
use crate::stream::BoxStream;
use crate::util::invalid;
use async_trait::async_trait;
use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::sync::Mutex;

#[derive(Clone, Copy)]
pub enum Codec {
    /// len(u16) payload; destination fixed by the request header.
    Vless,
    /// socks-addr len(u16) CRLF payload.
    Trojan,
}

pub struct StreamPacketConn {
    r: Mutex<ReadHalf<BoxStream>>,
    w: Mutex<WriteHalf<BoxStream>>,
    dst: Addr,
    codec: Codec,
}

impl StreamPacketConn {
    pub fn new(s: BoxStream, dst: Addr, codec: Codec) -> Self {
        let (r, w) = tokio::io::split(s);
        StreamPacketConn { r: Mutex::new(r), w: Mutex::new(w), dst, codec }
    }
    pub fn encode(codec: Codec, dst: &Addr, payload: &[u8], out: &mut Vec<u8>) {
        if let Codec::Trojan = codec {
            dst.write_socks(out);
        }
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        if let Codec::Trojan = codec {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(payload);
    }
}

#[async_trait]
impl PacketConn for StreamPacketConn {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        if buf.len() > 0xffff {
            return Err(invalid("udp packet too large"));
        }
        let mut out = Vec::with_capacity(buf.len() + 32);
        Self::encode(self.codec, dst, buf, &mut out);
        let mut w = self.w.lock().await;
        w.write_all(&out).await?;
        w.flush().await
    }
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        let mut r = self.r.lock().await;
        let from = match self.codec {
            Codec::Vless => self.dst.clone(),
            Codec::Trojan => {
                let mut atyp = [0u8; 1];
                r.read_exact(&mut atyp).await?;
                let rest = match atyp[0] {
                    1 => 4 + 2,
                    4 => 16 + 2,
                    3 => {
                        let mut l = [0u8; 1];
                        r.read_exact(&mut l).await?;
                        let mut d = vec![0u8; l[0] as usize + 2];
                        r.read_exact(&mut d).await?;
                        let mut a = vec![3, l[0]];
                        a.extend_from_slice(&d);
                        let (addr, _) = parse_socks_addr(&a)?;
                        return self.finish_trojan(&mut r, buf, addr).await;
                    }
                    _ => return Err(invalid("trojan udp: bad address")),
                };
                let mut a = vec![0u8; 1 + rest];
                a[0] = atyp[0];
                r.read_exact(&mut a[1..]).await?;
                let (addr, _) = parse_socks_addr(&a)?;
                return self.finish_trojan(&mut r, buf, addr).await;
            }
        };
        let len = r.read_u16().await? as usize;
        read_payload(&mut *r, buf, len).await.map(|n| (n, from))
    }
}

impl StreamPacketConn {
    async fn finish_trojan(&self, r: &mut ReadHalf<BoxStream>, buf: &mut [u8], addr: Addr) -> io::Result<(usize, Addr)> {
        let len = r.read_u16().await? as usize;
        let mut crlf = [0u8; 2];
        r.read_exact(&mut crlf).await?;
        read_payload(r, buf, len).await.map(|n| (n, addr))
    }
}

async fn read_payload<R: tokio::io::AsyncRead + Unpin>(r: &mut R, buf: &mut [u8], len: usize) -> io::Result<usize> {
    if len <= buf.len() {
        r.read_exact(&mut buf[..len]).await?;
        Ok(len)
    } else {
        // truncate oversized datagram
        let n = buf.len();
        r.read_exact(buf).await?;
        let mut skip = vec![0u8; len - n];
        r.read_exact(&mut skip).await?;
        Ok(n)
    }
}
