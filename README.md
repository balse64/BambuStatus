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
sudo apt install build-essential git pkg-config libgtk-4-dev libssl-dev librsvg2-common libsecret-tools kwallet6 rustup libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav glib-networking
rustup toolchain install stable
```

Skip the `rustup` package if you already have rustup. Debian 12 ships GTK 4.8,
which is too old for this build.

### CachyOS

Use a current Rust toolchain and install the dependencies.

```sh
sudo pacman -S --needed base-devel git pkgconf gtk4 openssl libsecret kwallet gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav glib-networking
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
- Select your printer, open the window menu, enter its IP and LAN access code, then click **Connect via LAN**.
  KDE Wallet stores the code after the first live report. **Check LAN** tests TCP port 8883.
- BambuStatus prefers local MQTT, switches to cloud data after a disconnect or 25 seconds of silence,
  and retries LAN automatically. Reconnect manually after a printer certificate change.
- On the H2S, enable **LAN Only Liveview** on the printer and expand **Camera** for local video.
  Hiding the preview stops streaming. Cloud access can stay enabled.
- Active errors appear below the print status with selectable print and HMS codes.
- Close to hide in the tray. Choose **Quit** to exit. Use **Alt+F3** to keep the window on top.

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
dbus-run-session -- env GDK_BACKEND=wayland cargo test --locked simulated_session -- --ignored
```
