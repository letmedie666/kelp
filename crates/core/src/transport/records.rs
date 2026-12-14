//! XTLS Vision over ordinary TLS. In the middle of a connection the server stops encrypting and sends
//! plain TCP (the traffic inside is TLS already). Whatever follows the last TLS record must not end up
//! inside the TLS library, so it gets its records one at a time.
use super::Direct;
use std::io::{self, Read};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, ReadBuf};
use tokio_rustls::client::TlsStream;

/// Never returns bytes of more than one TLS record per read.
pub struct Records<S> {
    inner: S,
    buf: Vec<u8>,
    pos: usize,
    /// What is left of the record being handed out.
    left: usize,
}

impl<S> Records<S> {
    pub fn new(inner: S) -> Self {
        Records { inner, buf: Vec::new(), pos: 0, left: 0 }
    }

    /// Hands out up to `max` buffered bytes.
    fn give(&mut self, max: usize, out: &mut ReadBuf<'_>) -> usize {
        let n = max.min(self.buf.len() - self.pos).min(out.remaining());
        out.put_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        if self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        n
    }
}

impl<S: AsyncRead + Unpin> Records<S> {
    /// Past the last record: the bytes as they are.
    fn poll_raw(&mut self, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.pos < self.buf.len() {
            self.give(usize::MAX, out);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, out)
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Records<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            let have = this.buf.len() - this.pos;
            if this.left == 0 && have >= 5 {
                let h = &this.buf[this.pos..];
                this.left = 5 + u16::from_be_bytes([h[3], h[4]]) as usize;
            }
            if this.left > 0 && have > 0 {
                let left = this.left;
                this.left -= this.give(left, out);
                return Poll::Ready(Ok(()));
            }
            this.buf.drain(..this.pos);
            this.pos = 0;
            let at = this.buf.len();
            this.buf.resize(at + 16384, 0);
            let mut rb = ReadBuf::new(&mut this.buf[at..]);
            let r = Pin::new(&mut this.inner).poll_read(cx, &mut rb);
            let n = rb.filled().len();
            this.buf.truncate(at + n);
            ready!(r)?;
            if n == 0 {
                // the end, perhaps inside a header: TLS sees what there is and says what it thinks
                this.give(usize::MAX, out);
                return Poll::Ready(Ok(()));
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Records<S> {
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

/// TLS that reads plain TCP once `direct` is set. Writes stay encrypted.
pub struct Switchable<S> {
    tls: TlsStream<Records<S>>,
    pub direct: Direct,
}

impl<S> Switchable<S> {
    pub fn new(tls: TlsStream<Records<S>>) -> Self {
        Switchable { tls, direct: Default::default() }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for Switchable<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.direct.load(Ordering::Acquire) {
            // One record per call. `poll_read` would go on to the next ones while there is room, and
            // past the switch those are not TLS any more.
            let data = ready!(Pin::new(&mut this.tls).poll_fill_buf(cx))?;
            let n = data.len().min(out.remaining());
            out.put_slice(&data[..n]);
            Pin::new(&mut this.tls).consume(n);
            return Poll::Ready(Ok(()));
        }
        let (io, session) = this.tls.get_mut();
        // what is left of the last decrypted record comes first
        if let Ok(n) = session.reader().read(out.initialize_unfilled()) {
            if n > 0 {
                out.advance(n);
                return Poll::Ready(Ok(()));
            }
        }
        io.poll_raw(cx, out)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Switchable<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().tls).poll_write(cx, b)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tls).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().tls).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn one_record_at_a_time_then_raw() {
        let (a, mut b) = tokio::io::duplex(65536);
        let rec = |n: usize| {
            let mut r = vec![23, 3, 3, (n >> 8) as u8, n as u8];
            r.resize(5 + n, 7);
            r
        };
        let mut wire = rec(10);
        wire.extend(rec(3000));
        wire.extend(b"and plain text after the last record");
        b.write_all(&wire).await.unwrap();
        drop(b);
        let mut r = Records::new(a);
        let mut buf = [0u8; 8192];
        assert_eq!(r.read(&mut buf).await.unwrap(), 15);
        assert_eq!(r.read(&mut buf[..1000]).await.unwrap(), 1000);
        assert_eq!(r.read(&mut buf).await.unwrap(), 2005);
        let mut rest = Vec::new();
        loop {
            let mut rb = ReadBuf::new(&mut buf);
            std::future::poll_fn(|cx| r.poll_raw(cx, &mut rb)).await.unwrap();
            if rb.filled().is_empty() {
                break;
            }
            rest.extend_from_slice(rb.filled());
        }
        assert_eq!(rest, b"and plain text after the last record");
    }
}
