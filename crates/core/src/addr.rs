use crate::util::invalid;
use std::fmt;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::io::{AsyncRead, AsyncReadExt};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Host {
    Ip(IpAddr),
    Domain(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Addr {
    pub host: Host,
    pub port: u16,
}

/// Address-type byte codes used by a protocol: (ipv4, domain, ipv6).
pub const SOCKS_ATYP: (u8, u8, u8) = (1, 3, 4);
pub const VLESS_ATYP: (u8, u8, u8) = (1, 2, 3);

impl Host {
    pub fn parse(s: &str) -> Host {
        let t = s.trim_start_matches('[').trim_end_matches(']');
        match t.parse::<IpAddr>() {
            Ok(ip) => Host::Ip(ip),
            Err(_) => Host::Domain(t.trim_end_matches('.').to_ascii_lowercase()),
        }
    }
}

impl Addr {
    pub fn new(host: Host, port: u16) -> Self {
        Addr { host, port }
    }
    pub fn from_socket(sa: SocketAddr) -> Self {
        Addr { host: Host::Ip(sa.ip()), port: sa.port() }
    }
    /// Parses "host:port", "[v6]:port".
    pub fn parse(s: &str) -> io::Result<Self> {
        let i = s.rfind(':').ok_or_else(|| invalid("missing port"))?;
        let port = s[i + 1..].parse().map_err(|_| invalid("bad port"))?;
        let host = &s[..i];
        // an IPv6 address needs brackets: "2606:4700::1111" is not host "2606:4700:" port 1111
        if host.contains(':') && !(host.starts_with('[') && host.ends_with(']')) {
            return Err(invalid("IPv6 address without brackets"));
        }
        Ok(Addr { host: Host::parse(host), port })
    }
    pub fn domain(&self) -> Option<&str> {
        match &self.host {
            Host::Domain(d) => Some(d),
            _ => None,
        }
    }
    pub fn ip(&self) -> Option<IpAddr> {
        match &self.host {
            Host::Ip(ip) => Some(*ip),
            _ => None,
        }
    }
    pub async fn resolve(&self) -> io::Result<SocketAddr> {
        match &self.host {
            Host::Ip(ip) => Ok(SocketAddr::new(*ip, self.port)),
            Host::Domain(d) => tokio::net::lookup_host((d.as_str(), self.port))
                .await?
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no address for {d}"))),
        }
    }

    pub fn write_host(&self, out: &mut Vec<u8>, codes: (u8, u8, u8)) {
        match &self.host {
            Host::Ip(IpAddr::V4(v4)) => {
                out.push(codes.0);
                out.extend_from_slice(&v4.octets());
            }
            Host::Ip(IpAddr::V6(v6)) => {
                out.push(codes.2);
                out.extend_from_slice(&v6.octets());
            }
            Host::Domain(d) => {
                let b = &d.as_bytes()[..d.len().min(255)];
                out.push(codes.1);
                out.push(b.len() as u8);
                out.extend_from_slice(b);
            }
        }
    }
    /// SOCKS5-style: atyp, addr, port.
    pub fn write_socks(&self, out: &mut Vec<u8>) {
        self.write_host(out, SOCKS_ATYP);
        out.extend_from_slice(&self.port.to_be_bytes());
    }
    pub fn socks_len(&self) -> usize {
        match &self.host {
            Host::Ip(IpAddr::V4(_)) => 7,
            Host::Ip(IpAddr::V6(_)) => 19,
            Host::Domain(d) => 4 + d.len().min(255),
        }
    }
}

impl fmt::Display for Addr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            Host::Ip(IpAddr::V6(v6)) => write!(f, "[{}]:{}", v6, self.port),
            Host::Ip(ip) => write!(f, "{}:{}", ip, self.port),
            Host::Domain(d) => write!(f, "{}:{}", d, self.port),
        }
    }
}

pub async fn read_socks_addr<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<Addr> {
    let atyp = r.read_u8().await?;
    let host = match atyp {
        1 => {
            let mut b = [0u8; 4];
            r.read_exact(&mut b).await?;
            Host::Ip(IpAddr::V4(Ipv4Addr::from(b)))
        }
        4 => {
            let mut b = [0u8; 16];
            r.read_exact(&mut b).await?;
            Host::Ip(IpAddr::V6(Ipv6Addr::from(b)))
        }
        3 => {
            let n = r.read_u8().await? as usize;
            let mut b = vec![0u8; n];
            r.read_exact(&mut b).await?;
            Host::parse(&String::from_utf8_lossy(&b))
        }
        _ => return Err(invalid("bad address type")),
    };
    let port = r.read_u16().await?;
    Ok(Addr { host, port })
}

/// Parses a SOCKS5-style address from a buffer; returns (addr, bytes used).
pub fn parse_socks_addr(b: &[u8]) -> io::Result<(Addr, usize)> {
    let short = || invalid("short address");
    let atyp = *b.first().ok_or_else(short)?;
    let (host, n) = match atyp {
        1 => {
            let s: [u8; 4] = b.get(1..5).ok_or_else(short)?.try_into().unwrap();
            (Host::Ip(IpAddr::V4(Ipv4Addr::from(s))), 5)
        }
        4 => {
            let s: [u8; 16] = b.get(1..17).ok_or_else(short)?.try_into().unwrap();
            (Host::Ip(IpAddr::V6(Ipv6Addr::from(s))), 17)
        }
        3 => {
            let l = *b.get(1).ok_or_else(short)? as usize;
            let d = b.get(2..2 + l).ok_or_else(short)?;
            (Host::parse(&String::from_utf8_lossy(d)), 2 + l)
        }
        _ => return Err(invalid("bad address type")),
    };
    let p = b.get(n..n + 2).ok_or_else(short)?;
    Ok((Addr { host, port: u16::from_be_bytes([p[0], p[1]]) }, n + 2))
}
