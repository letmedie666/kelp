use kelp_core::config::Config;

fn usage() -> ! {
    eprintln!("kelp {} \nusage: kelp run -c config.json\n       kelp link <share-link>   (print parsed outbound)", env!("CARGO_PKG_VERSION"));
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("run") => {
            let path = match (args.get(2).map(|s| s.as_str()), args.get(3)) {
                (Some("-c"), Some(p)) => p.clone(),
                _ => "config.json".into(),
            };
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
                eprintln!("read {path}: {e}");
                std::process::exit(1)
            });
            let cfg: Config = serde_json_from_str(&text);
            kelp_core::logger::init(&cfg.log_level);
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
            let r = rt.block_on(async {
                tokio::select! {
                    r = kelp_core::engine::run(cfg) => r,
                    _ = tokio::signal::ctrl_c() => Ok(()),
                }
            });
            if let Err(e) = r {
                log::error!("{e}");
                std::process::exit(1);
            }
        }
        Some("test") | Some("speed") => {
            let Some(l) = args.get(2) else { usage() };
            kelp_core::logger::init("warn");
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
            let ob = kelp_core::tools::outbound_from_link(l).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1)
            });
            rt.block_on(async {
                match kelp_core::tools::ping_test(&ob).await {
                    Ok(d) => println!("ping: {} ms", d.as_millis()),
                    Err(e) => println!("url test failed: {e} ({})", kelp_core::tools::explain(&e)),
                }
                if args[1] == "speed" {
                    match kelp_core::tools::download(&ob, 5).await {
                        Ok(b) => println!("download: {:.1} Mbit/s", b / 1e6),
                        Err(e) => println!("download failed: {e}"),
                    }
                    match kelp_core::tools::upload(&ob, 5).await {
                        Ok(b) => println!("upload: {:.1} Mbit/s", b / 1e6),
                        Err(e) => println!("upload failed: {e}"),
                    }
                }
            });
        }
        Some("link") => match args.get(2).map(|l| kelp_core::link::parse(l)) {
            Some(Ok(o)) => println!("{o:#?}"),
            Some(Err(e)) => {
                eprintln!("{e}");
                std::process::exit(1)
            }
            None => usage(),
        },
        _ => usage(),
    }
}

fn serde_json_from_str(t: &str) -> Config {
    kelp_core::config::parse(t).unwrap_or_else(|e| {
        eprintln!("config: {e}");
        std::process::exit(1)
    })
}
