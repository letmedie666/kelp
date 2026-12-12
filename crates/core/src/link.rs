//! Share-link parser: vless://, trojan://, ss://, hysteria2:// (hy2://), wireguard:// (wg://).
use crate::config::OutboundConfig;
use crate::util::{b64_decode, invalid, percent_decode};
use std::collections::HashMap;
use std::io;

struct Url {
    scheme: String,
    user: String,
    host: String,
    port: u16,
    q: HashMap<String, String>,
    name: String,
}

fn split_host_port(s: &str) -> io::Result<(String, u16)> {
    let s = s.trim_end_matches('/');
    let i = s.rfind(':').filter(|&i| !s[i..].contains(']')).ok_or_else(|| invalid("link: missing port"))?;
    let port = s[i + 1..].parse().map_err(|_| invalid("link: bad port"))?;
    Ok((s[..i].trim_start_matches('[').trim_end_matches(']').to_string(), port))
}

fn parse_url(s: &str) -> io::Result<Url> {
    let s = s.trim();
    let (scheme, rest) = s.split_once("://").ok_or_else(|| invalid("link: no scheme"))?;
    let (rest, name) = match rest.split_once('#') {
        Some((a, b)) => (a, percent_decode(b)),
        None => (rest, String::new()),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((a, b)) => (a, b),
        None => (rest, ""),
    };
    let rest = rest.split('/').next().unwrap_or(rest);
    let (user, hostport) = match rest.rfind('@') {
        Some(i) => (percent_decode(&rest[..i]), &rest[i + 1..]),
        None => (String::new(), rest),
    };
    let scheme_l = scheme.to_ascii_lowercase();
    let hy2 = matches!(scheme_l.as_str(), "hysteria2" | "hy2");
    // Hysteria 2: the port may be left out (443) or be a port-hopping list "443,20000-30000"
    // (the first port is used).
    let hostport = if hy2 {
        let hp = hostport.trim_end_matches('/');
        let after = hp.rsplit(']').next().unwrap_or(hp);
        match after.rfind(':') {
            None => format!("{hp}:443"),
            Some(i) => {
                let base = hp.len() - after.len();
                let ports = &after[i + 1..];
                let first = ports.split([',', '-']).next().unwrap_or(ports);
                format!("{}:{}", &hp[..base + i], if first.is_empty() { "443" } else { first })
            }
        }
    } else {
        hostport.to_string()
    };
    let (host, port) = split_host_port(&hostport)?;
    let mut q = HashMap::new();
    for kv in query.split('&').filter(|x| !x.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        q.insert(k.to_string(), percent_decode(v));
    }
    Ok(Url { scheme: scheme_l, user, host, port, q, name })
}

fn truthy(v: Option<&String>) -> bool {
    matches!(v.map(|s| s.as_str()), Some("1" | "true" | "yes"))
}

fn common_tls(o: &mut OutboundConfig, q: &HashMap<String, String>) {
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    o.tls.sni = q.get("sni").or(q.get("peer")).cloned().unwrap_or_default();
    o.tls.fingerprint = g("fp");
    o.tls.insecure = truthy(q.get("allowInsecure")) || truthy(q.get("insecure"));
    // "AB:CD:..." or "abcd...": kept as plain lowercase hex
    o.tls.pin_sha256 = q.get("pinSHA256").or(q.get("pinsha256")).map(|p| p.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_lowercase()).unwrap_or_default();
    if let Some(a) = q.get("alpn") {
        o.tls.alpn = a.split(',').filter(|x| !x.is_empty()).map(String::from).collect();
    }
}

fn v2_transport(o: &mut OutboundConfig, q: &HashMap<String, String>) {
    let g = |k: &str| q.get(k).cloned().unwrap_or_default();
    o.transport.kind = match g("type").as_str() {
        "splithttp" => "xhttp".into(),
        t => t.to_string(),
    };
    o.transport.path = g("path");
    o.transport.host = g("host");
    o.transport.service_name = g("serviceName");
    o.transport.mode = g("mode");
    match g("security").as_str() {
        "tls" => o.tls.enabled = true,
        "reality" => {
            o.tls.enabled = true;
            o.tls.reality_public_key = g("pbk");
            o.tls.reality_short_id = g("sid");
        }
        _ => {}
    }
    common_tls(o, q);
    // A CDN link to a bare IP without "sni": the TLS name is the host header, as v2rayN/v2rayNG do
    // (an IP gives no SNI at all, and the CDN refuses the handshake).
    if o.tls.enabled && o.tls.reality_public_key.is_empty() && o.tls.sni.is_empty() && o.server.parse::<std::net::IpAddr>().is_ok() {
        if let Some(h) = o.transport.host.split(',').map(str::trim).find(|h| !h.is_empty()) {
            o.tls.sni = h.to_string();
        }
    }
}

pub fn parse(link: &str) -> io::Result<OutboundConfig> {
    let link = link.trim();
    if let Some(rest) = link.strip_prefix("ss://") {
        return parse_ss(rest);
    }
    let u = parse_url(link)?;
    let mut o = OutboundConfig { server: u.host.clone(), port: u.port, tag: u.name.clone(), ..Default::default() };
    let g = |k: &str| u.q.get(k).cloned().unwrap_or_default();
    match u.scheme.as_str() {
        "vless" => {
            o.kind = "vless".into();
            o.uuid = u.user.clone();
            o.flow = g("flow");
            v2_transport(&mut o, &u.q);
        }
        "trojan" => {
            o.kind = "trojan".into();
            o.password = u.user.clone();
            v2_transport(&mut o, &u.q);
            o.tls.enabled = true;
        }
        "hysteria2" | "hy2" => {
            o.kind = "hysteria2".into();
            o.password = u.user.clone();
            o.tls.enabled = true;
            common_tls(&mut o, &u.q);
            o.obfs = g("obfs");
            o.obfs_password = g("obfs-password");
            o.up_mbps = g("upmbps").parse().unwrap_or(0);
            o.down_mbps = g("downmbps").parse().unwrap_or(0);
        }
        "wireguard" | "wg" => {
            o.kind = "wireguard".into();
            o.private_key = if u.user.is_empty() { g("privatekey") } else { u.user.clone() };
            o.peer_public_key = u.q.get("publickey").or(u.q.get("peer_public_key")).cloned().unwrap_or_default();
            o.pre_shared_key = u.q.get("presharedkey").or(u.q.get("psk")).cloned().unwrap_or_default();
            o.local_address = u.q.get("address").or(u.q.get("ip")).map(|a| a.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default();
            o.mtu = g("mtu").parse().unwrap_or(0);
            o.reserved = g("reserved").split(',').filter_map(|x| x.trim().parse().ok()).collect();
            o.keepalive = g("keepalive").parse().unwrap_or(0);
        }
        s => return Err(invalid(format!("link: unsupported scheme {s}"))),
    }
    Ok(o)
}

fn parse_ss(rest: &str) -> io::Result<OutboundConfig> {
    let (rest, name) = match rest.split_once('#') {
        Some((a, b)) => (a, percent_decode(b)),
        None => (rest, String::new()),
    };
    let rest = rest.split(['?', '/']).next().unwrap_or(rest);
    // Either base64(method:pass)@host:port, method:pass@host:port, or base64(method:pass@host:port).
    let full = if rest.contains('@') {
        rest.to_string()
    } else {
        String::from_utf8(b64_decode(rest).ok_or_else(|| invalid("ss: bad base64"))?).map_err(invalid)?
    };
    let i = full.rfind('@').ok_or_else(|| invalid("ss: missing @"))?;
    let (ui, hp) = (&full[..i], &full[i + 1..]);
    let ui = percent_decode(ui);
    let creds = if ui.contains(':') {
        ui
    } else {
        String::from_utf8(b64_decode(&ui).ok_or_else(|| invalid("ss: bad userinfo"))?).map_err(invalid)?
    };
    let (method, password) = creds.split_once(':').ok_or_else(|| invalid("ss: bad userinfo"))?;
    let (host, port) = split_host_port(hp)?;
    Ok(OutboundConfig {
        kind: "shadowsocks".into(),
        tag: name,
        server: host,
        port,
        method: method.to_string(),
        password: password.to_string(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vless_reality_grpc() {
        let o = parse("vless://0b3c7a4e-1111-2222-3333-444455556666@1.2.3.4:443?type=grpc&serviceName=svc&security=reality&pbk=PUB&sid=ab12&sni=www.google.com&fp=chrome#My%20node").unwrap();
        assert_eq!(o.kind, "vless");
        assert_eq!(o.port, 443);
        assert_eq!(o.transport.kind, "grpc");
        assert_eq!(o.transport.service_name, "svc");
        assert_eq!(o.tls.reality_public_key, "PUB");
        assert_eq!(o.tls.sni, "www.google.com");
        assert_eq!(o.tag, "My node");
    }
    #[test]
    fn ss_forms() {
        let o = parse("ss://YWVzLTI1Ni1nY206cGFzcw@[::1]:8388#x").unwrap();
        assert_eq!((o.method.as_str(), o.password.as_str(), o.server.as_str(), o.port), ("aes-256-gcm", "pass", "::1", 8388));
        let o = parse("ss://2022-blake3-aes-128-gcm:abc%3D@h.com:1").unwrap();
        assert_eq!(o.password, "abc=");
    }
    #[test]
    fn hy2() {
        let o = parse("hy2://p%40ss@h.com:443/?sni=x.com&obfs=salamander&obfs-password=o&insecure=1").unwrap();
        assert_eq!(o.password, "p@ss");
        assert!(o.tls.insecure);
        assert_eq!(o.obfs, "salamander");
    }
    #[test]
    fn hy2_pin() {
        let pin = "AB:".repeat(31) + "AB";
        let o = parse(&format!("hy2://p@h.com:443?insecure=1&pinSHA256={pin}")).unwrap();
        assert_eq!(o.tls.pin_sha256, "ab".repeat(32));
        assert!(crate::transport::tls::client_config_pinned(true, &o.tls.pin_sha256, &[]).is_ok());
        assert!(crate::transport::tls::client_config_pinned(true, "abcd", &[]).is_err());
    }
    #[test]
    fn hy2_ports() {
        // no port = 443; port hopping lists use the first port
        assert_eq!(parse("hysteria2://p@h.com?sni=x").unwrap().port, 443);
        assert_eq!(parse("hysteria2://p@h.com/?sni=x").unwrap().port, 443);
        assert_eq!(parse("hy2://p@h.com:443,20000-30000?sni=x").unwrap().port, 443);
        assert_eq!(parse("hy2://p@h.com:20000-30000#n").unwrap().port, 20000);
        let o = parse("hy2://p@[2001:db8::1]:8443,9000-9100").unwrap();
        assert_eq!((o.server.as_str(), o.port), ("2001:db8::1", 8443));
        assert_eq!(parse("hy2://p@[2001:db8::1]").unwrap().port, 443);
    }
    #[test]
    fn cdn_ip_takes_sni_from_host() {
        let o = parse("vless://u@104.16.1.1:443?type=ws&security=tls&host=cdn.example.com&path=%2Fws").unwrap();
        assert_eq!(o.tls.sni, "cdn.example.com");
        // a domain address or an explicit sni is left alone
        let o = parse("vless://u@a.example.com:443?type=ws&security=tls&host=cdn.example.com").unwrap();
        assert_eq!(o.tls.sni, "");
        let o = parse("vless://u@104.16.1.1:443?type=ws&security=tls&host=cdn.example.com&sni=s.example.com").unwrap();
        assert_eq!(o.tls.sni, "s.example.com");
    }
    #[test]
    fn raw_percent_in_name_does_not_panic() {
        let o = parse("vless://u@1.2.3.4:443?security=reality&pbk=k#Speed-100%🚀").unwrap();
        assert_eq!(o.tag, "Speed-100%🚀");
    }
}
