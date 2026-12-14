use crate::config::TlsConfig;
use crate::util::{invalid, other};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;

#[allow(deprecated)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

pub fn client_config(insecure: bool, alpn: &[String]) -> io::Result<ClientConfig> {
    client_config_pinned(insecure, "", alpn)
}

/// With a pin (hex SHA-256 of a certificate in the server's chain, as Hysteria 2's "pinSHA256"),
/// the certificate must match it, also with `insecure`: that is what the pin is for. Without
/// `insecure` the usual CA check runs too.
pub fn client_config_pinned(insecure: bool, pin: &str, alpn: &[String]) -> io::Result<ClientConfig> {
    let b = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(other)?;
    let mut cfg = if !pin.is_empty() {
        let want = crate::util::hex_decode(pin).filter(|v| v.len() == 32).ok_or_else(|| invalid("pinSHA256: expected 64 hex digits"))?;
        let inner: Option<Arc<dyn ServerCertVerifier>> = if insecure {
            None
        } else {
            let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            Some(rustls::client::WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider()).build().map_err(other)?)
        };
        b.dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned { want, inner, provider: provider() }))
            .with_no_client_auth()
    } else if insecure {
        b.dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify(provider())))
            .with_no_client_auth()
    } else {
        let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        b.with_root_certificates(roots).with_no_client_auth()
    };
    cfg.alpn_protocols = alpn.iter().map(|a| a.as_bytes().to_vec()).collect();
    Ok(cfg)
}

pub struct TlsClient {
    connector: TlsConnector,
    name: ServerName<'static>,
}

impl TlsClient {
    /// `default_alpn` is used when the config has none (e.g. ["h2"] for gRPC).
    pub fn new(c: &TlsConfig, server: &str, default_alpn: &[&str]) -> io::Result<Self> {
        let sni = if c.sni.is_empty() { server } else { c.sni.as_str() };
        let alpn: Vec<String> = if c.alpn.is_empty() {
            default_alpn.iter().map(|s| s.to_string()).collect()
        } else {
            c.alpn.clone()
        };
        let cfg = client_config_pinned(c.insecure, &c.pin_sha256, &alpn)?;
        let name = ServerName::try_from(sni.to_string()).map_err(|_| invalid(format!("bad sni {sni}")))?;
        Ok(TlsClient { connector: TlsConnector::from(Arc::new(cfg)), name })
    }

    pub async fn connect<S: AsyncRead + AsyncWrite + Unpin>(&self, tcp: S) -> io::Result<TlsStream<S>> {
        self.connector.connect(self.name.clone(), tcp).await
    }
}

/// Accepts a server whose chain has a certificate with the pinned SHA-256 (after the CA check,
/// unless insecure).
#[derive(Debug)]
struct Pinned {
    want: Vec<u8>,
    inner: Option<Arc<dyn ServerCertVerifier>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        ee: &CertificateDer<'_>,
        inter: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(v) = &self.inner {
            v.verify_server_cert(ee, inter, name, ocsp, now)?;
        }
        let hit = std::iter::once(ee).chain(inter.iter()).any(|c| ring::digest::digest(&ring::digest::SHA256, c.as_ref()).as_ref() == self.want.as_slice());
        if hit {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("the server certificate does not match pinSHA256".into()))
        }
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[derive(Debug)]
struct NoVerify(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}
