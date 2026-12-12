//! Small crypto helpers: HKDF (SHA-256/384), random bytes.
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256, Sha384};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hash {
    Sha256,
    Sha384,
}

impl Hash {
    pub fn len(self) -> usize {
        match self {
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
        }
    }
    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Hash::Sha256 => Sha256::digest(data).to_vec(),
            Hash::Sha384 => Sha384::digest(data).to_vec(),
        }
    }
    pub fn hmac(self, key: &[u8], data: &[&[u8]]) -> Vec<u8> {
        match self {
            Hash::Sha256 => {
                let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).unwrap();
                data.iter().for_each(|d| m.update(d));
                m.finalize().into_bytes().to_vec()
            }
            Hash::Sha384 => {
                let mut m = <Hmac<Sha384> as Mac>::new_from_slice(key).unwrap();
                data.iter().for_each(|d| m.update(d));
                m.finalize().into_bytes().to_vec()
            }
        }
    }
    pub fn extract(self, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
        let zero = vec![0u8; self.len()];
        self.hmac(if salt.is_empty() { &zero } else { salt }, &[ikm])
    }
    pub fn expand(self, prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut t: Vec<u8> = Vec::new();
        let mut i = 1u8;
        while out.len() < len {
            t = self.hmac(prk, &[&t, info, &[i]]);
            out.extend_from_slice(&t);
            i += 1;
        }
        out.truncate(len);
        out
    }
    /// TLS 1.3 HKDF-Expand-Label.
    pub fn expand_label(self, secret: &[u8], label: &str, ctx: &[u8], len: usize) -> Vec<u8> {
        let mut info = Vec::with_capacity(10 + label.len() + ctx.len());
        info.extend_from_slice(&(len as u16).to_be_bytes());
        info.push((6 + label.len()) as u8);
        info.extend_from_slice(b"tls13 ");
        info.extend_from_slice(label.as_bytes());
        info.push(ctx.len() as u8);
        info.extend_from_slice(ctx);
        self.expand(secret, &info, len)
    }
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("rng");
    b
}

pub fn random_u32() -> u32 {
    u32::from_le_bytes(random::<4>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hex_decode;
    #[test]
    fn hkdf_rfc5869_case1() {
        let ikm = [0x0bu8; 22];
        let salt = hex_decode("000102030405060708090a0b0c").unwrap();
        let info = hex_decode("f0f1f2f3f4f5f6f7f8f9").unwrap();
        let prk = Hash::Sha256.extract(&salt, &ikm);
        let okm = Hash::Sha256.expand(&prk, &info, 42);
        assert_eq!(
            crate::util::hex_encode(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
    }
}

impl Hash {
    pub fn hmac_sha512(key: &[u8], data: &[u8]) -> Vec<u8> {
        let mut m = <Hmac<sha2::Sha512> as Mac>::new_from_slice(key).unwrap();
        m.update(data);
        m.finalize().into_bytes().to_vec()
    }
}
