#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! Kelp for the desktop: Slint UI over kelp-core.
mod autostart;
mod instance;
mod olc;
mod state;
mod sysproxy;

use kelp_core::stats;
use state::{Mode, Saved, SubInfo};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

slint::include_modules!();

#[derive(Clone, PartialEq)]
enum VState {
    Off,
    Connecting,
    On(Instant),
    Failed(String),
}

/// One connection with its own runtime: a stop ends every task of it (open browser connections,
/// WireGuard and Hysteria 2 drivers, keepalives) instead of leaving them on the old server.
struct Session {
    id: u64,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    rt: tokio::runtime::Runtime,
}

impl Session {
    /// Ends it in the background (never from inside its own runtime); returns when it is gone.
    fn end(mut self) -> std::thread::JoinHandle<()> {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        std::thread::spawn(move || self.rt.shutdown_timeout(Duration::from_secs(2)))
    }
}

/// Themes: deep, surface, line, text, muted, accent, error.
const THEMES: [(&str, [u32; 7]); 2] = [
    ("kelp", [0x0D1F1B, 0x15302A, 0x244640, 0xE4EEE8, 0x8FAA9F, 0xA3C46C, 0xF0806E]),
    ("rust", [0x16110E, 0x231B17, 0x3D3029, 0xF3ECE7, 0xAC9D93, 0xF74C00, 0xF0506E]),
];
/// Accent choices; the first two are the themes' own.
const ACCENTS: [u32; 6] = [0xA3C46C, 0xF74C00, 0x5AA9E6, 0xA78BFA, 0xF472B6, 0xF5B83D];

const DNS: &[(&str, &str, &str)] = &[
    ("1.1.1.1", "Cloudflare", "Cloudflare"),
    ("8.8.8.8", "Google", "Google"),
    ("9.9.9.9", "Quad9", "Quad9"),
    ("94.140.14.14", "AdGuard, blocks ads", "AdGuard, без рекламы"),
];

struct App {
    saved: Mutex<Saved>,
    /// App work: subscriptions, server tests, the free plan.
    rt: tokio::runtime::Runtime,
    session: Mutex<Option<Session>>,
    next_session: AtomicU64,
    state: Mutex<VState>,
    expanded: Mutex<HashSet<String>>,
    /// Profiles being refreshed, and why the last refresh failed.
    busy: Mutex<HashSet<String>>,
    errors: Mutex<HashMap<String, String>>,
    /// Server test results: link -> ms (-1 no answer, -2 testing).
    pings: Mutex<HashMap<String, i64>>,
    testing: AtomicBool,
    claiming: AtomicBool,
    claim_error: Mutex<String>,
    /// "Connect" was pressed before there was anything to connect to: connect as soon as there is.
    eager: AtomicBool,
    /// After "Remove the limit": subscriptions are checked often, so the payment shows up soon.
    watch_payment_until: Mutex<Option<Instant>>,
    ui: slint::Weak<AppWindow>,
    tray: Mutex<Option<slint::Weak<Tray>>>,
    ru: bool,
    last: Mutex<(u64, u64, Instant)>,
    /// Round trip to the server while connected, ms (0 = not measured yet).
    ping: AtomicI64,
    /// The local proxy's port in this session: the usual one, or a free one if that is taken.
    port: AtomicU64,
    /// The server in use and the way through it.
    live: Mutex<Option<Live>>,
}

#[derive(Clone)]
struct Live {
    session: u64,
    link: String,
    rt: tokio::runtime::Handle,
    via: Arc<dyn kelp_core::outbound::Outbound>,
}

fn system_is_russian() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: plain query, no arguments.
        let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        lang & 0x3ff == 0x19
    }
    #[cfg(not(windows))]
    {
        // macOS gives programs started from Finder no LANG at all
        sys_locale::get_locale().is_some_and(|l| l.to_ascii_lowercase().starts_with("ru"))
    }
}

fn is_admin() -> bool {
    #[cfg(windows)]
    {
        // SAFETY: no arguments.
        unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
    }
    #[cfg(unix)]
    {
        // SAFETY: no arguments, cannot fail.
        unsafe { libc::geteuid() == 0 }
    }
}

fn color(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// Literal IPv4 or IPv6 only: a typo must not break the next connection.
fn valid_dns(v: &str) -> bool {
    v.parse::<std::net::IpAddr>().is_ok()
}

/// Days since 1970 -> (year, month 1..12, day).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl App {
    fn tr<'a>(&self, en: &'a str, ru: &'a str) -> &'a str {
        if self.ru {
            ru
        } else {
            en
        }
    }

    /// A number with its decimal mark: "1.2", in Russian "1,2".
    fn num(&self, v: f64, digits: usize) -> String {
        let s = format!("{v:.digits$}");
        if self.ru { s.replace('.', ",") } else { s }
    }

    fn mbit(&self, bps: f64) -> String {
        let (v, u) = if bps >= 1e6 { (bps / 1e6, self.tr("Mbit/s", "Мбит/с")) } else { (bps / 1e3, self.tr("kbit/s", "кбит/с")) };
        format!("{} {u}", self.num(v, (1e6..10e6).contains(&bps) as usize))
    }

    fn bytes(&self, b: u64) -> String {
        let f = b as f64;
        let (v, digits, unit) = if f >= 1099511627776.0 {
            (f / 1099511627776.0, 2, self.tr("TB", "ТБ"))
        } else if f >= 1073741824.0 {
            (f / 1073741824.0, 2, self.tr("GB", "ГБ"))
        } else if f >= 1048576.0 {
            (f / 1048576.0, 1, self.tr("MB", "МБ"))
        } else {
            (f / 1024.0, 0, self.tr("KB", "КБ"))
        };
        format!("{} {unit}", self.num(v, digits))
    }

    /// "10 GB" rather than "10.00 GB".
    fn whole_bytes(&self, b: u64) -> String {
        let s = self.bytes(b);
        let Some((num, unit)) = s.split_once(' ') else { return s };
        let num = if num.contains(['.', ',']) { num.trim_end_matches('0').trim_end_matches(['.', ',']) } else { num };
        format!("{num} {unit}")
    }

    /// "31 December" / "31 декабря", the year too when it is not this one.
    fn day(&self, unix: u64) -> String {
        const EN: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
        const RU: [&str; 12] = ["января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря"];
        let (y, m, d) = civil(unix as i64 / 86_400);
        let (this_year, _, _) = civil(state::now() as i64 / 86_400);
        let month = if self.ru { RU[m as usize - 1] } else { EN[m as usize - 1] };
        if y == this_year {
            format!("{d} {month}")
        } else {
            format!("{d} {month} {y}")
        }
    }

    /// Time for today, the day for anything older.
    fn updated_at(&self, unix: u64) -> String {
        let local = |t: u64| t as i64 + kelp_core::sys::utc_offset(t as i64);
        if local(unix) / 86_400 == local(state::now()) / 86_400 {
            let s = local(unix).rem_euclid(86_400);
            format!("{} {:02}:{:02}", self.tr("at", "в"), s / 3600, s / 60 % 60)
        } else {
            self.day(unix)
        }
    }

    /// "1 server", "2 servers" in the form that fits the number.
    fn servers(&self, n: usize) -> String {
        if !self.ru {
            return format!("{n} server{}", if n == 1 { "" } else { "s" });
        }
        let word = match (n % 10, n % 100) {
            (1, t) if t != 11 => "сервер",
            (2..=4, t) if !(12..=14).contains(&t) => "сервера",
            _ => "серверов",
        };
        format!("{n} {word}")
    }

    /// What went wrong, in words that say what to do. The engine names the cause in brackets: "... [timeout]: ...".
    fn explain(&self, e: &str) -> String {
        if e.starts_with("no connection") {
            return self.tr("The server stopped answering, so the VPN was turned off. The internet works directly now.", "Сервер перестал отвечать, поэтому VPN отключён. Интернет сейчас работает напрямую.").into();
        }
        let cause = e.split_once('[').and_then(|(_, r)| r.split_once(']')).map_or("", |(c, _)| c);
        match cause {
            "offline" => self.tr("There is no internet right now.", "Сейчас нет интернета."),
            "keys" => self.tr("The server did not accept the key. Update the subscription in Profiles.", "Сервер не принял ключ. Обновите подписку в профилях."),
            "dns" => self.tr("The server's address was not found. Check your internet.", "Не нашёл адрес сервера. Проверьте интернет."),
            "timeout" => self.tr("The server does not answer. Check your internet or pick another server.", "Сервер не отвечает. Проверьте интернет или выберите другой сервер."),
            "refused" => self.tr("The server refused the connection. Pick another one.", "Сервер отказал в подключении. Выберите другой."),
            "certificate" => self.tr("The server's certificate is not valid. Pick another server.", "Сертификат сервера недействителен. Выберите другой сервер."),
            "tun" => self.tr("Kelp could not pass traffic through the whole computer: another VPN or a network filter on this computer seems to stop it, so Kelp put everything back. Try the system proxy in Settings.", "Не получилось пустить трафик всего компьютера через VPN: похоже, его перехватывает другой VPN или сетевой фильтр на этом компьютере, поэтому Kelp всё вернул как было. Попробуйте системный прокси в настройках."),
            "rtc" => self.tr("Could not get into the call room. The call service may be down right now: try again later or pick another server.", "Не получилось войти в комнату звонка. Возможно, сервис звонков сейчас не работает: попробуйте позже или выберите другой сервер."),
            "closed" | "tls" => self.tr("The connection was cut. This network may block the protocol: try another server.", "Соединение оборвалось. Возможно, сеть блокирует этот протокол: попробуйте другой сервер."),
            _ => return format!("{} {e}", self.tr("Could not connect:", "Не удалось подключиться:")),
        }
        .into()
    }

    /// Why the plan does not work any more; None while it does.
    fn plan_problem(&self, i: &SubInfo) -> Option<String> {
        if i.expired() {
            Some(format!("{} {}", self.tr("The subscription ended on", "Подписка закончилась"), self.day(i.expire)))
        } else if i.out_of_traffic() && i.renews() && i.expire > 0 {
            Some(format!("{} {}", self.tr("No traffic left. Renews on", "Трафик закончился. Обновится"), self.day(i.expire)))
        } else if i.out_of_traffic() {
            Some(self.tr("No traffic left on this plan", "Трафик по тарифу закончился").into())
        } else {
            None
        }
    }

    fn plan_card(&self, i: &SubInfo) -> PlanInfo {
        let soon = !i.renews() && i.expire > 0 && i.expire.saturating_sub(state::now()) < 3 * 86_400;
        PlanInfo {
            show: i.total > 0 || i.expire > 0,
            has_traffic: i.total > 0,
            left_text: format!("{} {} {}", self.whole_bytes(i.left()), self.tr("of", "из"), self.whole_bytes(i.total)).into(),
            fraction: if i.total > 0 { (i.left() as f32 / i.total as f32).clamp(0.0, 1.0) } else { 0.0 },
            traffic_alert: i.out_of_traffic(),
            has_date: i.expire > 0,
            date_title: if i.renews() {
                self.tr("Renews", "Обновится")
            } else if i.expired() {
                self.tr("Ended", "Закончилась")
            } else {
                self.tr("Valid until", "Действует до")
            }
            .into(),
            date: self.day(i.expire).into(),
            date_alert: soon || i.expired(),
        }
    }

    fn apply_theme(&self, ui: &AppWindow, s: &state::Settings) {
        let themes: Vec<ThemeItem> = THEMES
            .iter()
            .map(|(id, c)| {
                let own = s.theme == *id && s.accent != 0;
                ThemeItem { name: if *id == "rust" { "Rust" } else { "Kelp" }.into(), deep: color(c[0]), text: color(c[3]), muted: color(c[4]), accent: color(if own { s.accent } else { c[5] }) }
            })
            .collect();
        ui.set_themes(std::rc::Rc::new(slint::VecModel::from(themes)).into());
        let t = THEMES.iter().find(|t| t.0 == s.theme).unwrap_or(&THEMES[0]).1;
        let p = ui.global::<Pal>();
        p.set_deep(color(t[0]));
        p.set_surface(color(t[1]));
        p.set_line(color(t[2]));
        p.set_text(color(t[3]));
        p.set_muted(color(t[4]));
        let accent = if s.accent != 0 { s.accent } else { t[5] };
        p.set_kelp(color(accent));
        p.set_error(color(t[6]));
        ui.set_theme(if s.theme == "rust" { 1 } else { 0 });
        #[cfg(windows)]
        {
            use slint::winit_030::{winit::platform::windows::WindowExtWindows, WinitWindowAccessor};
            ui.window().with_winit_window(|w| w.set_title_background_color(Some(title_color(&s.theme))));
        }
        ui.set_accents(std::rc::Rc::new(slint::VecModel::from(ACCENTS.iter().map(|c| color(*c)).collect::<Vec<_>>())).into());
        ui.set_accent_selected(ACCENTS.iter().position(|c| *c == accent).map_or(-1, |i| i as i32));
    }

    /// Pushes saved data (profiles, selection, settings, test results) into the UI.
    fn refresh(self: &Arc<Self>) {
        let me = self.clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let s = me.saved.lock().unwrap();
            let cur = s.current();
            match &cur {
                Some((pi, srv)) => {
                    ui.set_server_name(srv.name.clone().into());
                    let profile = &s.profiles[*pi].name;
                    ui.set_server_info(if profile.is_empty() { srv.protocol.clone() } else { profile.clone() }.into());
                }
                None => {
                    ui.set_server_name("".into());
                    ui.set_server_info("".into());
                }
            }
            let exp = me.expanded.lock().unwrap();
            let busy = me.busy.lock().unwrap();
            let errors = me.errors.lock().unwrap();
            let pings = me.pings.lock().unwrap();
            let items: Vec<ProfileItem> = s
                .profiles
                .iter()
                .enumerate()
                .map(|(pi, p)| {
                    let list = state::servers(p);
                    let n = list.len();
                    let count = me.servers(n);
                    let info = if busy.contains(&p.id) {
                        me.tr("Updating…", "Обновляю…").to_string()
                    } else if p.url.is_empty() {
                        format!("{count}, {}", me.tr("own links", "свои ссылки"))
                    } else if p.updated > 0 {
                        format!("{count}, {} {}", me.tr("updated", "обновлено"), me.updated_at(p.updated))
                    } else {
                        count
                    };
                    // Only trouble belongs in the list; the plan itself is on the edit screen.
                    let problem = me.plan_problem(&p.info).or_else(|| if busy.contains(&p.id) { None } else { errors.get(&p.id).cloned() }).unwrap_or_default();
                    let servers: Vec<ServerItem> = list
                        .iter()
                        .enumerate()
                        .map(|(i, sv)| {
                            let (ping, tone) = match pings.get(&sv.link) {
                                None | Some(-3) => (String::new(), 0),
                                Some(-2) => ("…".to_string(), 0),
                                Some(ms) if *ms < 0 => (me.tr("No answer", "Нет ответа").to_string(), 3),
                                Some(ms) => (format!("{ms} {}", me.tr("ms", "мс")), if *ms < 300 { 1 } else if *ms < 800 { 2 } else { 3 }),
                            };
                            ServerItem {
                                name: sv.name.clone().into(),
                                protocol: sv.protocol.clone().into(),
                                selected: cur.as_ref().is_some_and(|(cpi, c)| *cpi == pi && c.link == sv.link),
                                index: i as i32,
                                ping: ping.into(),
                                ping_tone: tone,
                            }
                        })
                        .collect();
                    let locked: Vec<LockedItem> = p.info.locked.iter().map(|l| LockedItem { name: l.name.clone().into(), protocol: l.protocol.clone().into() }).collect();
                    ProfileItem {
                        id: p.id.clone().into(),
                        name: if p.name.trim().is_empty() { me.tr("Untitled", "Без названия").into() } else { p.name.clone().into() },
                        info: info.into(),
                        problem: problem.into(),
                        expanded: exp.contains(&p.id),
                        servers: std::rc::Rc::new(slint::VecModel::from(servers)).into(),
                        locked: std::rc::Rc::new(slint::VecModel::from(locked)).into(),
                        buy: p.info.buy.clone().into(),
                    }
                })
                .collect();
            ui.set_profiles(std::rc::Rc::new(slint::VecModel::from(items)).into());
            ui.set_testing(me.testing.load(Relaxed));
            ui.set_claiming(me.claiming.load(Relaxed));
            ui.set_claim_error(me.claim_error.lock().unwrap().clone().into());
            ui.set_ru_direct(s.settings.ru_direct);
            ui.set_auto_update(s.settings.auto_update);
            ui.set_autostart(autostart::get());
            ui.set_update(if state::newer(&s.latest, env!("CARGO_PKG_VERSION")) { s.latest.clone().into() } else { "".into() });
            ui.set_mode(if s.settings.mode == Mode::Tun { 1 } else { 0 });
            ui.set_dns_label(me.dns_label(&s.settings.dns).into());
            let dns_items: Vec<DnsItem> = DNS
                .iter()
                .map(|d| DnsItem { ip: d.0.into(), name: me.tr(d.1, d.2).into(), selected: d.0 == s.settings.dns })
                .collect();
            ui.set_dns_items(std::rc::Rc::new(slint::VecModel::from(dns_items)).into());
            let custom = !DNS.iter().any(|d| d.0 == s.settings.dns);
            ui.set_dns_custom_used(custom && ui.get_dns_custom().trim() == s.settings.dns);
            let port = match me.port.load(Relaxed) {
                0 => s.settings.port as u64,
                p => p,
            };
            ui.set_port_text(if s.settings.mode == Mode::Proxy { format!("SOCKS5/HTTP 127.0.0.1:{port}").into() } else { "".into() });
            me.apply_theme(&ui, &s.settings);
            // the plan problem shows under the button while not connected
            drop(s);
            me.tick();
        });
    }

    fn dns_label(&self, ip: &str) -> String {
        DNS.iter().find(|d| d.0 == ip).map(|d| self.tr(d.1, d.2).split(',').next().unwrap_or("").to_string()).unwrap_or_else(|| ip.to_string())
    }

    fn set_state(self: &Arc<Self>, st: VState) {
        match &st {
            VState::Off => log::info!("state: off"),
            VState::Connecting => log::info!("state: connecting"),
            VState::On(_) => log::info!("state: connected"),
            VState::Failed(e) => log::warn!("state: failed: {e}"),
        }
        let active = matches!(st, VState::On(_) | VState::Connecting);
        let word = match st {
            VState::On(_) => self.tr("connected", "подключено"),
            VState::Connecting => self.tr("connecting", "подключаю"),
            _ => self.tr("not connected", "не подключено"),
        };
        *self.state.lock().unwrap() = st;
        if let Some(tray) = self.tray.lock().unwrap().as_ref() {
            let _ = tray.upgrade_in_event_loop(move |t| {
                t.set_active(active);
                t.set_status(word.into());
            });
        }
        self.tick();
    }

    fn active(&self) -> bool {
        matches!(*self.state.lock().unwrap(), VState::On(_) | VState::Connecting)
    }

    /// Status, fill, speed, totals: called by the UI timer and on state changes.
    fn tick(self: &Arc<Self>) {
        let st = self.state.lock().unwrap().clone();
        let me = self.clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let stage = stats::STAGE.load(Relaxed) as i32;
            let eager = me.eager.load(Relaxed) && me.claiming.load(Relaxed);
            let (title, sub, fill, code) = match &st {
                VState::Off | VState::Failed(_) if eager => (me.tr("Connecting…", "Подключаю…").to_string(), me.tr("Click to cancel", "Нажмите, чтобы отменить").to_string(), 0.1, 1),
                VState::Off => (me.tr("Not connected", "Не подключено").to_string(), me.tr("Click to connect", "Нажмите, чтобы подключиться").to_string(), 0.0, 0),
                VState::Failed(_) => (me.tr("Not connected", "Не подключено").to_string(), me.tr("Click to connect", "Нажмите, чтобы подключиться").to_string(), 0.0, 3),
                VState::Connecting => {
                    let t = match stage {
                        s if s >= 85 => me.tr("Starting the tunnel", "Запускаю туннель"),
                        s if s >= 60 => me.tr("Checking the server", "Проверяю сервер"),
                        s if s >= 35 => me.tr("Setting up encryption", "Устанавливаю шифрование"),
                        _ => me.tr("Reaching the server", "Соединяюсь с сервером"),
                    };
                    (t.to_string(), me.tr("Click to cancel", "Нажмите, чтобы отменить").to_string(), stage.clamp(10, 90) as f32 / 100.0, 1)
                }
                VState::On(since) => {
                    let s = since.elapsed().as_secs();
                    let ping = me.ping.load(Relaxed);
                    let mut sub = format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60);
                    if ping > 0 {
                        sub += &format!("  ·  {} {}", ping, me.tr("ms", "мс"));
                    }
                    (me.tr("Connected", "Подключено").to_string(), sub, 1.0, 2)
                }
            };
            ui.set_vpn_state(code);
            ui.set_status_title(title.into());
            ui.set_status_sub(sub.into());
            ui.set_fill(fill);
            // the plan's own trouble first (it explains a failure too), then the connection error
            let plan = {
                let s = me.saved.lock().unwrap();
                match s.current() {
                    Some((pi, _)) => me.plan_problem(&s.profiles[pi].info),
                    None => Some(me.claim_error.lock().unwrap().clone()).filter(|e| !e.is_empty() && !me.claiming.load(Relaxed)),
                }
            };
            ui.set_problem_text(match (&st, plan) {
                (VState::On(_), _) => "".into(),
                (VState::Connecting, _) => "".into(),
                (_, Some(p)) => p.into(),
                (VState::Failed(e), None) => e.clone().into(),
                _ => "".into(),
            });
            if let VState::On(_) = st {
                let (up, down) = (stats::UP.load(Relaxed), stats::DOWN.load(Relaxed));
                let mut last = me.last.lock().unwrap();
                let dt = last.2.elapsed().as_secs_f64();
                if dt >= 0.9 {
                    let ds = (down.saturating_sub(last.1)) as f64 * 8.0 / dt;
                    let us = (up.saturating_sub(last.0)) as f64 * 8.0 / dt;
                    ui.set_down_speed(me.mbit(ds).into());
                    ui.set_up_speed(me.mbit(us).into());
                    ui.set_down_total(format!("{} {}", me.tr("received", "скачано"), me.bytes(down)).into());
                    ui.set_up_total(format!("{} {}", me.tr("sent", "отдано"), me.bytes(up)).into());
                    *last = (up, down, Instant::now());
                }
            }
        });
    }

    fn connect_clicked(self: &Arc<Self>) {
        let st = self.state.lock().unwrap().clone();
        match st {
            VState::On(_) | VState::Connecting => {
                self.want(false);
                self.disconnect()
            }
            _ if self.claiming.load(Relaxed) && self.eager.swap(false, Relaxed) => self.tick(), // changed their mind
            _ if self.waits_for_plan() => {
                self.eager.store(true, Relaxed);
                self.claim_free(); // on its way already, or the last try failed
                self.tick();
            }
            _ => {
                self.want(true);
                self.connect()
            }
        }
    }

    /// Nothing added yet, and the free plan was not taken.
    fn waits_for_plan(&self) -> bool {
        let s = self.saved.lock().unwrap();
        s.profiles.is_empty() && !s.free_taken
    }

    /// Remembers whether the VPN should be on: started with the computer, Kelp goes on from there.
    fn want(&self, on: bool) {
        let mut s = self.saved.lock().unwrap();
        if s.wanted != on {
            s.wanted = on;
            s.save();
        }
    }

    /// Takes the running session out (system proxy restored at the same moment, so a session
    /// that is just starting cannot switch it back on afterwards).
    fn take_session(&self) -> Option<Session> {
        let mut g = self.session.lock().unwrap();
        let s = g.take();
        if s.is_some() {
            sysproxy::restore();
        }
        s
    }

    fn disconnect(self: &Arc<Self>) {
        if let Some(s) = self.take_session() {
            s.end();
        }
        self.set_state(VState::Off);
    }

    /// Stops the session and starts again once it is gone (its port and TUN are free).
    fn reconnect(self: &Arc<Self>) {
        let old = self.take_session();
        self.set_state(VState::Connecting);
        let me = self.clone();
        std::thread::spawn(move || {
            if let Some(s) = old {
                let _ = s.end().join();
            }
            me.connect();
        });
    }

    fn connect(self: &Arc<Self>) {
        let (server, settings) = {
            let s = self.saved.lock().unwrap();
            (s.current().map(|c| c.1), s.settings.clone())
        };
        let Some(server) = server else {
            self.set_state(VState::Off);
            let _ = self.ui.upgrade_in_event_loop(move |ui| ui.set_tab(1));
            return;
        };
        if settings.mode == Mode::Tun && !is_admin() {
            // Windows asks, and Kelp starts again with the rights (not for a start in the tray: nobody is looking)
            if cfg!(windows) && self.ui_is_shown() && restart_as_admin() {
                return self.quit();
            }
            let msg = if cfg!(windows) {
                self.tr("For the whole computer Kelp needs administrator rights. Allow them, or switch to the system proxy in Settings.", "Чтобы вести через VPN весь компьютер, Kelp нужны права администратора. Разрешите их или выберите в настройках системный прокси.")
            } else {
                self.tr("For the whole computer Kelp needs root: start it with sudo, or switch to the system proxy in Settings.", "Чтобы вести через VPN весь компьютер, нужны права root: запустите Kelp через sudo или выберите в настройках системный прокси.")
            };
            self.set_state(VState::Failed(msg.into()));
            return;
        }
        let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("kelp-session").enable_all().build() {
            Ok(rt) => rt,
            Err(e) => return self.set_state(VState::Failed(e.to_string())),
        };
        stats::reset();
        stats::stage(stats::STARTING);
        self.ping.store(0, Relaxed);
        self.set_state(VState::Connecting);
        let id = self.next_session.fetch_add(1, Relaxed) + 1;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        // registered before it runs: a session that fails at once must find itself to report it
        let handle = rt.handle().clone();
        if let Some(old) = self.session.lock().unwrap().replace(Session { id, stop: Some(tx), rt }) {
            old.end();
        }
        let me = self.clone();
        handle.spawn(async move {
            let result = me.run(id, server, settings, rx).await;
            me.session_ended(id, result);
        });
    }

    fn is_current(&self, id: u64) -> bool {
        self.session.lock().unwrap().as_ref().is_some_and(|s| s.id == id)
    }

    /// A session ended by itself (error, lost server). An old one, already replaced, changes nothing.
    fn session_ended(self: &Arc<Self>, id: u64, result: Result<(), String>) {
        let mine = {
            let mut g = self.session.lock().unwrap();
            if g.as_ref().is_some_and(|s| s.id == id) {
                sysproxy::restore();
                g.take()
            } else {
                None
            }
        };
        let Some(s) = mine else { return };
        s.end();
        self.set_state(match result {
            Ok(()) => VState::Off,
            Err(e) => VState::Failed(e),
        });
    }

    async fn run(self: &Arc<Self>, id: u64, server: state::Server, s: state::Settings, mut stop: tokio::sync::oneshot::Receiver<()>) -> Result<(), String> {
        let mut presets = vec!["private-direct".to_string()];
        if s.ru_direct {
            presets.push("ru-direct".into());
        }
        let rules_dir = state::dir().join("rules");
        // another program may sit on the usual port
        let port = match std::net::TcpListener::bind(("127.0.0.1", s.port)) {
            Ok(_) => s.port,
            Err(_) => std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(s.port),
        };
        self.port.store(port as u64, Relaxed);
        let inbound = if s.mode == Mode::Tun {
            serde_json::json!({"type": "tun", "auto_route": true, "mtu": 1500})
        } else {
            serde_json::json!({"type": "mixed", "listen": format!("127.0.0.1:{port}")})
        };
        // olcRTC: the engine joins the call room first; the core then talks to its local port.
        let mut _call: Option<olc::Call> = None;
        let outbound = if let Some(room) = olc::parse(&server.link) {
            if s.mode == Mode::Tun {
                // the engine's own connections to the call service would be caught by the routes
                return Err(self.tr("olcRTC works with the system proxy for now: switch to it in Settings.", "olcRTC пока работает только через системный прокси: переключите его в настройках.").into());
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let c2 = cancel.clone();
            let mut join = tokio::task::spawn_blocking(move || olc::join(&room, Duration::from_secs(60), &|| c2.load(Relaxed)));
            let c = tokio::select! {
                r = &mut join => r.map_err(|e| e.to_string())?.map_err(|e| self.explain(&e))?,
                _ = &mut stop => {
                    cancel.store(true, Relaxed);
                    let _ = join.await;
                    return Ok(());
                }
            };
            let ob = serde_json::json!({"tag": "proxy", "type": "socks", "server": "127.0.0.1", "port": c.port, "username": c.user, "password": c.pass});
            _call = Some(c);
            ob
        } else {
            serde_json::json!({"tag": "proxy", "link": server.link})
        };
        let cfg_json = serde_json::json!({
            "log_level": "info",
            "inbounds": [inbound],
            "outbounds": [outbound],
            // System proxy mode sees only names: looking each up on the provider's DNS (to check the
            // Russian IP list) would show every site to the provider, and a stub answer for a blocked
            // site would send it direct. Names decide by domain rules only.
            "route": {"presets": presets, "final": "proxy", "rules_dir": rules_dir.to_string_lossy(), "resolve_for_ip_rules": false},
            "dns": {"remote": s.dns, "direct": "77.88.8.8"},
        });
        let cfg = kelp_core::config::parse(&cfg_json.to_string()).map_err(|e| e.to_string())?;
        let engine = kelp_core::engine::Engine::new(&cfg).map_err(|e| e.to_string())?;
        let proxy = engine.outbound("proxy").map_err(|e| e.to_string())?;
        struct Forget<'a>(&'a App, u64);
        impl Drop for Forget<'_> {
            fn drop(&mut self) {
                let mut g = self.0.live.lock().unwrap();
                if g.as_ref().is_some_and(|l| l.session == self.1) {
                    *g = None;
                }
            }
        }
        *self.live.lock().unwrap() = Some(Live { session: id, link: server.link.clone(), rt: tokio::runtime::Handle::current(), via: proxy.clone() });
        let _forget = Forget(self, id);

        // Pre-flight: nothing on the PC changes unless the server answers (with TUN the engine does this itself).
        if s.mode == Mode::Proxy {
            tokio::select! {
                r = kelp_core::health::first_check(&proxy) => r.map_err(|e| self.explain(&e.to_string()))?,
                _ = &mut stop => return Ok(()),
            }
            stats::stage(stats::ANSWERED);
        }
        let e2 = engine.clone();
        let cfg2 = cfg.clone();
        let mut core = tokio::spawn(async move { kelp_core::engine::run_engine(e2, &cfg2).await });
        if s.mode == Mode::Proxy {
            // the local port opens at once, or the engine is already gone with the reason
            if let Ok(r) = tokio::time::timeout(Duration::from_millis(150), &mut core).await {
                return Err(match r {
                    Ok(Err(e)) => self.explain(&e.to_string()),
                    Ok(Ok(())) => String::new(),
                    Err(e) => e.to_string(),
                });
            }
            if std::env::var_os("KELP_NO_SYSPROXY").is_none() {
                // under the session lock: a stop in the meantime already restored the proxy
                let g = self.session.lock().unwrap();
                if !g.as_ref().is_some_and(|x| x.id == id) {
                    return Ok(());
                }
                match sysproxy::enable(port) {
                    Ok(()) => {}
                    // macOS and Linux desktops differ: the local proxy keeps working, set it by hand
                    Err(e) if !cfg!(windows) => log::warn!("system proxy not set ({e}): use SOCKS5/HTTP 127.0.0.1:{port} by hand"),
                    Err(e) => return Err(e.to_string()),
                }
            }
            stats::stage(stats::UP_STAGE);
            self.set_state(VState::On(Instant::now()));
            self.refresh(); // the port may be another one
        } else {
            let me = self.clone();
            tokio::spawn(async move {
                while !kelp_core::engine::TUN_UP.load(Relaxed) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                if me.is_current(id) && *me.state.lock().unwrap() == VState::Connecting {
                    me.set_state(VState::On(Instant::now()));
                }
            });
        }
        *self.last.lock().unwrap() = (0, 0, Instant::now());
        let (me, via) = (self.clone(), proxy.clone());
        tokio::spawn(async move {
            while me.is_current(id) {
                if matches!(*me.state.lock().unwrap(), VState::On(_)) {
                    if let Ok(d) = kelp_core::tools::ping_test(&via).await {
                        me.ping.store(d.as_millis().max(1) as i64, Relaxed);
                    }
                    tokio::time::sleep(Duration::from_secs(20)).await;
                } else {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        });
        // (the TUN inbound has a watchdog of its own)
        let watchdog = async {
            if s.mode == Mode::Tun {
                std::future::pending::<()>().await;
            }
            kelp_core::health::watchdog(&engine.health, proxy.clone()).await
        };
        tokio::select! {
            r = &mut core => match r {
                Ok(Ok(())) => Ok(()),
                Ok(Err(e)) => Err(self.explain(&e.to_string())),
                Err(e) => Err(e.to_string()),
            },
            _ = &mut stop => Ok(()),
            e = watchdog => Err(self.explain(&e.to_string())),
        }
    }

    fn ui_is_shown(&self) -> bool {
        SHOWN.load(Relaxed)
    }

    /// Brings the window up: from the tray, or because Kelp was started again.
    fn show(&self) {
        let _ = self.ui.upgrade_in_event_loop(|ui| {
            SHOWN.store(true, Relaxed);
            let _ = ui.show();
            ui.window().set_minimized(false);
            to_front();
        });
    }

    fn quit(self: &Arc<Self>) {
        self.disconnect();
        let _ = slint::quit_event_loop();
    }

    fn select(self: &Arc<Self>, profile: String, index: usize) {
        let connected = self.active();
        let changed = {
            let mut s = self.saved.lock().unwrap();
            let before = s.current().map(|c| c.1.link);
            let name = s.profiles.iter().find(|p| p.id == profile).and_then(|p| state::servers(p).get(index).map(|x| x.name.clone())).unwrap_or_default();
            s.pick = Some(state::Pick { profile, name, index });
            s.save();
            s.current().map(|c| c.1.link) != before
        };
        self.refresh();
        let _ = self.ui.upgrade_in_event_loop(|ui| ui.set_tab(0));
        if connected && changed {
            self.reconnect();
        }
    }

    fn settings_changed(self: &Arc<Self>) {
        self.saved.lock().unwrap().save();
        self.refresh();
        if self.active() {
            self.reconnect();
        }
    }

    fn save_profile(self: &Arc<Self>, id: String, name: String, source: String) {
        let source = source.trim().to_string();
        let me = self.clone();
        if source.is_empty() {
            let msg = self.tr("Paste a subscription link or configs.", "Вставьте ссылку на подписку или конфиги.").to_string();
            let _ = self.ui.upgrade_in_event_loop(move |ui| ui.set_edit_error(msg.into()));
            return;
        }
        let _ = self.ui.upgrade_in_event_loop(|ui| {
            ui.set_edit_busy(true);
            ui.set_edit_error("".into());
        });
        self.rt.spawn(async move {
            let is_url = source.starts_with("http");
            let r = if is_url { state::fetch(&source, me.ru).await } else { Ok(state::Fetched { links: state::parse_links(&source), title: None, info: SubInfo::default() }) };
            let mut reconnect = false;
            let err = match r {
                Ok(f) if f.links.is_empty() => Some(me.tr("No servers Kelp can open were found.", "Не нашёл серверов, которые Kelp умеет открывать.").to_string()),
                Ok(f) => {
                    let mut s = me.saved.lock().unwrap();
                    let before = s.current().map(|c| (s.profiles[c.0].id.clone(), c.1.link));
                    let host = source.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string();
                    // the same subscription added again refreshes the one that is there
                    let known = if id.is_empty() && is_url { s.profiles.iter().find(|p| p.url == source).map(|p| p.id.clone()) } else { None };
                    let pid = if !id.is_empty() { id.clone() } else { known.clone().unwrap_or_else(state::new_id) };
                    let old_name = s.profiles.iter().find(|p| p.id == pid).map(|p| p.name.clone()).unwrap_or_default();
                    let name = if !name.trim().is_empty() {
                        name.trim().to_string()
                    } else if known.is_some() && !old_name.is_empty() {
                        old_name
                    } else {
                        f.title.unwrap_or(if is_url { host } else { me.tr("My links", "Мои ссылки").into() })
                    };
                    let p = state::Profile { id: pid.clone(), name, url: if is_url { source.clone() } else { String::new() }, links: f.links, updated: state::now(), info: f.info };
                    if s.pick.is_none() {
                        s.pick = Some(state::Pick { profile: p.id.clone(), name: String::new(), index: 0 });
                    }
                    me.expanded.lock().unwrap().insert(p.id.clone());
                    match s.profiles.iter_mut().find(|x| x.id == p.id) {
                        Some(x) => *x = p,
                        None => s.profiles.push(p),
                    }
                    s.save();
                    // the server in use got another address or key: go on with the new one
                    let after = s.current().map(|c| (s.profiles[c.0].id.clone(), c.1.link));
                    reconnect = before.as_ref().is_some_and(|b| b.0 == pid) && after != before;
                    None
                }
                Err(e) => Some(format!("{} {e}", me.tr("Could not load:", "Не удалось загрузить:"))),
            };
            me.errors.lock().unwrap().remove(&id);
            me.refresh();
            if reconnect && me.active() {
                me.reconnect();
            }
            let _ = me.ui.upgrade_in_event_loop(move |ui| {
                ui.set_edit_busy(false);
                match err {
                    Some(e) => ui.set_edit_error(e.into()),
                    None => {
                        ui.set_page(0);
                        ui.set_tab(1);
                    }
                }
            });
        });
    }

    /// Downloads every subscription that is due; failures keep the old servers. A plan that
    /// changed under the server in use (free <-> paid: other keys) reconnects.
    async fn update_due(self: &Arc<Self>, max_age: u64, only: Option<HashSet<String>>, report: bool) {
        let due: Vec<(String, String)> = {
            let s = self.saved.lock().unwrap();
            s.profiles
                .iter()
                .filter(|p| !p.url.is_empty() && state::now().saturating_sub(p.updated) >= max_age && only.as_ref().map_or(true, |o| o.contains(&p.id)))
                .map(|p| (p.id.clone(), p.url.clone()))
                .collect()
        };
        if due.is_empty() {
            return;
        }
        if report {
            self.busy.lock().unwrap().extend(due.iter().map(|d| d.0.clone()));
            self.refresh();
        }
        let mut flipped_current = false;
        let mut set = tokio::task::JoinSet::new();
        for (id, url) in due {
            let ru = self.ru;
            set.spawn(async move { (id, state::fetch(&url, ru).await) });
        }
        while let Some(Ok((id, r))) = set.join_next().await {
            let mut s = self.saved.lock().unwrap();
            let current = s.current().map(|c| s.profiles[c.0].id.clone());
            match r {
                Ok(f) if !f.links.is_empty() => {
                    if let Some(p) = s.profiles.iter_mut().find(|p| p.id == id) {
                        if p.info.renews() != f.info.renews() && current.as_deref() == Some(id.as_str()) {
                            flipped_current = true;
                        }
                        // the plan changed (free <-> paid): the name follows, unless the person chose one
                        const PLAN_NAMES: [&str; 2] = ["BOURBON VPN", "BOURBON VPN FREE"];
                        if let Some(t) = f.title.as_deref() {
                            if PLAN_NAMES.contains(&p.name.as_str()) && PLAN_NAMES.contains(&t) {
                                p.name = t.to_string();
                            }
                        }
                        p.links = f.links;
                        p.info = f.info;
                        p.updated = state::now();
                    }
                    s.save();
                    self.errors.lock().unwrap().remove(&id);
                }
                Ok(_) => {
                    if report {
                        let msg = format!("{} {}", self.tr("Could not update:", "Не удалось обновить:"), self.tr("no servers in the answer", "в ответе нет серверов"));
                        self.errors.lock().unwrap().insert(id.clone(), msg);
                    }
                }
                Err(e) => {
                    if report {
                        self.errors.lock().unwrap().insert(id.clone(), format!("{} {e}", self.tr("Could not update:", "Не удалось обновить:")));
                    }
                }
            }
            drop(s);
            self.busy.lock().unwrap().remove(&id);
        }
        self.refresh();
        if flipped_current && matches!(*self.state.lock().unwrap(), VState::On(_)) {
            log::info!("plan changed: reconnecting with the new keys");
            self.reconnect();
        }
    }

    /// The refresh button: subscriptions first, then the servers are pinged (fresh links).
    fn refresh_servers(self: &Arc<Self>) {
        if self.testing.swap(true, Relaxed) {
            return;
        }
        self.refresh();
        let me = self.clone();
        self.rt.spawn(async move {
            me.update_due(0, None, true).await;
            let links: Vec<String> = {
                let s = me.saved.lock().unwrap();
                let exp = me.expanded.lock().unwrap();
                let open: Vec<&state::Profile> = s.profiles.iter().filter(|p| exp.contains(&p.id)).collect();
                let pick = if open.is_empty() { s.profiles.iter().collect() } else { open };
                let mut v: Vec<String> = pick.iter().flat_map(|p| state::servers(p)).map(|sv| sv.link).collect();
                v.dedup();
                v
            };
            {
                let on = matches!(*me.state.lock().unwrap(), VState::On(_));
                let live = me.live.lock().unwrap().clone().filter(|_| on).map(|l| l.link);
                let mut p = me.pings.lock().unwrap();
                for l in &links {
                    // a call room cannot be tried without joining it: no spinner for what never answers
                    p.insert(l.clone(), if olc::parse(l).is_some() && live.as_deref() != Some(l.as_str()) { -3 } else { -2 });
                }
            }
            me.refresh();
            let sem = Arc::new(tokio::sync::Semaphore::new(4));
            let mut set = tokio::task::JoinSet::new();
            for l in links {
                let (sem, me2) = (sem.clone(), me.clone());
                set.spawn(async move {
                    let _permit = sem.acquire().await;
                    let ms = me2.delay(&l).await;
                    me2.pings.lock().unwrap().insert(l, ms);
                    me2.refresh();
                });
            }
            while set.join_next().await.is_some() {}
            me.testing.store(false, Relaxed);
            me.refresh();
        });
    }

    /// Delay through a server, ms (-1: no answer). The one in use is asked through its live
    /// connection: a second one with the same keys would push the first one out (WireGuard).
    async fn delay(&self, link: &str) -> i64 {
        let on = matches!(*self.state.lock().unwrap(), VState::On(_));
        let live = self.live.lock().unwrap().clone().filter(|l| on && l.link == link);
        let d = match live {
            Some(l) => l.rt.spawn(async move { kelp_core::tools::ping_test(&l.via).await.ok() }).await.ok().flatten(),
            None if olc::parse(link).is_some() => return -3,
            None => match kelp_core::tools::outbound_from_link(link) {
                Ok(ob) => kelp_core::tools::ping_test(&ob).await.ok(),
                Err(_) => None,
            },
        };
        d.map_or(-1, |d| d.as_millis().max(1) as i64)
    }

    /// The free plan (10 GB a month): fetched once by itself, after that by the button.
    fn claim_free(self: &Arc<Self>) {
        if self.claiming.swap(true, Relaxed) {
            return;
        }
        self.claim_error.lock().unwrap().clear();
        self.refresh();
        let me = self.clone();
        self.rt.spawn(async move {
            let device = {
                let mut s = me.saved.lock().unwrap();
                if s.install_id.is_empty() {
                    s.install_id = state::new_id();
                    s.save();
                }
                state::device_hash(&s.install_id)
            };
            let r = match state::claim_free(&device, me.ru).await {
                Ok(url) => state::fetch(&url, me.ru).await.map(|f| (url, f)),
                Err(e) => Err(e),
            };
            match r {
                Ok((_, f)) if f.links.is_empty() => *me.claim_error.lock().unwrap() = me.tr("No servers Kelp can open were found.", "Не нашёл серверов, которые Kelp умеет открывать.").into(),
                Ok((url, f)) => {
                    let mut s = me.saved.lock().unwrap();
                    s.free_taken = true;
                    if !s.profiles.iter().any(|p| p.url == url) {
                        let p = state::Profile { id: state::new_id(), name: f.title.unwrap_or_else(|| "BOURBON VPN".into()), url, links: f.links, updated: state::now(), info: f.info };
                        if s.pick.is_none() {
                            s.pick = Some(state::Pick { profile: p.id.clone(), name: String::new(), index: 0 });
                        }
                        me.expanded.lock().unwrap().insert(p.id.clone());
                        s.profiles.push(p);
                    }
                    s.save();
                }
                Err(e) => *me.claim_error.lock().unwrap() = format!("{} {e}", me.tr("Could not get the free plan:", "Бесплатный тариф не загрузился:")),
            }
            me.claiming.store(false, Relaxed);
            let go = me.eager.swap(false, Relaxed) && me.saved.lock().unwrap().current().is_some();
            me.refresh();
            if go {
                me.want(true);
                me.connect();
            }
        });
    }

    /// "Remove the limit": the bot in Telegram, then the subscription is watched for the payment.
    fn open_buy(self: &Arc<Self>, url: String) {
        if !url.starts_with("https://t.me/") {
            return;
        }
        open_url(&url);
        *self.watch_payment_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(15 * 60));
    }

    /// Every minute (every 15 s while a payment is awaited): refresh the subscriptions that are due.
    fn auto_update_loop(self: &Arc<Self>) {
        let me = self.clone();
        self.rt.spawn(async move {
            loop {
                let watching = me.watch_payment_until.lock().unwrap().is_some_and(|t| Instant::now() < t);
                let auto = me.saved.lock().unwrap().settings.auto_update;
                if watching {
                    let free: HashSet<String> = me.saved.lock().unwrap().profiles.iter().filter(|p| p.info.renews()).map(|p| p.id.clone()).collect();
                    me.update_due(15, Some(free), false).await;
                }
                if auto {
                    me.update_due(570, None, false).await;
                }
                if state::now().saturating_sub(me.saved.lock().unwrap().latest_checked) > 20 * 3600 {
                    if let Some(v) = state::latest().await {
                        let mut s = me.saved.lock().unwrap();
                        s.latest = v;
                        s.latest_checked = state::now();
                        s.save();
                        drop(s);
                        me.refresh();
                    }
                }
                tokio::time::sleep(Duration::from_secs(if watching { 15 } else { 60 })).await;
            }
        });
    }

    fn set_dns(self: &Arc<Self>, ip: String) {
        self.saved.lock().unwrap().settings.dns = ip;
        self.settings_changed();
    }
}

/// The window is on the screen (not only in the tray).
static SHOWN: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn shell(verb: &str, what: &str, args: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (v, f, a) = (w(verb), w(what), w(args));
    // SAFETY: the strings are NUL-terminated UTF-16 that live until the call returns.
    unsafe { ShellExecuteW(std::ptr::null_mut(), v.as_ptr(), f.as_ptr(), a.as_ptr(), std::ptr::null(), 1) as isize > 32 }
}

#[cfg(windows)]
fn open_url(url: &str) {
    shell("open", url, "");
}

/// Windows asks for the rights; true: a new Kelp is starting with them, this one should close.
#[cfg(windows)]
fn restart_as_admin() -> bool {
    std::env::current_exe().is_ok_and(|exe| shell("runas", &exe.to_string_lossy(), "--connect"))
}

#[cfg(not(windows))]
fn restart_as_admin() -> bool {
    false
}

/// Our window over the others (Windows only lets it blink if somebody else is being typed into).
fn to_front() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow};
        // the class too: a folder named "Kelp" open in Explorer has the same title
        let (class, title): (Vec<u16>, Vec<u16>) = ("Window Class\0".encode_utf16().collect(), "Kelp\0".encode_utf16().collect());
        // SAFETY: NUL-terminated strings; a missing window is a null handle, which the call ignores.
        unsafe {
            SetForegroundWindow(FindWindowW(class.as_ptr(), title.as_ptr()));
        }
    }
}

/// The screen without the taskbar (left, top, width, height in pixels) and its scale.
#[cfg(windows)]
fn work_area() -> Option<([i32; 4], f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: writes one RECT, which is right here.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut _, 0) } != 0;
    // SAFETY: no arguments.
    let scale = unsafe { GetDpiForSystem() } as f32 / 96.0;
    (ok && scale > 0.0).then_some(([r.left, r.top, r.right - r.left, r.bottom - r.top], scale))
}

/// How high the window can be: a 15-inch laptop at 150 % has only 720 points, part of them under the taskbar.
fn window_height() -> f32 {
    #[cfg(windows)]
    // the title bar and a little air
    return work_area().map_or(760.0, |([_, _, _, h], scale)| (h as f32 / scale - 44.0).clamp(540.0, 760.0));
    #[cfg(not(windows))]
    700.0
}

/// The title bar in the colour of the window (Windows 11; the ones before keep their dark one).
#[cfg(windows)]
fn title_color(theme: &str) -> slint::winit_030::winit::platform::windows::Color {
    let c = THEMES.iter().find(|t| t.0 == theme).unwrap_or(&THEMES[0]).1[0];
    slint::winit_030::winit::platform::windows::Color::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Dark like everything in it, also where the system is light; and in the middle of the screen:
/// Windows by itself puts windows in a cascade, the lower part of ours under the taskbar.
fn window_look(a: slint::winit_030::winit::window::WindowAttributes) -> slint::winit_030::winit::window::WindowAttributes {
    let a = a.with_theme(Some(slint::winit_030::winit::window::Theme::Dark));
    #[cfg(windows)]
    let a = slint::winit_030::winit::platform::windows::WindowAttributesExtWindows::with_title_background_color(a, Some(title_color(&Saved::load().settings.theme)));
    #[cfg(windows)]
    if let Some(([x, y, w, h], scale)) = work_area() {
        // with the frame and the title bar
        let (our_w, our_h) = ((420.0 + 16.0) * scale, (window_height() + 39.0) * scale);
        let at = (x + (w - our_w as i32) / 2, y + ((h - our_h as i32) / 2).max(0));
        return a.with_position(slint::winit_030::winit::dpi::PhysicalPosition::new(at.0, at.1));
    }
    a
}

#[cfg(windows)]
fn clipboard_text() -> String {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    // SAFETY: standard clipboard sequence; the text is copied out before the clipboard is closed, and
    // never read past the size the system gives for it.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return String::new();
        }
        let mut out = String::new();
        let h = GetClipboardData(13);
        if !h.is_null() {
            let p = GlobalLock(h as _) as *const u16;
            if !p.is_null() {
                let all = std::slice::from_raw_parts(p, GlobalSize(h as _) / 2);
                out = String::from_utf16_lossy(all.split(|c| *c == 0).next().unwrap_or(&[]));
                GlobalUnlock(h as _);
            }
        }
        CloseClipboard();
        out
    }
}

#[cfg(not(windows))]
fn clipboard_text() -> String {
    let mut g = CLIPBOARD.lock().unwrap();
    if g.is_none() {
        *g = arboard::Clipboard::new().ok();
    }
    g.as_mut().and_then(|c| c.get_text().ok()).unwrap_or_default()
}

#[cfg(not(windows))]
fn open_url(url: &str) {
    let _ = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(url).spawn();
}

#[cfg(windows)]
fn copy_to_clipboard(text: &str) {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: standard clipboard sequence; the buffer is sized for the UTF-16 text and owned by the clipboard after SetClipboardData.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(h);
                if SetClipboardData(13, h as _).is_null() {
                    GlobalFree(h);
                }
            }
        }
        CloseClipboard();
    }
}

/// Kept for the whole run: on Linux the text lives only as long as its owner.
#[cfg(not(windows))]
static CLIPBOARD: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

#[cfg(not(windows))]
fn copy_to_clipboard(text: &str) {
    let mut g = CLIPBOARD.lock().unwrap();
    if g.is_none() {
        *g = arboard::Clipboard::new().ok();
    }
    if let Some(c) = g.as_mut() {
        let _ = c.set_text(text.to_string());
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let arg = |a: &str| std::env::args().any(|x| x == a);
    if arg("--restore-proxy") {
        // Windows starts this once after a session that ended without putting the proxy back
        sysproxy::restore();
        return Ok(());
    }
    // `--connect`: Kelp started itself again with administrator rights; the old one makes room
    let Some(one) = instance::claim(arg("--connect")) else { return Ok(()) };
    // A previous crash may have left the system proxy pointing at us.
    sysproxy::restore();
    kelp_core::logger::init("info");
    kelp_core::logger::set_file(&state::dir().join("kelp.log"));
    let ru = system_is_russian();
    // Russian IP list next to the state file (shipped beside the program, or in the macOS bundle's Resources).
    if let Some(exe_dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        let dst = state::dir().join("rules");
        let _ = std::fs::create_dir_all(&dst);
        for dir in [exe_dir.join("rules"), exe_dir.join("..").join("Resources").join("rules")] {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for f in rd.flatten() {
                    let _ = std::fs::copy(f.path(), dst.join(f.file_name()));
                }
            }
        }
    }

    // Skia: anti-aliased shapes and text (the default renderer looked jagged on some screens).
    let _ = slint::BackendSelector::new().renderer_name("skia".into()).with_winit_window_attributes_hook(window_look).select();
    let ui = AppWindow::new()?;
    // Only works after the first component exists (before it, Slint picks the regional-format
    // locale by itself, which may differ from the UI language the rest of Kelp follows).
    let _ = slint::select_bundled_translation(if ru { "ru" } else { "en" });
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_win_height(window_height());
    let app = Arc::new(App {
        saved: Mutex::new(Saved::load()),
        rt: tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime"),
        session: Mutex::new(None),
        next_session: AtomicU64::new(0),
        state: Mutex::new(VState::Off),
        expanded: Mutex::new(HashSet::new()),
        busy: Mutex::new(HashSet::new()),
        errors: Mutex::new(HashMap::new()),
        pings: Mutex::new(HashMap::new()),
        testing: AtomicBool::new(false),
        claiming: AtomicBool::new(false),
        claim_error: Mutex::new(String::new()),
        eager: AtomicBool::new(false),
        watch_payment_until: Mutex::new(None),
        ui: ui.as_weak(),
        tray: Mutex::new(None),
        ru,
        last: Mutex::new((0, 0, Instant::now())),
        ping: AtomicI64::new(0),
        port: AtomicU64::new(0),
        live: Mutex::new(None),
    });
    let a = app.clone();
    one.listen(move |word| match word {
        instance::Word::Show => a.show(),
        instance::Word::Quit => a.quit(),
    });
    // The tray may be missing (some Linux desktops have none): Kelp works without it.
    let tray = Tray::new().ok();
    if let Some(t) = &tray {
        *app.tray.lock().unwrap() = Some(t.as_weak());
        t.set_status(app.tr("not connected", "не подключено").into());
        let a = app.clone();
        t.on_open(move || a.show());
        let a = app.clone();
        t.on_toggle(move || a.connect_clicked());
        let a = app.clone();
        t.on_quit(move || {
            a.want(false);
            a.quit();
        });
        let _ = t.show();
    }
    // Closing the window is not switching the VPN off: while it is on, Kelp stays in the tray.
    let a = app.clone();
    let in_tray = tray.is_some() && !cfg!(target_os = "linux");
    ui.window().on_close_requested(move || {
        if !a.active() {
            let _ = slint::quit_event_loop();
            return slint::CloseRequestResponse::HideWindow;
        }
        if in_tray {
            SHOWN.store(false, Relaxed);
            return slint::CloseRequestResponse::HideWindow;
        }
        // whether this desktop shows a tray is not known: never leave the VPN on with no way to it
        if let Some(ui) = a.ui.upgrade() {
            ui.window().set_minimized(true);
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
    // Logout, shutdown, Ctrl+C: the system proxy goes back to what it was.
    #[cfg(unix)]
    {
        let a = app.clone();
        app.rt.spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            let (Ok(mut t), Ok(mut i), Ok(mut h)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup())) else { return };
            tokio::select! {
                _ = t.recv() => {}
                _ = i.recv() => {}
                _ = h.recv() => {}
            }
            a.quit();
        });
    }
    {
        let s = app.saved.lock().unwrap();
        if let Some(pk) = s.pick.clone() {
            app.expanded.lock().unwrap().insert(pk.profile);
        }
        let custom = &s.settings.dns;
        if !DNS.iter().any(|d| d.0 == custom) {
            ui.set_dns_custom(custom.clone().into());
            ui.set_dns_custom_good(true);
        }
    }
    app.refresh();
    app.auto_update_loop();
    // Nothing added yet: the free plan comes by itself (once; later by the button).
    {
        let s = app.saved.lock().unwrap();
        let first = s.profiles.is_empty() && !s.free_taken;
        drop(s);
        if first {
            app.claim_free();
        }
    }

    let a = app.clone();
    ui.on_connect_clicked(move || a.connect_clicked());
    let a = app.clone();
    ui.on_select_server(move |p, i| a.select(p.to_string(), i as usize));
    let a = app.clone();
    ui.on_toggle_profile(move |id| {
        {
            let mut e = a.expanded.lock().unwrap();
            if !e.remove(id.as_str()) {
                e.insert(id.to_string());
            }
        }
        a.refresh();
    });
    let a = app.clone();
    ui.on_edit_profile(move |id| {
        let (p, plan) = {
            let s = a.saved.lock().unwrap();
            let p = s.profiles.iter().find(|p| p.id == id.as_str()).cloned();
            let plan = p.as_ref().map(|p| a.plan_card(&p.info)).unwrap_or_default();
            (p, plan)
        };
        let _ = a.ui.upgrade_in_event_loop(move |ui| {
            ui.set_edit_id(id);
            ui.set_edit_name(p.as_ref().map(|p| p.name.clone()).unwrap_or_default().into());
            ui.set_edit_source(p.map(|p| if p.url.is_empty() { p.links.join("\n") } else { p.url }).unwrap_or_default().into());
            ui.set_edit_plan(plan);
            ui.set_edit_error("".into());
            ui.set_delete_armed(false);
            ui.set_page(1);
        });
    });
    let a = app.clone();
    ui.on_save_profile(move |id, name, src| a.save_profile(id.to_string(), name.to_string(), src.to_string()));
    let a = app.clone();
    ui.on_delete_profile(move |id| {
        let was_current = {
            let mut s = a.saved.lock().unwrap();
            let cur = s.current().map(|c| s.profiles[c.0].id.clone());
            s.profiles.retain(|p| p.id != id.as_str());
            if s.pick.as_ref().is_some_and(|p| p.profile == id.as_str()) {
                s.pick = None;
            }
            s.save();
            cur.as_deref() == Some(id.as_str())
        };
        if was_current && a.active() {
            a.disconnect();
        }
        a.refresh();
        let _ = a.ui.upgrade_in_event_loop(|ui| ui.set_page(0));
    });
    let a = app.clone();
    ui.on_set_ru_direct(move |v| {
        a.saved.lock().unwrap().settings.ru_direct = v;
        a.settings_changed();
    });
    let a = app.clone();
    ui.on_set_auto_update(move |v| {
        let mut s = a.saved.lock().unwrap();
        s.settings.auto_update = v;
        s.save();
        drop(s);
        a.refresh();
    });
    let a = app.clone();
    ui.on_set_autostart(move |v| {
        if let Err(e) = autostart::set(v) {
            log::warn!("start with the computer: {e}");
        }
        a.refresh();
    });
    let a = app.clone();
    ui.on_paste_source(move || {
        if let Some(ui) = a.ui.upgrade() {
            ui.set_edit_source(clipboard_text().trim().into());
        }
    });
    let a = app.clone();
    ui.on_set_mode(move |m| {
        a.saved.lock().unwrap().settings.mode = if m == 1 { Mode::Tun } else { Mode::Proxy };
        a.settings_changed();
    });
    let a = app.clone();
    ui.on_open_dns(move || {
        let _ = a.ui.upgrade_in_event_loop(|ui| ui.set_page(3));
    });
    let a = app.clone();
    ui.on_dns_typed(move |v| {
        if let Some(ui) = a.ui.upgrade() {
            ui.set_dns_custom_good(valid_dns(v.trim()));
            ui.set_dns_custom_used(v.trim() == a.saved.lock().unwrap().settings.dns);
        }
    });
    let a = app.clone();
    ui.on_pick_dns(move |ip| {
        a.set_dns(ip.to_string());
        let _ = a.ui.upgrade_in_event_loop(|ui| ui.set_page(0));
    });
    let a = app.clone();
    ui.on_use_custom_dns(move |v| {
        let v = v.trim().to_string();
        if valid_dns(&v) {
            a.set_dns(v);
            let _ = a.ui.upgrade_in_event_loop(|ui| ui.set_page(0));
        }
    });
    let a = app.clone();
    ui.on_set_theme(move |t| {
        {
            let mut s = a.saved.lock().unwrap();
            s.settings.theme = if t == 1 { "rust".into() } else { "kelp".into() };
            s.settings.accent = 0;
            s.save();
        }
        a.refresh();
    });
    let a = app.clone();
    ui.on_set_accent(move |i| {
        {
            let mut s = a.saved.lock().unwrap();
            let own = THEMES.iter().find(|t| t.0 == s.settings.theme).unwrap_or(&THEMES[0]).1[5];
            let c = ACCENTS.get(i as usize).copied().unwrap_or(0);
            s.settings.accent = if c == own { 0 } else { c };
            s.save();
        }
        a.refresh();
    });
    let a = app.clone();
    ui.on_refresh_servers(move || a.refresh_servers());
    let a = app.clone();
    ui.on_claim_free(move || a.claim_free());
    let a = app.clone();
    ui.on_open_buy(move |url| a.open_buy(url.to_string()));
    ui.on_open_site(|| open_url(state::SITE));
    let a = app.clone();
    ui.on_open_log(move || {
        let _ = a.ui.upgrade_in_event_loop(|ui| {
            ui.set_log_text(kelp_core::logger::recent().join("\n").into());
            ui.set_page(2);
        });
    });
    let a = app.clone();
    ui.on_copy_log(move || {
        copy_to_clipboard(&kelp_core::logger::recent().join("\n"));
        if let Some(ui) = a.ui.upgrade() {
            ui.set_copied(true);
            let w = ui.as_weak();
            slint::Timer::single_shot(Duration::from_millis(1500), move || {
                if let Some(ui) = w.upgrade() {
                    ui.set_copied(false);
                }
            });
        }
    });

    // One light timer: stats while connected, stage while connecting, log while visible.
    let a = app.clone();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
        let st = a.state.lock().unwrap().clone();
        if matches!(st, VState::Connecting | VState::On(_)) && SHOWN.load(Relaxed) {
            a.tick();
        }
        if let Some(ui) = a.ui.upgrade() {
            if ui.get_page() == 2 {
                ui.set_log_text(kelp_core::logger::recent().join("\n").into());
            }
        }
    });

    // `KELP_AUTOCONNECT` is for the tests: "connect" pressed on start, no mouse needed.
    let quiet = arg("--tray") && tray.is_some();
    let go_on = quiet && app.saved.lock().unwrap().wanted;
    if !quiet {
        ui.show()?;
        SHOWN.store(true, Relaxed);
    }
    if arg("--connect") || go_on || std::env::var_os("KELP_AUTOCONNECT").is_some() {
        app.want(true);
        app.connect();
    }
    let r = slint::run_event_loop_until_quit();
    app.disconnect();
    sysproxy::restore();
    instance::forget();
    r
}
