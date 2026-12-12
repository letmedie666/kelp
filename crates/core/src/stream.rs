use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

pub trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncStream for T {}
pub type BoxStream = Box<dyn AsyncStream>;

/// Wraps a stream and silently consumes a protocol response header from the
/// first bytes read. `parse` gets the bytes collected so far and returns
/// `Some(total_header_len)` once it knows the length, or `None` for more.
pub struct SkipHeader<S> {
    inner: S,
    hdr: Vec<u8>,
    need: usize,
    parse: fn(&[u8]) -> io::Result<Option<usize>>,
    done: bool,
}

impl<S> SkipHeader<S> {
    pub fn new(inner: S, min: usize, parse: fn(&[u8]) -> io::Result<Option<usize>>) -> Self {
        Self { inner, hdr: Vec::with_capacity(min), need: min, parse, done: false }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for SkipHeader<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while !this.done {
            let have = this.hdr.len();
            this.hdr.resize(this.need, 0);
            let mut rb = ReadBuf::new(&mut this.hdr[have..]);
            let r = Pin::new(&mut this.inner).poll_read(cx, &mut rb);
            let n = rb.filled().len();
            this.hdr.truncate(have + n);
            ready!(r)?;
            if n == 0 {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof in response header")));
            }
            if this.hdr.len() == this.need {
                match (this.parse)(&this.hdr)? {
                    Some(total) if total <= this.hdr.len() => {
                        this.done = true;
                        this.hdr = Vec::new();
                    }
                    Some(total) => this.need = total,
                    None => this.need += 1,
                }
            }
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for SkipHeader<S> {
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
