<p align="center">
  <img src="docs/banner.png" width="100%" alt="Kelp: лёгкий VPN-клиент на Rust для Android, Windows, macOS и Linux">
</p>

<p align="center">
  <a href="https://cdn.osmiumvps.com/app/"><b>Скачать</b></a>&nbsp;&nbsp;·&nbsp;&nbsp;<a href="https://github.com/letmedie666/kelp/releases/latest">Релизы</a>&nbsp;&nbsp;·&nbsp;&nbsp;<a href="https://t.me/bourbonvpnbot">Бот BOURBON VPN</a>&nbsp;&nbsp;·&nbsp;&nbsp;<a href="#english">English</a>
</p>

<p align="center">
  <a href="https://github.com/letmedie666/kelp/releases/latest"><img src="https://img.shields.io/github/v/release/letmedie666/kelp?label=release&color=a3c46c&labelColor=15302a" alt="release"></a>
  <img src="https://img.shields.io/badge/core-Rust-a3c46c?labelColor=15302a" alt="Rust">
  <img src="https://img.shields.io/badge/Android-Kotlin%20%2B%20Compose-a3c46c?labelColor=15302a" alt="Android">
  <img src="https://img.shields.io/badge/desktop-Slint-a3c46c?labelColor=15302a" alt="Slint">
</p>

Без рекламы и регистрации. Подключение в одно нажатие, российские сайты можно пускать напрямую,
подписки любого провайдера с остатком трафика и датой окончания.

<p align="center">
  <img src="docs/screens/showcase.png" width="100%" alt="Главная, профили и настройки">
</p>

<p align="center"><sub>Две темы: зелёная Kelp и оранжевая Rust, цвет акцента выбирается в настройках.</sub></p>

## Что умеет

- **Протоколы:** VLESS (TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP; TLS, REALITY, XTLS Vision поверх REALITY),
  Trojan, Shadowsocks (AEAD и 2022), Hysteria 2 (Salamander, pinSHA256), WireGuard, olcRTC (Android).
- **Подписки любого провайдера:** ссылка `https://…` или список конфигов. Kelp обновляет подписку сам
  и показывает остаток трафика и дату из заголовка `subscription-userinfo`.
- **Рунет напрямую:** российские сайты и IP идут мимо VPN, всё остальное через сервер.
- **Бесплатный тариф BOURBON VPN:** 10 ГБ в месяц при первом запуске, без Telegram и аккаунта.
- **Android:** весь телефон через VPN (VpnService), приложения-исключения, свой DNS, IPv6.
- **Компьютер:** системный прокси (ничего больше на ПК не меняется) или режим «весь компьютер» (TUN, нужны права администратора).

**Платформы:** Android 8+ (arm64, armv7), Windows 10/11 x64, Linux x64, macOS 11+ (Apple silicon и Intel). iOS пока нет.

Linux и macOS собираются в GitHub Actions при каждом релизе. На macOS программа не подписана Apple: первый раз откройте её
через правый клик → «Открыть». Режим «весь компьютер» на Linux и macOS нужно запускать через `sudo`; системный прокси Kelp
включает сам (macOS, GNOME, KDE), на других рабочих столах укажите прокси `127.0.0.1:2080` вручную.

## Установка

| Платформа | Файл | Как запустить |
|---|---|---|
| Android 8+ | `kelp-*-arm64.apk` (старые телефоны: `armv7`) | открыть APK, разрешить установку |
| Windows 10/11 | `Kelp-*-windows-x64.zip` | распаковать, запустить `Kelp.exe` |
| macOS 11+ | `Kelp-*-macos.zip` | перетащить в «Программы», первый раз правый клик → «Открыть» |
| Linux x64 | `Kelp-*-linux-x64.tar.gz` | распаковать, запустить `./kelp` |

Все файлы и `sha256.txt` лежат в [релизах](https://github.com/letmedie666/kelp/releases/latest) и на [странице загрузки](https://cdn.osmiumvps.com/app/).

## Устройство

| Папка | Что там |
|---|---|
| `crates/core` | ядро: протоколы, TLS/REALITY, TUN, маршрутизация, DNS |
| `crates/android` | JNI-мост для приложения |
| `crates/desktop` | программа для Windows, macOS и Linux (Slint) |
| `crates/cli` | `kelp` для командной строки (`kelp test <ссылка>`: пинг через сервер) |
| `apps/android` | приложение на Kotlin + Jetpack Compose |

## Сборка

```sh
cargo test -p kelp-core                    # тесты ядра
./build-android.sh 0.7.0                   # APK для arm64 и armv7 -> dist/
cargo build --release -p kelp-desktop      # Kelp.exe (рядом нужен wintun.dll для режима TUN)
```

Скриншоты всех экранов без телефона и без окна:

```sh
cd apps/android && ./gradlew testDebugUnitTest --tests '*Screens*'   # -> app/build/shots
cargo run --release -p kelp-desktop --example shots --features shots -- out ru
```

Для Android нужны Android SDK, NDK 27 и `cargo-ndk`.


## English

Kelp is a lightweight VPN client with a Rust core: Android (Kotlin + Compose) and desktop (Slint) for Windows, macOS and Linux.
It speaks VLESS (TCP/WS/HTTPUpgrade/gRPC/XHTTP, TLS, REALITY, Vision), Trojan, Shadowsocks (AEAD, 2022), Hysteria 2 and WireGuard,
imports any provider's subscription, shows the remaining traffic from `subscription-userinfo`, and can route Russian sites directly.
Downloads: [releases](https://github.com/letmedie666/kelp/releases/latest). The UI is in Russian and English.
