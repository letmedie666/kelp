use log::{Level, LevelFilter, Metadata, Record};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::Mutex;

static RECENT: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());
const KEEP: usize = 200;

struct L(Mutex<Level>);

impl log::Log for L {
    fn enabled(&self, m: &Metadata) -> bool {
        m.level() <= *self.0.lock().unwrap() && m.target().starts_with("kelp")
    }
    fn log(&self, r: &Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("[{}] {}", r.level(), r.args());
        let _ = writeln!(std::io::stderr(), "{line}");
        let mut q = RECENT.lock().unwrap();
        // collapse floods of the same message
        if q.back().map(|l| l == &line).unwrap_or(false) {
            return;
        }
        if q.len() >= KEEP {
            q.pop_front();
        }
        q.push_back(line);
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
    RECENT.lock().unwrap().iter().cloned().collect()
}
