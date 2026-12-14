//! "Start with the computer": the Run key on Windows, a launch agent on macOS, an autostart entry on
//! Linux desktops. The system's own record is the setting, nothing is kept in state.json.

/// This program with the argument that starts it in the tray.
fn exe() -> Option<String> {
    std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
mod imp {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn get() -> bool {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(RUN).and_then(|k| k.get_value::<String, _>("Kelp")).is_ok()
    }
    pub fn set(on: bool) -> std::io::Result<()> {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
        if !on {
            return k.delete_value("Kelp");
        }
        let exe = super::exe().ok_or_else(|| std::io::Error::other("no path to the program"))?;
        k.set_value("Kelp", &format!("\"{exe}\" --tray"))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    fn file() -> Option<PathBuf> {
        let home = crate::state::home()?;
        Some(if cfg!(target_os = "macos") {
            home.join("Library/LaunchAgents/app.kelp.desktop.plist")
        } else {
            std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config")).join("autostart/kelp.desktop")
        })
    }
    fn text(exe: &str) -> String {
        if cfg!(target_os = "macos") {
            let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\"><dict>\n  <key>Label</key><string>app.kelp.desktop</string>\n\
                 \x20 <key>ProgramArguments</key><array><string>{exe}</string><string>--tray</string></array>\n  <key>RunAtLoad</key><true/>\n</dict></plist>\n"
            )
        } else {
            format!("[Desktop Entry]\nType=Application\nName=Kelp\nExec=\"{}\" --tray\nX-GNOME-Autostart-enabled=true\n", exe.replace('"', "\\\""))
        }
    }
    pub fn get() -> bool {
        file().is_some_and(|f| f.exists())
    }
    pub fn set(on: bool) -> std::io::Result<()> {
        let f = file().ok_or_else(|| std::io::Error::other("no home folder"))?;
        if !on {
            return std::fs::remove_file(f);
        }
        let exe = super::exe().ok_or_else(|| std::io::Error::other("no path to the program"))?;
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&f, text(&exe))?;
        crate::state::give_back(&f);
        Ok(())
    }
}

pub use imp::{get, set};
