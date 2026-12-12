# Kelp

Свой VPN-клиент: ядро на Rust, приложение для Android и программа для Windows.
Лёгкий, без рекламы и регистрации, российские сайты можно пускать напрямую.

<p>
  <img src="docs/screens/android-home.png" width="200" alt="Главный экран">
  <img src="docs/screens/android-profiles.png" width="200" alt="Профили и серверы">
  <img src="docs/screens/android-plan.png" width="200" alt="Тариф подписки">
  <img src="docs/screens/android-settings.png" width="200" alt="Настройки">
</p>
<p>
  <img src="docs/screens/windows-home.png" width="260" alt="Kelp для Windows">
</p>

Скриншоты: тема Rust. Есть и зелёная тема Kelp, цвет акцента выбирается в настройках.

## Что умеет

- **Протоколы:** VLESS (TCP, WebSocket, HTTPUpgrade, gRPC, XHTTP; TLS, REALITY, XTLS Vision поверх REALITY),
  Trojan, Shadowsocks (AEAD и 2022), Hysteria 2 (Salamander, pinSHA256), WireGuard, olcRTC (Android).
- **Подписки любого провайдера:** ссылка `https://…` или список конфигов. Kelp обновляет подписку сам
  и показывает остаток трафика и дату из заголовка `subscription-userinfo`.
- **Рунет напрямую:** российские сайты и IP идут мимо VPN, всё остальное через сервер.
- **Бесплатный тариф BOURBON VPN:** 10 ГБ в месяц при первом запуске, без Telegram и аккаунта.
- **Android:** весь телефон через VPN (VpnService), приложения-исключения, свой DNS, IPv6.
- **Windows:** системный прокси (ничего больше на ПК не меняется) или режим «весь компьютер» (TUN, нужны права администратора).

Платформы: Android 8+ (arm64, armv7), Windows 10/11 x64. iOS и macOS пока нет.

## Устройство

| Папка | Что там |
|---|---|
| `crates/core` | ядро: протоколы, TLS/REALITY, TUN, маршрутизация, DNS |
| `crates/android` | JNI-мост для приложения |
| `crates/desktop` | программа для Windows (Slint) |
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
