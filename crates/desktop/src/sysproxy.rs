//! System proxy: Windows (WinINet), macOS (networksetup, every network service), Linux (GNOME
//! gsettings, KDE kioslaverc). The previous settings are saved to disk before changing anything,
//! so a crash is undone on the next start.
use std::path::PathBuf;

fn backup_path() -> PathBuf {
    crate::state::dir().join("proxy-backup.json")
}

#[cfg(windows)]
mod imp {
    use winreg::enums::*;
    use winreg::RegKey;

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";

    pub fn read() -> (u32, String, String) {
        let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey(KEY);
        match k {
            Ok(k) => (
                k.get_value("ProxyEnable").unwrap_or(0u32),
                k.get_value("ProxyServer").unwrap_or_default(),
                k.get_value("ProxyOverride").unwrap_or_default(),
            ),
            Err(_) => (0, String::new(), String::new()),
        }
    }

    pub fn write(enable: u32, server: &str, bypass: &str) -> std::io::Result<()> {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(KEY)?;
        k.set_value("ProxyEnable", &enable)?;
        k.set_value("ProxyServer", &server.to_string())?;
        k.set_value("ProxyOverride", &bypass.to_string())?;
        notify();
        Ok(())
    }

    /// Windows runs this once at the next logon, whatever ended this session: shutdown, crash, power cut.
    pub fn restore_at_logon(on: bool) {
        let Ok((k, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\Microsoft\Windows\CurrentVersion\RunOnce") else { return };
        if !on {
            let _ = k.delete_value("KelpProxy");
        } else if let Ok(exe) = std::env::current_exe() {
            let _ = k.set_value("KelpProxy", &format!("\"{}\" --restore-proxy", exe.display()));
        }
    }

    fn notify() {
        use windows_sys::Win32::Networking::WinInet::{InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED};
        // SAFETY: documented way to make running apps reload proxy settings; no buffers passed.
        unsafe {
            InternetSetOptionW(std::ptr::null_mut(), INTERNET_OPTION_SETTINGS_CHANGED, std::ptr::null(), 0);
            InternetSetOptionW(std::ptr::null_mut(), INTERNET_OPTION_REFRESH, std::ptr::null(), 0);
        }
    }
}

#[cfg(windows)]
pub fn enable(port: u16) -> std::io::Result<()> {
    if !backup_path().exists() {
        let (e, s, o) = imp::read();
        let b = serde_json::json!({ "enable": e, "server": s, "override": o });
        std::fs::write(backup_path(), b.to_string())?;
    }
    imp::restore_at_logon(true);
    imp::write(
        1,
        &format!("127.0.0.1:{port}"),
        "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;<local>",
    )
}

/// Puts back what was there before Kelp. Safe to call any time.
#[cfg(windows)]
pub fn restore() {
    let Ok(t) = std::fs::read_to_string(backup_path()) else { return };
    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
    let ok = imp::write(
        v["enable"].as_u64().unwrap_or(0) as u32,
        v["server"].as_str().unwrap_or(""),
        v["override"].as_str().unwrap_or(""),
    );
    if ok.is_ok() {
        let _ = std::fs::remove_file(backup_path());
        imp::restore_at_logon(false);
    }
}

#[cfg(not(windows))]
fn cmd(prog: &str, args: &[&str]) -> std::io::Result<String> {
    let out = std::process::Command::new(prog).args(args).output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!("{prog} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim())));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Addresses that never go through the proxy.
#[cfg(not(windows))]
const BYPASS: &[&str] = &["localhost", "127.0.0.1", "::1", "*.local", "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "169.254.0.0/16"];

#[cfg(target_os = "macos")]
mod mac {
    use super::cmd;
    use serde_json::{json, Value};

    /// Enabled network services (Wi-Fi, Ethernet, ...); "*" marks disabled ones.
    pub fn services() -> Vec<String> {
        cmd("networksetup", &["-listallnetworkservices"])
            .map(|t| t.lines().skip(1).filter(|l| !l.trim().is_empty() && !l.starts_with('*')).map(|l| l.trim().to_string()).collect())
            .unwrap_or_default()
    }

    /// "Enabled: Yes / Server: x / Port: n" of one kind (web, secureweb, socksfirewall).
    fn get(svc: &str, kind: &str) -> Value {
        let t = cmd("networksetup", &[&format!("-get{kind}proxy"), svc]).unwrap_or_default();
        let field = |k: &str| t.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim().to_string()).unwrap_or_default();
        json!({ "on": field("Enabled:") == "Yes", "server": field("Server:"), "port": field("Port:") })
    }

    pub fn save() -> Value {
        let list: Vec<Value> = services()
            .iter()
            .map(|s| json!({ "service": s, "web": get(s, "web"), "secureweb": get(s, "secureweb"), "socksfirewall": get(s, "socksfirewall") }))
            .collect();
        json!({ "mac": list })
    }

    pub fn set(port: u16) -> std::io::Result<()> {
        let p = port.to_string();
        let mut any = false;
        let mut last = None;
        for s in services() {
            let r = (|| {
                for kind in ["web", "secureweb", "socksfirewall"] {
                    cmd("networksetup", &[&format!("-set{kind}proxy"), &s, "127.0.0.1", &p])?;
                    cmd("networksetup", &[&format!("-set{kind}proxystate"), &s, "on"])?;
                }
                let mut args = vec!["-setproxybypassdomains", s.as_str()];
                args.extend(super::BYPASS);
                cmd("networksetup", &args).map(|_| ())
            })();
            match r {
                Ok(()) => any = true,
                Err(e) => last = Some(e),
            }
        }
        match (any, last) {
            (true, _) => Ok(()),
            (false, Some(e)) => Err(e),
            (false, None) => Err(std::io::Error::other("no network services")),
        }
    }

    pub fn restore(v: &Value) {
        for s in v["mac"].as_array().into_iter().flatten() {
            let svc = s["service"].as_str().unwrap_or("");
            for kind in ["web", "secureweb", "socksfirewall"] {
                let k = &s[kind];
                let (server, port) = (k["server"].as_str().unwrap_or(""), k["port"].as_str().unwrap_or(""));
                if k["on"].as_bool() == Some(true) && !server.is_empty() {
                    let _ = cmd("networksetup", &[&format!("-set{kind}proxy"), svc, server, port]);
                    let _ = cmd("networksetup", &[&format!("-set{kind}proxystate"), svc, "on"]);
                } else {
                    let _ = cmd("networksetup", &[&format!("-set{kind}proxystate"), svc, "off"]);
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::cmd;
    use serde_json::{json, Value};

    const KEYS: &[(&str, &str)] = &[
        ("org.gnome.system.proxy", "mode"),
        ("org.gnome.system.proxy", "ignore-hosts"),
        ("org.gnome.system.proxy.http", "host"),
        ("org.gnome.system.proxy.http", "port"),
        ("org.gnome.system.proxy.https", "host"),
        ("org.gnome.system.proxy.https", "port"),
        ("org.gnome.system.proxy.socks", "host"),
        ("org.gnome.system.proxy.socks", "port"),
    ];

    fn kwrite() -> Option<&'static str> {
        ["kwriteconfig6", "kwriteconfig5"].into_iter().find(|p| cmd("which", &[p]).is_ok())
    }
    fn kread(key: &str) -> String {
        let r = ["kreadconfig6", "kreadconfig5"].into_iter().find(|p| cmd("which", &[p]).is_ok());
        r.and_then(|r| cmd(r, &["--file", "kioslaverc", "--group", "Proxy Settings", "--key", key]).ok()).map(|s| s.trim().to_string()).unwrap_or_default()
    }
    fn kset(w: &str, key: &str, val: &str) {
        let _ = cmd(w, &["--file", "kioslaverc", "--group", "Proxy Settings", "--key", key, val]);
    }
    fn kreload() {
        let _ = cmd("dbus-send", &["--type=signal", "/KIO/Scheduler", "org.kde.KIO.Scheduler.reparseSlaveConfiguration", "string:"]);
    }

    pub fn save() -> Value {
        let gnome: Vec<Value> = KEYS
            .iter()
            .filter_map(|(schema, key)| cmd("gsettings", &["get", schema, key]).ok().map(|v| json!([schema, key, v.trim()])))
            .collect();
        let kde = kwrite().map(|_| json!({
            "ProxyType": kread("ProxyType"), "httpProxy": kread("httpProxy"), "httpsProxy": kread("httpsProxy"),
            "socksProxy": kread("socksProxy"), "NoProxyFor": kread("NoProxyFor"),
        }));
        json!({ "gnome": gnome, "kde": kde })
    }

    pub fn set(port: u16) -> std::io::Result<()> {
        let p = port.to_string();
        let mut ok = false;
        if cmd("gsettings", &["get", "org.gnome.system.proxy", "mode"]).is_ok() {
            for schema in ["org.gnome.system.proxy.http", "org.gnome.system.proxy.https", "org.gnome.system.proxy.socks"] {
                cmd("gsettings", &["set", schema, "host", "127.0.0.1"])?;
                cmd("gsettings", &["set", schema, "port", &p])?;
            }
            let ignore = format!("[{}]", super::BYPASS.iter().map(|h| format!("'{h}'")).collect::<Vec<_>>().join(", "));
            cmd("gsettings", &["set", "org.gnome.system.proxy", "ignore-hosts", &ignore])?;
            cmd("gsettings", &["set", "org.gnome.system.proxy", "mode", "'manual'"])?;
            ok = true;
        }
        if let Some(w) = kwrite() {
            kset(w, "httpProxy", &format!("http://127.0.0.1 {p}"));
            kset(w, "httpsProxy", &format!("http://127.0.0.1 {p}"));
            kset(w, "socksProxy", &format!("socks://127.0.0.1 {p}"));
            kset(w, "NoProxyFor", &super::BYPASS.join(","));
            kset(w, "ProxyType", "1");
            kreload();
            ok = true;
        }
        if ok {
            Ok(())
        } else {
            Err(std::io::Error::other("no GNOME or KDE proxy settings on this desktop"))
        }
    }

    pub fn restore(v: &Value) {
        for e in v["gnome"].as_array().into_iter().flatten() {
            if let (Some(schema), Some(key), Some(val)) = (e[0].as_str(), e[1].as_str(), e[2].as_str()) {
                let _ = cmd("gsettings", &["set", schema, key, val]);
            }
        }
        if let (Some(k), Some(w)) = (v["kde"].as_object(), kwrite()) {
            for (key, val) in k {
                kset(w, key, val.as_str().unwrap_or(""));
            }
            kreload();
        }
    }
}

#[cfg(not(windows))]
pub fn enable(port: u16) -> std::io::Result<()> {
    if !backup_path().exists() {
        #[cfg(target_os = "macos")]
        let saved = mac::save();
        #[cfg(target_os = "linux")]
        let saved = linux::save();
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let saved = serde_json::Value::Null;
        std::fs::write(backup_path(), saved.to_string())?;
        crate::state::give_back(&backup_path());
    }
    #[cfg(target_os = "macos")]
    return mac::set(port);
    #[cfg(target_os = "linux")]
    return linux::set(port);
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = port;
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "system proxy: not supported on this OS"))
    }
}

/// Puts back what was there before Kelp. Safe to call any time.
#[cfg(not(windows))]
pub fn restore() {
    let Ok(t) = std::fs::read_to_string(backup_path()) else { return };
    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
    #[cfg(target_os = "macos")]
    mac::restore(&v);
    #[cfg(target_os = "linux")]
    linux::restore(&v);
    let _ = v;
    let _ = std::fs::remove_file(backup_path());
}
