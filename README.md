# BambuStatus

BambuStatus monitors Bambu Lab printers on KDE Plasma and Wayland. The window shows
print progress and temperatures. Hover over the tray icon for the remaining print time.

**Languages:** English, Deutsch, Français, Italiano, Español. BambuStatus follows
KDE’s language at startup and falls back to English. Override it anytime in **☰ → Language**.

## Installation

### Debian 13 (Trixie)

The locked dependencies require Rust 1.92 or newer and GTK 4.12 or newer.
Debian 13 ships Rust 1.85, so use rustup to install stable Rust.

```sh
sudo apt update
sudo apt install build-essential git pkg-config libgtk-4-dev libssl-dev librsvg2-common libsecret-tools kwallet6 rustup
rustup toolchain install stable
```

Skip the `rustup` package if you already have rustup. Debian 12 ships GTK 4.8,
which is too old for this build.

### CachyOS

Use a current Rust toolchain and install the dependencies.

```sh
sudo pacman -S --needed base-devel git pkgconf gtk4 openssl libsecret kwallet
```

### Build and install on either distribution

If you already have the source, start in the project directory and skip the first two commands.

```sh
git clone https://github.com/balse64/BambuStatus.git
cd BambuStatus
cargo build --release --locked
install -Dm755 target/release/bambustatus "$HOME/.local/bin/bambustatus"
install -Dm644 de.bambustatus.Monitor.svg "$HOME/.local/share/icons/hicolor/scalable/apps/de.bambustatus.Monitor.svg"
mkdir -p "$HOME/.local/share/applications"
sed "s|^Exec=bambustatus|Exec=\"$HOME/.local/bin/bambustatus\"|" de.bambustatus.Monitor.desktop > "$HOME/.local/share/applications/de.bambustatus.Monitor.desktop"
```

## Usage

- Open **BambuStatus** from the Plasma launcher or run `~/.local/bin/bambustatus --minimized`.
- Sign in with an emailed Bambu Cloud code. KDE Wallet stores the token via Secret Service.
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
