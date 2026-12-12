//! Saved profiles, selection and settings (%APPDATA%\Kelp\state.json), subscriptions, free plan.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A server the plan does not include: shown locked, a click leads to the purchase.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Locked {
    #[serde(rename = "n", default)]
    pub name: String,
    #[serde(rename = "p", default)]
    pub protocol: String,
}

/// What the subscription server says about the plan: used/total/expire from the common
/// subscription-userinfo header (zeros = it does not say); locked and buy only from BOURBON's free plan.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct SubInfo {
    pub used: u64,
    pub total: u64,
    /// Unix seconds.
    pub expire: u64,
    pub locked: Vec<Locked>,
    pub buy: String,
}

impl SubInfo {
    pub fn left(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }
    /// The free plan renews on its date instead of ending.
    pub fn renews(&self) -> bool {
        !self.buy.is_empty()
    }
    pub fn out_of_traffic(&self) -> bool {
        self.total > 0 && self.used >= self.total
    }
    pub fn expired(&self) -> bool {
        !self.renews() && self.expire > 0 && self.expire < now()
    }

    pub fn parse(userinfo: Option<&String>, locked: Option<&String>, buy: Option<&String>) -> SubInfo {
        let mut used = 0u64;
        let mut total = 0u64;
        let mut expire = 0u64;
        for part in userinfo.map(|s| s.as_str()).unwrap_or("").split(';') {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            let v = v.trim().parse::<f64>().map(|f| f.max(0.0) as u64).unwrap_or(0);
            match k.trim().to_ascii_lowercase().as_str() {
                "upload" | "download" => used = used.saturating_add(v),
                "total" => total = v,
                "expire" => expire = v,
                _ => {}
            }
        }
        let locked = locked
            .and_then(|b| kelp_core::util::b64_decode(b))
            .and_then(|j| serde_json::from_slice::<Vec<Locked>>(&j).ok())
            .unwrap_or_default();
        // Only a Telegram link is ever opened from a subscription's answer.
        let buy = buy.filter(|b| b.starts_with("https://t.me/")).cloned().unwrap_or_default();
        SubInfo { used, total, expire, locked, buy }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub updated: u64,
    #[serde(default)]
    pub info: SubInfo,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Proxy,
    Tun,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub ru_direct: bool,
    pub dns: String,
    pub auto_update: bool,
    pub mode: Mode,
    pub port: u16,
    /// "kelp" (green) or "rust" (orange).
    pub theme: String,
    /// 0xRRGGBB, 0 = the theme's own.
    pub accent: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { ru_direct: true, dns: "1.1.1.1".into(), auto_update: true, mode: Mode::Proxy, port: 2080, theme: "kelp".into(), accent: 0 }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Pick {
    pub profile: String,
    pub name: String,
    pub index: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Saved {
    pub profiles: Vec<Profile>,
    pub pick: Option<Pick>,
    pub settings: Settings,
    /// The free plan is fetched by itself once; after that only by the button.
    pub free_taken: bool,
    /// Used for the free plan when Windows gives no machine id.
    pub install_id: String,
}

#[derive(Clone, Debug)]
pub struct Server {
    pub link: String,
    pub name: String,
    pub protocol: String,
}

/// Where Kelp keeps its files: %APPDATA%\\Kelp, ~/Library/Application Support/Kelp, ~/.config/kelp.
pub fn dir() -> PathBuf {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let (base, name) = if cfg!(windows) {
        (std::env::var_os("APPDATA").map(PathBuf::from), "Kelp")
    } else if cfg!(target_os = "macos") {
        (home().map(|h| h.join("Library").join("Application Support")), "Kelp")
    } else {
        (std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".config"))), "kelp")
    };
    let d = base.unwrap_or_else(|| PathBuf::from(".")).join(name);
    let _ = std::fs::create_dir_all(&d);
    d
}

impl Saved {
    pub fn load() -> Saved {
        let p = dir().join("state.json");
        let Ok(t) = std::fs::read_to_string(&p) else { return Saved::default() };
        match serde_json::from_str(&t) {
            Ok(s) => s,
            Err(e) => {
                // never overwrite a file we could not read: keep it for a look, start clean
                log::warn!("state.json unreadable ({e}), kept as state.json.bad");
                let _ = std::fs::rename(&p, dir().join("state.json.bad"));
                Saved::default()
            }
        }
    }
    pub fn save(&self) {
        let p = dir().join("state.json");
        let tmp = dir().join("state.json.tmp");
        if let Ok(t) = serde_json::to_string_pretty(self) {
            let written = std::fs::File::create(&tmp).and_then(|mut f| {
                use std::io::Write;
                f.write_all(t.as_bytes())?;
                f.sync_all()
            });
            if written.is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }
    /// Picked server, by name first (subscriptions reorder), then by index.
    pub fn current(&self) -> Option<(usize, Server)> {
        let pk = self.pick.as_ref();
        if let Some(pk) = pk {
            if let Some((pi, p)) = self.profiles.iter().enumerate().find(|(_, p)| p.id == pk.profile) {
                let list = servers(p);
                if let Some(s) = list.iter().find(|s| !pk.name.is_empty() && s.name == pk.name).or(list.get(pk.index)) {
                    return Some((pi, s.clone()));
                }
            }
        }
        self.profiles.iter().enumerate().find_map(|(i, p)| servers(p).into_iter().next().map(|s| (i, s)))
    }
}

pub fn servers(p: &Profile) -> Vec<Server> {
    p.links
        .iter()
        .filter_map(|l| {
            let o = kelp_core::link::parse(l).ok()?;
            let name = if o.tag.is_empty() { format!("{} {}:{}", o.kind, o.server, o.port) } else { o.tag.clone() };
            Some(Server { link: l.clone(), name, protocol: protocol_of(&o) })
        })
        .collect()
}

fn protocol_of(o: &kelp_core::config::OutboundConfig) -> String {
    let base = match o.kind.as_str() {
        "vless" => "VLESS",
        "trojan" => "Trojan",
        "shadowsocks" => "Shadowsocks",
        "hysteria2" => "Hysteria 2",
        "wireguard" => "WireGuard",
        k => k,
    };
    let mut parts = vec![base.to_string()];
    if o.kind == "vless" {
        match o.transport.kind.as_str() {
            "" | "tcp" | "raw" => {}
            "grpc" => parts.push("gRPC".into()),
            "xhttp" | "splithttp" => parts.push("XHTTP".into()),
            t => parts.push(t.to_uppercase()),
        }
        if !o.tls.reality_public_key.is_empty() {
            parts.push("Reality".into());
        } else if o.tls.enabled {
            parts.push("TLS".into());
        }
    }
    parts.join(" ")
}

const SCHEMES: &[&str] = &["vless://", "trojan://", "ss://", "hysteria2://", "hy2://", "wireguard://", "wg://"];

/// Raw text or (URL-safe) base64 subscription body -> supported links.
pub fn parse_links(text: &str) -> Vec<String> {
    let mut t = text.trim().to_string();
    if !t.contains("://") {
        let flat: String = t.chars().filter(|c| !c.is_whitespace()).collect();
        if let Some(b) = kelp_core::util::b64_decode(&flat) {
            t = String::from_utf8_lossy(&b).into_owned();
        }
    }
    t.split_whitespace()
        .filter(|l| SCHEMES.iter().any(|s| l.len() >= s.len() && l[..s.len()].eq_ignore_ascii_case(s)))
        .map(String::from)
        .collect()
}

/// A downloaded subscription.
pub struct Fetched {
    pub links: Vec<String>,
    pub title: Option<String>,
    pub info: SubInfo,
}

pub const USER_AGENT: &str = concat!("Kelp-Desktop/", env!("CARGO_PKG_VERSION"));

/// Downloads a subscription.
pub async fn fetch(url: &str) -> Result<Fetched, String> {
    let r = kelp_core::http::get(url, USER_AGENT).await.map_err(|e| e.to_string())?;
    if !(200..300).contains(&r.status) {
        return Err(format!("HTTP {}", r.status));
    }
    let title = r.headers.get("profile-title").map(|h| match h.strip_prefix("base64:") {
        Some(b) => kelp_core::util::b64_decode(b).map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default(),
        None => h.clone(),
    });
    let info = SubInfo::parse(r.headers.get("subscription-userinfo"), r.headers.get("kelp-locked"), r.headers.get("kelp-buy"));
    Ok(Fetched { links: parse_links(&String::from_utf8_lossy(&r.body)), title, info })
}

/// This PC for the free plan: a hash of Windows' machine id, so a reinstall finds the same plan
/// and the same traffic counter. Only the hash leaves the PC.
pub fn device_hash(install_id: &str) -> String {
    let id = machine_guid().unwrap_or_else(|| install_id.to_string());
    let d = sha256(format!("kelp:desktop:{id}").as_bytes());
    kelp_core::util::hex_encode(&d)
}

fn sha256(b: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(b).to_vec()
}

#[cfg(windows)]
fn machine_guid() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    let k = winreg::RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(r"SOFTWARE\Microsoft\Cryptography", KEY_READ | KEY_WOW64_64KEY).ok()?;
    let v: String = k.get_value("MachineGuid").ok()?;
    (!v.trim().is_empty()).then(|| v.trim().to_string())
}

#[cfg(not(windows))]
fn machine_guid() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The free plan (10 GB a month) without Telegram or an account: returns its subscription link.
pub async fn claim_free(device: &str, ru: bool) -> Result<String, String> {
    let body = serde_json::json!({ "device": device }).to_string();
    let r = kelp_core::http::post_json("https://cdn.osmiumvps.com/kelp/free", USER_AGENT, &body).await.map_err(|e| e.to_string())?;
    if r.status == 429 {
        return Err(if ru { "сейчас слишком много запросов, попробуйте позже" } else { "too many requests right now, try again later" }.into());
    }
    if !(200..300).contains(&r.status) {
        return Err(format!("HTTP {}", r.status));
    }
    let v: serde_json::Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
    v.get("sub").and_then(|s| s.as_str()).map(String::from).ok_or_else(|| "no subscription in the answer".into())
}

pub fn new_id() -> String {
    kelp_core::util::hex_encode(&kelp_core::crypto::random::<8>())
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn userinfo() {
        let i = SubInfo::parse(Some(&"upload=100; download=200; total=1000; expire=1893456000".to_string()), None, Some(&"https://evil.example/x".to_string()));
        assert_eq!((i.used, i.total, i.expire, i.left()), (300, 1000, 1893456000, 700));
        assert!(i.buy.is_empty(), "only t.me links are kept");
        assert!(!i.out_of_traffic());
    }
    #[test]
    fn links_any_case() {
        assert_eq!(parse_links("VLESS://a@b:1#x\nnope\nhy2://p@h:443").len(), 2);
    }
}
