//! WebSocket and HTTPUpgrade client transports.
use crate::stream::BoxStream;
use crate::util::invalid;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// Sends the upgrade request and checks for "101". Returns bytes read past the header.
pub async fn upgrade(s: &mut BoxStream, host: &str, path: &str, headers: &[(String, String)], ws: bool) -> io::Result<Vec<u8>> {
    let path = if path.is_empty() { "/" } else { path };
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n");
    if ws {
        let key = crate::util::b64_encode_std(&crate::crypto::random::<16>());
        req.push_str(&format!("Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"));
    }
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
        req.push_str(&format!("User-Agent: {UA}\r\n"));
    }
    for (k, v) in headers {
        if !k.eq_ignore_ascii_case("host") {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await?;
    let mut buf = Vec::with_capacity(512);
    loop {
        let mut b = [0u8; 512];
        let n = s.read(&mut b).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "upgrade: eof"));
        }
        buf.extend_from_slice(&b[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let line = String::from_utf8_lossy(&buf[..buf.iter().position(|&c| c == b'\r').unwrap_or(0)]).into_owned();
            if !line.contains(" 101") {
                return Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("upgrade failed: {line}")));
            }
            return Ok(buf[i + 4..].to_vec());
        }
        if buf.len() > 16384 {
            return Err(invalid("upgrade: header too large"));
        }
    }
}

/// Stream with some already-read bytes in front.
pub struct Prefixed<S> {
    pre: Vec<u8>,
    pos: usize,
    inner: S,
}

impl<S> Prefixed<S> {
    pub fn new(pre: Vec<u8>, inner: S) -> Self {
        Prefixed { pre, pos: 0, inner }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.pos < this.pre.len() {
            let n = (this.pre.len() - this.pos).min(buf.remaining());
            buf.put_slice(&this.pre[this.pos..this.pos + n]);
            this.pos += n;
            if this.pos == this.pre.len() {
                this.pre = Vec::new();
                this.pos = 0;
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, b)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

/// Client-side WebSocket framing (binary frames, masked).
pub struct WsStream<S> {
    inner: S,
    raw: Vec<u8>,
    // remaining payload bytes of the current data frame
    left: u64,
    in_data: bool,
    wbuf: Vec<u8>,
    wpos: usize,
    eof: bool,
}

impl<S> WsStream<S> {
    pub fn new(inner: S, leftover: Vec<u8>) -> Self {
        WsStream { inner, raw: leftover, left: 0, in_data: false, wbuf: Vec::new(), wpos: 0, eof: false }
    }
}

impl<S> WsStream<S> {
    fn frame(&mut self, op: u8, data: &[u8]) {
        let b = &mut self.wbuf;
        b.push(0x80 | op);
        let n = data.len();
        if n < 126 {
            b.push(0x80 | n as u8);
        } else if n < 65536 {
            b.push(0x80 | 126);
            b.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            b.push(0x80 | 127);
            b.extend_from_slice(&(n as u64).to_be_bytes());
        }
        let mask = crate::crypto::random::<4>();
        b.extend_from_slice(&mask);
        let start = b.len();
        b.extend_from_slice(data);
        for (i, x) in b[start..].iter_mut().enumerate() {
            *x ^= mask[i & 3];
        }
    }
}

impl<S: AsyncWrite + Unpin> WsStream<S> {
    fn flush_buf(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.wpos < self.wbuf.len() {
            let n = ready!(Pin::new(&mut self.inner).poll_write(cx, &self.wbuf[self.wpos..]))?;
            if n == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.wpos += n;
        }
        self.wbuf.clear();
        self.wpos = 0;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WsStream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.eof {
                return Poll::Ready(Ok(()));
            }
            if this.in_data && this.left > 0 && !this.raw.is_empty() {
                let n = this.left.min(this.raw.len() as u64).min(buf.remaining() as u64) as usize;
                buf.put_slice(&this.raw[..n]);
                this.raw.drain(..n);
                this.left -= n as u64;
                return Poll::Ready(Ok(()));
            }
            if this.in_data && this.left == 0 {
                this.in_data = false;
            }
            if !this.in_data {
                // parse next frame header
                if this.raw.len() >= 2 {
                    let op = this.raw[0] & 0x0f;
                    let masked = this.raw[1] & 0x80 != 0;
                    let l7 = (this.raw[1] & 0x7f) as usize;
                    let (len, hl) = match l7 {
                        126 if this.raw.len() >= 4 => (u16::from_be_bytes([this.raw[2], this.raw[3]]) as u64, 4),
                        127 if this.raw.len() >= 10 => (u64::from_be_bytes(this.raw[2..10].try_into().unwrap()), 10),
                        126 | 127 => (u64::MAX, 0),
                        n => (n as u64, 2),
                    };
                    if len != u64::MAX {
                        let hl = hl + if masked { 4 } else { 0 };
                        if masked {
                            return Poll::Ready(Err(invalid("ws: masked server frame")));
                        }
                        match op {
                            0 | 1 | 2 => {
                                if this.raw.len() >= hl {
                                    this.raw.drain(..hl);
                                    this.left = len;
                                    this.in_data = true;
                                    continue;
                                }
                            }
                            8 => {
                                this.eof = true;
                                continue;
                            }
                            _ => {
                                // control frames are short by definition
                                if len > 125 {
                                    return Poll::Ready(Err(invalid("ws: bad control frame")));
                                }
                                if this.raw.len() >= hl + len as usize {
                                    let body: Vec<u8> = this.raw.drain(..hl + len as usize).skip(hl).collect();
                                    if op == 9 {
                                        // the pong goes out with the next data
                                        this.frame(10, &body);
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
            let old = this.raw.len();
            this.raw.resize(old + 16384, 0);
            let mut rb = ReadBuf::new(&mut this.raw[old..]);
            let r = Pin::new(&mut this.inner).poll_read(cx, &mut rb);
            let n = rb.filled().len();
            this.raw.truncate(old + n);
            ready!(r)?;
            if n == 0 {
                this.eof = true;
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WsStream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.flush_buf(cx))?;
        let n = data.len().min(16384);
        this.frame(2, &data[..n]);
        if let Poll::Ready(Err(e)) = this.flush_buf(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.flush_buf(cx))?;
        Pin::new(&mut this.inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.flush_buf(cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}
