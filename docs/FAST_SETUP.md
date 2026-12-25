# Fast Cross-Platform Setup Guide

Get **Path of Building 2** and **`poe2-pob-overlay`** running in under a minute on Linux, or wire up the **Windows + WSL2** bridge cleanly.

---

## 1. Fastest Path on Linux (2 Commands)

```bash
git clone https://github.com/mak8427/poe2-pob-overlay.git && cd poe2-pob-overlay
./scripts/setup-pob2.sh && ./install.sh --install-deps
```

- Already have Path of Building 2 installed? `./scripts/setup-pob2.sh` verifies it (plus `lua-utf8` readiness for standalone `luajit`) and exits in **<0.2 s**.
- Want zero Rust compilation? Download a prebuilt release tarball in **<5 s** (see [Section 4](#4-prebuilt-linux-releases-zero-compile)).

After installing, verify everything is green:

```bash
poe2-pob-overlay doctor
```

---

## 2. Linux Distro Matrix

All package names and IDs below are verified against their live upstream repositories:

- **Arch AUR:** [`rusty-path-of-building`](https://aur.archlinux.org/packages/rusty-path-of-building) (supports both PoE 1 & PoE 2 via `rusty-path-of-building poe2`)
- **Flathub:** [`community.pathofbuilding.PathOfBuilding`](https://flathub.org/apps/community.pathofbuilding.PathOfBuilding) (prebuilt `rusty-path-of-building`, zero `sudo`, launches PoE 2 via `flatpak run community.pathofbuilding.PathOfBuilding poe2`)
- **Nixpkgs:** `nixpkgs#rusty-path-of-building`
- **Headless engine:** [`PathOfBuildingCommunity/PathOfBuilding-PoE2`](https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2) (sparse Lua/Data-only checkout: ~32 MiB, ~10 s, skips ~440 MiB of `.dds.zst` GUI textures)

| Distro | Fastest PoB 2 Setup | Fastest Overlay Install | Notes |
|---|---|---|---|
| **Arch / CachyOS / Omarchy / EndeavourOS** | `./scripts/setup-pob2.sh` *(or `paru -S rusty-path-of-building`)* | `./install.sh --install-deps` *(or `packaging/PKGBUILD`)* | All deps (`gtk4`, `gtk4-layer-shell`, `luajit`, `wl-clipboard`) are in official repos. |
| **Fedora Workstation / KDE** | `./scripts/setup-pob2.sh` *(Flathub user install, no sudo)* | `./install.sh --install-deps` | `dnf` ships `gtk4-devel`, `gtk4-layer-shell-devel`, `luajit`, and `cargo`. |
| **Fedora Atomic / Bazzite** | `./scripts/setup-pob2.sh` *(Flathub user install)* | Prebuilt release tarball, `nix run`, or Fedora Distrobox | Avoids `rpm-ostree` layering & reboot. |
| **Ubuntu 25.04+ / Debian 13 (Trixie) / Pop!_OS** | `./scripts/setup-pob2.sh` *(Flatpak or `--method=headless`)* | `./install.sh --install-deps --install-rustup` | `apt` ships `libgtk4-layer-shell-dev`; `--install-rustup` provides Rust >= 1.93. |
| **Ubuntu 24.04 LTS / Debian 12** | `./scripts/setup-pob2.sh` *(Flatpak or `--method=headless`)* | Prebuilt release tarball *(or build `gtk4-layer-shell` `v1.3.0` via meson, ~4 s)* | Ubuntu 24.04 `apt` lacks `libgtk4-layer-shell-dev`; prebuilt binaries link against glibc 2.39 and still need runtime `libgtk4-layer-shell.so.0`. |
| **openSUSE (Tumbleweed / Leap)** | `./scripts/setup-pob2.sh` *(Flathub user install)* | `./install.sh --install-deps` *(add `--install-rustup` on Leap)* | `zypper` ships `gtk4-layer-shell-devel` and `luajit`. |
| **NixOS** | `nix profile install nixpkgs#rusty-path-of-building` | `nix run github:mak8427/poe2-pob-overlay` | Bundled [`flake.nix`](../flake.nix) wraps `luajit`, `zlib`, `wl-clipboard`, and `webp-pixbuf-loader`. |
| **SteamOS / Steam Deck** | `./scripts/setup-pob2.sh --method=flatpak` *(Desktop Mode)* | Prebuilt release tarball or Nix in Desktop Mode | Fullscreen HUD runs on KDE Plasma Wayland (Desktop Mode). SteamOS Gaming Mode (`gamescope`) does not expose `wlr-layer-shell` to external overlays. |

### Wayland Compositor Support

| Compositor / Session | Fullscreen In-Game HUD (`Ctrl+C`) | CLI Pricing & Firefox Trade Ranker |
|---|---|---|
| **Niri, Hyprland, Sway, River, Wayfire** | Full support (`wlr-layer-shell`) | Full support |
| **KDE Plasma Wayland (KWin)** | Full support *(run PoE 2 in Borderless / Windowed Fullscreen if KWin hides overlays over exclusive fullscreen)* | Full support |
| **GNOME (Mutter) / X11** | Not supported *(Mutter does not implement `wlr-layer-shell`)* | Full support |

---

## 3. Using `scripts/setup-pob2.sh`

```bash
# Auto-detect best method for your distro (exits in <0.2s if PoB 2 is already installed)
./scripts/setup-pob2.sh

# Non-interactive / preview mode
./scripts/setup-pob2.sh --yes
./scripts/setup-pob2.sh --dry-run

# Pick a specific backend explicitly
./scripts/setup-pob2.sh --method=aur       # Arch family: paru/yay -S rusty-path-of-building
./scripts/setup-pob2.sh --method=flatpak   # Flathub user install (no sudo): community.pathofbuilding.PathOfBuilding
./scripts/setup-pob2.sh --method=nix       # NixOS: nixpkgs#rusty-path-of-building
./scripts/setup-pob2.sh --method=headless  # Any distro / WSL2 / CI: ~32 MiB sparse Lua/Data engine
```

### What `setup-pob2.sh` handles automatically

1. **Flatpak path wiring:** Flathub installs PoB 2's data into `~/.var/app/community.pathofbuilding.PathOfBuilding/data/RustyPathOfBuilding2`. `setup-pob2.sh` writes `[paths] pob_install_dir` into `~/.config/poe2-pob-overlay/config.toml` safely (never overwriting existing settings; `poe2-pob-overlay` then resolves `userdata/Path of Building (PoE2)/Builds` automatically from it).
2. **`lua-utf8` readiness for standalone `luajit`:** PoB 2's `Modules/Common.lua` calls `require('lua-utf8')`. Native `rusty-path-of-building` embeds `luautf8` inside its Rust GUI binary rather than dropping `lua-utf8.so` on disk, so standalone `luajit` needs either system `lua-utf8.so` (e.g. Arch's `lua51-luautf8`) or a pure-Lua module in `<pob_dir>/lua/lua-utf8.lua`. `setup-pob2.sh` links system `lua-utf8.so` if present or installs a lightweight pure-Lua UTF-8 shim automatically, then smoke-tests `pob_bridge.lua` with a live `ping`.
3. **One-time OAuth sign-in (GUI methods):** After installing via `aur`, `flatpak`, or `nix`, launch PoB 2 once (`rusty-path-of-building poe2` or `flatpak run community.pathofbuilding.PathOfBuilding poe2`), go to **Import/Export Build -> Authorize with Path of Exile**, import your character, and click **Save** once.

---

## 4. Prebuilt Linux Releases (Zero-Compile)

Tagged `v*` releases publish verified `x86_64` Linux tarballs built on Ubuntu 24.04 (glibc 2.39) via [`.github/workflows/release.yml`](../.github/workflows/release.yml).

Runtime dependencies required on the target machine: `gtk4`, `gtk4-layer-shell`, `luajit`, `wl-clipboard`, `curl`, `zlib`, `awk` (and `webp-pixbuf-loader` for `.webp` icons).

```bash
# Replace vX.Y.Z with the latest tag from https://github.com/mak8427/poe2-pob-overlay/releases
TAG="v0.5.1"
ARCHIVE="poe2-pob-overlay-${TAG}-linux-x86_64.tar.gz"
BASE_URL="https://github.com/mak8427/poe2-pob-overlay/releases/download/${TAG}"

curl -fsSLO "${BASE_URL}/${ARCHIVE}"
curl -fsSLO "${BASE_URL}/SHA256SUMS"
sha256sum -c SHA256SUMS

tar -xzf "${ARCHIVE}"
cd "poe2-pob-overlay-${TAG}-linux-x86_64"

# Install binary, Lua bridge, systemd user units & Trade Ranker launcher (~2 seconds):
mkdir -p target/release && cp bin/poe2-pob-overlay target/release/poe2-pob-overlay
./install.sh --skip-build
```

---

## 5. Honest Windows 10 / 11 Status & WSL2 Setup

`poe2-pob-overlay` (`v0.5.1`) is currently a **Linux Wayland** binary. Native Windows overlay support is planned for **`v0.6.0`** (full architectural breakdown in [docs/WINDOWS.md](WINDOWS.md)).

### What works on Windows today

| Capability | Native Windows (`v0.5.1`) | Windows + WSL2 Bridge (Today) | Native Windows (`v0.6.0` planned) |
|---|---|---|---|
| **Official Path of Building 2 (PoE2)** | Yes (`scripts/setup-windows.ps1`) | Yes (Windows GUI + WSL2 headless engine) | Yes |
| **Firefox Trade Batch Ranker (`127.0.0.1:47621`)** | Via WSL2 | **Yes** (auto-forwarded to Windows Firefox) | Yes |
| **Live GGG Character Auto-Sync (`Client.txt`)** | Via WSL2 | **Yes** (reads `/mnt/c/.../Client.txt`) | Yes |
| **PowerShell CLI Price Checker** | Via WSL2 | **Yes** (`Get-Clipboard -Raw \| wsl ~/.local/bin/poe2-pob-overlay price -`) | Yes |
| **Fullscreen In-Game Overlay HUD (`Ctrl+C`)** | Not yet | **No** (WSLg Weston cannot draw `wlr-layer-shell` above native Win32 DX12/Vulkan games) | Yes (Windowed Fullscreen) |

### Fast Windows Setup (`scripts/setup-windows.ps1`)

Run in Windows PowerShell 5.1+ or PowerShell 7:

```powershell
# Install official PoB 2 (from PathOfBuildingCommunity/PathOfBuilding-PoE2 releases)
# and auto-discover Builds/, Settings.xml, and PoE 2 Client.txt across all Steam drives:
.\scripts\setup-windows.ps1

# Also write discovered /mnt/<drive>/... paths directly into WSL2's config.toml:
.\scripts\setup-windows.ps1 -ConfigureWsl

# Portable zip install or discovery-only mode:
.\scripts\setup-windows.ps1 -PobInstallMode Portable -ConfigureWsl
.\scripts\setup-windows.ps1 -PobInstallMode Skip -ConfigureWsl -WslDistro Ubuntu
```

*(Note: `winget`'s `PathofBuildingCommunity.PathofBuildingCommunity` package is **PoE 1 only**. `setup-windows.ps1` pulls PoE 2 directly from the official `PathOfBuildingCommunity/PathOfBuilding-PoE2` GitHub Releases API.)*

Then inside WSL2 (Ubuntu 25.04+ or Arch WSL):

```bash
./scripts/setup-pob2.sh --method=headless --yes
./install.sh --install-deps --install-rustup --yes --no-start
~/.local/bin/poe2-pob-overlay
```

Open **`http://127.0.0.1:47621/`** in Windows Firefox to install the **`PoB Rank`** bookmarklet.

### Concrete Native Windows Porting Checklist (`v0.6.0`)

The calculation core (`src/pob/*`), affix parser (`src/affix.rs`), guide loader (`src/guide.rs`), market pricer (`src/price/*`), local Trade HTTP server (`src/trade_http.rs`), and LuaJIT bridge (`lua/pob_bridge.lua`, which already probes `../runtime/zlib1.dll`) are platform-independent. Native Windows compilation requires replacing 4 Linux-specific subsystems:

1. **Overlay Window Backend (`Cargo.toml`, `src/ui/mod.rs`, `src/ui/tooltip.rs`):**
   - Scope `gtk4` / `gtk4-layer-shell` to `[target.'cfg(target_os = "linux")'.dependencies]`.
   - Implement a `#[cfg(target_os = "windows")]` overlay HWND using `WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` (dropping `WS_EX_TRANSPARENT` while hovered/pinned for button clicks, running PoE 2 in Windowed Fullscreen).
2. **Local IPC & Focus Watcher (`src/main.rs`, `src/focus_watch.rs`):**
   - Replace `std::os::unix::net::{UnixListener, UnixStream}` with Win32 Named Pipes (`\\.\pipe\poe2-pob-overlay-<sid>`) or authenticated `127.0.0.1` loopback TCP.
   - Replace Niri/Hyprland/Sway socket listeners with Win32 `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` for focus-loss auto-hide.
3. **Game Lifecycle Watcher (`src/game_watch.rs`):**
   - Replace Linux `/proc/<pid>/cmdline` scanning with Win32 `CreateToolhelp32Snapshot` (`Process32FirstW`/`Process32NextW`) + `QueryFullProcessImageNameW`.
4. **Clipboard, Browser Opener & Paths (`src/main.rs`, `src/sync.rs`, `src/config.rs`):**
   - Replace `wl-paste --watch` with a hidden `HWND_MESSAGE` window registered via Win32 `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE` -> `GetClipboardData(CF_UNICODETEXT)`).
   - Replace `xdg-open` with `ShellExecuteW`, Unix `MetadataExt::ino()` log-rotation check with file size/creation-time checks, `OpenOptionsExt::mode(0o600)` behind `#[cfg(unix)]`, and XDG paths with `%APPDATA%` / `%LOCALAPPDATA%` / Windows PoB 2 & Steam registry lookup.
