<p align="center">
  <img src="docs/icon.png" width="112" height="112" alt="Kelp">
</p>

<h1 align="center">Kelp</h1>

<p align="center">
  VPN-клиент на Rust для Android, Windows, macOS и Linux.<br>
  Без рекламы и аккаунта. Подписка любого провайдера, российские сайты напрямую.
</p>

<p align="center">
  <a href="https://cdn.osmiumvps.com/app/"><img src="https://img.shields.io/badge/Скачать-a3c46c?style=for-the-badge" alt="Скачать" height="36"></a>
</p>

<p align="center">
  <a href="https://github.com/letmedie666/kelp/releases/latest"><img src="https://img.shields.io/github/v/release/letmedie666/kelp?color=a3c46c&labelColor=0d1f1b&label=release" alt="Release"></a>
  <a href="https://github.com/letmedie666/kelp/actions/workflows/desktop.yml"><img src="https://github.com/letmedie666/kelp/actions/workflows/desktop.yml/badge.svg" alt="Build"></a>
</p>

<p align="center">
  <a href="#скачать">Скачать</a> ·
  <a href="#возможности">Возможности</a> ·
  <a href="#протоколы">Протоколы</a> ·
  <a href="#вопросы">Вопросы</a> ·
  <a href="#сборка">Сборка</a> ·
  <a href="README.en.md">English</a>
</p>

<p align="center">
  <img src="docs/screens/home-082.png" width="23%" alt="Главный экран">
  <img src="docs/screens/servers-082.png" width="23%" alt="Профили">
  <img src="docs/screens/plan-082.png" width="23%" alt="Остаток трафика">
  <img src="docs/screens/settings-082.png" width="23%" alt="Настройки">
</p>

## Скачать

| Платформа | Файл | Требования |
|---|---|---|
| Android | [arm64](https://github.com/letmedie666/kelp/releases/download/v0.8.1/kelp-0.8.1-arm64.apk) · [armv7](https://github.com/letmedie666/kelp/releases/download/v0.8.1/kelp-0.8.1-armv7.apk) | Android 8+ |
| Windows | [x64 zip](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-windows-x64.zip) | Windows 10, 11 |
| macOS | [universal zip](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-macos.zip) | macOS 11+, Apple silicon и Intel |
| Linux | [x64 tar.gz](https://github.com/letmedie666/kelp/releases/download/v0.8.1/Kelp-0.4.0-linux-x64.tar.gz) | glibc 2.35+ |

Контрольные суммы: [sha256.txt](https://github.com/letmedie666/kelp/releases/download/v0.8.1/sha256.txt).

## Возможности

- Подключение в одно нажатие, на телефоне ещё и кнопкой в шторке
- Подписки любого провайдера, остаток трафика и дата окончания из `subscription-userinfo`
- Российские сайты и IP мимо VPN
- Android: весь телефон через VPN, приложения-исключения, свой DNS, IPv6, постоянный VPN
- Приложение из исключений не узнает адрес VPN-сервера, даже если полезет прямо в `tun0`: Kelp проверяет, чьё каждое соединение
- Wi-Fi сменился на мобильную сеть: соединения сразу идут заново, VPN не падает
- Компьютер: системный прокси или весь трафик через TUN, значок в трее, запуск вместе с системой
- Две темы, выбор цвета акцента, русский и английский интерфейс

Чтобы добавить своего провайдера, откройте «Профили», нажмите «+» и вставьте ссылку на подписку. Подойдут и сами конфиги: ссылки `vless://`, `trojan://`, `ss://`, `hy2://`, `wg://` по одной на строку или список в base64. На Android ссылку на сервер можно открыть прямо из чата, а подписку ссылкой `kelp://add/<адрес подписки>`.

## Протоколы

| Протокол | Транспорты и опции |
|---|---|
| VLESS | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS, REALITY, XTLS Vision |
| Trojan | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS |
| Shadowsocks | AEAD, 2022 (и с несколькими пользователями на порту) |
| Hysteria 2 | Salamander, pinSHA256, смена портов (`mport`) |
| WireGuard | без драйвера, внутри приложения · pre-shared key, reserved (WARP) |
| SOCKS5 | TCP и UDP · логин и пароль |
| olcRTC | Android; Windows через системный прокси |

## Вопросы

**macOS не даёт открыть приложение.** Сборка не подписана Apple. При первом запуске откройте её через «Системные настройки» → «Конфиденциальность и безопасность» → «Всё равно открыть».

**Режим «весь компьютер» не включается.** TUN требует прав администратора. На Windows Kelp попросит их сам, на macOS и Linux запустите его через `sudo`. Без них работает системный прокси. Если трафик через туннель не проходит (например, мешает другой VPN), Kelp сам вернёт всё как было; подробности в `%APPDATA%\Kelp\kelp.log`.

**На Linux сайты не идут через VPN в режиме прокси.** Kelp сам настраивает прокси только в GNOME и KDE. В других окружениях укажите в браузере или системе SOCKS5 или HTTP `127.0.0.1:2080`. Адрес показан внизу экрана настроек.

## Сборка

```sh
cargo test -p kelp-core                  # тесты ядра
./build-android.sh 0.8.1                 # APK arm64 и armv7 в dist/
cargo build --release -p kelp-desktop    # программа для компьютера
```

Для Android нужны Android SDK, NDK 27 и `cargo-ndk`. Linux и macOS собираются в GitHub Actions.

Там же проверки: [все протоколы](tests/interop.py) с настоящими серверами Xray, sing-box и Hysteria, [приложение на эмуляторе Android](tests/android/run.py) (в том числе попытки пролезть в VPN снаружи, смена сети, убитый процесс) и [программа на Windows](tests/windows/run.py).

| Папка | Что внутри |
|---|---|
| `crates/core` | протоколы, TLS и REALITY, TUN, маршрутизация, DNS |
| `crates/android` | JNI-мост |
| `crates/desktop` | приложение для Windows, macOS и Linux на Slint |
| `crates/cli` | `kelp test <ссылка>`: проверка сервера из командной строки |
| `apps/android` | Android-приложение на Kotlin и Jetpack Compose |

## Лицензия

[GPL-3.0](LICENSE). Можно использовать, менять и распространять, но форки тоже должны оставаться открытыми.
