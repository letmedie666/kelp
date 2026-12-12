//! Windows system proxy (WinINet). The previous settings are saved to disk before
//! changing anything, so a crash is undone on the next start.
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
    }
}

#[cfg(not(windows))]
pub fn enable(_port: u16) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "system proxy: not supported on this OS yet"))
}

#[cfg(not(windows))]
pub fn restore() {}
