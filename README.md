# BambuStatus

Compact Rust and GTK 4 printer monitor for CachyOS, KDE Plasma and Wayland.
The German interface shows job name, state, progress, time remaining and
measured nozzle, bed and chamber temperatures. Missing readings appear as a dash.
The tray tooltip shows the selected printer’s remaining print time when available.
The tray keeps the monitor accessible
when its window is closed. Choose **Beenden** to stop monitoring.

## Build and launch

Use an up-to-date Rust toolchain with the 2024 edition. On CachyOS, install
the build and runtime dependencies if needed.

```sh
sudo pacman -S --needed base-devel pkgconf gtk4 openssl libsecret kwallet
install -Dm644 de.bambustatus.Monitor.svg "$HOME/.local/share/icons/hicolor/scalable/apps/de.bambustatus.Monitor.svg"
cargo run --locked
```

To start directly in the system tray, including on the first launch, run
`cargo run --locked -- --minimized` or `bambustatus --minimized` after installation.
In Plasma, right-click the launcher and choose **Minimiert starten**. Click
the tray icon to sign in or show the monitor. If the tray is unavailable,
the main window opens automatically. A regular launch opens the window.

For a local installation in the Plasma application launcher, run these
commands from the project directory. The desktop entry uses the installed
binary path so that Plasma can find it independently of the shell PATH.

```sh
cargo build --release --locked
install -Dm755 target/release/bambustatus "$HOME/.local/bin/bambustatus"
install -Dm644 de.bambustatus.Monitor.svg "$HOME/.local/share/icons/hicolor/scalable/apps/de.bambustatus.Monitor.svg"
mkdir -p "$HOME/.local/share/applications"
sed "s|^Exec=bambustatus|Exec=\"$HOME/.local/bin/bambustatus\"|" de.bambustatus.Monitor.desktop > "$HOME/.local/share/applications/de.bambustatus.Monitor.desktop"
```

## Connect and monitor

1. Enter your global Bambu Cloud account email and choose **Code anfordern**.
   Enter the emailed code in the app and choose **Anmelden**.
2. Select a printer from the devices linked to your account. The application
   subscribes to MQTT reports over TLS and requests a fresh report on connection.
   An offline printer can take time to report after it powers on.
3. For an optional local check, open the window menu and choose **LAN prüfen**.
   This tests TCP reachability of 192.168.123.149 on port 8883. The cloud
   provides printer identity and telemetry. A closed local port can coexist
   with a working cloud session.
4. To keep the window on top, use **Alt+F3** and select the keep-above option
   under **Weitere Aktionen**. For a persistent initial setting, import
   `BambuStatus.kwinrule` in Plasma's window rules and restart the app.
5. The app notifies you on print start, pause, failure and completion.
   Closing the window hides it when the tray is available. Click the printer
   icon to restore it.

The session token is stored via `secret-tool` in the desktop Secret Service.
Enable the Secret Service interface in KDE Wallet for persistence. The token
is passed via standard input. If storage fails the session stays in memory.
**Abmelden** removes the local token. Sign in again when the session expires.
Bambu Lab's cloud endpoints are unofficial and can change.

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
dbus-run-session -- env GDK_BACKEND=wayland cargo test --locked simulated_session -- --ignored
```

The last test needs a running Wayland compositor and uses simulated printer
updates. It opens the login form, displays progress, switches printers and
checks the return to the sign-in form.
