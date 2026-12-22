# Windows Support Status & Native Porting Plan

> **Straight answer (`v0.5.1`):** `poe2-pob-overlay` **does not have a native Windows binary yet**. The `v0.5.1` release targets **Linux Wayland** (`gtk4-layer-shell`, Unix domain sockets, `wl-paste`, and `systemd --user`). We intentionally do **not** ship a placeholder `install.ps1` or broken `.exe` until native Windows support lands in **`v0.6.0`**.

---

## 1. What Works vs. What Doesn't Today (Windows 10 / 11)

| Feature | Native Windows (`v0.5.1`) | Via WSL2 + WSLg (`v0.5.1`) | Planned Native Windows (`v0.6.0`) |
|---|---|---|---|
| **Fullscreen in-game HUD overlay (`Ctrl+C`)** | Not yet supported | **No** (see why below) | **Yes** (Windowed Fullscreen / Borderless) |
| **Firefox Trade Batch Ranker (`127.0.0.1:47621`)** | Not yet supported | **Yes** (localhost auto-forwarded to Windows Firefox) | **Yes** |
| **CLI Market Price Checker (`price` / `validate-pricing`)** | Not yet supported | **Yes** (pipe clipboard or file via stdin) | **Yes** |
| **Live GGG Character Auto-Sync (`Client.txt`)** | Not yet supported | **Yes** (pointing `client_log_path` at `/mnt/c/...`) | **Yes** |
| **Path of Building 2 LuaJIT Bridge** | Lua bridge ready (`zlib1.dll` supported) | **Yes** (Linux `luajit` inside WSL2) | **Yes** (native `luajit.exe` + `zlib1.dll`) |

### Why WSL2 / WSLg Cannot Render the In-Game HUD Overlay

Even though Windows 11 WSL2 includes **WSLg** (a Wayland compositor inside the Linux VM), the in-game overlay **cannot** draw above Path of Exile 2 from WSLg:

1. **Isolated Weston compositor:** WSLg runs Weston inside WSL2 and bridges individual app windows to Windows over RDP. Weston does not project `wlr-layer-shell` `Layer::Overlay` surfaces as topmost click-through HWNDs above native Windows DirectX 12 / Vulkan fullscreen games.
2. **Clipboard boundary:** `wl-paste --watch` inside WSLg only observes Wayland clipboard changes synchronized across the RDP bridge and does not reliably receive rapid `Ctrl+C` copies while a Windows game holds focus.

### What *Does* Work Today Under WSL2 (Trade Ranker + CLI Pricing)

If you want to use the **Firefox Trade Batch Ranker**, **live GGG auto-sync**, or **CLI price checker** on Windows today via WSL2 (Ubuntu 25.04+, Arch WSL, or Ubuntu 24.04 with `gtk4-layer-shell` built from source):

> **Ubuntu 24.04 LTS note:** Ubuntu 24.04's `apt` repositories do not package `libgtk4-layer-shell-dev`. Either use **Ubuntu 25.04+ / Arch WSL / Nix (`flake.nix`)**, or build `gtk4-layer-shell` from source via `meson`/`ninja` (exact commands are printed automatically by `./install.sh --install-deps` if the apt package is absent).

1. Inside WSL2, clone and build without systemd start:
   ```bash
   git clone https://github.com/mak8427/poe2-pob-overlay.git
   cd poe2-pob-overlay
   ./install.sh --install-deps --install-rustup --yes --no-start
   ```
2. Point `~/.config/poe2-pob-overlay/config.toml` at your Windows PoB 2 builds and PoE 2 `Client.txt`:
   ```toml
   [paths]
   # Keep a copy of Path of Building 2's runtime Lua scripts inside WSL ext4
   # (e.g. ~/.local/share/PathOfBuilding2) for fast LuaJIT startup — loading
   # hundreds of Lua files over /mnt/c is slow — while reading live builds &
   # OAuth tokens directly from your Windows Documents / AppData folder:
   pob_builds_dir = "/mnt/c/Users/<YourUser>/Documents/Path of Building (PoE2)/Builds"
   pob_settings_xml = "/mnt/c/Users/<YourUser>/AppData/Roaming/Path of Building (PoE2)/Settings.xml"

   [sync]
   # Steam default (or C:\Program Files (x86)\Grinding Gear Games\Path of Exile 2\logs\Client.txt)
   client_log_path = "/mnt/c/Program Files (x86)/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"
   ```
3. Start the daemon inside WSL2 (`~/.local/bin/poe2-pob-overlay` — requires WSLg so GTK4 initializes its display), then open **`http://127.0.0.1:47621/`** in **Windows Firefox**. WSL2 forwards `127.0.0.1:47621` directly to Windows, so the **`⚡ PoB Rank`** bookmarklet works seamlessly on `https://www.pathofexile.com/trade2`!
4. For one-off CLI price checks from Windows PowerShell via WSL (invoking `~/.local/bin/poe2-pob-overlay` directly since non-interactive `wsl` does not source `~/.bashrc`):
   ```powershell
   Get-Clipboard -Raw | wsl ~/.local/bin/poe2-pob-overlay price -
   ```

---

## 2. Concrete Native Windows Porting Blueprint (`v0.6.0`)

The calculation core (`src/pob/*`), affix parser (`src/affix.rs`), multi-provider guide loader (`src/guide.rs`), market price checker (`src/price/*`), localhost Trade Ranker HTTP server (`src/trade_http.rs`), and vendored LuaJIT bridge (`lua/pob_bridge.lua`, which **already** probes `../runtime/zlib1.dll` and `zlib1` on Windows) are already portable. Windows 10/11 also ships `curl.exe` in `C:\Windows\System32\curl.exe`.

Porting `poe2-pob-overlay` natively to Windows requires isolating Linux-only APIs across **4 source areas** (plus target-scoped dependencies in `Cargo.toml`):

### 1. Overlay Window Backend (`Cargo.toml` + `src/ui/`)

- **Current Linux coupling:** `Cargo.toml` depends unconditionally on `gtk4 = "0.11"` and `gtk4-layer-shell = "0.9"`, and `src/ui/*` builds a `wlr-layer-shell` `Layer::Overlay` window.
- **`v0.6.0` abstraction:**
  - Move `gtk4` and `gtk4-layer-shell` under `[target.'cfg(target_os = "linux")'.dependencies]`.
  - Add `[target.'cfg(target_os = "windows")'.dependencies]` (`windows-sys` with `Win32_UI_WindowsAndMessaging`, `Win32_System_DataExchange`, `Win32_UI_Shell`, plus a native renderer such as `eframe`/`egui` or `winit` + `softbuffer`/Direct2D).
  - Gate the existing GTK4 UI behind `#[cfg(target_os = "linux")]` and implement a matching Windows `OverlayUi` behind `#[cfg(target_os = "windows")]` that consumes the exact same `UiEvent` / `UiAction` channels.
  - Configure the Win32 overlay HWND with:
    ```text
    WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
    ```
    Clear `WS_EX_TRANSPARENT` while hovered or pinned so interactive buttons (`Equip`, `VS`, `↻ Sync`, Price filter toggles, `↗ Open on Trade`) remain clickable without stealing focus from PoE 2 when dismissed.
  - **Game display mode requirement:** As with Awakened PoE Trade and Exile Exchange 2, Path of Exile 2 must run in **Windowed Fullscreen (Borderless)** so DWM composites the topmost overlay above DX12/Vulkan frames.

### 2. Clipboard Hook, Local IPC & Browser Opener (`src/main.rs`)

- **Clipboard watcher (`wl-paste --watch` → Win32 `AddClipboardFormatListener`):**
  - Replace `spawn_clipboard_watcher` and `read_price_cli_input` on Windows with a hidden message-only window (`HWND_MESSAGE`) registered via `AddClipboardFormatListener`.
  - On `WM_CLIPBOARDUPDATE`, call `OpenClipboard` → `GetClipboardData(CF_UNICODETEXT)` → UTF-16 decode → `CloseClipboard`, feeding the exact same `process_clipboard_text()` pipeline with zero polling and zero external binaries.
- **Control IPC (`UnixListener`/`UnixStream` → Loopback TCP or Named Pipe):**
  - Gate `std::os::unix::net::{UnixListener, UnixStream}` and `std::os::unix::fs::{MetadataExt, PermissionsExt}` behind `#[cfg(unix)]`.
  - On Windows, use either a Win32 Named Pipe (`\\.\pipe\poe2-pob-overlay-<sid>`) or an authenticated loopback TCP listener on `127.0.0.1` (port + random per-user token stored in `%LOCALAPPDATA%\poe2-pob-overlay\rpc.json`) so CLI subcommands (`status`, `sync`, `toggle-pin`, `theme`, etc.) continue to work identically.
- **URL opener (`xdg-open` → `ShellExecuteW`):**
  - Gate `Command::new("xdg-open")` behind `#[cfg(target_os = "linux")]` and call `ShellExecuteW(..., "open", url, ...)` on Windows (retaining the existing `is_safe_trade_url` / localhost check).

### 3. Windows Path Auto-Detection (`src/config.rs`)

Gate home/XDG resolution and add native Windows defaults in `src/config.rs`:

- **App config / cache / state:**
  - Config: `%APPDATA%\poe2-pob-overlay\config.toml`
  - Cache: `%LOCALAPPDATA%\poe2-pob-overlay\cache`
  - State: `%LOCALAPPDATA%\poe2-pob-overlay\state`
- **Path of Building 2 auto-detection:**
  - Userdata & builds: `%APPDATA%\Path of Building (PoE2)` and `%USERPROFILE%\Documents\Path of Building (PoE2)\Builds` (plus `Settings.xml` in the same folder).
  - Runtime Lua files + bundled `luajit.exe` & `runtime\zlib1.dll`: `%PROGRAMDATA%\Path of Building Community (PoE2)`, `%LOCALAPPDATA%\Programs\Path of Building Community (PoE2)`, and `C:\Program Files\Path of Building Community (PoE2)`.
- **Path of Exile 2 `Client.txt` auto-detection:**
  - Standalone GGG client: `C:\Program Files (x86)\Grinding Gear Games\Path of Exile 2\logs\Client.txt`
  - Steam default + secondary drives parsed from `libraryfolders.vdf` (locating Steam via `HKCU\Software\Valve\Steam\SteamPath` and `C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf`).
  - Epic Games install directory fallback.

### 4. File Permissions & Log Rotation (`src/sync.rs`)

- Gate `OpenOptionsExt::mode(0o600)` (used for atomic `Settings.xml` OAuth token refreshes) behind `#[cfg(unix)]` — Windows user profile directories already inherit per-user ACLs.
- Gate `MetadataExt::ino()` (used in `spawn_client_log_watcher` to detect `Client.txt` rotation) behind `#[cfg(unix)]`; on Windows, detect truncation/rotation via file size shrink + creation timestamp (`Metadata::created()` / `len()`).

---

## 3. Planned Windows Packaging & Onboarding (`v0.6.0`)

Once the 4-part abstraction above compiles and passes CI on `windows-latest`, Windows onboarding will match our Linux zero-friction standard:

- **Prebuilt GitHub Releases `.zip`** (`poe2-pob-overlay-v0.6.0-x86_64-pc-windows-msvc.zip`):
  - Contains `poe2-pob-overlay.exe`, `lua/pob_bridge.lua`, `lua/json.lua`, and (optionally) bundled `luajit.exe` + `zlib1.dll` so users never need Rust, MSYS2, or GTK4 installed.
- **1-Line PowerShell Installer (`install.ps1` + `uninstall.ps1`):**
  - Downloads and verifies the release `.zip` checksum, extracts to `%LOCALAPPDATA%\Programs\poe2-pob-overlay`, adds it to User `PATH`, creates a Start Menu shortcut for **PoE 2 Trade Ranker Setup**, and offers optional sign-in autostart via the Startup folder / Scheduled Task.
- **Package Managers:** `winget` and `scoop` manifests pointing directly at the signed GitHub Release `.zip`.

Interested in helping build the `v0.6.0` Windows backend? Open an issue or PR referencing the 4-file blueprint above at <https://github.com/mak8427/poe2-pob-overlay>.
