<p align="center">
  <img src="docs/icon.png" width="112" height="112" alt="Kelp">
</p>

<h1 align="center">Kelp</h1>

<p align="center">
  A proxy client written in Rust for Android, Windows, macOS and Linux.<br>
  No ads, no account. Works with any provider's subscription.
</p>

<p align="center">
  <a href="https://github.com/letmedie666/kelp/releases/latest"><img src="https://img.shields.io/github/v/release/letmedie666/kelp?color=a3c46c&labelColor=0d1f1b&label=release" alt="Release"></a>
  <a href="https://github.com/letmedie666/kelp/actions/workflows/desktop.yml"><img src="https://github.com/letmedie666/kelp/actions/workflows/desktop.yml/badge.svg" alt="Build"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/letmedie666/kelp?color=a3c46c&labelColor=0d1f1b" alt="License"></a>
</p>

<p align="center">
  <a href="README.md">Русский</a> · English
</p>

<p align="center">
  <img src="docs/screens/home-082.png" width="23%" alt="Home">
  <img src="docs/screens/servers-082.png" width="23%" alt="Profiles">
  <img src="docs/screens/plan-082.png" width="23%" alt="Traffic left">
  <img src="docs/screens/settings-082.png" width="23%" alt="Settings">
</p>

Kelp has its own core instead of wrapping xray or sing-box: protocols, REALITY, TUN and routing are implemented in Rust (tokio, rustls, quinn, smoltcp, boringtun). The interface follows the system language, English or Russian.

## Download

| Platform | File | Requirements |
|---|---|---|
| Android | [arm64](https://github.com/letmedie666/kelp/releases/download/v0.8.1/kelp-0.8.1-arm64.apk) · [armv7](https://github.com/letmedie666/kelp/releases/download/v0.8.1/kelp-0.8.1-armv7.apk) | Android 8+ |
| Windows | [x64 zip](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-windows-x64.zip) | Windows 10, 11 |
| macOS | [universal zip](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-macos.zip) | macOS 11+, Apple silicon and Intel |
| Linux | [x64 tar.gz](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-linux-x64.tar.gz) | glibc 2.35+ |

Checksums: [sha256.txt](https://github.com/letmedie666/kelp/releases/download/v0.8.1/sha256.txt).

## Features

- One-tap connect, also from the Android quick settings
- Subscriptions from any provider, with traffic left and expiry date from `subscription-userinfo`
- Split routing: Russian sites and IPs can go direct
- Android: the whole phone through the VPN, per-app exclusions, custom DNS, IPv6, always-on VPN
- An excluded app cannot learn the VPN server's address, even by binding to `tun0` itself: Kelp checks the owner of every connection
- Moving from Wi-Fi to mobile data: connections start afresh at once, the VPN stays up
- Desktop: system proxy or all traffic through TUN, tray icon, start with the system
- Two dark themes, accent color

To add a provider, open Profiles, press "+" and paste the subscription link. Plain configs work too: `vless://`, `trojan://`, `ss://`, `hy2://`, `wg://` links, one per line or as a base64 list. On Android a server's link opens right from a chat, a subscription with a `kelp://add/<subscription url>` link.

## Protocols

| Protocol | Transports and options |
|---|---|
| VLESS | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS, REALITY, XTLS Vision |
| Trojan | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS |
| Shadowsocks | AEAD, 2022 (several users on one port too) |
| Hysteria 2 | Salamander, pinSHA256, port hopping (`mport`) |
| WireGuard | userspace, no driver · pre-shared key, reserved (WARP) |
| SOCKS5 | TCP and UDP · username and password |
| olcRTC | Android; Windows with the system proxy |

## FAQ

**macOS will not open the app.** The build is not signed by Apple. On first launch, go to System Settings → Privacy & Security → Open Anyway.

**Whole-computer mode does not start.** TUN needs admin rights. On Windows Kelp asks for them itself, on macOS and Linux start it with `sudo`. The system proxy works without them. If traffic does not pass through the tunnel (another VPN in the way, say), Kelp puts everything back by itself; details in `%APPDATA%\Kelp\kelp.log`.

**On Linux, sites do not go through the VPN in proxy mode.** Kelp sets the system proxy by itself only in GNOME and KDE. Elsewhere, point your browser or system at SOCKS5 or HTTP `127.0.0.1:2080`. The address is shown at the bottom of the settings screen.

## Build

```sh
cargo test -p kelp-core                  # core tests
./build-android.sh 0.8.1                 # arm64 and armv7 APKs into dist/
cargo build --release -p kelp-desktop    # desktop app
```

Android needs the Android SDK, NDK 27 and `cargo-ndk`. Linux and macOS are built in GitHub Actions.

The checks run there too: [every protocol](tests/interop.py) against real Xray, sing-box and Hysteria servers, [the app on an Android emulator](tests/android/run.py) (including attempts to get into the VPN from outside, network changes and a killed process) and [the program on Windows](tests/windows/run.py).

| Folder | Contents |
|---|---|
| `crates/core` | protocols, TLS and REALITY, TUN, routing, DNS |
| `crates/android` | JNI bridge |
| `crates/desktop` | Windows, macOS and Linux app on Slint |
| `crates/cli` | `kelp test <link>`: check a server from the command line |
| `apps/android` | Android app in Kotlin and Jetpack Compose |

## License

[GPL-3.0](LICENSE).
