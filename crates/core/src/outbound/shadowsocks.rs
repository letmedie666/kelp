//! Shadowsocks AEAD (aes-128-gcm, aes-256-gcm, chacha20-ietf-poly1305) and
//! Shadowsocks 2022 (2022-blake3-aes-128-gcm, 2022-blake3-aes-256-gcm, 2022-blake3-chacha20-poly1305), TCP.
use super::Outbound;
use crate::addr::Addr;
use crate::config::OutboundConfig;
use crate::crypto::random_u32;
use crate::stream::BoxStream;
use crate::transport::tcp_dial;
use crate::util::{b64_decode, invalid};
use async_trait::async_trait;
use ring::aead;
use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

const TAG: usize = 16;

#[derive(Clone, Copy)]
struct Method {
    alg: &'static aead::Algorithm,
    key_len: usize,
    v2022: bool,
}

fn method(name: &str) -> Option<Method> {
    let (alg, key_len, v2022): (&'static aead::Algorithm, usize, bool) = match name {
        "aes-128-gcm" => (&aead::AES_128_GCM, 16, false),
        "aes-256-gcm" => (&aead::AES_256_GCM, 32, false),
        "chacha20-ietf-poly1305" | "chacha20-poly1305" => (&aead::CHACHA20_POLY1305, 32, false),
        "2022-blake3-aes-128-gcm" => (&aead::AES_128_GCM, 16, true),
        "2022-blake3-aes-256-gcm" => (&aead::AES_256_GCM, 32, true),
        "2022-blake3-chacha20-poly1305" => (&aead::CHACHA20_POLY1305, 32, true),
        _ => return None,
    };
    Some(Method { alg, key_len, v2022 })
}

/// OpenSSL EVP_BytesToKey with MD5 (classic shadowsocks).
fn bytes_to_key(pw: &[u8], len: usize) -> Vec<u8> {
    use md5::{Digest, Md5};
    let mut out = Vec::new();
    let mut prev: Vec<u8> = Vec::new();
    while out.len() < len {
        let mut h = Md5::new();
        h.update(&prev);
        h.update(pw);
        prev = h.finalize().to_vec();
        out.extend_from_slice(&prev);
    }
    out.truncate(len);
    out
}

fn hkdf_sha1(key: &[u8], salt: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    type H = Hmac<sha1::Sha1>;
    let mut m = <H as Mac>::new_from_slice(salt).unwrap();
    m.update(key);
    let prk = m.finalize().into_bytes();
    let mut out = Vec::new();
    let mut t: Vec<u8> = Vec::new();
    let mut i = 1u8;
    while out.len() < len {
        let mut m = <H as Mac>::new_from_slice(&prk).unwrap();
        m.update(&t);
        m.update(info);
        m.update(&[i]);
        t = m.finalize().into_bytes().to_vec();
        out.extend_from_slice(&t);
        i += 1;
    }
    out.truncate(len);
    out
}

struct Cipher {
    key: aead::LessSafeKey,
    n: u128,
}

impl Cipher {
    fn new(m: Method, psk: &[u8], salt: &[u8]) -> Self {
        let sub = if m.v2022 {
            let mut material = psk.to_vec();
            material.extend_from_slice(salt);
            blake3::derive_key("shadowsocks 2022 session subkey", &material)[..m.key_len].to_vec()
        } else {
            hkdf_sha1(psk, salt, b"ss-subkey", m.key_len)
        };
        Cipher { key: aead::LessSafeKey::new(aead::UnboundKey::new(m.alg, &sub).unwrap()), n: 0 }
    }
    fn nonce(&mut self) -> aead::Nonce {
        let b = self.n.to_le_bytes();
        self.n += 1;
        aead::Nonce::assume_unique_for_key(b[..12].try_into().unwrap())
    }
    fn seal(&mut self, data: &[u8], out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(data);
        let nonce = self.nonce();
        let tag = self.key.seal_in_place_separate_tag(nonce, aead::Aad::empty(), &mut out[start..]).unwrap();
        out.extend_from_slice(tag.as_ref());
    }
    fn open<'a>(&mut self, buf: &'a mut [u8]) -> io::Result<&'a mut [u8]> {
        let nonce = self.nonce();
        self.key.open_in_place(nonce, aead::Aad::empty(), buf).map_err(|_| invalid("shadowsocks: decryption failed (wrong password?)"))
    }
}

pub struct Shadowsocks {
    server: Addr,
    m: Method,
    psk: Vec<u8>,
    /// 2022 with many users on one port ("server key:user key"): the keys before the user's own.
    above: Vec<Vec<u8>>,
}

/// The identity header tells the server whose key follows: one AES block per key above the user's,
/// each holding the hash of the next key (SIP023).
fn identity(m: Method, above: &[Vec<u8>], psk: &[u8], salt: &[u8], out: &mut Vec<u8>) {
    for (i, k) in above.iter().enumerate() {
        let next = above.get(i + 1).map_or(psk, |n| n);
        let mut material = k.clone();
        material.extend_from_slice(salt);
        let sub = blake3::derive_key("shadowsocks 2022 identity subkey", &material);
        let mut b: [u8; 16] = blake3::hash(next).as_bytes()[..16].try_into().unwrap();
        Ecb::new(&sub[..m.key_len]).enc(&mut b);
        out.extend_from_slice(&b);
    }
}

impl Shadowsocks {
    pub fn new(c: &OutboundConfig) -> io::Result<Self> {
        let m = method(&c.method).ok_or_else(|| invalid(format!("shadowsocks: unsupported method {}", c.method)))?;
        let mut above = Vec::new();
        let psk = if m.v2022 {
            for k in c.password.split(':') {
                let k = b64_decode(k).ok_or_else(|| invalid("shadowsocks 2022: password must be base64"))?;
                if k.len() != m.key_len {
                    return Err(invalid(format!("shadowsocks 2022: key must be {} bytes", m.key_len)));
                }
                above.push(k);
            }
            if above.len() > 1 && std::ptr::eq(m.alg, &aead::CHACHA20_POLY1305) {
                return Err(invalid("shadowsocks 2022: several keys need an AES method"));
            }
            above.pop().unwrap_or_default()
        } else {
            bytes_to_key(c.password.as_bytes(), m.key_len)
        };
        if c.server.is_empty() || c.port == 0 {
            return Err(invalid("shadowsocks: server/port missing"));
        }
        Ok(Shadowsocks { server: Addr::new(crate::addr::Host::parse(&c.server), c.port), m, psk, above })
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[async_trait]
impl Outbound for Shadowsocks {
    async fn connect_tcp(&self, dst: &Addr, first: &[u8]) -> io::Result<BoxStream> {
        let (mut s, rtt) = tcp_dial(&self.server).await?;
        crate::stats::ping(rtt);
        crate::stats::stage(crate::stats::ENCRYPTED);
        let salt = crate::crypto::random::<32>()[..self.m.key_len].to_vec();
        let mut w = Cipher::new(self.m, &self.psk, &salt);
        let mut out = salt.clone();
        identity(self.m, &self.above, &self.psk, &salt, &mut out);
        let mut addr = Vec::new();
        dst.write_socks(&mut addr);
        if self.m.v2022 {
            let pad = if first.is_empty() { 1 + (random_u32() % 900) as usize } else { 0 };
            let first = &first[..first.len().min(0xffff - addr.len() - 2 - pad)];
            let mut var = addr;
            var.extend_from_slice(&(pad as u16).to_be_bytes());
            var.extend(std::iter::repeat(0u8).take(pad));
            var.extend_from_slice(first);
            let mut fixed = vec![0u8];
            fixed.extend_from_slice(&now().to_be_bytes());
            fixed.extend_from_slice(&(var.len() as u16).to_be_bytes());
            w.seal(&fixed, &mut out);
            w.seal(&var, &mut out);
            s.write_all(&out).await?;
        } else {
            let mut payload = addr;
            payload.extend_from_slice(first);
            for chunk in payload.chunks(0x3fff) {
                w.seal(&(chunk.len() as u16).to_be_bytes(), &mut out);
                w.seal(chunk, &mut out);
            }
            s.write_all(&out).await?;
        }
        Ok(Box::new(SsStream {
            inner: s,
            m: self.m,
            psk: self.psk.clone(),
            req_salt: salt,
            w,
            r: None,
            state: RState::Salt,
            raw: Vec::new(),
            plain: Vec::new(),
            ppos: 0,
            wbuf: Vec::new(),
            wpos: 0,
            eof: false,
        }))
    }
    async fn connect_udp(&self, _dst: &Addr) -> io::Result<Box<dyn super::PacketConn>> {
        self.udp().await
    }
}

enum RState {
    Salt,
    Fixed,
    Len,
    Payload(usize),
}

struct SsStream<S> {
    inner: S,
    m: Method,
    psk: Vec<u8>,
    req_salt: Vec<u8>,
    w: Cipher,
    r: Option<Cipher>,
    state: RState,
    raw: Vec<u8>,
    plain: Vec<u8>,
    ppos: usize,
    wbuf: Vec<u8>,
    wpos: usize,
    eof: bool,
}

impl<S> SsStream<S> {
    fn need(&self) -> usize {
        match self.state {
            RState::Salt => self.m.key_len,
            RState::Fixed => 1 + 8 + self.m.key_len + 2 + TAG,
            RState::Len => 2 + TAG,
            RState::Payload(n) => n + TAG,
        }
    }
    /// Processes one unit from raw; returns plaintext produced (may be empty).
    fn step(&mut self) -> io::Result<()> {
        let n = self.need();
        let mut unit: Vec<u8> = self.raw.drain(..n).collect();
        match self.state {
            RState::Salt => {
                self.r = Some(Cipher::new(self.m, &self.psk, &unit));
                self.state = if self.m.v2022 { RState::Fixed } else { RState::Len };
            }
            RState::Fixed => {
                let p = self.r.as_mut().unwrap().open(&mut unit)?;
                let kl = self.m.key_len;
                if p[0] != 1 {
                    return Err(invalid("ss2022: bad response type"));
                }
                let ts = u64::from_be_bytes(p[1..9].try_into().unwrap());
                if now().abs_diff(ts) > 30 {
                    return Err(invalid("ss2022: response timestamp out of range (check clock)"));
                }
                if p[9..9 + kl] != self.req_salt[..] {
                    return Err(invalid("ss2022: request salt mismatch"));
                }
                let len = u16::from_be_bytes([p[9 + kl], p[10 + kl]]) as usize;
                self.state = RState::Payload(len);
            }
            RState::Len => {
                let p = self.r.as_mut().unwrap().open(&mut unit)?;
                let len = u16::from_be_bytes([p[0], p[1]]) as usize;
                self.state = RState::Payload(if self.m.v2022 { len } else { len & 0x3fff });
            }
            RState::Payload(_) => {
                let p = self.r.as_mut().unwrap().open(&mut unit)?;
                self.plain.clear();
                self.plain.extend_from_slice(p);
                self.ppos = 0;
                self.state = RState::Len;
            }
        }
        Ok(())
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for SsStream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            if this.ppos < this.plain.len() {
                let n = (this.plain.len() - this.ppos).min(buf.remaining());
                buf.put_slice(&this.plain[this.ppos..this.ppos + n]);
                this.ppos += n;
                return Poll::Ready(Ok(()));
            }
            if this.raw.len() >= this.need() {
                this.step()?;
                continue;
            }
            if this.eof {
                return Poll::Ready(Ok(()));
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

impl<S: AsyncWrite + Unpin> SsStream<S> {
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

impl<S: AsyncWrite + Unpin> AsyncWrite for SsStream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.flush_buf(cx))?;
        let max = if this.m.v2022 { 0xffff } else { 0x3fff };
        let n = data.len().min(max);
        this.w.seal(&(n as u16).to_be_bytes(), &mut this.wbuf);
        this.w.seal(&data[..n], &mut this.wbuf);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evp_bytes_to_key() {
        // "foobar" -> 3858f62230ac3c915f300c664312c63f (first md5 block)
        assert_eq!(crate::util::hex_encode(&bytes_to_key(b"foobar", 16)), "3858f62230ac3c915f300c664312c63f");
    }
}

// ---------------- UDP ----------------

use super::PacketConn;
use crate::addr::parse_socks_addr;
use tokio::net::UdpSocket;

enum Ecb {
    A128(aes::Aes128),
    A256(aes::Aes256),
}

impl Ecb {
    fn new(psk: &[u8]) -> Self {
        use aes::cipher::KeyInit;
        if psk.len() == 16 {
            Ecb::A128(aes::Aes128::new_from_slice(psk).unwrap())
        } else {
            Ecb::A256(aes::Aes256::new_from_slice(psk).unwrap())
        }
    }
    fn enc(&self, b: &mut [u8; 16]) {
        use aes::cipher::{generic_array::GenericArray, BlockEncrypt};
        let g = GenericArray::from_mut_slice(b);
        match self {
            Ecb::A128(c) => c.encrypt_block(g),
            Ecb::A256(c) => c.encrypt_block(g),
        }
    }
    fn dec(&self, b: &mut [u8; 16]) {
        use aes::cipher::{generic_array::GenericArray, BlockDecrypt};
        let g = GenericArray::from_mut_slice(b);
        match self {
            Ecb::A128(c) => c.decrypt_block(g),
            Ecb::A256(c) => c.decrypt_block(g),
        }
    }
}

fn session_key(m: Method, psk: &[u8], sid: &[u8]) -> aead::LessSafeKey {
    let mut mat = psk.to_vec();
    mat.extend_from_slice(sid);
    let k = blake3::derive_key("shadowsocks 2022 session subkey", &mat);
    aead::LessSafeKey::new(aead::UnboundKey::new(m.alg, &k[..m.key_len]).unwrap())
}

struct SsUdp {
    sock: UdpSocket,
    m: Method,
    psk: Vec<u8>,
    above: Vec<Vec<u8>>,
    /// Block cipher of the packet header: the first key's when sending, the user's when receiving.
    head: Option<Ecb>,
    ecb: Option<Ecb>,
    rbuf: tokio::sync::Mutex<Vec<u8>>,
    session: u64,
    pid: std::sync::atomic::AtomicU64,
    send_key: Option<aead::LessSafeKey>,
    xchacha: bool,
}

fn xchacha(psk: &[u8]) -> chacha20poly1305::XChaCha20Poly1305 {
    use chacha20poly1305::KeyInit;
    chacha20poly1305::XChaCha20Poly1305::new_from_slice(psk).unwrap()
}

impl Shadowsocks {
    pub async fn udp(&self) -> io::Result<Box<dyn PacketConn>> {
        let sa = crate::transport::resolve_cached(&self.server).await?;
        let sock = crate::sys::udp_socket_for(&sa)?;
        sock.connect(sa).await?;
        let session = u64::from_be_bytes(crate::crypto::random::<8>());
        let xchacha = self.m.v2022 && std::ptr::eq(self.m.alg, &aead::CHACHA20_POLY1305);
        let (ecb, send_key) = if xchacha {
            (None, None)
        } else if self.m.v2022 {
            (Some(Ecb::new(&self.psk)), Some(session_key(self.m, &self.psk, &session.to_be_bytes())))
        } else {
            (None, None)
        };
        let head = self.above.first().filter(|_| ecb.is_some()).map(|k| Ecb::new(k));
        Ok(Box::new(SsUdp {
            sock,
            m: self.m,
            psk: self.psk.clone(),
            above: self.above.clone(),
            head,
            ecb,
            rbuf: tokio::sync::Mutex::new(vec![0u8; 65536]),
            session,
            pid: Default::default(),
            send_key,
            xchacha,
        }))
    }
}

#[async_trait]
impl PacketConn for SsUdp {
    async fn send_to(&self, buf: &[u8], dst: &Addr) -> io::Result<()> {
        let mut out = Vec::with_capacity(buf.len() + 96);
        if self.xchacha {
            use chacha20poly1305::aead::Aead;
            let pid = self.pid.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let nonce = crate::crypto::random::<24>();
            let mut body = Vec::with_capacity(buf.len() + 64);
            body.extend_from_slice(&self.session.to_be_bytes());
            body.extend_from_slice(&pid.to_be_bytes());
            body.push(0);
            body.extend_from_slice(&now().to_be_bytes());
            body.extend_from_slice(&0u16.to_be_bytes());
            dst.write_socks(&mut body);
            body.extend_from_slice(buf);
            let ct = xchacha(&self.psk).encrypt(&nonce.into(), &body[..]).map_err(|_| invalid("seal"))?;
            out.extend_from_slice(&nonce);
            out.extend_from_slice(&ct);
        } else if let (Some(ecb), Some(key)) = (&self.ecb, &self.send_key) {
            let pid = self.pid.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut hdr = [0u8; 16];
            hdr[..8].copy_from_slice(&self.session.to_be_bytes());
            hdr[8..].copy_from_slice(&pid.to_be_bytes());
            let nonce = aead::Nonce::assume_unique_for_key(hdr[4..16].try_into().unwrap());
            let mut body = vec![0u8];
            body.extend_from_slice(&now().to_be_bytes());
            body.extend_from_slice(&0u16.to_be_bytes());
            dst.write_socks(&mut body);
            body.extend_from_slice(buf);
            key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut body).map_err(|_| invalid("seal"))?;
            let plain = hdr;
            self.head.as_ref().unwrap_or(ecb).enc(&mut hdr);
            out.extend_from_slice(&hdr);
            for (i, k) in self.above.iter().enumerate() {
                let next = self.above.get(i + 1).unwrap_or(&self.psk);
                let mut b: [u8; 16] = blake3::hash(next).as_bytes()[..16].try_into().unwrap();
                b.iter_mut().zip(plain).for_each(|(x, p)| *x ^= p);
                Ecb::new(k).enc(&mut b);
                out.extend_from_slice(&b);
            }
            out.extend_from_slice(&body);
        } else {
            let salt = crate::crypto::random::<32>()[..self.m.key_len].to_vec();
            let mut c = Cipher::new(self.m, &self.psk, &salt);
            out.extend_from_slice(&salt);
            let mut body = Vec::with_capacity(buf.len() + 32);
            dst.write_socks(&mut body);
            body.extend_from_slice(buf);
            c.seal(&body, &mut out);
        }
        self.sock.send(&out).await.map(|_| ())
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, Addr)> {
        let mut pkt = self.rbuf.lock().await;
        loop {
            let n = self.sock.recv(&mut pkt).await?;
            let p = &mut pkt[..n];
            let mut xbuf: Vec<u8>;
            let plain: &mut [u8] = if self.xchacha {
                use chacha20poly1305::aead::Aead;
                if n < 24 + TAG {
                    continue;
                }
                let nonce: [u8; 24] = p[..24].try_into().unwrap();
                let Ok(b) = xchacha(&self.psk).decrypt(&nonce.into(), &p[24..]) else { continue };
                xbuf = b;
                // server sid(8) pid(8) type(1) ts(8) client sid(8) pad_len(2) pad
                if xbuf.len() < 35 || xbuf[16] != 1 || xbuf[25..33] != self.session.to_be_bytes() {
                    continue;
                }
                let pl = u16::from_be_bytes([xbuf[33], xbuf[34]]) as usize;
                match xbuf.get_mut(35 + pl..) {
                    Some(x) => x,
                    None => continue,
                }
            } else if let Some(ecb) = &self.ecb {
                if n < 16 + TAG {
                    continue;
                }
                let mut hdr: [u8; 16] = p[..16].try_into().unwrap();
                ecb.dec(&mut hdr);
                let key = session_key(self.m, &self.psk, &hdr[..8]);
                let nonce = aead::Nonce::assume_unique_for_key(hdr[4..16].try_into().unwrap());
                let Ok(b) = key.open_in_place(nonce, aead::Aad::empty(), &mut p[16..]) else { continue };
                // type(1) ts(8) client_session(8) pad_len(2) pad
                if b.len() < 19 || b[0] != 1 || b[9..17] != self.session.to_be_bytes() {
                    continue;
                }
                let pl = u16::from_be_bytes([b[17], b[18]]) as usize;
                match b.get_mut(19 + pl..) {
                    Some(x) => x,
                    None => continue,
                }
            } else {
                let kl = self.m.key_len;
                if n < kl + TAG {
                    continue;
                }
                let (salt, rest) = p.split_at_mut(kl);
                let mut c = Cipher::new(self.m, &self.psk, salt);
                match c.open(rest) {
                    Ok(x) => x,
                    Err(_) => continue,
                }
            };
            let Ok((addr, used)) = parse_socks_addr(plain) else { continue };
            let data = &plain[used..];
            let k = data.len().min(buf.len());
            buf[..k].copy_from_slice(&data[..k]);
            return Ok((k, addr));
        }
    }
}
