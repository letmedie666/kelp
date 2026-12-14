use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct Config {
    /// error | warn | info | debug
    pub log_level: String,
    pub inbounds: Vec<InboundConfig>,
    pub outbounds: Vec<OutboundConfig>,
    pub route: RouteConfig,
    pub dns: DnsConfig,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct InboundConfig {
    /// mixed (socks5 + http) | tun
    #[serde(rename = "type")]
    pub kind: String,
    pub listen: String,
    // tun
    pub name: String,
    pub address: Vec<String>,
    pub mtu: u16,
    pub auto_route: bool,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct OutboundConfig {
    pub tag: String,
    /// direct | block | vless | trojan | shadowsocks | hysteria2 | wireguard
    #[serde(rename = "type")]
    pub kind: String,
    /// Share link (vless://, trojan://, ss://, hysteria2://, wireguard://); fills the fields below.
    pub link: Option<String>,
    pub server: String,
    pub port: u16,
    pub uuid: String,
    pub username: String,
    pub password: String,
    pub method: String,
    pub flow: String,
    pub transport: TransportConfig,
    pub tls: TlsConfig,
    // hysteria2
    pub obfs: String,
    pub obfs_password: String,
    pub up_mbps: u32,
    pub down_mbps: u32,
    /// Port hopping: the server listens on all of these, the client moves between them.
    pub hop_ports: Vec<(u16, u16)>,
    /// Seconds on one port (0 = 30).
    pub hop_interval: u64,
    // wireguard
    pub private_key: String,
    pub peer_public_key: String,
    pub pre_shared_key: String,
    pub local_address: Vec<String>,
    pub mtu: u16,
    pub reserved: Vec<u8>,
    pub keepalive: u16,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct TransportConfig {
    /// tcp (default) | ws | grpc | xhttp | httpupgrade
    #[serde(rename = "type")]
    pub kind: String,
    pub path: String,
    pub host: String,
    pub service_name: String,
    /// xhttp: auto | packet-up | stream-up | stream-one
    pub mode: String,
    pub headers: HashMap<String, String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct TlsConfig {
    pub enabled: bool,
    pub sni: String,
    pub alpn: Vec<String>,
    pub insecure: bool,
    /// SHA-256 of the server certificate, hex (Hysteria 2 "pinSHA256"): checked even with insecure.
    pub pin_sha256: String,
    /// chrome (default for reality) | none
    pub fingerprint: String,
    pub reality_public_key: String,
    pub reality_short_id: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct RouteConfig {
    pub rules: Vec<RuleConfig>,
    #[serde(rename = "final")]
    pub final_outbound: String,
    /// Folder with geoip-*.txt / geosite-*.txt lists.
    pub rules_dir: String,
    /// Resolve domains to match ip rules (geoip/ip_cidr) when no domain rule hit.
    pub resolve_for_ip_rules: bool,
    /// Built-in presets, e.g. "ru-direct", "block-ads", "private-direct".
    pub presets: Vec<String>,
}

impl Default for RouteConfig {
    fn default() -> Self {
        RouteConfig {
            rules: vec![],
            final_outbound: String::new(),
            rules_dir: "rules".into(),
            resolve_for_ip_rules: true,
            presets: vec![],
        }
    }
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct RuleConfig {
    pub domain: Vec<String>,
    pub domain_suffix: Vec<String>,
    pub domain_keyword: Vec<String>,
    pub ip_cidr: Vec<String>,
    pub geoip: Vec<String>,
    pub geosite: Vec<String>,
    pub port: Vec<u16>,
    /// tcp | udp
    pub network: String,
    pub outbound: String,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct DnsConfig {
    /// Remote DNS over the proxy, e.g. "1.1.1.1"; resolved through the final outbound.
    pub remote: String,
    /// Direct DNS, e.g. "77.88.8.8"; used for direct traffic.
    pub direct: String,
    /// DNS servers of the network itself, asked along with `direct`.
    pub system: Vec<std::net::IpAddr>,
}

pub fn parse(text: &str) -> Result<Config, serde_json::Error> {
    serde_json::from_str(text)
}
