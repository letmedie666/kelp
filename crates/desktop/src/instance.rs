//! One Kelp at a time. Two would fight over the system proxy and the local port, so a second start
//! only brings up the window of the first. They talk over a loopback port written next to the settings.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Word {
    /// Somebody started Kelp again: show the window.
    Show,
    /// A new Kelp takes over (the same one with administrator rights).
    Quit,
}

pub struct Instance {
    listener: TcpListener,
    token: String,
}

fn file() -> PathBuf {
    crate::state::dir().join("instance")
}

/// Tells the Kelp that is running, if one is. False: nobody is there (a crash left the file behind).
fn say(port: u16, token: &str, word: &str) -> bool {
    let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut s) = TcpStream::connect_timeout(&to, Duration::from_millis(400)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
    let mut answer = [0u8; 4];
    s.write_all(format!("{token} {word}\n").as_bytes()).is_ok() && s.read_exact(&mut answer).is_ok() && &answer == b"kelp"
}

/// None: another Kelp is running and has been told to show itself. `replace`: it is told to quit.
pub fn claim(replace: bool) -> Option<Instance> {
    let told = std::fs::read_to_string(file()).ok().and_then(|t| {
        let (port, token) = t.trim().split_once(' ')?;
        let port: u16 = port.parse().ok()?;
        say(port, token, if replace { "quit" } else { "show" }).then_some(port)
    });
    if let Some(port) = told {
        if !replace {
            return None;
        }
        // it puts the proxy back and closes
        for _ in 0..50 {
            std::thread::sleep(Duration::from_millis(100));
            if TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), Duration::from_millis(100)).is_err() {
                break;
            }
        }
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let token = crate::state::new_id();
    let port = listener.local_addr().ok()?.port();
    let _ = std::fs::write(file(), format!("{port} {token}"));
    crate::state::give_back(&file());
    Some(Instance { listener, token })
}

impl Instance {
    /// Calls `heard` for every word, on a thread of its own.
    pub fn listen(self, heard: impl Fn(Word) + Send + 'static) {
        std::thread::spawn(move || {
            for s in self.listener.incoming().flatten() {
                let _ = s.set_read_timeout(Some(Duration::from_millis(800)));
                let mut line = String::new();
                if BufReader::new((&s).take(200)).read_line(&mut line).is_err() {
                    continue;
                }
                let word = match line.trim().split_once(' ') {
                    Some((t, "show")) if t == self.token => Word::Show,
                    Some((t, "quit")) if t == self.token => Word::Quit,
                    _ => continue,
                };
                let _ = (&s).write_all(b"kelp");
                heard(word);
            }
        });
    }
}

pub fn forget() {
    let _ = std::fs::remove_file(file());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words_reach_the_first() {
        let i = Instance { listener: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(), token: "abc".into() };
        let port = i.listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        i.listen(move |w| tx.send(w).unwrap());
        assert!(say(port, "abc", "show"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Word::Show);
        assert!(!say(port, "wrong", "quit"), "only those who can read the settings are heard");
        assert!(say(port, "abc", "quit"));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), Word::Quit);
    }
}
