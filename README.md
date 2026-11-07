![Nexi Click: your phone is the remote for your computer](brand/banner.png)

Nexi Click lets you control a Windows, macOS or Linux computer from your phone over Wi-Fi: mouse, keyboard, media and volume. It is one small program with nothing else to install on the computer. On the phone, scan the QR code it shows and the remote opens in the browser.

The phone UI (`web/`) is embedded in the binary and supports `wss://` and an air mouse. There is also an optional [Android app](#android-app). To build another app for it (iPhone, Apple Watch), see [docs/apps.md](docs/apps.md).

## Build

```sh
cargo build --release      # target/release/nexi-click (nexi-click.exe on Windows)
cargo test --release
```

On Windows this gives the real app: a tray icon, mouse and keyboard injection, master volume and sleep/shutdown.

On Linux (X11 or Wayland) it creates a virtual mouse and keyboard through `/dev/uinput`, controls volume with `wpctl` (PipeWire) and uses `systemctl suspend`/`poweroff`. There is no tray icon. Your user needs write access to `/dev/uinput` (`sudo usermod -aG input $USER`, then log in again). Building needs the D-Bus headers for Bluetooth (`sudo apt install libdbus-1-dev pkg-config` on Debian and Ubuntu). Typing assumes a US keyboard layout and ASCII text. `NEXI_CLICK_MOUSE_SPEED` (default `1.8`) tunes pointer speed.

On macOS it sends mouse and keyboard input as CoreGraphics events, controls volume with `osascript` and sleeps with `pmset sleepnow`. There is no tray icon. The first run asks for Accessibility access (System Settings › Privacy & Security › Accessibility); turn it on for the app that starts Nexi Click (your terminal app, if you run it from one), then restart Nexi Click. Typing works with any keyboard layout. Shut down asks once for permission to control System Events, and the Apple Watch's Bluetooth service asks once for Bluetooth access. CI builds and tests it on macOS, but the input hasn't been tried on a real Mac yet. The binary that CI uploads isn't signed, so run `chmod +x nexi-click && xattr -d com.apple.quarantine nexi-click` once before starting it.

On every OS it also runs a Bluetooth LE service, so an Apple Watch app can point at the screen ([docs/apps.md](docs/apps.md#4c-bluetooth-apple-watch-pointing)). `NEXI_CLICK_BLUETOOTH=0` turns it off. It's tested end to end on Linux; on macOS and Windows it builds in CI but hasn't been tried on real hardware yet.

On other operating systems input is logged instead of injected.

To type-check the Windows or macOS code from another OS:

```sh
RUSTFLAGS="--cfg win_check" cargo check --release
RUSTFLAGS="--cfg mac_check" cargo check --tests --target-dir target/mac_check
```

`.github/workflows/build.yml` tests on Windows, Linux and macOS on every push, and uploads the Windows `.exe` and the macOS binary.

## What changed vs. the Node version

| | Node daemon | Rust |
|---|---|---|
| Runtime | Node.js single executable (embeds the Node runtime) | Native, about 0.7 MB of code plus about 1 MB of embedded UI |
| Volume | Long-lived `powershell.exe` with inline C# | Direct COM calls to `IAudioEndpointVolume` |
| Tray | `systray2` helper process | Native `Shell_NotifyIcon` |
| Startup key | `reg.exe` subprocess | Registry API |
| Pairing code | SHA-256 of hostname and username, so anyone who knows those can compute it | Random, persisted, resettable ("New code" button or tray menu) |
| Session tokens | Timestamp plus 6 random digits | 256-bit random, persisted across restarts |
| Brute-force limit | 5 tries per socket, reset by reconnecting | 5 tries per IP across reconnects (5-minute lockout) and a global cap |
| DNS rebinding | A malicious web page could read the pair code via `/api/state` and take control | `Host` must be an IP literal or `localhost`. `Origin` is checked on WebSocket and POST requests |
| Desktop window | WebView2 child process | Opens the pairing page in the default browser |

## HTTPS and air mouse

The same port serves HTTP and HTTPS. The QR code and printed address use `http://`, so a phone never sees a certificate warning. When the phone already trusts this computer, the page moves itself to `https://`. HTTPS adds the air mouse (browsers only expose the gyroscope to secure pages) and Add to Home Screen.

A local CA is created once (`ca.crt`/`ca-key.pem` next to `state.json`). Its name constraints limit it to private IPv4 addresses, so it cannot be used to impersonate real websites. On the pairing screen, **Connect securely** walks through trusting it: on iOS it serves `/nexi-click.mobileconfig`, which Safari installs as a profile, and other devices get `/ca.crt`. When the user comes back from Settings, the page notices the CA is trusted and moves to HTTPS. The Android app skips all this (see below).

In the phone UI, tap **Air**, allow motion access, and turn or tilt the phone to move the cursor. Tapping the trackpad still clicks. The pointer-speed setting also scales air mouse speed.

State (pair code and trusted phones) is stored in `%APPDATA%\Nexi Click\state.json` on Windows and in `~/.config/nexi-click/state.json` on macOS and Linux (under `$XDG_CONFIG_HOME` when it is set). `NEXI_CLICK_STATE` overrides the path.

Defaults: port 6776 (overridable with `NEXI_CLICK_PORT`), the `--startup-launch` flag, the single-instance port 47633, and (on Windows) the `NexiClick` Run-key value.

## Android app

`android/` is a small app that opens the same phone UI from the computer. When you scan the computer's QR code, it saves the computer's CA and trusts it for that address only. The page then loads over HTTPS and the air mouse works, with no certificate or profile to install on the phone.

```sh
cd android
./gradlew assembleDebug    # app/build/outputs/apk/debug/app-debug.apk
```

It needs the Android SDK, either in `ANDROID_HOME` or as `sdk.dir` in `android/local.properties`. It runs on Android 10 and later.

## License

Apache-2.0, same as the original. The `web/` assets are from the original project.
