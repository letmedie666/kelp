//! Rule-based routing: domains (exact / suffix / keyword), IP CIDRs, geoip and
//! geosite text lists, ports and network. First matching rule wins.
use crate::addr::Addr;
use crate::config::{RouteConfig, RuleConfig};
use log::warn;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct DomainSet {
    full: HashSet<String>,
    suffix: HashSet<String>,
    keyword: Vec<String>,
}

impl DomainSet {
    pub fn is_empty(&self) -> bool {
        self.full.is_empty() && self.suffix.is_empty() && self.keyword.is_empty()
    }
    pub fn add_full(&mut self, d: &str) {
        self.full.insert(norm(d));
    }
    pub fn add_suffix(&mut self, d: &str) {
        self.suffix.insert(norm(d).trim_start_matches('.').to_string());
    }
    pub fn add_keyword(&mut self, d: &str) {
        self.keyword.push(norm(d));
    }
    /// Lines: "example.com" (suffix), "full:x", "domain:x", "keyword:x"; "#" comments.
    pub fn add_list(&mut self, text: &str) {
        for line in text.lines() {
            let l = line.split('#').next().unwrap_or("").trim();
            let l = l.split_whitespace().next().unwrap_or("");
            if l.is_empty() || l.starts_with("regexp:") {
                continue;
            }
            // drop v2fly attributes like "@ads"
            let l = l.split('@').next().unwrap_or(l).trim_end_matches(':');
            if let Some(v) = l.strip_prefix("full:") {
                self.add_full(v)
            } else if let Some(v) = l.strip_prefix("keyword:") {
                self.add_keyword(v)
            } else if let Some(v) = l.strip_prefix("domain:") {
                self.add_suffix(v)
            } else if !l.contains(':') {
                self.add_suffix(l)
            }
        }
    }
    pub fn matches(&self, d: &str) -> bool {
        if self.full.contains(d) {
            return true;
        }
        if !self.suffix.is_empty() {
            let mut s = d;
            loop {
                if self.suffix.contains(s) {
                    return true;
                }
                match s.find('.') {
                    Some(i) => s = &s[i + 1..],
                    None => break,
                }
            }
        }
        self.keyword.iter().any(|k| d.contains(k.as_str()))
    }
}

fn norm(d: &str) -> String {
    d.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Sorted, merged ranges; lookup is a binary search.
#[derive(Default)]
pub struct IpSet {
    v4: Vec<(u32, u32)>,
    v6: Vec<(u128, u128)>,
}

impl IpSet {
    pub fn is_empty(&self) -> bool {
        self.v4.is_empty() && self.v6.is_empty()
    }
    pub fn add_cidr(&mut self, s: &str) -> bool {
        let s = s.trim();
        let (ip, len) = match s.split_once('/') {
            Some((a, b)) => (a, b.parse::<u32>().ok()),
            None => (s, None),
        };
        match ip.parse::<IpAddr>() {
            Ok(IpAddr::V4(v)) => {
                let l = len.unwrap_or(32).min(32);
                let mask = if l == 0 { 0 } else { u32::MAX << (32 - l) };
                let a = u32::from(v) & mask;
                self.v4.push((a, a | !mask));
                true
            }
            Ok(IpAddr::V6(v)) => {
                let l = len.unwrap_or(128).min(128);
                let mask = if l == 0 { 0 } else { u128::MAX << (128 - l) };
                let a = u128::from(v) & mask;
                self.v6.push((a, a | !mask));
                true
            }
            Err(_) => false,
        }
    }
    pub fn add_list(&mut self, text: &str) {
        for line in text.lines() {
            let l = line.split('#').next().unwrap_or("").trim();
            if !l.is_empty() {
                self.add_cidr(l);
            }
        }
    }
    pub fn finish(&mut self) {
        fn merge<T: Ord + Copy + num1::One>(v: &mut Vec<(T, T)>) {
            v.sort_unstable();
            let mut out: Vec<(T, T)> = Vec::with_capacity(v.len());
            for &(a, b) in v.iter() {
                if let Some(last) = out.last_mut() {
                    if a <= last.1 || a == last.1.inc() {
                        if b > last.1 {
                            last.1 = b;
                        }
                        continue;
                    }
                }
                out.push((a, b));
            }
            out.shrink_to_fit();
            *v = out;
        }
        merge(&mut self.v4);
        merge(&mut self.v6);
    }
    pub fn contains(&self, ip: IpAddr) -> bool {
        fn find<T: Ord + Copy>(v: &[(T, T)], x: T) -> bool {
            let i = v.partition_point(|r| r.0 <= x);
            i > 0 && x <= v[i - 1].1
        }
        match ip {
            IpAddr::V4(v) => find(&self.v4, u32::from(v)),
            IpAddr::V6(v) => match v.to_ipv4_mapped() {
                Some(v4) => find(&self.v4, u32::from(v4)),
                None => find(&self.v6, u128::from(v)),
            },
        }
    }
}

mod num1 {
    pub trait One {
        fn inc(self) -> Self;
    }
    impl One for u32 {
        fn inc(self) -> Self {
            self.saturating_add(1)
        }
    }
    impl One for u128 {
        fn inc(self) -> Self {
            self.saturating_add(1)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Network {
    Tcp,
    Udp,
}

struct Rule {
    domains: Arc<DomainSet>,
    ips: Arc<IpSet>,
    ports: Vec<u16>,
    network: Option<Network>,
    outbound: String,
}

pub struct Router {
    rules: Vec<Rule>,
    final_outbound: String,
    resolve: bool,
    has_ip_rules: bool,
    dns_cache: Mutex<HashMap<String, (Option<IpAddr>, Instant)>>,
}

const PRIVATE_CIDRS: &[&str] = &[
    "10.0.0.0/8", "100.64.0.0/10", "127.0.0.0/8", "169.254.0.0/16", "172.16.0.0/12",
    "192.168.0.0/16", "224.0.0.0/4", "255.255.255.255/32", "::1/128", "fc00::/7", "fe80::/10", "ff00::/8",
];

/// Russian TLDs: .ru .su .рф .дети .москва .moscow .tatar .рус .орг(no) ...
const RU_SUFFIXES: &[&str] = &[
    "ru", "su", "xn--p1ai", "xn--d1acj3b", "xn--80adxhks", "moscow", "tatar", "xn--p1acf", "xn--80asehdb",
    "xn--c1avg", "yandex.net", "yandex.com", "yastatic.net", "vk.com", "vkuser.net", "userapi.com",
    "mail.ru", "ok.ru", "mycdn.me", "vk.me", "vkontakte.ru", "kinopoisk.ru", "gosuslugi.ru", "sberbank.ru",
    "tinkoff.ru", "tbank.ru", "ozon.ru", "wildberries.ru", "wb.ru", "avito.ru", "rutube.ru", "dzen.ru",
];

impl Router {
    pub fn new(cfg: &RouteConfig) -> Self {
        let dir = Path::new(&cfg.rules_dir);
        let mut geo_dom: HashMap<String, Arc<DomainSet>> = HashMap::new();
        let mut geo_ip: HashMap<String, Arc<IpSet>> = HashMap::new();
        let mut rules = Vec::new();

        // presets go first so user rules can be placed before them via `rules` order? No:
        // user rules win, presets come after them.
        let mut all: Vec<RuleConfig> = cfg.rules.clone();
        for p in &cfg.presets {
            match p.as_str() {
                "private-direct" => all.push(RuleConfig {
                    ip_cidr: PRIVATE_CIDRS.iter().map(|s| s.to_string()).collect(),
                    domain_suffix: vec!["local".into(), "lan".into(), "localhost".into()],
                    outbound: "direct".into(),
                    ..Default::default()
                }),
                "ru-direct" => all.push(RuleConfig {
                    domain_suffix: RU_SUFFIXES.iter().map(|s| s.to_string()).collect(),
                    geosite: vec!["ru".into()],
                    geoip: vec!["ru".into()],
                    outbound: "direct".into(),
                    ..Default::default()
                }),
                "block-ads" => all.push(RuleConfig {
                    geosite: vec!["ads".into()],
                    outbound: "block".into(),
                    ..Default::default()
                }),
                other => warn!("unknown preset {other}"),
            }
        }

        for rc in &all {
            let mut ds = DomainSet::default();
            rc.domain.iter().for_each(|d| ds.add_full(d));
            rc.domain_suffix.iter().for_each(|d| ds.add_suffix(d));
            rc.domain_keyword.iter().for_each(|d| ds.add_keyword(d));
            let mut is = IpSet::default();
            rc.ip_cidr.iter().for_each(|c| {
                if !is.add_cidr(c) {
                    warn!("bad cidr {c}");
                }
            });
            is.finish();
            // geosite/geoip lists are shared between rules.
            let mut doms = vec![Arc::new(ds)];
            for g in &rc.geosite {
                let set = geo_dom.entry(g.clone()).or_insert_with(|| {
                    let mut s = DomainSet::default();
                    match std::fs::read_to_string(dir.join(format!("geosite-{g}.txt"))) {
                        Ok(t) => s.add_list(&t),
                        Err(_) => log::debug!("geosite-{g}.txt not found, skipped"),
                    }
                    Arc::new(s)
                });
                doms.push(set.clone());
            }
            let mut ips = vec![Arc::new(is)];
            for g in &rc.geoip {
                let set = geo_ip.entry(g.clone()).or_insert_with(|| {
                    let mut s = IpSet::default();
                    match std::fs::read_to_string(dir.join(format!("geoip-{g}.txt"))) {
                        Ok(t) => s.add_list(&t),
                        Err(_) => log::debug!("geoip-{g}.txt not found, skipped"),
                    }
                    s.finish();
                    Arc::new(s)
                });
                ips.push(set.clone());
            }
            let network = match rc.network.as_str() {
                "tcp" => Some(Network::Tcp),
                "udp" => Some(Network::Udp),
                _ => None,
            };
            // flatten: one Rule per (domain set, ip set) pair keeps matching simple.
            let n = doms.len().max(ips.len());
            for i in 0..n {
                rules.push(Rule {
                    domains: doms.get(i).cloned().unwrap_or_default(),
                    ips: ips.get(i).cloned().unwrap_or_default(),
                    ports: rc.port.clone(),
                    network,
                    outbound: rc.outbound.clone(),
                });
            }
        }
        let has_ip_rules = rules.iter().any(|r| !r.ips.is_empty());
        Router {
            rules,
            final_outbound: if cfg.final_outbound.is_empty() { "proxy".into() } else { cfg.final_outbound.clone() },
            resolve: cfg.resolve_for_ip_rules,
            has_ip_rules,
            dns_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn final_tag(&self) -> String {
        self.final_outbound.clone()
    }

    fn port_net_ok(r: &Rule, addr: &Addr, net: Network) -> bool {
        (r.ports.is_empty() || r.ports.contains(&addr.port)) && r.network.map_or(true, |n| n == net)
    }

    fn match_rules(&self, addr: &Addr, ip: Option<IpAddr>, net: Network, domain_pass: bool) -> Option<&str> {
        for r in &self.rules {
            if !Self::port_net_ok(r, addr, net) {
                continue;
            }
            if domain_pass {
                if let Some(d) = addr.domain() {
                    if !r.domains.is_empty() && r.domains.matches(d) {
                        return Some(&r.outbound);
                    }
                }
            }
            if let Some(ip) = ip {
                if !r.ips.is_empty() && r.ips.contains(ip) {
                    return Some(&r.outbound);
                }
            }
            if r.domains.is_empty() && r.ips.is_empty() && (!r.ports.is_empty() || r.network.is_some()) {
                return Some(&r.outbound);
            }
        }
        None
    }

    /// Returns the outbound tag for a destination.
    pub async fn route(&self, addr: &Addr, net: Network) -> String {
        self.route_opt(addr, net, true).await
    }

    /// Route for a destination whose real IP is already known (TUN): domain rules
    /// on the sniffed name first, then IP rules on the real IP. Never resolves.
    pub async fn route_known_ip(&self, addr: &Addr, ip: IpAddr, net: Network) -> String {
        if let Some(t) = self.match_rules(addr, Some(ip), net, true) {
            return t.to_string();
        }
        self.final_outbound.clone()
    }

    /// Like `route`, but never resolves (used for hijacked DNS queries, which would recurse).
    pub async fn route_no_resolve(&self, addr: &Addr, net: Network) -> String {
        self.route_opt(addr, net, false).await
    }

    async fn route_opt(&self, addr: &Addr, net: Network, resolve: bool) -> String {
        if let Some(t) = self.match_rules(addr, addr.ip(), net, true) {
            return t.to_string();
        }
        if let (Some(d), true, true, true) = (addr.domain(), self.resolve, resolve, self.has_ip_rules) {
            if let Some(ip) = self.lookup(d).await {
                if let Some(t) = self.match_rules(addr, Some(ip), net, false) {
                    return t.to_string();
                }
            }
        }
        self.final_outbound.clone()
    }

    async fn lookup(&self, d: &str) -> Option<IpAddr> {
        const TTL: Duration = Duration::from_secs(600);
        if let Some((ip, t)) = self.dns_cache.lock().unwrap().get(d) {
            if t.elapsed() < TTL {
                return *ip;
            }
        }
        let ip = tokio::time::timeout(Duration::from_secs(3), tokio::net::lookup_host((d, 0)))
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|mut it| it.next())
            .map(|sa| sa.ip());
        let mut c = self.dns_cache.lock().unwrap();
        if c.len() > 4096 {
            c.clear();
        }
        c.insert(d.to_string(), (ip, Instant::now()));
        ip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addr::Host;

    #[test]
    fn domains() {
        let mut s = DomainSet::default();
        s.add_list("ru\nfull:exact.com\nkeyword:yandex\n# c\ndomain:vk.com\n");
        assert!(s.matches("mail.ru"));
        assert!(s.matches("ru"));
        assert!(!s.matches("rux"));
        assert!(s.matches("exact.com"));
        assert!(!s.matches("a.exact.com"));
        assert!(s.matches("ya.yandex.kz"));
        assert!(s.matches("m.vk.com"));
    }

    #[test]
    fn ips() {
        let mut s = IpSet::default();
        s.add_list("5.8.0.0/21\n5.8.8.0/21\n2a00:1fa0::/29\n");
        s.finish();
        assert_eq!(s.v4.len(), 1);
        assert!(s.contains("5.8.15.255".parse().unwrap()));
        assert!(!s.contains("5.8.16.0".parse().unwrap()));
        assert!(s.contains("2a00:1fa1::1".parse().unwrap()));
        assert!(s.contains("::ffff:5.8.1.1".parse().unwrap()));
    }

    #[tokio::test]
    async fn routing() {
        let cfg = RouteConfig {
            presets: vec!["private-direct".into(), "ru-direct".into()],
            rules: vec![RuleConfig { domain: vec!["blocked.ru".into()], outbound: "proxy".into(), ..Default::default() }],
            final_outbound: "proxy".into(),
            resolve_for_ip_rules: false,
            rules_dir: "nonexistent".into(),
        };
        let r = Router::new(&cfg);
        let a = |h: &str| Addr::new(Host::parse(h), 443);
        assert_eq!(r.route(&a("ya.ru"), Network::Tcp).await, "direct");
        assert_eq!(r.route(&a("blocked.ru"), Network::Tcp).await, "proxy");
        assert_eq!(r.route(&a("youtube.com"), Network::Tcp).await, "proxy");
        assert_eq!(r.route(&a("192.168.1.1"), Network::Tcp).await, "direct");
    }
}
