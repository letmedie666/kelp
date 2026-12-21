//! olcRTC on a computer: the engine (olcrtc.exe, Go, next to Kelp) joins the call room and opens a
//! SOCKS5 port on 127.0.0.1 with a fresh random login; the core then uses that port as its server.
//!
//! Link: olcrtc://<provider>?<transport>[<k=v&...>]@<room>#<64 hex key>$<label>

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct OlcLink {
    pub provider: String,
    pub transport: String,
    pub room: String,
    pub key: String,
    pub label: String,
}

pub fn parse(link: &str) -> Option<OlcLink> {
    let rest = link.strip_prefix("olcrtc://").or_else(|| link.strip_prefix("OLCRTC://"))?;
    let q = rest.find('?').filter(|&i| i > 0)?;
    let provider = &rest[..q];
    let at = q + rest[q..].find('@')?;
    let transport = rest[q + 1..at].split('<').next().unwrap_or("");
    let hash = rest.rfind('#').filter(|&h| h > at)?;
    let room = &rest[at + 1..hash];
    let (key, label) = match rest[hash + 1..].split_once('$') {
        Some((k, l)) => (k, kelp_core::util::percent_decode(l)),
        None => (&rest[hash + 1..], String::new()),
    };
    if provider.trim().is_empty() || room.trim().is_empty() || key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(OlcLink {
        provider: provider.to_string(),
        transport: if transport.is_empty() { "datachannel".into() } else { transport.to_string() },
        room: room.to_string(),
        key: key.to_string(),
        label,
    })
}

pub fn provider_name(p: &str) -> &str {
    match p {
        "salutejazz" => "SaluteJazz",
        "telemost" => "Telemost",
        "jitsi" => "Jitsi",
        "wbstream" => "WB Stream",
        "vkcalls" => "VK Calls",
        "mtslink" => "MTS Link",
        "dion" => "Dion",
        "ktalk" => "Kontur Talk",
        "max" => "MAX",
        p => p,
    }
}

/// The engine is shipped next to Kelp.
fn engine_path() -> Option<PathBuf> {
    let name = if cfg!(windows) { "olcrtc.exe" } else { "olcrtc" };
    let p = std::env::current_exe().ok()?.parent()?.join(name);
    p.exists().then_some(p)
}

pub fn available() -> bool {
    engine_path().is_some()
}

/// A joined room; leaving it (drop) ends the engine.
pub struct Call {
    child: Child,
    pub port: u16,
    pub user: String,
    pub pass: String,
}

impl Drop for Call {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Call {
    /// The engine stopped on its own (the room ended for good, the key was refused...).
    pub fn ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

fn token() -> String {
    kelp_core::crypto::random::<12>().iter().map(|x| format!("{x:02x}")).collect()
}

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

/// YAML string: quoted, so a room or a key never turns into something else.
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Joins the room; returns once the engine has a session with the server. Blocking (up to [wait]).
/// Errors read "[rtc] ..." with the engine's last words.
pub fn join(link: &OlcLink, wait: Duration, cancelled: &dyn Fn() -> bool) -> Result<Call, String> {
    let exe = engine_path().ok_or_else(|| "[rtc] olcrtc.exe is missing next to Kelp.exe".to_string())?;
    let dir = crate::state::dir();
    let port = free_port().map_err(|e| format!("[rtc] {e}"))?;
    let (user, pass) = (token(), token());
    let yaml = format!(
        "mode: cnc\nauth:\n  provider: {}\nroom:\n  id: {}\ncrypto:\n  key: {}\nnet:\n  transport: {}\n  dns: \"1.1.1.1:53\"\nsocks:\n  host: \"127.0.0.1\"\n  port: {port}\n  user: {}\n  pass: {}\nudp:\n  enabled: true\n",
        q(&link.provider),
        q(&link.room),
        q(&link.key),
        q(&link.transport),
        q(&user),
        q(&pass),
    );
    // The room's key is in it: the file lives only until the engine has read it.
    let cfg = dir.join(format!("olc-{}.yaml", token()));
    std::fs::File::create(&cfg).and_then(|mut f| f.write_all(yaml.as_bytes())).map_err(|e| format!("[rtc] {e}"))?;
    let log_path = dir.join("olcrtc.log");
    let mut c = Command::new(exe);
    c.arg(&cfg).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let spawned = c.spawn();
    let mut child = match spawned {
        Ok(ch) => ch,
        Err(e) => {
            let _ = std::fs::remove_file(&cfg);
            return Err(format!("[rtc] {e}"));
        }
    };
    // Both streams go to one log; the line that says the session is open is the "ready".
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let log = std::sync::Arc::new(std::sync::Mutex::new(std::fs::File::create(&log_path).ok()));
    for s in [child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
        let (tx, log) = (tx.clone(), log.clone());
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(s).lines().map_while(Result::ok) {
                if let Some(f) = log.lock().unwrap().as_mut() {
                    let _ = writeln!(f, "{line}");
                }
                let _ = tx.send(line);
            }
        });
    }
    drop(tx);
    let mut call = Call { child, port, user, pass };
    let start = Instant::now();
    let mut last = String::new();
    let mut removed = false;
    loop {
        if !removed && start.elapsed() > Duration::from_secs(3) {
            let _ = std::fs::remove_file(&cfg);
            removed = true;
        }
        if cancelled() {
            let _ = std::fs::remove_file(&cfg);
            return Err("stopped".into());
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                if line.contains("session ") && line.contains(" opened") {
                    let _ = std::fs::remove_file(&cfg);
                    log::info!("rtc: in the room ({})", provider_name(&link.provider));
                    return Ok(call);
                }
                let l = line.to_lowercase();
                if l.contains("error") || l.contains("fail") || l.contains("refus") || l.contains("timeout") {
                    // the time the engine puts in front is not wanted
                    last = line.splitn(3, ' ').nth(2).unwrap_or(&line).to_string();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {}
        }
        if call.ended() {
            let _ = std::fs::remove_file(&cfg);
            return Err(format!("[rtc] {}", if last.is_empty() { "the engine stopped".into() } else { last }));
        }
        if start.elapsed() > wait {
            let _ = std::fs::remove_file(&cfg);
            return Err(format!("[rtc] {}", if last.is_empty() { "the room did not answer in time".to_string() } else { last }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_links() {
        let k = "a".repeat(64);
        let l = parse(&format!("olcrtc://salutejazz?datachannel@123:abc#{k}$BOURBON-RTC")).unwrap();
        assert_eq!((l.provider.as_str(), l.transport.as_str(), l.room.as_str(), l.label.as_str()), ("salutejazz", "datachannel", "123:abc", "BOURBON-RTC"));
        assert!(parse(&format!("olcrtc://jitsi?vp8channel<x=1>@https://h/r#{k}")).is_some_and(|l| l.transport == "vp8channel" && l.room == "https://h/r"));
        assert!(parse("olcrtc://salutejazz?datachannel@room#short").is_none());
        assert!(parse("vless://x").is_none());
    }

    /// A real room: KELP_OLC_LINK_FILE names a file with one olcrtc:// link; olcrtc.exe next to the test binary.
    #[test]
    #[ignore]
    fn joins_a_real_room() {
        let link = std::fs::read_to_string(std::env::var("KELP_OLC_LINK_FILE").unwrap()).unwrap();
        let l = parse(link.trim()).unwrap();
        let t = Instant::now();
        let c = join(&l, Duration::from_secs(60), &|| false).unwrap();
        eprintln!("joined in {:?}", t.elapsed());
        let out = Command::new("curl")
            .args(["-s", "-m", "30", "--socks5-hostname", &format!("127.0.0.1:{}", c.port), "--proxy-user", &format!("{}:{}", c.user, c.pass), "-o", "NUL", "-w", "%{http_code} %{speed_download}", "https://speed.cloudflare.com/__down?bytes=3000000"])
            .output()
            .unwrap();
        let r = String::from_utf8_lossy(&out.stdout).to_string();
        eprintln!("through the room: {r}");
        assert!(r.starts_with("200"), "{r}");
    }
}
