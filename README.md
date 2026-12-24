# BambuStatus

Native Rust and GTK 4 monitor for Bambu Lab printers on KDE Plasma and Wayland.
Shows live print progress, remaining time and nozzle, bed and chamber temperatures.
The tray icon and tooltip follow the selected printer.

## Install on CachyOS

```sh
sudo pacman -S --needed base-devel pkgconf gtk4 openssl libsecret kwallet
cargo build --release --locked
install -Dm755 target/release/bambustatus "$HOME/.local/bin/bambustatus"
install -Dm644 de.bambustatus.Monitor.svg "$HOME/.local/share/icons/hicolor/scalable/apps/de.bambustatus.Monitor.svg"
mkdir -p "$HOME/.local/share/applications"
sed "s|^Exec=bambustatus|Exec=\"$HOME/.local/bin/bambustatus\"|" de.bambustatus.Monitor.desktop > "$HOME/.local/share/applications/de.bambustatus.Monitor.desktop"
```

## Usage

- Run `cargo run --locked` from source or `bambustatus --minimized` after installation.
- Sign in with an emailed Bambu Cloud code. KDE Wallet stores the token via Secret Service.
- The app follows the KDE language at startup. Choose **English**, **Deutsch**, **Français**, **Italiano** or **Español** to override it. English is the fallback.
- In the window menu, enter the printer IP and click **Check LAN** to save it and test TCP port 8883.
  Cloud telemetry works independently. Preferences live in `$XDG_CONFIG_HOME/bambustatus/settings.ini` (default `~/.config/bambustatus/settings.ini`).
- Close to hide in the tray. Choose **Quit** to exit. Use **Alt+F3** to keep the window on top.

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
dbus-run-session -- env GDK_BACKEND=wayland cargo test --locked simulated_session -- --ignored
```
