//! XTLS Vision (flow "xtls-rprx-vision") client framing, Xray-compatible.
//! Frame: [uuid(16), first frame only] cmd(1) content_len(2) padding_len(2) content padding.
//! Commands: 0 continue, 1 end (plain afterwards), 2 direct (raw TCP afterwards, below the outer TLS).
use crate::crypto::random_u32;
use crate::util::invalid;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const CONTINUE: u8 = 0;
const END: u8 = 1;
const DIRECT: u8 = 2;
const MAX_CONTENT: usize = 8192 - 21 - 1000;

/// Builds one padded frame.
pub fn pad(out: &mut Vec<u8>, uuid: Option<&[u8; 16]>, cmd: u8, content: &[u8], long: bool) {
    let n = content.len();
    let padding = if long && n < 900 { (random_u32() % 500) as usize + 900 - n } else { (random_u32() % 256) as usize };
    let padding = padding.min((8192usize - 21).saturating_sub(n));
    if let Some(u) = uuid {
        out.extend_from_slice(u);
    }
    out.extend_from_slice(&[cmd, (n >> 8) as u8, n as u8, (padding >> 8) as u8, padding as u8]);
    out.extend_from_slice(content);
    let start = out.len();
    out.resize(start + padding, 0);
    // padding content is random in Xray; zeros inside the outer TLS look the same on the wire
}

fn is_tls_app_data(b: &[u8]) -> bool {
    b.len() >= 3 && b[..3] == [0x17, 0x03, 0x03]
}

fn is_client_hello(b: &[u8]) -> bool {
    b.len() >= 6 && b[0] == 0x16 && b[1] == 0x03 && b[5] == 0x01
}

pub struct VisionStream<S> {
    inner: S,
    uuid: [u8; 16],
    // writer
    w_padding: bool,
    w_left: u32,
    w_tls: bool,
    wbuf: Vec<u8>,
    wpos: usize,
    w_pending: usize,
    // reader
    r_mode: RMode,
    r_buf: Vec<u8>,
    r_out: Vec<u8>,
    r_out_pos: usize,
    direct: Option<Arc<AtomicBool>>,
}

#[derive(PartialEq, Eq)]
enum RMode {
    Uuid,
    Frames,
    Plain,
}

impl<S> VisionStream<S> {
    /// `first_sent`: the first client payload already went out padded (with the uuid) in the request.
    pub fn new(inner: S, uuid: [u8; 16], first_was_tls: bool, direct: Option<Arc<AtomicBool>>) -> Self {
        VisionStream {
            inner,
            uuid,
            w_padding: true,
            w_left: 7,
            w_tls: first_was_tls,
            wbuf: Vec::new(),
            wpos: 0,
            w_pending: 0,
            r_mode: RMode::Uuid,
            r_buf: Vec::new(),
            r_out: Vec::new(),
            r_out_pos: 0,
            direct,
        }
    }

    pub fn first_frame(uuid: &[u8; 16], first: &[u8], out: &mut Vec<u8>) -> bool {
        let tls = is_client_hello(first);
        pad(out, Some(uuid), CONTINUE, first, true);
        tls
    }

    /// Parses as many complete frames from r_buf as possible into r_out.
    fn unpad(&mut self) -> io::Result<()> {
        loop {
            match self.r_mode {
                RMode::Plain => {
                    if !self.r_buf.is_empty() {
                        self.r_out.extend_from_slice(&self.r_buf);
                        self.r_buf.clear();
                    }
                    return Ok(());
                }
                RMode::Uuid => {
                    if self.r_buf.len() < 16 {
                        return Ok(());
                    }
                    if self.r_buf[..16] != self.uuid {
                        // server did not pad: plain stream
                        self.r_mode = RMode::Plain;
                        continue;
                    }
                    self.r_buf.drain(..16);
                    self.r_mode = RMode::Frames;
                }
                RMode::Frames => {
                    if self.r_buf.len() < 5 {
                        return Ok(());
                    }
                    let cmd = self.r_buf[0];
                    let cl = u16::from_be_bytes([self.r_buf[1], self.r_buf[2]]) as usize;
                    let pl = u16::from_be_bytes([self.r_buf[3], self.r_buf[4]]) as usize;
                    if self.r_buf.len() < 5 + cl + pl {
                        return Ok(());
                    }
                    self.r_out.extend_from_slice(&self.r_buf[5..5 + cl]);
                    self.r_buf.drain(..5 + cl + pl);
                    match cmd {
                        CONTINUE => {}
                        END => self.r_mode = RMode::Plain,
                        DIRECT => {
                            self.r_mode = RMode::Plain;
                            match &self.direct {
                                Some(flag) => flag.store(true, Ordering::Release),
                                None => return Err(invalid("vision: server asked for direct mode over a transport that can't do it")),
                            }
                        }
                        _ => return Err(invalid("vision: bad padding command")),
                    }
                }
            }
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for VisionStream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.r_out_pos < this.r_out.len() {
                let n = (this.r_out.len() - this.r_out_pos).min(buf.remaining());
                buf.put_slice(&this.r_out[this.r_out_pos..this.r_out_pos + n]);
                this.r_out_pos += n;
                if this.r_out_pos == this.r_out.len() {
                    this.r_out.clear();
                    this.r_out_pos = 0;
                }
                return Poll::Ready(Ok(()));
            }
            if this.r_mode == RMode::Plain && this.r_buf.is_empty() {
                // fast path after padding ended
                return Pin::new(&mut this.inner).poll_read(cx, buf);
            }
            let mut tmp = [0u8; 16384];
            let mut rb = ReadBuf::new(&mut tmp);
            ready!(Pin::new(&mut this.inner).poll_read(cx, &mut rb))?;
            let n = rb.filled().len();
            if n == 0 {
                return Poll::Ready(Ok(()));
            }
            this.r_buf.extend_from_slice(&tmp[..n]);
            this.unpad()?;
        }
    }
}

impl<S: AsyncWrite + Unpin> VisionStream<S> {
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

impl<S: AsyncWrite + Unpin> AsyncWrite for VisionStream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if !this.w_padding && this.wbuf.is_empty() {
            return Pin::new(&mut this.inner).poll_write(cx, data);
        }
        if this.w_pending == 0 {
            ready!(this.flush_buf(cx))?;
            if !this.w_padding {
                return Pin::new(&mut this.inner).poll_write(cx, data);
            }
            let n = data.len().min(MAX_CONTENT);
            let chunk = &data[..n];
            // end padding at the first application-data record of an inner TLS, or after the filter window
            let end = (this.w_tls && is_tls_app_data(chunk)) || this.w_left <= 1;
            pad(&mut this.wbuf, None, if end { END } else { CONTINUE }, chunk, this.w_tls && !end);
            if end {
                this.w_padding = false;
            }
            this.w_left = this.w_left.saturating_sub(1);
            this.w_pending = n;
        }
        ready!(this.flush_buf(cx))?;
        let n = this.w_pending;
        this.w_pending = 0;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_roundtrip() {
        let uuid = [7u8; 16];
        let mut wire = Vec::new();
        pad(&mut wire, Some(&uuid), CONTINUE, b"hello", true);
        pad(&mut wire, None, END, b" world", false);
        wire.extend_from_slice(b"!!");
        let mut v = VisionStream::new((), uuid, false, None);
        v.r_buf = wire;
        v.unpad().unwrap();
        assert_eq!(v.r_out, b"hello world!!");
        assert!(v.r_mode == RMode::Plain);
    }
}
