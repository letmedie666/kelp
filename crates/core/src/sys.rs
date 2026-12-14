//! OS glue: binding outbound sockets to the physical interface (so they bypass
//! our own TUN) and system route/DNS setup for TUN mode.
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

/// Time since the device was started, sleep included. `Instant` stands still while the device
/// sleeps; the servers and the routers on the way do not, and forget connections meanwhile.
pub fn world() -> std::time::Duration {
    #[cfg(unix)]
    {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
        // SAFETY: writes one timespec, which is right here.
        let t = unsafe {
            let mut t: libc::timespec = std::mem::zeroed();
            libc::clock_gettime(CLOCK, &mut t);
            t
        };
        std::time::Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    }
    #[cfg(windows)]
    // SAFETY: no arguments.
    std::time::Duration::from_millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
}

/// Hours, minutes and seconds of a moment on this device's clock.
pub fn local_time(t: std::time::SystemTime) -> (u32, u32, u32) {
    let unix = t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let s = (unix + utc_offset(unix)).rem_euclid(86_400) as u32;
    (s / 3600, s / 60 % 60, s % 60)
}

/// Seconds east of UTC at a moment (summer time included).
pub fn utc_offset(unix: i64) -> i64 {
    #[cfg(unix)]
    {
        // SAFETY: localtime_r writes only into the struct it is given.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            let t = unix as libc::time_t;
            if libc::localtime_r(&t, &mut tm).is_null() {
                return 0;
            }
            tm.tm_gmtoff as i64
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
        use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};
        // 100 ns steps since 1601
        let ticks = (unix + 11_644_473_600) * 10_000_000;
        let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
        // SAFETY: plain conversions between structs on this stack.
        unsafe {
            let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
            let mut back: FILETIME = std::mem::zeroed();
            if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 || SystemTimeToFileTime(&local, &mut back) == 0 {
                return 0;
            }
            let l = ((back.dwHighDateTime as i64) << 32) | back.dwLowDateTime as i64;
            (l / 10_000_000) - (ticks / 10_000_000)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = unix;
        0
    }
}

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
    // Data nobody confirms for a minute and a half means the line is dead. The system itself would
    // wait for a quarter of an hour, and the app's connection would hang as long.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let _ = s.set_tcp_user_timeout(Some(std::time::Duration::from_secs(90)));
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
    // Packets come in bursts; the default (64 KB on Windows) loses the tail of each, and one lost
    // packet costs a tunnel far more than the memory. The system cuts this to what it allows.
    let _ = s.set_recv_buffer_size(4 << 20);
    let _ = s.set_send_buffer_size(1 << 20);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_clock() {
        let off = utc_offset(1_797_000_000);
        assert!(off % 900 == 0 && (-12 * 3600..=14 * 3600).contains(&off), "{off}");
        let (h, m, s) = local_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_797_000_000));
        assert_eq!((h * 3600 + m * 60 + s) as i64, (1_797_000_000 + off).rem_euclid(86_400));
    }
}
