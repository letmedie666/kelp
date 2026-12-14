//! Draws the desktop UI to PNG files without opening a window (for checking the design):
//! cargo run --release -p kelp-desktop --example shots --features shots -- <out dir>
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{Model, ModelRc, VecModel};
use std::rc::Rc;

slint::include_modules!();

struct Shots(Rc<MinimalSoftwareWindow>);

impl Platform for Shots {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(v)))
}

fn save(window: &MinimalSoftwareWindow, dir: &str, name: &str) {
    // let animations (button fill, toggles) finish
    std::thread::sleep(std::time::Duration::from_millis(700));
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    let size = window.size();
    let (w, h) = (size.width as usize, size.height as usize);
    let mut buf = vec![slint::Rgb8Pixel::default(); w * h];
    window.draw_if_needed(|r| {
        r.render(&mut buf, w);
    });
    let f = std::fs::File::create(format!("{dir}/{name}.png")).expect("png file");
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let mut wr = e.write_header().expect("png header");
    let raw: Vec<u8> = buf.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    wr.write_image_data(&raw).expect("png data");
    println!("{dir}/{name}.png");
}

fn server(name: &str, protocol: &str, selected: bool, index: i32, ping: &str, tone: i32) -> ServerItem {
    ServerItem { name: name.into(), protocol: protocol.into(), selected, index, ping: ping.into(), ping_tone: tone }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "shots".into());
    std::fs::create_dir_all(&dir).expect("out dir");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Shots(window.clone()))).expect("platform");
    let lang = std::env::args().nth(2).unwrap_or_else(|| "ru".into());
    let ui = AppWindow::new().expect("ui");
    // after the first component, or Slint keeps the system's language
    let _ = slint::select_bundled_translation(if lang == "ru" { "ru" } else { "en" });
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    window.set_size(slint::PhysicalSize::new(840, 1520));
    ui.show().expect("show");
    let ru = lang == "ru";
    let t = |en: &str, r: &str| -> slint::SharedString { if ru { r.into() } else { en.into() } };

    ui.set_version("0.3.0".into());
    let rgb = |c: u32| slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8);
    ui.set_themes(model(vec![
        ThemeItem { name: "Kelp".into(), deep: rgb(0x0D1F1B), text: rgb(0xE4EEE8), muted: rgb(0x8FAA9F), accent: rgb(0xA3C46C) },
        ThemeItem { name: "Rust".into(), deep: rgb(0x16110E), text: rgb(0xF3ECE7), muted: rgb(0xAC9D93), accent: rgb(0xF74C00) },
    ]));
    ui.set_ru_direct(true);
    ui.set_auto_update(true);
    ui.set_dns_label("Cloudflare".into());
    ui.set_port_text("SOCKS5/HTTP 127.0.0.1:2080".into());
    ui.set_accents(model([0xA3C46Cu32, 0xF74C00, 0x5AA9E6, 0xA78BFA, 0xF472B6, 0xF5B83D].iter().map(|c| slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, *c as u8)).collect()));
    ui.set_accent_selected(0);
    ui.set_server_name("BOURBON-GRPC".into());
    ui.set_server_info("BOURBON VPN FREE".into());

    // Home
    ui.set_status_title(t("Not connected", "Не подключено"));
    ui.set_status_sub(t("Click to connect", "Нажмите, чтобы подключиться"));
    save(&window, &dir, &format!("{lang}_home_off"));

    ui.set_vpn_state(1);
    ui.set_fill(0.6);
    ui.set_status_title(t("Setting up encryption", "Устанавливаю шифрование"));
    ui.set_status_sub(t("Click to cancel", "Нажмите, чтобы отменить"));
    save(&window, &dir, &format!("{lang}_home_connecting"));

    ui.set_vpn_state(2);
    ui.set_fill(1.0);
    ui.set_status_title(t("Connected", "Подключено"));
    ui.set_status_sub(t("1:02:03  ·  48 ms", "1:02:03  ·  48 мс"));
    ui.set_down_speed(t("24.6 Mbit/s", "24.6 Мбит/с"));
    ui.set_up_speed(t("1.2 Mbit/s", "1.2 Мбит/с"));
    ui.set_down_total(t("received 1.71 GB", "скачано 1.71 ГБ"));
    ui.set_up_total(t("sent 52.1 MB", "отдано 52.1 МБ"));
    save(&window, &dir, &format!("{lang}_home_on"));
    // a 15-inch laptop at 150 %
    ui.set_win_height(slint::LogicalSize::new(0.0, 628.0).height);
    window.set_size(slint::PhysicalSize::new(840, 1256));
    save(&window, &dir, &format!("{lang}_home_low"));
    ui.set_win_height(760.0);
    window.set_size(slint::PhysicalSize::new(840, 1520));

    ui.set_vpn_state(3);
    ui.set_fill(0.0);
    ui.set_status_title(t("Not connected", "Не подключено"));
    ui.set_status_sub(t("Click to connect", "Нажмите, чтобы подключиться"));
    ui.set_problem_text(t("The connection was cut. This network may block the protocol: try another server.", "Соединение оборвалось. Возможно, сеть блокирует этот протокол: попробуйте другой сервер."));
    save(&window, &dir, &format!("{lang}_home_failed"));

    ui.set_vpn_state(0);
    ui.set_problem_text("".into());
    ui.set_server_name("".into());
    ui.set_claiming(true);
    save(&window, &dir, &format!("{lang}_home_claiming"));
    ui.set_claiming(false);

    // Profiles
    ui.set_tab(1);
    let free = ProfileItem {
        id: "p1".into(),
        name: "BOURBON VPN FREE".into(),
        info: t("3 servers, updated at 14:52", "3 сервера, обновлено в 14:52"),
        problem: "".into(),
        expanded: true,
        servers: model(vec![
            server("BOURBON-GRPC", "VLESS gRPC Reality", true, 0, "48 мс", 1),
            server("BOURBON-UDP", "Hysteria 2", false, 1, "…", 0),
            server("BOURBON-REALITY", "VLESS Reality", false, 2, &t("No answer", "Нет ответа"), 3),
        ]),
        locked: model(vec![LockedItem { name: "BOURBON-XHTTP".into(), protocol: "VLESS XHTTP".into() }]),
        buy: "https://t.me/bourbonvpnbot?start=app_x".into(),
    };
    let own = ProfileItem {
        id: "p2".into(),
        name: t("Work", "Работа"),
        info: t("2 servers, own links", "2 сервера, свои ссылки"),
        problem: t("Could not update: the site does not answer", "Не удалось обновить: сайт не отвечает"),
        expanded: false,
        servers: model(vec![]),
        locked: model(vec![]),
        buy: "".into(),
    };
    let out = ProfileItem {
        id: "p3".into(),
        name: "Old provider".into(),
        info: t("Updating…", "Обновляю…"),
        problem: t("No traffic left on this plan", "Трафик по тарифу закончился"),
        expanded: false,
        servers: model(vec![]),
        locked: model(vec![]),
        buy: "".into(),
    };
    ui.set_profiles(model(vec![free, own, out]));
    ui.set_testing(true);
    save(&window, &dir, &format!("{lang}_profiles"));
    ui.set_testing(false);

    ui.set_profiles(model(vec![]));
    ui.set_claim_error(t("Could not load: too many requests right now, try again later", "Не удалось загрузить: сейчас слишком много запросов, попробуйте позже"));
    save(&window, &dir, &format!("{lang}_profiles_empty"));

    // Edit
    ui.set_page(1);
    ui.set_edit_id("p1".into());
    ui.set_edit_name("BOURBON VPN FREE".into());
    ui.set_edit_source("https://cdn.osmiumvps.com/sub/xxxxxxxx".into());
    ui.set_edit_plan(PlanInfo {
        show: true,
        has_traffic: true,
        left_text: t("6.65 GB of 10 GB", "6.65 ГБ из 10 ГБ"),
        fraction: 0.665,
        traffic_alert: false,
        has_date: true,
        date_title: t("Renews", "Обновится"),
        date: t("31 December", "31 декабря"),
        date_alert: false,
    });
    save(&window, &dir, &format!("{lang}_edit"));
    ui.set_delete_armed(true);
    ui.set_edit_error(t("Could not load: the site answered with error 404", "Не удалось загрузить: сайт ответил ошибкой 404"));
    save(&window, &dir, &format!("{lang}_edit_armed"));

    // DNS
    ui.set_page(3);
    ui.set_dns_items(model(vec![
        DnsItem { ip: "1.1.1.1".into(), name: "Cloudflare".into(), selected: false },
        DnsItem { ip: "8.8.8.8".into(), name: "Google".into(), selected: false },
        DnsItem { ip: "9.9.9.9".into(), name: "Quad9".into(), selected: false },
        DnsItem { ip: "94.140.14.14".into(), name: t("AdGuard, blocks ads", "AdGuard, без рекламы"), selected: false },
    ]));
    ui.set_dns_custom("76.76.2.0".into());
    ui.set_dns_custom_used(true);
    ui.set_dns_custom_good(true);
    save(&window, &dir, &format!("{lang}_dns"));

    // Log
    ui.set_page(2);
    ui.set_log_text("15:02:11 server: proxy (vless 1.2.3.4:443 grpc reality)\n15:02:11 routing: private-direct, ru-direct\n15:02:11 server check ok\n15:02:11 mixed inbound on 127.0.0.1:2080".into());
    save(&window, &dir, &format!("{lang}_log"));

    // Settings, then the Rust theme
    ui.set_page(0);
    ui.set_tab(2);
    ui.set_update("0.3.1".into());
    save(&window, &dir, &format!("{lang}_settings"));
    // the whole page
    ui.set_win_height(1180.0);
    window.set_size(slint::PhysicalSize::new(840, 2360));
    save(&window, &dir, &format!("{lang}_settings_whole"));
    ui.set_win_height(760.0);
    window.set_size(slint::PhysicalSize::new(840, 1520));
    let p = ui.global::<Pal>();
    p.set_deep(slint::Color::from_rgb_u8(0x16, 0x11, 0x0E));
    p.set_surface(slint::Color::from_rgb_u8(0x21, 0x1A, 0x16));
    p.set_line(slint::Color::from_rgb_u8(0x3A, 0x2E, 0x27));
    p.set_text(slint::Color::from_rgb_u8(0xF3, 0xEC, 0xE7));
    p.set_muted(slint::Color::from_rgb_u8(0xA8, 0x99, 0x8F));
    p.set_kelp(slint::Color::from_rgb_u8(0xF7, 0x4C, 0x00));
    ui.set_theme(1);
    ui.set_accent_selected(1);
    save(&window, &dir, &format!("{lang}_settings_rust"));
    ui.set_tab(0);
    ui.set_server_name("BOURBON-GRPC".into());
    ui.set_vpn_state(2);
    ui.set_fill(1.0);
    ui.set_status_title(t("Connected", "Подключено"));
    ui.set_status_sub("0:00:42".into());
    save(&window, &dir, &format!("{lang}_home_rust"));
    let _ = ui.get_profiles().row_count();
}
