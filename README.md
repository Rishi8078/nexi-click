# Nexi Click

Nexi Click lets you control a Windows PC from your phone over Wi-Fi. It is one small `.exe` with no Node.js, no PowerShell helper processes and no tray helper binary.

The phone UI (`web/`) is embedded in the binary and supports `wss://` and an air mouse.

## Build

```sh
cargo build --release      # target/release/nexi-click(.exe)
cargo test --release
```

On Windows this gives the real app: a tray icon, mouse and keyboard injection, master volume and sleep/shutdown.

On Linux (X11 or Wayland) it creates a virtual mouse and keyboard through `/dev/uinput`, controls volume with `wpctl` (PipeWire) and uses `systemctl suspend`/`poweroff`. There is no tray icon. Your user needs write access to `/dev/uinput` (`sudo usermod -aG input $USER`, then log in again). Typing assumes a US keyboard layout and ASCII text. `NEXI_CLICK_MOUSE_SPEED` (default `1.8`) tunes pointer speed.

On macOS it sends mouse and keyboard input as CoreGraphics events, controls volume with `osascript` and sleeps with `pmset sleepnow`. There is no tray icon. The first run asks for Accessibility access (System Settings › Privacy & Security › Accessibility); turn it on for the app that starts Nexi Click (your terminal app, if you run it from one), then restart Nexi Click. Typing works with any keyboard layout. Shut down asks once for permission to control System Events. Not yet tested on a real Mac.

On other operating systems input is logged instead of injected.

To type-check the Windows or macOS code from another OS:

```sh
RUSTFLAGS="--cfg win_check" cargo check --release
RUSTFLAGS="--cfg mac_check" cargo check --tests --target-dir target/mac_check
```

`.github/workflows/build.yml` builds and uploads the Windows `.exe` on every push.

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

The same port serves HTTP and HTTPS. The QR code and printed address use `http://`, so a phone never sees a certificate warning. When the phone already trusts this PC, the page moves itself to `https://`. HTTPS adds the air mouse (browsers only expose the gyroscope to secure pages) and Add to Home Screen.

A local CA is created once (`ca.crt`/`ca-key.pem` next to `state.json`). Its name constraints limit it to private IPv4 addresses, so it cannot be used to impersonate real websites. On the pairing screen, **Connect securely** walks through trusting it: on iOS it serves `/nexi-click.mobileconfig`, which Safari installs as a profile, and other devices get `/ca.crt`. When the user comes back from Settings, the page notices the CA is trusted and moves to HTTPS.

In the phone UI, tap **Air**, allow motion access, and turn or tilt the phone to move the cursor. Tapping the trackpad still clicks. The pointer-speed setting also scales air mouse speed.

State (pair code and trusted phones) is stored in `%APPDATA%\Nexi Click\state.json`.

Defaults: port 6776 (overridable with `NEXI_CLICK_PORT`), the `--startup-launch` flag, the single-instance port 47633, and the `NexiClick` Run-key value.

## License

Apache-2.0, same as the original. The `web/` assets are from the original project.
