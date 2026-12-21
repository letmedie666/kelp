//! TUN inbound: whole-device traffic. TCP goes through a userspace stack (`netstack`), UDP and DNS
//! are handled packet by packet (`udp`, `dnsfwd`).
use super::udp::Flows;
use crate::config::InboundConfig;
use crate::engine::Engine;
use crate::packet::{self, Packet};
use crate::router::Network;
use crate::util::{invalid, other};
use crate::{netstack, owner};
use log::{debug, info};
use std::io;
use std::net::IpAddr;
use std::sync::Arc;

/// DNS server address announced on the TUN; every port-53 packet is hijacked anyway.
const TUN_DNS: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(172, 19, 0, 2));

/// Opens the system's VPN interface and returns its descriptor, which is the engine's from then on.
pub type Opener = Arc<dyn Fn() -> io::Result<i32> + Send + Sync>;
static OPENER: std::sync::Mutex<Option<Opener>> = std::sync::Mutex::new(None);

/// Where the TUN comes from on Android (VpnService). It is called only when the server has answered,
/// so a dead server never leaves the phone without internet.
pub fn set_opener(o: Option<Opener>) {
    *OPENER.lock().unwrap() = o;
}

fn open_device(ib: &InboundConfig) -> io::Result<tun_rs::AsyncDevice> {
    let opener = OPENER.lock().unwrap().clone();
    if let Some(open) = opener {
        let fd = open()?;
        #[cfg(unix)]
        // SAFETY: the opener gives its descriptor away; the device owns and closes it.
        return unsafe { tun_rs::AsyncDevice::from_fd(fd) };
        #[cfg(not(unix))]
        {
            let _ = fd;
            return Err(invalid("tun fd is only supported on unix"));
        }
    }
    #[cfg(target_os = "android")]
    {
        let _ = ib;
        return Err(invalid("tun: on Android the interface comes from VpnService"));
    }
    #[cfg(not(target_os = "android"))]
    {
    let mtu = if ib.mtu == 0 { 1500 } else { ib.mtu };
    let mut b = tun_rs::DeviceBuilder::new().mtu(mtu);
    // macOS names its tunnels utunN itself; elsewhere ours is called "kelp"
    #[cfg(not(target_os = "macos"))]
    {
        b = b.name(if ib.name.is_empty() { "kelp".to_string() } else { ib.name.clone() });
    }
    #[cfg(windows)]
    {
        // wintun.dll next to the executable
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            b = b.wintun_file(dir.join("wintun.dll").to_string_lossy().into_owned());
        }
    }
    let addrs = if ib.address.is_empty() { vec!["172.19.0.1/30".to_string(), "fdfe:dcba:9876::1/126".to_string()] } else { ib.address.clone() };
    for a in &addrs {
        let (ip, len) = a.split_once('/').unwrap_or((a.as_str(), "32"));
        let len: u8 = len.parse().map_err(|_| invalid("tun: bad prefix"))?;
        match ip.parse::<IpAddr>().map_err(|_| invalid("tun: bad address"))? {
            IpAddr::V4(v4) => b = b.ipv4(v4, len, None),
            IpAddr::V6(v6) => b = b.ipv6(v6, len),
        }
    }
    b.build_async()
    }
}

pub async fn serve(ib: InboundConfig, e: Arc<Engine>) -> io::Result<()> {
    let auto = ib.auto_route;
    if auto {
        let (idx, name) = crate::sys::default_interface()?;
        crate::sys::set_bind_interface(idx, &name);
        info!("outbound traffic bound to interface {idx} {name}");
        e.prime_servers().await;
    }
    // Whatever way this future ends (error, stop, drop), the "up" flag goes down.
    struct Down;
    impl Drop for Down {
        fn drop(&mut self) {
            crate::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
            crate::stats::STAGE.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let _down = Down;
    crate::engine::TUN_UP.store(false, std::sync::atomic::Ordering::Relaxed);
    let proxy = e.outbound(&e.router.final_tag())?;
    crate::stats::reset();
    crate::stats::stage(crate::stats::STARTING);
    // The server first: nothing on the device changes unless it answers.
    crate::health::first_check(&proxy).await?;
    crate::stats::stage(crate::stats::ANSWERED);
    let dev = {
        // asking the system for the interface blocks; and the device wants a runtime around it
        let (ib, rt) = (ib.clone(), tokio::runtime::Handle::current());
        tokio::task::spawn_blocking(move || {
            let _in = rt.enter();
            open_device(&ib)
        })
        .await
        .map_err(other)??
    };
    let dev = Arc::new(dev);
    #[cfg(target_os = "android")]
    let _routes: Option<()> = None;
    #[cfg(not(target_os = "android"))]
    let _routes = if auto {
        let idx = dev.if_index()?;
        let name = dev.name().unwrap_or_default();
        let v6 = ib.address.is_empty() || ib.address.iter().any(|a| a.contains(':'));
        let g = tokio::task::spawn_blocking(move || crate::sys::setup_routes(idx, &name, &TUN_DNS.to_string(), v6)).await.map_err(other)??;
        info!("routes set via tun (if {idx})");
        Some(g)
    } else {
        None
    };
    let mtu = if ib.mtu == 0 { 1500 } else { ib.mtu as usize };
    let netstack::Parts { stack, input, mut output, answers, mut accept } = netstack::new(mtu)?;
    info!("tun inbound up (mtu {mtu})");
    crate::engine::TUN_UP.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::stats::stage(crate::stats::UP_STAGE);
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(stack.run());
    let mut flows = Flows::new(e.clone(), answers);
    let dns = flows.dns.clone();
    let d1 = dev.clone();
    tasks.spawn(async move {
        let mut buf = vec![0u8; 65536];
        let mut pieces = packet::Reassembly::default();
        loop {
            let n = d1.recv(&mut buf).await?;
            match packet::read(&buf[..n], &mut pieces) {
                Packet::Udp { src, dst, data } => flows.packet(src, dst, &data),
                Packet::Other => input.send(buf[..n].to_vec()).await.map_err(|_| invalid("tun: stack closed"))?,
                Packet::Nothing => {}
            }
        }
    });
    let d2 = dev.clone();
    tasks.spawn(async move {
        while let Some(pkt) = output.recv().await {
            if let Err(err) = d2.send(&pkt).await {
                debug!("tun write: {err}");
            }
        }
        Ok(())
    });
    let e2 = e.clone();
    tasks.spawn(async move {
        while let Some(mut s) = accept.recv().await {
            let (e, dns) = (e2.clone(), dns.clone());
            tokio::spawn(async move {
                let dst = s.dst;
                if !owner::allowed(Network::Tcp, s.src, dst).await {
                    return s.abort();
                }
                let r = if dst.ip() != TUN_DNS {
                    e.handle_tcp_tun(&mut s, dst).await
                } else if dst.port() == 53 {
                    dns.serve_tcp(&mut s, &e).await
                } else {
                    // Our DNS address only speaks plain DNS: refuse DoT (853) and the rest at once
                    // instead of dialing a private address that does not exist (10 s timeouts).
                    Err(io::ErrorKind::ConnectionRefused.into())
                };
                if let Err(err) = r {
                    debug!("tun tcp {dst}: {err}");
                    s.abort(); // the app hears about it at once
                }
            });
        }
        Ok(())
    });
    #[cfg(not(target_os = "android"))]
    if auto {
        tasks.spawn(self_check());
    }
    let e2 = e.clone();
    tasks.spawn(async move { Err(crate::health::watchdog(&e2.health, proxy).await) });
    let r = match tasks.join_next().await {
        Some(Ok(r)) => r,
        Some(Err(err)) => Err(other(err)),
        None => Ok(()),
    };
    // Stop every pump before the routes guard and the device are dropped.
    tasks.shutdown().await;
    if let Err(err) = &r {
        log::error!("tun stopped: {err}");
    }
    r
}

/// After the routes are set: the system's own way out, its DNS first, then a connection, must go
/// through the tunnel. Another VPN or a network filter on the computer can swallow what the routes
/// send in; then the routes come off at once (the error ends [serve]) instead of leaving the computer
/// without internet. Kelp's own sockets are not tied to the physical interface here, so they take
/// the routes like any app.
#[cfg(not(target_os = "android"))]
async fn self_check() -> io::Result<()> {
    use std::time::Duration;
    const HOSTS: [&str; 3] = ["www.google.com:443", "cloudflare.com:443", "www.microsoft.com:443"];
    let mut why = String::new();
    for round in 0..4 {
        tokio::time::sleep(Duration::from_millis(if round == 0 { 700 } else { 2_500 })).await;
        for h in HOSTS {
            let addrs = match tokio::time::timeout(Duration::from_secs(4), tokio::net::lookup_host(h)).await {
                Ok(Ok(a)) => a.collect::<Vec<_>>(),
                Ok(Err(e)) => { why = format!("dns {h}: {e}"); continue; }
                Err(_) => { why = format!("dns {h}: timeout"); continue; }
            };
            let Some(a) = addrs.into_iter().find(|a| a.is_ipv4()) else { why = format!("dns {h}: no address"); continue };
            match tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(a)).await {
                Ok(Ok(_)) => {
                    info!("tun self-check passed ({h})");
                    return std::future::pending().await;
                }
                Ok(Err(e)) => why = format!("connect {a}: {e}"),
                Err(_) => why = format!("connect {a}: timeout"),
            }
        }
        log::warn!("tun self-check round {round}: {why}");
    }
    Err(io::Error::other(format!("[tun] traffic did not pass through the tunnel ({why}); routes removed")))
}
