use log::{Level, LevelFilter, Metadata, Record};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

/// (text without the time, times it came in a row, the time)
static RECENT: Mutex<VecDeque<(String, u32, String)>> = Mutex::new(VecDeque::new());
const KEEP: usize = 400;
/// Where lines also go on a computer, so a failure can be read after the fact.
static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// Also writes every line to [path]; a file over 1 MB starts again.
pub fn set_file(path: &std::path::Path) {
    let big = std::fs::metadata(path).map(|m| m.len() > 1 << 20).unwrap_or(false);
    let f = std::fs::OpenOptions::new().create(true).append(!big).write(true).truncate(big).open(path);
    if let Ok(mut f) = f {
        let _ = writeln!(f, "---- {} start", clock());
        *FILE.lock().unwrap() = Some(f);
    }
}

/// "15:02:11" where the device is.
pub fn clock() -> String {
    let (h, m, s) = crate::sys::local_time(std::time::SystemTime::now());
    format!("{h:02}:{m:02}:{s:02}")
}

struct L(Mutex<Level>);

impl log::Log for L {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= *self.0.lock().unwrap() && m.target().starts_with("kelp")
    }
    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        // the usual level needs no label
        let line = match r.level() {
            Level::Info => r.args().to_string(),
            l => format!("{l}: {}", r.args()),
        };
        let time = clock();
        let _ = writeln!(std::io::stderr(), "{time} {line}");
        if let Some(f) = FILE.lock().unwrap().as_mut() {
            let _ = writeln!(f, "{time} {line}");
        }
        let mut q = RECENT.lock().unwrap();
        // a flood of one message is one line with a count
        if let Some(last) = q.back_mut().filter(|l| l.0 == line) {
            last.1 += 1;
            last.2 = time;
            return;
        }
        if q.len() >= KEEP {
            q.pop_front();
        }
        q.push_back((line, 1, time));
    }
    fn flush(&self) {}
}

static LOGGER: L = L(Mutex::new(Level::Info));

fn parse(level: &str) -> Level {
    match level {
        "error" => Level::Error,
        "warn" => Level::Warn,
        "debug" => Level::Debug,
        "trace" => Level::Trace,
        _ => Level::Info,
    }
}

/// Safe to call more than once (the level is updated).
pub fn init(level: &str) {
    *LOGGER.0.lock().unwrap() = parse(level);
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(LevelFilter::Trace);
    }
}

pub fn recent() -> Vec<String> {
    RECENT.lock().unwrap().iter().map(|(l, n, t)| if *n > 1 { format!("{t} {l} (×{n})") } else { format!("{t} {l}") }).collect()
}
