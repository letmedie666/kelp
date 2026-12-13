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
  <a href="#bourbon-vpn">BOURBON VPN</a> ·
  <a href="#возможности">Возможности</a> ·
  <a href="#протоколы">Протоколы</a> ·
  <a href="#вопросы">Вопросы</a> ·
  <a href="#сборка">Сборка</a>
</p>

<p align="center">
  <img src="docs/screens/home.png" width="23%" alt="Главный экран">
  <img src="docs/screens/servers.png" width="23%" alt="Профили">
  <img src="docs/screens/plan.png" width="23%" alt="Остаток трафика">
  <img src="docs/screens/settings.png" width="23%" alt="Настройки">
</p>

## Скачать

| Платформа | Файл | Требования |
|---|---|---|
| Android | [arm64](https://github.com/letmedie666/kelp/releases/download/v0.6.9/kelp-0.6.9-arm64.apk) · [armv7](https://github.com/letmedie666/kelp/releases/download/v0.6.9/kelp-0.6.9-armv7.apk) | Android 8+ |
| Windows | [x64 zip](https://github.com/letmedie666/kelp/releases/download/v0.6.9/Kelp-0.2-windows-x64.zip) | Windows 10, 11 |
| macOS | [universal zip](https://github.com/letmedie666/kelp/releases/download/v0.6.9/Kelp-0.2.0-macos.zip) | macOS 11+, Apple silicon и Intel |
| Linux | [x64 tar.gz](https://github.com/letmedie666/kelp/releases/download/v0.6.9/Kelp-0.2.0-linux-x64.tar.gz) | glibc 2.35+ |

Контрольные суммы: [sha256.txt](https://github.com/letmedie666/kelp/releases/download/v0.6.9/sha256.txt).

## BOURBON VPN

Kelp работает с любым провайдером, а с BOURBON VPN сразу: при первом запуске приложение само получает бесплатный тариф.

| | Бесплатно | Подписка |
|---|---|---|
| Цена | 0 ₽ | 100 ₽ в месяц, за год 960 ₽ |
| Трафик | 10 ГБ в месяц | без лимита |
| Claude | нет | работает |
| Протоколы | gRPC, Hysteria 2, REALITY, RTC | все, плюс XHTTP |
| Регистрация | не нужна | оплата в [@bourbonvpnbot](https://t.me/bourbonvpnbot) |

Оплата через СБП, криптовалюту или звёзды Telegram. В приложении кнопка «Убрать лимит» ведёт в бота, после оплаты лимит снимается сам.

## Возможности

- Подключение в одно нажатие
- Подписки любого провайдера, остаток трафика и дата окончания из `subscription-userinfo`
- Российские сайты и IP мимо VPN
- Android: весь телефон через VPN, приложения-исключения, свой DNS, IPv6
- Компьютер: системный прокси или весь трафик через TUN
- Две темы, выбор цвета акцента, русский и английский интерфейс

Чтобы добавить своего провайдера, откройте «Профили» → «Добавить профиль» и вставьте ссылку на подписку. Подойдут и сами конфиги: ссылки `vless://`, `trojan://`, `ss://`, `hy2://`, `wg://` по одной на строку или список в base64. На Android подписку можно открыть ссылкой `kelp://add/<адрес подписки>`.

## Протоколы

| Протокол | Транспорты и опции |
|---|---|
| VLESS | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS, REALITY, XTLS Vision |
| Trojan | TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP · TLS |
| Shadowsocks | AEAD, 2022 |
| Hysteria 2 | Salamander, pinSHA256, port hopping |
| WireGuard | |
| SOCKS5 | |
| olcRTC | только Android |

## Вопросы

**macOS не даёт открыть приложение.** Сборка не подписана Apple. При первом запуске откройте её через «Системные настройки» → «Конфиденциальность и безопасность» → «Всё равно открыть».

**Режим «весь компьютер» не включается.** TUN требует прав администратора. На Windows запустите Kelp от имени администратора, на macOS и Linux через `sudo`. Без них работает режим «Системный прокси».

**На Linux сайты не идут через VPN в режиме прокси.** Kelp сам настраивает прокси только в GNOME и KDE. В других окружениях укажите в браузере или системе SOCKS5 или HTTP `127.0.0.1:2080`. Адрес показан внизу экрана настроек.

## Сборка

```sh
cargo test -p kelp-core                  # тесты ядра
./build-android.sh 0.7.0                 # APK arm64 и armv7 в dist/
cargo build --release -p kelp-desktop    # программа для компьютера
```

Для Android нужны Android SDK, NDK 27 и `cargo-ndk`. Linux и macOS собираются в GitHub Actions.

| Папка | Что внутри |
|---|---|
| `crates/core` | протоколы, TLS и REALITY, TUN, маршрутизация, DNS |
| `crates/android` | JNI-мост |
| `crates/desktop` | приложение для Windows, macOS и Linux на Slint |
| `crates/cli` | `kelp test <ссылка>`: проверка сервера из командной строки |
| `apps/android` | Android-приложение на Kotlin и Jetpack Compose |
