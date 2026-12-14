//! REALITY client: a compact TLS 1.3 client with a Chrome-like ClientHello whose
//! session_id carries the REALITY auth (Xray-compatible). The server proves
//! itself with an ed25519 certificate whose signature is HMAC-SHA512(auth_key, pubkey).
use crate::config::TlsConfig;
use crate::crypto::{random, random_u32, Hash};
use crate::util::{b64_decode, hex_decode, invalid};
use ring::aead;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{ready, Context, Poll};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use ml_kem::{ml_kem_768, Decapsulate, KeyExport, Seed};
use x25519_dalek::{PublicKey, StaticSecret};

const VERSION: [u8; 3] = [26, 11, 9];
const MAX_PLAIN: usize = 16384;

pub struct RealityConfig {
    sni: String,
    public_key: [u8; 32],
    short_id: [u8; 8],
    alpn: Vec<String>,
}

impl RealityConfig {
    pub fn new(t: &TlsConfig, server: &str, default_alpn: &[&str]) -> io::Result<Self> {
        let pk = b64_decode(&t.reality_public_key).filter(|v| v.len() == 32).ok_or_else(|| invalid("reality: bad public key"))?;
        let mut public_key = [0u8; 32];
        public_key.copy_from_slice(&pk);
        let sid = if t.reality_short_id.is_empty() { vec![] } else { hex_decode(&t.reality_short_id).ok_or_else(|| invalid("reality: bad short id"))? };
        if sid.len() > 8 {
            return Err(invalid("reality: short id too long"));
        }
        let mut short_id = [0u8; 8];
        short_id[..sid.len()].copy_from_slice(&sid);
        let sni = if t.sni.is_empty() { server.to_string() } else { t.sni.clone() };
        let alpn = if t.alpn.is_empty() { default_alpn.iter().map(|s| s.to_string()).collect() } else { t.alpn.clone() };
        Ok(RealityConfig { sni, public_key, short_id, alpn })
    }
}

#[derive(Clone, Copy)]
struct Suite {
    hash: Hash,
    alg: &'static aead::Algorithm,
    key_len: usize,
}

fn suite(id: u16) -> Option<Suite> {
    Some(match id {
        0x1301 => Suite { hash: Hash::Sha256, alg: &aead::AES_128_GCM, key_len: 16 },
        0x1302 => Suite { hash: Hash::Sha384, alg: &aead::AES_256_GCM, key_len: 32 },
        0x1303 => Suite { hash: Hash::Sha256, alg: &aead::CHACHA20_POLY1305, key_len: 32 },
        _ => return None,
    })
}

struct Cipher {
    key: aead::LessSafeKey,
    iv: [u8; 12],
    seq: u64,
}

impl Cipher {
    fn new(s: Suite, secret: &[u8]) -> Self {
        let k = s.hash.expand_label(secret, "key", &[], s.key_len);
        let iv = s.hash.expand_label(secret, "iv", &[], 12);
        let mut ivb = [0u8; 12];
        ivb.copy_from_slice(&iv);
        Cipher { key: aead::LessSafeKey::new(aead::UnboundKey::new(s.alg, &k).unwrap()), iv: ivb, seq: 0 }
    }
    fn nonce(&mut self) -> aead::Nonce {
        let mut n = self.iv;
        for (i, b) in self.seq.to_be_bytes().iter().enumerate() {
            n[4 + i] ^= b;
        }
        self.seq += 1;
        aead::Nonce::assume_unique_for_key(n)
    }
    /// Appends one encrypted record carrying `data` of content type `typ`.
    fn seal(&mut self, typ: u8, data: &[u8], out: &mut Vec<u8>) {
        let len = data.len() + 1 + 16;
        let start = out.len();
        out.extend_from_slice(&[23, 3, 3, (len >> 8) as u8, len as u8]);
        out.extend_from_slice(data);
        out.push(typ);
        let hdr: [u8; 5] = out[start..start + 5].try_into().unwrap();
        let nonce = self.nonce();
        let tag = self.key.seal_in_place_separate_tag(nonce, aead::Aad::from(hdr), &mut out[start + 5..]).expect("seal");
        out.extend_from_slice(tag.as_ref());
    }
    /// Decrypts a record payload in place; returns (inner type, plaintext len).
    fn open(&mut self, hdr: &[u8], payload: &mut [u8]) -> io::Result<(u8, usize)> {
        let nonce = self.nonce();
        let p = self.key.open_in_place(nonce, aead::Aad::from(hdr), payload).map_err(|_| invalid("tls: bad record mac"))?;
        let mut n = p.len();
        while n > 0 && p[n - 1] == 0 {
            n -= 1;
        }
        if n == 0 {
            return Err(invalid("tls: empty inner plaintext"));
        }
        Ok((p[n - 1], n - 1))
    }
}

fn grease() -> u16 {
    let b = ((random::<1>()[0] & 0x0f) << 4) | 0x0a;
    u16::from_be_bytes([b, b])
}

fn put16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_be_bytes());
}

fn ext(out: &mut Vec<u8>, t: u16, d: &[u8]) {
    put16(out, t);
    put16(out, d.len() as u16);
    out.extend_from_slice(d);
}

fn vec8(d: &[u8]) -> Vec<u8> {
    let mut v = vec![d.len() as u8];
    v.extend_from_slice(d);
    v
}
fn vec16(d: &[u8]) -> Vec<u8> {
    let mut v = (d.len() as u16).to_be_bytes().to_vec();
    v.extend_from_slice(d);
    v
}

/// Builds a Chrome-like ClientHello handshake message (session id zeroed).
fn client_hello(sni: &str, alpn: &[String], random32: &[u8; 32], share: &[u8; 32], mlkem_ek: &[u8]) -> Vec<u8> {
    let (g1, g2, g3) = (grease(), grease(), grease());
    // The two GREASE extensions must differ: a duplicate extension type makes servers reject the hello.
    let mut g4 = grease();
    while g4 == g1 {
        g4 = grease();
    }
    let mut exts: Vec<Vec<u8>> = Vec::new();
    let mut e = |t: u16, d: &[u8]| {
        let mut v = Vec::new();
        ext(&mut v, t, d);
        exts.push(v);
    };
    // server_name
    let mut sn = vec![0u8];
    sn.extend_from_slice(&vec16(sni.as_bytes()));
    e(0x0000, &vec16(&sn));
    e(0x0017, &[]); // extended_master_secret
    e(0xff01, &[0]); // renegotiation_info
    let mut groups = Vec::new();
    for g in [g2, 0x11ec, 0x001d, 0x0017, 0x0018] {
        put16(&mut groups, g);
    }
    e(0x000a, &vec16(&groups));
    e(0x000b, &[1, 0]); // ec_point_formats
    e(0x0023, &[]); // session_ticket
    if !alpn.is_empty() {
        let mut a = Vec::new();
        for p in alpn {
            a.extend_from_slice(&vec8(p.as_bytes()));
        }
        e(0x0010, &vec16(&a));
    }
    e(0x0005, &[1, 0, 0, 0, 0]); // status_request
    let mut sa = Vec::new();
    for s in [0x0403u16, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601] {
        put16(&mut sa, s);
    }
    e(0x000d, &vec16(&sa));
    e(0x0012, &[]); // signed_certificate_timestamp
    let mut ks = Vec::new();
    put16(&mut ks, g2);
    ks.extend_from_slice(&vec16(&[0]));
    put16(&mut ks, 0x11ec);
    let mut hy = mlkem_ek.to_vec();
    hy.extend_from_slice(share);
    ks.extend_from_slice(&vec16(&hy));
    put16(&mut ks, 0x001d);
    ks.extend_from_slice(&vec16(share));
    e(0x0033, &vec16(&ks));
    e(0x002d, &[1, 1]); // psk_key_exchange_modes
    let mut sv = Vec::new();
    for v in [g3, 0x0304, 0x0303] {
        put16(&mut sv, v);
    }
    e(0x002b, &vec8(&sv));
    e(0x001b, &[2, 0, 2]); // compress_certificate: brotli
    e(0x44cd, &vec16(&vec8(b"h2"))); // application_settings
    // Chrome permutes extension order.
    for i in (1..exts.len()).rev() {
        let j = (random_u32() as usize) % (i + 1);
        exts.swap(i, j);
    }
    let mut ex = Vec::new();
    ext(&mut ex, g1, &[]);
    exts.iter().for_each(|x| ex.extend_from_slice(x));
    ext(&mut ex, g4, &[0]);

    let mut body = vec![3, 3];
    body.extend_from_slice(random32);
    body.push(32);
    body.extend_from_slice(&[0u8; 32]);
    let mut cs = Vec::new();
    for c in [grease(), 0x1301, 0x1302, 0x1303, 0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc013, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035] {
        put16(&mut cs, c);
    }
    body.extend_from_slice(&vec16(&cs));
    body.extend_from_slice(&[1, 0]);
    body.extend_from_slice(&vec16(&ex));
    let mut msg = vec![1, (body.len() >> 16) as u8, (body.len() >> 8) as u8, body.len() as u8];
    msg.extend_from_slice(&body);
    msg
}

async fn read_record<S: AsyncRead + Unpin>(io: &mut S, raw: &mut Vec<u8>) -> io::Result<(u8, Vec<u8>)> {
    loop {
        if raw.len() >= 5 {
            let len = u16::from_be_bytes([raw[3], raw[4]]) as usize;
            if len > MAX_PLAIN + 2048 {
                return Err(invalid("tls: record too large"));
            }
            if raw.len() >= 5 + len {
                let rec: Vec<u8> = raw.drain(..5 + len).collect();
                return Ok((rec[0], rec));
            }
        }
        let mut b = [0u8; 8192];
        let n = io.read(&mut b).await?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tls: eof during handshake"));
        }
        raw.extend_from_slice(&b[..n]);
    }
}

/// Splits complete handshake messages off `buf`.
fn take_msg(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    if buf.len() < 4 {
        return None;
    }
    let len = (buf[1] as usize) << 16 | (buf[2] as usize) << 8 | buf[3] as usize;
    if buf.len() < 4 + len {
        return None;
    }
    Some(buf.drain(..4 + len).collect())
}

fn alert_err(rec: &[u8]) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, format!("tls alert {}", rec.get(6).copied().unwrap_or(0)))
}

/// Pulls ed25519 public key and the trailing 64-byte signature from a DER cert.
fn reality_cert(der: &[u8]) -> Option<([u8; 32], [u8; 64])> {
    const SPKI: [u8; 10] = [0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
    let i = der.windows(SPKI.len()).position(|w| w == SPKI)? + SPKI.len();
    let pk: [u8; 32] = der.get(i..i + 32)?.try_into().ok()?;
    let n = der.len();
    if n < 67 || der[n - 67..n - 64] != [0x03, 0x41, 0x00] {
        return None;
    }
    let sig: [u8; 64] = der[n - 64..].try_into().ok()?;
    Some((pk, sig))
}

pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(cfg: &RealityConfig, mut io: S) -> io::Result<Tls13Stream<S>> {
    let secret = StaticSecret::from(random::<32>());
    let share = PublicKey::from(&secret);
    let rnd = random::<32>();
    let dk = ml_kem_768::DecapsulationKey::from_seed(Seed::from(random::<64>()));
    let ek = dk.encapsulation_key().to_bytes();
    let mut ch = client_hello(&cfg.sni, &cfg.alpn, &rnd, share.as_bytes(), ek.as_slice());

    // REALITY auth in session_id.
    let auth_shared = secret.diffie_hellman(&PublicKey::from(cfg.public_key));
    let auth_key = Hash::Sha256.expand(&Hash::Sha256.extract(&rnd[..20], auth_shared.as_bytes()), b"REALITY", 32);
    let mut sid = [0u8; 16];
    sid[..3].copy_from_slice(&VERSION);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as u32;
    sid[4..8].copy_from_slice(&now.to_be_bytes());
    sid[8..16].copy_from_slice(&cfg.short_id);
    let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &auth_key).unwrap());
    let mut sealed = sid.to_vec();
    let nonce = aead::Nonce::try_assume_unique_for_key(&rnd[20..]).unwrap();
    key.seal_in_place_append_tag(nonce, aead::Aad::from(&ch[..]), &mut sealed).map_err(|_| invalid("seal"))?;
    ch[39..71].copy_from_slice(&sealed);

    let mut out = vec![22, 3, 1, (ch.len() >> 8) as u8, ch.len() as u8];
    out.extend_from_slice(&ch);
    io.write_all(&out).await?;

    let mut transcript = ch;
    let mut raw = Vec::with_capacity(MAX_PLAIN + 64);

    // ServerHello
    let sh = loop {
        let (t, rec) = read_record(&mut io, &mut raw).await?;
        match t {
            22 => break rec[5..].to_vec(),
            21 => return Err(alert_err(&rec)),
            20 => continue,
            _ => return Err(invalid("tls: unexpected record before ServerHello")),
        }
    };
    if sh.first() != Some(&2) || sh.len() < 4 + 38 {
        return Err(invalid("tls: expected ServerHello"));
    }
    let body = &sh[4..];
    const HRR: [u8; 32] = [
        0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e,
        0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
    ];
    if body[2..34] == HRR {
        return Err(invalid("tls: HelloRetryRequest not supported"));
    }
    // Lengths below come from the server: every read is bounds-checked (a short or forged
    // ServerHello must be an error, not a panic that takes the whole app down).
    let be16 = |at: usize| body.get(at..at + 2).map(|x| u16::from_be_bytes([x[0], x[1]])).ok_or_else(|| invalid("tls: short ServerHello"));
    let sid_len = body[34] as usize;
    let mut p = 35 + sid_len;
    let cs = be16(p)?;
    let st = suite(cs).ok_or_else(|| invalid(format!("tls: unsupported cipher {cs:04x}")))?;
    p += 3;
    let ext_end = p + 2 + be16(p)? as usize;
    p += 2;
    let mut server_share: Option<Vec<u8>> = None;
    let mut group = 0u16;
    let mut tls13 = false;
    while p + 4 <= ext_end.min(body.len()) {
        let t = u16::from_be_bytes([body[p], body[p + 1]]);
        let l = u16::from_be_bytes([body[p + 2], body[p + 3]]) as usize;
        let d = body.get(p + 4..p + 4 + l).ok_or_else(|| invalid("tls: bad extension"))?;
        match t {
            0x0033 if d.len() >= 4 => {
                group = u16::from_be_bytes([d[0], d[1]]);
                server_share = Some(d[4..].to_vec());
            }
            0x002b if d == [3, 4] => tls13 = true,
            _ => {}
        }
        p += 4 + l;
    }
    let server_share = server_share.ok_or_else(|| invalid("tls: no key share"))?;
    if !tls13 {
        return Err(invalid("tls: server did not negotiate TLS 1.3"));
    }
    transcript.extend_from_slice(&sh);

    let h = st.hash;
    let x25519 = |b: &[u8]| -> io::Result<[u8; 32]> {
        let k: [u8; 32] = b.try_into().map_err(|_| invalid("tls: bad x25519 share"))?;
        Ok(*secret.diffie_hellman(&PublicKey::from(k)).as_bytes())
    };
    let shared: Vec<u8> = match (group, server_share.len()) {
        (0x001d, 32) => x25519(&server_share)?.to_vec(),
        (0x11ec, 1120) => {
            let ct = ml_kem_768::Ciphertext::try_from(&server_share[..1088]).map_err(|_| invalid("tls: bad mlkem ciphertext"))?;
            let mut s = dk.decapsulate(&ct).as_slice().to_vec();
            s.extend_from_slice(&x25519(&server_share[1088..])?);
            s
        }
        _ => return Err(invalid(format!("tls: unsupported key share group {group:04x}"))),
    };
    let zeros = vec![0u8; h.len()];
    let early = h.extract(&[], &zeros);
    let derived = h.expand_label(&early, "derived", &h.digest(&[]), h.len());
    let hs = h.extract(&derived, &shared);
    let th = h.digest(&transcript);
    let c_hs = h.expand_label(&hs, "c hs traffic", &th, h.len());
    let s_hs = h.expand_label(&hs, "s hs traffic", &th, h.len());
    let mut s_cipher = Cipher::new(st, &s_hs);

    let mut hbuf: Vec<u8> = Vec::new();
    let mut verified = false;
    let mut cert_pk: Option<[u8; 32]> = None;
    'outer: loop {
        let (t, mut rec) = read_record(&mut io, &mut raw).await?;
        match t {
            20 => continue,
            21 => return Err(alert_err(&rec)),
            23 => {}
            _ => return Err(invalid("tls: unexpected plaintext record")),
        }
        let (hdr, payload) = rec.split_at_mut(5);
        let (it, n) = s_cipher.open(hdr, payload)?;
        if it != 22 {
            return Err(invalid("tls: expected handshake"));
        }
        hbuf.extend_from_slice(&payload[..n]);
        while let Some(m) = take_msg(&mut hbuf) {
            match m[0] {
                8 => {}
                11 => {
                    // request_context(1+n) certificate_list(3+n): first entry
                    let ctx = *m.get(4).ok_or_else(|| invalid("tls: bad certificate"))? as usize;
                    let q = 5 + ctx + 3;
                    let l = m.get(q..q + 3).map(|b| (b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize).ok_or_else(|| invalid("tls: bad certificate"))?;
                    let der = m.get(q + 3..q + 3 + l).ok_or_else(|| invalid("tls: bad certificate"))?;
                    if let Some((pk, sig)) = reality_cert(der) {
                        let mac = Hash::hmac_sha512(&auth_key, &pk);
                        if mac[..] == sig[..] {
                            verified = true;
                            cert_pk = Some(pk);
                        }
                    }
                    if !verified {
                        return Err(invalid("reality: server verification failed (wrong public key/short id, or not a REALITY server)"));
                    }
                }
                15 => {
                    let sig_len = m.get(6..8).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize).ok_or_else(|| invalid("tls: bad CertificateVerify"))?;
                    let sig = m.get(8..8 + sig_len).ok_or_else(|| invalid("tls: bad CertificateVerify"))?;
                    let mut content = vec![0x20u8; 64];
                    content.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
                    content.extend_from_slice(&h.digest(&transcript));
                    let pk = cert_pk.ok_or_else(|| invalid("tls: CertificateVerify before Certificate"))?;
                    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, pk)
                        .verify(&content, sig)
                        .map_err(|_| invalid("tls: bad CertificateVerify signature"))?;
                }
                20 => {
                    let fk = h.expand_label(&s_hs, "finished", &[], h.len());
                    let expect = h.hmac(&fk, &[&h.digest(&transcript)]);
                    if m[4..] != expect[..] {
                        return Err(invalid("tls: bad server Finished"));
                    }
                    transcript.extend_from_slice(&m);
                    break 'outer;
                }
                // a compressed certificate (offered, as Chrome does): the site REALITY hides behind
                // answered, not the REALITY server, so it did not know our key
                25 => return Err(invalid("reality: server verification failed (wrong public key/short id, or not a REALITY server)")),
                x => return Err(invalid(format!("tls: unexpected handshake message {x}"))),
            }
            transcript.extend_from_slice(&m);
        }
    }
    if !verified {
        return Err(invalid("reality: no certificate"));
    }

    let th = h.digest(&transcript);
    let derived2 = h.expand_label(&hs, "derived", &h.digest(&[]), h.len());
    let master = h.extract(&derived2, &zeros);
    let c_ap = h.expand_label(&master, "c ap traffic", &th, h.len());
    let s_ap = h.expand_label(&master, "s ap traffic", &th, h.len());

    let fk = h.expand_label(&c_hs, "finished", &[], h.len());
    let vd = h.hmac(&fk, &[&th]);
    let mut fin = vec![20, 0, 0, vd.len() as u8];
    fin.extend_from_slice(&vd);
    let mut out = vec![20, 3, 3, 0, 1, 1];
    Cipher::new(st, &c_hs).seal(22, &fin, &mut out);
    io.write_all(&out).await?;

    Ok(Tls13Stream {
        io,
        rd: Cipher::new(st, &s_ap),
        wr: Cipher::new(st, &c_ap),
        raw,
        plain: Vec::new(),
        ppos: 0,
        wbuf: Vec::new(),
        wpos: 0,
        eof: false,
        closed: false,
        direct: Arc::new(AtomicBool::new(false)),
    })
}

pub struct Tls13Stream<S> {
    io: S,
    rd: Cipher,
    wr: Cipher,
    raw: Vec<u8>,
    plain: Vec<u8>,
    ppos: usize,
    wbuf: Vec<u8>,
    wpos: usize,
    eof: bool,
    closed: bool,
    /// Set by XTLS Vision when the server switches to raw TCP: reads bypass the outer TLS.
    pub direct: Arc<AtomicBool>,
}

impl<S: AsyncWrite + Unpin> Tls13Stream<S> {
    fn poll_flush_buf(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.wpos < self.wbuf.len() {
            let n = ready!(Pin::new(&mut self.io).poll_write(cx, &self.wbuf[self.wpos..]))?;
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

impl<S: AsyncRead + Unpin> AsyncRead for Tls13Stream<S> {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.direct.load(Ordering::Acquire) && this.ppos >= this.plain.len() {
            if !this.raw.is_empty() {
                let n = this.raw.len().min(buf.remaining());
                buf.put_slice(&this.raw[..n]);
                this.raw.drain(..n);
                return Poll::Ready(Ok(()));
            }
            return Pin::new(&mut this.io).poll_read(cx, buf);
        }
        loop {
            if this.ppos < this.plain.len() {
                let n = (this.plain.len() - this.ppos).min(buf.remaining());
                buf.put_slice(&this.plain[this.ppos..this.ppos + n]);
                this.ppos += n;
                return Poll::Ready(Ok(()));
            }
            if this.eof {
                return Poll::Ready(Ok(()));
            }
            if this.raw.len() >= 5 {
                let len = u16::from_be_bytes([this.raw[3], this.raw[4]]) as usize;
                if len > MAX_PLAIN + 2048 {
                    return Poll::Ready(Err(invalid("tls: record too large")));
                }
                if this.raw.len() >= 5 + len {
                    let t = this.raw[0];
                    let (hdr, rest) = this.raw.split_at_mut(5);
                    let payload = &mut rest[..len];
                    match t {
                        23 => {
                            let (it, n) = this.rd.open(hdr, payload)?;
                            match it {
                                23 => {
                                    this.plain.clear();
                                    this.plain.extend_from_slice(&payload[..n]);
                                    this.ppos = 0;
                                }
                                21 => {
                                    if payload.get(1) == Some(&0) {
                                        this.eof = true;
                                    } else {
                                        return Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionAborted, "tls alert")));
                                    }
                                }
                                22 => {
                                    if payload.first() == Some(&24) {
                                        return Poll::Ready(Err(invalid("tls: KeyUpdate not supported")));
                                    }
                                }
                                _ => {}
                            }
                        }
                        20 => {}
                        21 => this.eof = true,
                        _ => return Poll::Ready(Err(invalid("tls: bad record type"))),
                    }
                    this.raw.drain(..5 + len);
                    continue;
                }
            }
            let old = this.raw.len();
            this.raw.resize(old + 8192, 0);
            let mut rb = ReadBuf::new(&mut this.raw[old..]);
            let r = Pin::new(&mut this.io).poll_read(cx, &mut rb);
            let n = rb.filled().len();
            this.raw.truncate(old + n);
            ready!(r)?;
            if n == 0 {
                this.eof = true;
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tls13Stream<S> {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.poll_flush_buf(cx))?;
        let n = data.len().min(MAX_PLAIN);
        this.wr.seal(23, &data[..n], &mut this.wbuf);
        if let Poll::Ready(Err(e)) = this.poll_flush_buf(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(n))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_buf(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_flush_buf(cx))?;
        if !this.closed {
            this.closed = true;
            this.wr.seal(21, &[1, 0], &mut this.wbuf);
            ready!(this.poll_flush_buf(cx))?;
        }
        Pin::new(&mut this.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_duplicate_extensions() {
        for _ in 0..500 {
            let ch = super::test_client_hello("example.com");
            // walk extensions
            let mut p = 4 + 2 + 32;
            p += 1 + ch[p] as usize;
            p += 2 + u16::from_be_bytes([ch[p], ch[p + 1]]) as usize;
            p += 1 + ch[p] as usize;
            let end = p + 2 + u16::from_be_bytes([ch[p], ch[p + 1]]) as usize;
            p += 2;
            let mut seen = std::collections::HashSet::new();
            while p < end {
                let t = u16::from_be_bytes([ch[p], ch[p + 1]]);
                assert!(seen.insert(t), "duplicate extension {t:04x}");
                p += 4 + u16::from_be_bytes([ch[p + 2], ch[p + 3]]) as usize;
            }
        }
    }
}

#[cfg(test)]
pub fn test_client_hello(sni: &str) -> Vec<u8> {
    client_hello(sni, &["h2".to_string()], &[7u8; 32], &[9u8; 32], &[1u8; 1184])
}
