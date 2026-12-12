//! OS glue: binding outbound sockets to the physical interface (so they bypass
//! our own TUN) and system route/DNS setup for TUN mode.
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

static BIND_IF: AtomicU32 = AtomicU32::new(0);
static BIND_IF_NAME: Mutex<String> = Mutex::new(String::new());

/// Outbound sockets created after this call are bound to the given interface.
pub fn set_bind_interface(index: u32, name: &str) {
    BIND_IF.store(index, Ordering::Relaxed);
    *BIND_IF_NAME.lock().unwrap() = name.to_string();
}

fn bind_if(s: &socket2::Socket, v6: bool) -> io::Result<()> {
    let idx = BIND_IF.load(Ordering::Relaxed);
    if idx == 0 {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_IP, IPPROTO_IPV6, SOCKET};
        const IP_UNICAST_IF: i32 = 31;
        const IPV6_UNICAST_IF: i32 = 31;
        // IPv4 wants the index in network byte order, IPv6 in host order.
        let (level, opt, val) = if v6 { (IPPROTO_IPV6, IPV6_UNICAST_IF, idx) } else { (IPPROTO_IP, IP_UNICAST_IF, idx.to_be()) };
        // SAFETY: valid socket handle and a 4-byte option value.
        let r = unsafe { setsockopt(s.as_raw_socket() as SOCKET, level, opt, &val as *const u32 as *const u8, 4) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let _ = v6;
        let name = BIND_IF_NAME.lock().unwrap().clone();
        if !name.is_empty() {
            s.bind_device(Some(name.as_bytes()))?;
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        let n = std::num::NonZeroU32::new(idx);
        if v6 {
            s.bind_device_by_index_v6(n)?;
        } else {
            s.bind_device_by_index_v4(n)?;
        }
    }
    Ok(())
}

pub fn tcp_socket(sa: &SocketAddr) -> io::Result<tokio::net::TcpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::for_address(*sa), Type::STREAM, Some(Protocol::TCP))?;
    // Loopback can't be bound to a physical interface (WSAEADDRNOTAVAIL on Windows).
    if !sa.ip().is_loopback() {
        bind_if(&s, sa.is_ipv6())?;
    }
    s.set_nonblocking(true)?;
    let std: std::net::TcpStream = s.into();
    Ok(tokio::net::TcpSocket::from_std_stream(std))
}

/// UDP socket for talking to `dst` (bound to the physical interface unless dst is loopback).
pub fn std_udp_socket_for(dst: &SocketAddr) -> io::Result<std::net::UdpSocket> {
    std_udp(dst.is_ipv6(), !dst.ip().is_loopback())
}

pub fn std_udp_socket(v6: bool) -> io::Result<std::net::UdpSocket> {
    std_udp(v6, true)
}

fn std_udp(v6: bool, bind: bool) -> io::Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(if v6 { Domain::IPV6 } else { Domain::IPV4 }, Type::DGRAM, Some(Protocol::UDP))?;
    if bind {
        bind_if(&s, v6)?;
    }
    let any: SocketAddr = if v6 { "[::]:0".parse().unwrap() } else { "0.0.0.0:0".parse().unwrap() };
    s.bind(&any.into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

pub fn udp_socket_for(dst: &SocketAddr) -> io::Result<tokio::net::UdpSocket> {
    tokio::net::UdpSocket::from_std(std_udp_socket_for(dst)?)
}

fn run(cmd: &str, args: &[&str]) -> io::Result<()> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("{cmd} {}: {}", args.join(" "), String::from_utf8_lossy(&out.stdout).trim())));
    }
    Ok(())
}

/// Default (physical) interface: (index, name).
pub fn default_interface() -> io::Result<(u32, String)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::NetworkManagement::IpHelper::GetBestInterface;
        let mut idx = 0u32;
        let dst = u32::from_ne_bytes([8, 8, 8, 8]);
        // SAFETY: plain out-parameter call.
        let r = unsafe { GetBestInterface(dst, &mut idx) };
        if r != 0 {
            return Err(io::Error::other(format!("GetBestInterface failed: {r}")));
        }
        Ok((idx, String::new()))
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let t = std::fs::read_to_string("/proc/net/route")?;
        for l in t.lines().skip(1) {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() > 2 && f[1] == "00000000" {
                let name = f[0].to_string();
                let idx = std::fs::read_to_string(format!("/sys/class/net/{name}/ifindex"))?.trim().parse().unwrap_or(0);
                return Ok((idx, name));
            }
        }
        Err(io::Error::other("no default route"))
    }
    #[cfg(target_os = "macos")]
    {
        // "route -n get default" prints "interface: en0"
        let out = std::process::Command::new("route").args(["-n", "get", "default"]).output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let name = text.lines().find_map(|l| l.trim().strip_prefix("interface:")).map(|n| n.trim().to_string()).ok_or_else(|| io::Error::other("no default route"))?;
        let c = std::ffi::CString::new(name.clone()).map_err(io::Error::other)?;
        // SAFETY: a NUL-terminated interface name.
        let idx = unsafe { libc::if_nametoindex(c.as_ptr()) };
        if idx == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((idx, name))
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        Err(io::Error::new(io::ErrorKind::Unsupported, "auto_route not supported on this OS yet"))
    }
}

/// Routes everything into the TUN; undone on drop (and by the OS when the adapter goes away).
pub struct RouteGuard {
    undo: Vec<(String, Vec<String>)>,
}

impl Drop for RouteGuard {
    fn drop(&mut self) {
        for (c, a) in self.undo.iter().rev() {
            let args: Vec<&str> = a.iter().map(|s| s.as_str()).collect();
            let _ = run(c, &args);
        }
    }
}

pub fn setup_routes(tun_index: u32, tun_name: &str, dns: &str, v6: bool) -> io::Result<RouteGuard> {
    let mut g = RouteGuard { undo: Vec::new() };
    #[cfg(windows)]
    {
        let _ = tun_name;
        let i = tun_index.to_string();
        let iface = format!("interface={i}");
        run("netsh", &["interface", "ipv4", "set", "interface", &i, "metric=1"])?;
        for p in ["0.0.0.0/1", "128.0.0.0/1"] {
            let prefix = format!("prefix={p}");
            run("netsh", &["interface", "ipv4", "add", "route", &prefix, &iface, "nexthop=0.0.0.0", "metric=1", "store=active"])?;
            g.undo.push(("netsh".into(), vec!["interface".into(), "ipv4".into(), "delete".into(), "route".into(), prefix, iface.clone(), "nexthop=0.0.0.0".into(), "store=active".into()]));
        }
        if v6 {
            for p in ["::/1", "8000::/1"] {
                let prefix = format!("prefix={p}");
                if run("netsh", &["interface", "ipv6", "add", "route", &prefix, &iface, "nexthop=::", "metric=1", "store=active"]).is_ok() {
                    g.undo.push(("netsh".into(), vec!["interface".into(), "ipv6".into(), "delete".into(), "route".into(), prefix, iface.clone(), "nexthop=::".into(), "store=active".into()]));
                }
            }
        }
        // Windows' DNS client may not see a fresh adapter for a few seconds.
        let mut last = Ok(());
        for _ in 0..20 {
            last = run("netsh", &["interface", "ipv4", "set", "dnsservers", &format!("name={i}"), "source=static", &format!("address={dns}"), "register=none", "validate=no"]);
            if last.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if let Err(e) = last {
            log::warn!("tun dns: {e}");
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let _ = (tun_index, dns);
        for p in ["0.0.0.0/1", "128.0.0.0/1"] {
            run("ip", &["route", "add", p, "dev", tun_name])?;
            g.undo.push(("ip".into(), vec!["route".into(), "del".into(), p.into(), "dev".into(), tun_name.into()]));
        }
        if v6 {
            for p in ["::/1", "8000::/1"] {
                if run("ip", &["-6", "route", "add", p, "dev", tun_name]).is_ok() {
                    g.undo.push(("ip".into(), vec!["-6".into(), "route".into(), "del".into(), p.into(), "dev".into(), tun_name.into()]));
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Two halves of the address space beat the default route without touching it; DNS to any
        // resolver then goes through the tunnel and is answered there.
        let _ = (tun_index, dns);
        for p in ["0.0.0.0/1", "128.0.0.0/1"] {
            run("route", &["-q", "-n", "add", "-inet", p, "-interface", tun_name])?;
            g.undo.push(("route".into(), vec!["-q".into(), "-n".into(), "delete".into(), "-inet".into(), p.into(), "-interface".into(), tun_name.into()]));
        }
        if v6 {
            for p in ["::/1", "8000::/1"] {
                if run("route", &["-q", "-n", "add", "-inet6", p, "-interface", tun_name]).is_ok() {
                    g.undo.push(("route".into(), vec!["-q".into(), "-n".into(), "delete".into(), "-inet6".into(), p.into(), "-interface".into(), tun_name.into()]));
                }
            }
        }
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android", target_os = "macos")))]
    {
        let _ = (tun_index, tun_name, dns, v6);
        return Err(io::Error::new(io::ErrorKind::Unsupported, "auto_route not supported on this OS yet"));
    }
    #[allow(unreachable_code)]
    Ok(g)
}
