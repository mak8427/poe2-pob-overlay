#!/usr/bin/env bash
set -euo pipefail

# poe2-pob-overlay installer
# Cross-distro installer for Arch/CachyOS/Omarchy, Fedora/Bazzite, Ubuntu/Debian/Pop!_OS/Mint,
# openSUSE Tumbleweed/Leap, and NixOS. Safe to re-run for upgrades.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/poe2-pob-overlay"
APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
CONFIG_FILE="${POE2_OVERLAY_CONFIG:-${XDG_CONFIG_HOME:-$HOME/.config}/poe2-pob-overlay/config.toml}"
SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
SERVICE_NAME="poe2-pob-overlay.service"
DESKTOP_NAME="poe2-pob-overlay-trade.desktop"
TRADE_PORT="${POE2_OVERLAY_HTTP_PORT:-47621}"

INSTALL_DEPS=0
INSTALL_RUSTUP=0
ADD_PATH=0
ASSUME_YES=0
SKIP_BUILD=0
NO_START=0

# Colors (disabled when stdout is not a TTY)
if [[ -t 1 ]]; then
  C_RESET=$'\033[0m'
  C_BOLD=$'\033[1m'
  C_DIM=$'\033[2m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_RED=$'\033[31m'
  C_CYAN=$'\033[36m'
else
  C_RESET="" C_BOLD="" C_DIM="" C_GREEN="" C_YELLOW="" C_RED="" C_CYAN=""
fi

info() { printf '%s==>%s %s\n' "$C_CYAN$C_BOLD" "$C_RESET" "$*"; }
ok()   { printf '  %s✓%s %s\n' "$C_GREEN$C_BOLD" "$C_RESET" "$*"; }
warn() { printf '  %s!%s %s\n' "$C_YELLOW$C_BOLD" "$C_RESET" "$*"; }
err()  { printf '  %s✗%s %s\n' "$C_RED$C_BOLD" "$C_RESET" "$*" >&2; }

usage() {
  cat <<EOF
Usage: ./install.sh [OPTIONS]

Install or upgrade poe2-pob-overlay (Wayland PoB 2 HUD + Price Checker + Trade Ranker).

Options:
  --install-deps    Install missing system dependencies via pacman/dnf/apt/zypper
                    (and offer rustup interactively when rustc < 1.92)
  --install-rustup  Automatically install or update Rust >= 1.92 via rustup
  --add-path        Append ~/.local/bin to your shell config if missing from PATH
  -y, --yes         Non-interactive mode (auto-confirm package prompts; pass
                    --install-rustup explicitly to bootstrap rustup under --yes)
  --skip-build      Skip 'cargo build --release' (use existing target/release/poe2-pob-overlay)
  --no-start        Install files & unit without starting/restarting the systemd user service
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --install-deps)   INSTALL_DEPS=1; shift ;;
    --install-rustup) INSTALL_RUSTUP=1; shift ;;
    --add-path)       ADD_PATH=1; shift ;;
    -y|--yes)         ASSUME_YES=1; shift ;;
    --skip-build)     SKIP_BUILD=1; shift ;;
    --no-start)       NO_START=1; shift ;;
    -h|--help)        usage; exit 0 ;;
    *)
      err "Unknown option: $1"
      usage
      exit 2
      ;;
  esac
done

MIN_RUSTC_MAJOR=1
MIN_RUSTC_MINOR=92

prompt_yes_no() {
  local question="$1"
  local default="${2:-Y}"
  local hint="[Y/n]"
  if [[ "$default" == "N" ]]; then
    hint="[y/N]"
  fi

  if [[ "$ASSUME_YES" -eq 1 ]]; then
    return 0
  fi
  if [[ ! -t 0 ]]; then
    [[ "$default" == "Y" ]] && return 0 || return 1
  fi

  local reply=""
  printf '  %s %s ' "$question" "$hint"
  read -r reply || reply=""
  case "$reply" in
    [Yy]|[Yy][Ee][Ss]) return 0 ;;
    [Nn]|[Nn][Oo])     return 1 ;;
    "")                [[ "$default" == "Y" ]] && return 0 || return 1 ;;
    *)                 [[ "$default" == "Y" ]] && return 0 || return 1 ;;
  esac
}

rustc_version_str() {
  if ! command -v rustc >/dev/null 2>&1; then
    return 1
  fi
  rustc --version 2>/dev/null | awk '{print $2}'
}

rustc_version_ok() {
  command -v cargo >/dev/null 2>&1 || return 1
  local ver
  ver="$(rustc_version_str)" || return 1
  local major minor
  IFS='.' read -r major minor _ <<< "${ver%%-*}"
  [[ "$major" =~ ^[0-9]+$ && "$minor" =~ ^[0-9]+$ ]] || return 1
  if (( major > MIN_RUSTC_MAJOR || (major == MIN_RUSTC_MAJOR && minor >= MIN_RUSTC_MINOR) )); then
    return 0
  fi
  return 1
}

ensure_cargo_in_path() {
  local cargo_bin="$HOME/.cargo/bin"
  if ! rustc_version_ok && [[ -d "$cargo_bin" ]]; then
    case "$PATH" in
      "$cargo_bin"|"$cargo_bin":*|"$cargo_bin/"|"$cargo_bin/":*) ;;
      *) export PATH="$cargo_bin:$PATH" ;;
    esac
  fi
  if ! rustc_version_ok && command -v rustup >/dev/null 2>&1; then
    if RUSTUP_TOOLCHAIN=stable rustc --version >/dev/null 2>&1; then
      local old_tc="${RUSTUP_TOOLCHAIN:-}"
      export RUSTUP_TOOLCHAIN=stable
      if ! rustc_version_ok; then
        if [[ -n "$old_tc" ]]; then
          export RUSTUP_TOOLCHAIN="$old_tc"
        else
          unset RUSTUP_TOOLCHAIN
        fi
      fi
    fi
  fi
}

print_rustup_hint() {
  local found=""
  found="$(rustc_version_str || true)"
  if [[ -n "$found" ]] && ! command -v cargo >/dev/null 2>&1; then
    err "rustc $found was found, but cargo is missing (install your distro's 'cargo' package or a complete Rust toolchain via rustup)."
  elif [[ -n "$found" ]]; then
    err "rustc $found is too old (poe2-pob-overlay requires Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} for GTK4 0.11 & edition = \"2024\")."
  else
    err "Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} is required (for GTK4 0.11 & edition = \"2024\"), but rustc/cargo were not found."
  fi
  printf '\n  Install an up-to-date Rust toolchain via rustup:\n' >&2
  printf '    %scurl --proto '\''=https'\'' --tlsv1.2 -sSf https://sh.rustup.rs | sh%s\n' "$C_BOLD" "$C_RESET" >&2
  printf '    %ssource "$HOME/.cargo/env"%s\n' "$C_BOLD" "$C_RESET" >&2
  printf '  Or let this installer bootstrap it automatically:\n' >&2
  printf '    %s./install.sh --install-deps --install-rustup%s\n\n' "$C_BOLD" "$C_RESET" >&2
}

bootstrap_rustup() {
  ensure_cargo_in_path
  if rustc_version_ok; then
    return 0
  fi

  if command -v rustup >/dev/null 2>&1; then
    info "Installing/updating Rust stable toolchain via rustup (without changing your default toolchain)..."
    rustup toolchain install stable
    export RUSTUP_TOOLCHAIN=stable
    export PATH="$HOME/.cargo/bin:$PATH"
  else
    if ! command -v curl >/dev/null 2>&1; then
      err "curl is required to install rustup automatically."
      return 1
    fi
    info "Installing Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} via rustup..."
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    if [[ -f "$HOME/.cargo/env" ]]; then
      # shellcheck disable=SC1091
      source "$HOME/.cargo/env"
    fi
    export PATH="$HOME/.cargo/bin:$PATH"
    export RUSTUP_TOOLCHAIN=stable
  fi

  if rustc_version_ok; then
    ok "Rust toolchain ready: rustc $(rustc_version_str)"
    return 0
  fi

  err "Rust toolchain is still missing or older than ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} after rustup."
  return 1
}

maybe_bootstrap_rustup() {
  ensure_cargo_in_path
  if [[ "$SKIP_BUILD" -eq 1 ]] || rustc_version_ok; then
    return 0
  fi

  if [[ "$INSTALL_RUSTUP" -eq 1 ]]; then
    bootstrap_rustup
    return $?
  fi

  if [[ "$INSTALL_DEPS" -eq 1 ]]; then
    local found=""
    found="$(rustc_version_str || true)"
    if [[ -n "$found" ]] && ! command -v cargo >/dev/null 2>&1; then
      warn "System rustc $found was found, but cargo is missing."
    elif [[ -n "$found" ]]; then
      warn "System rustc $found is older than ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} (required for GTK4 0.11 & edition 2024)."
    else
      warn "Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} is required (distro packages are often older)."
    fi

    if [[ "$ASSUME_YES" -eq 1 ]]; then
      warn "Skipping automatic sh.rustup.rs download under --yes (pass --install-rustup explicitly to bootstrap rustup)."
      return 1
    elif [[ -t 0 ]]; then
      if prompt_yes_no "Install/update Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} via rustup now?" "Y"; then
        bootstrap_rustup
        return $?
      fi
    fi
  fi

  return 1
}

detect_pkg_mgr() {
  if [[ -f /etc/NIXOS ]]; then
    echo "nix"
  elif [[ -f /run/ostree-booted ]] && command -v rpm-ostree >/dev/null 2>&1; then
    echo "rpm-ostree"
  elif command -v pacman >/dev/null 2>&1; then
    echo "pacman"
  elif command -v dnf >/dev/null 2>&1; then
    echo "dnf"
  elif command -v apt-get >/dev/null 2>&1; then
    echo "apt"
  elif command -v zypper >/dev/null 2>&1; then
    echo "zypper"
  elif command -v nix >/dev/null 2>&1; then
    echo "nix"
  else
    echo "unknown"
  fi
}

should_install_distro_rust() {
  if [[ "$INSTALL_RUSTUP" -eq 1 || "$SKIP_BUILD" -eq 1 ]]; then
    return 1
  fi
  if command -v rustup >/dev/null 2>&1 || [[ -x "$HOME/.cargo/bin/rustup" ]]; then
    return 1
  fi
  ! rustc_version_ok
}

distro_install_cmd() {
  local mgr="$1"
  local need_distro_rust=0
  if should_install_distro_rust; then
    need_distro_rust=1
  fi
  case "$mgr" in
    pacman)
      if [[ "$need_distro_rust" -eq 1 ]]; then
        echo "sudo pacman -S --needed luajit gtk4 gtk4-layer-shell webp-pixbuf-loader wl-clipboard curl zlib pkgconf gcc gawk rust"
      else
        echo "sudo pacman -S --needed luajit gtk4 gtk4-layer-shell webp-pixbuf-loader wl-clipboard curl zlib pkgconf gcc gawk"
      fi
      ;;
    dnf)
      if [[ "$need_distro_rust" -eq 1 ]]; then
        echo "sudo dnf install -y luajit gtk4-devel gtk4-layer-shell-devel webp-pixbuf-loader wl-clipboard curl zlib-ng-compat-devel pkgconf-pkg-config gcc cargo rust"
      else
        echo "sudo dnf install -y luajit gtk4-devel gtk4-layer-shell-devel webp-pixbuf-loader wl-clipboard curl zlib-ng-compat-devel pkgconf-pkg-config gcc"
      fi
      ;;
    rpm-ostree)
      echo "rpm-ostree install luajit gtk4-devel gtk4-layer-shell-devel webp-pixbuf-loader wl-clipboard curl zlib-ng-compat-devel pkgconf-pkg-config gcc  # then reboot, or build inside distrobox/nix"
      ;;
    apt)
      echo "sudo apt-get update && sudo apt-get install -y luajit libgtk-4-dev libgtk4-layer-shell-dev wl-clipboard curl zlib1g-dev pkg-config build-essential  # Ubuntu 25.04+/Debian 13; plus Rust >= 1.92 via rustup"
      ;;
    zypper)
      if [[ "$need_distro_rust" -eq 1 ]]; then
        echo "sudo zypper install -y luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl zlib-devel pkgconf-pkg-config gcc cargo rust"
      else
        echo "sudo zypper install -y luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl zlib-devel pkgconf-pkg-config gcc"
      fi
      ;;
    nix)
      echo "nix run .   # or: nix profile install .  /  nix develop (uses flake.nix)"
      ;;
    *)
      echo "Install: luajit, gtk4 (+ dev headers), gtk4-layer-shell (+ dev headers), wl-clipboard, curl, zlib (+ dev headers), pkg-config, C compiler, cargo/rustc >= 1.92"
      ;;
  esac
}

install_system_deps() {
  local mgr="$1"
  case "$mgr" in
    pacman)
      info "Installing dependencies via pacman..."
      local pkgs=(luajit gtk4 gtk4-layer-shell webp-pixbuf-loader wl-clipboard curl zlib pkgconf gcc gawk)
      if should_install_distro_rust; then
        pkgs+=(rust)
      fi
      local flags=(--needed)
      if [[ "$ASSUME_YES" -eq 1 ]]; then
        flags+=(--noconfirm)
      fi
      sudo pacman -S "${flags[@]}" "${pkgs[@]}"
      ;;
    dnf)
      info "Installing dependencies via dnf..."
      local pkgs=(luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl pkgconf-pkg-config gcc)
      if dnf list --available webp-pixbuf-loader >/dev/null 2>&1; then
        pkgs+=(webp-pixbuf-loader)
      fi
      if dnf list --available zlib-ng-compat-devel >/dev/null 2>&1; then
        pkgs+=(zlib-ng-compat-devel)
      else
        pkgs+=(zlib-devel)
      fi
      if should_install_distro_rust; then
        pkgs+=(cargo rust)
      fi
      sudo dnf install -y "${pkgs[@]}"
      ;;
    rpm-ostree)
      warn "Detected immutable Fedora Atomic / Bazzite system (rpm-ostree)."
      printf '    Layer packages with (requires reboot):\n'
      printf '      %s%s%s\n' "$C_BOLD" "$(distro_install_cmd rpm-ostree)" "$C_RESET"
      printf '    Or avoid layering by running via Nix (%snix run .%s) or compiling in a Fedora distrobox.\n' "$C_BOLD" "$C_RESET"
      exit 1
      ;;
    apt)
      info "Installing dependencies via apt..."
      sudo apt-get update
      local pkgs=(luajit libgtk-4-dev wl-clipboard curl zlib1g-dev pkg-config build-essential)
      if ! command -v awk >/dev/null 2>&1; then
        pkgs+=(mawk)
      fi
      if apt-cache show webp-pixbuf-loader >/dev/null 2>&1; then
        pkgs+=(webp-pixbuf-loader)
      fi
      if apt-cache show libgtk4-layer-shell-dev >/dev/null 2>&1; then
        pkgs+=(libgtk4-layer-shell-dev)
        sudo apt-get install -y "${pkgs[@]}"
      else
        sudo apt-get install -y "${pkgs[@]}"
        if ! pkg-config --exists gtk4-layer-shell-0 2>/dev/null && ! pkg-config --exists gtk4-layer-shell 2>/dev/null; then
          err "Package 'libgtk4-layer-shell-dev' is not available in your apt repositories (Ubuntu 24.04 LTS / Debian 12)."
          printf '\n  How to obtain gtk4-layer-shell:\n' >&2
          printf '    1. Upgrade to Ubuntu 25.04+ or Debian 13 (Trixie), where libgtk4-layer-shell-dev is packaged.\n' >&2
          printf '    2. Build gtk4-layer-shell from source (meson + ninja):\n' >&2
          printf '       %ssudo apt-get install -y meson ninja-build libwayland-dev wayland-protocols gobject-introspection libgirepository1.0-dev%s\n' "$C_BOLD" "$C_RESET" >&2
          printf '       %sgit clone https://github.com/wmww/gtk4-layer-shell.git && cd gtk4-layer-shell && meson setup build -Dprefix=/usr/local && ninja -C build && sudo ninja -C build install && sudo ldconfig%s\n' "$C_BOLD" "$C_RESET" >&2
          printf '    3. Or run via Nix (%snix run .%s) using the bundled flake.nix.\n\n' "$C_BOLD" "$C_RESET" >&2
          exit 1
        fi
      fi
      ;;
    zypper)
      info "Installing dependencies via zypper (openSUSE)..."
      local pkgs=(luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl zlib-devel pkgconf-pkg-config gcc)
      if should_install_distro_rust; then
        pkgs+=(cargo rust)
      fi
      sudo zypper --non-interactive install "${pkgs[@]}"
      ;;
    nix)
      info "Detected NixOS — this repository includes a ready-to-use flake.nix!"
      printf '    Run directly:      %snix run .%s\n' "$C_BOLD" "$C_RESET"
      printf '    Install to profile:%s nix profile install .%s\n' "$C_BOLD" "$C_RESET"
      printf '    Dev shell:         %snix develop%s\n' "$C_BOLD" "$C_RESET"
      exit 0
      ;;
    *)
      err "Unsupported package manager. Please install dependencies manually:"
      printf '    %s\n' "$(distro_install_cmd unknown)"
      exit 1
      ;;
  esac
}

check_dependencies() {
  local missing=()
  command -v luajit   >/dev/null 2>&1 || missing+=("luajit")
  command -v wl-paste >/dev/null 2>&1 || missing+=("wl-clipboard (wl-paste)")
  command -v awk      >/dev/null 2>&1 || missing+=("awk")
  command -v curl     >/dev/null 2>&1 || missing+=("curl")

  if [[ "$SKIP_BUILD" -eq 0 ]]; then
    if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
      missing+=("cargo/rustc >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} (Rust toolchain)")
    elif ! rustc_version_ok; then
      missing+=("rustc >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} (found $(rustc_version_str || echo unknown); required for edition 2024)")
    fi
    command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 || missing+=("C compiler (gcc / build-essential)")
    command -v pkg-config >/dev/null 2>&1 || missing+=("pkg-config")
    if command -v pkg-config >/dev/null 2>&1; then
      pkg-config --exists gtk4             2>/dev/null || missing+=("gtk4 (dev headers)")
      pkg-config --exists gtk4-layer-shell-0 2>/dev/null \
        || pkg-config --exists gtk4-layer-shell 2>/dev/null \
        || missing+=("gtk4-layer-shell (dev headers)")
    fi
  fi

  if [[ ${#missing[@]} -eq 0 ]]; then
    return 0
  fi

  printf '%s\n' "${missing[@]}"
  return 1
}

check_compositor() {
  local session_lc="${XDG_SESSION_TYPE:-}"
  session_lc="${session_lc,,}"
  local desk="${XDG_CURRENT_DESKTOP:-${DESKTOP_SESSION:-}}"
  local desk_lc="${desk,,}"
  local is_wayland=0
  if [[ -n "${WAYLAND_DISPLAY:-}" || "$session_lc" == "wayland" ]]; then
    is_wayland=1
  fi

  if [[ -n "${NIRI_SOCKET:-}" || "$desk_lc" == *niri* ]]; then
    ok "Wayland compositor: Niri (wlr-layer-shell supported)"
    printf '    %sTip:%s Add optional HUD keybinds in ~/.config/niri/config.kdl (see README.md).\n' "$C_DIM" "$C_RESET"
  elif [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" || "$desk_lc" == *hyprland* ]]; then
    ok "Wayland compositor: Hyprland (wlr-layer-shell supported)"
    printf '    %sTip:%s Add optional HUD keybinds in ~/.config/hypr/hyprland.conf (see README.md).\n' "$C_DIM" "$C_RESET"
  elif [[ -n "${SWAYSOCK:-}" || "$desk_lc" == *sway* ]]; then
    ok "Wayland compositor: Sway (wlr-layer-shell supported)"
    printf '    %sTip:%s Bind poe2-pob-overlay toggle-pin / next-tab in ~/.config/sway/config.\n' "$C_DIM" "$C_RESET"
  elif [[ -n "${RIVER_SOCKET:-}" || "$desk_lc" == *river* ]]; then
    ok "Wayland compositor: River (wlr-layer-shell supported)"
    printf '    %sTip:%s Bind poe2-pob-overlay commands via riverctl map normal.\n' "$C_DIM" "$C_RESET"
  elif [[ "$is_wayland" -eq 1 && ( "$desk_lc" == *kde* || "$desk_lc" == *plasma* ) ]]; then
    ok "Wayland compositor: KDE Plasma / KWin (wlr-layer-shell supported)"
    printf '    %sTip:%s Run PoE 2 in Borderless / Windowed Fullscreen if KWin hides overlays over exclusive fullscreen.\n' "$C_DIM" "$C_RESET"
  elif [[ "$desk_lc" == *gnome* || "$desk_lc" == *cinnamon* ]]; then
    warn "Detected ${desk:-GNOME} (Mutter) — Mutter does NOT support wlr-layer-shell."
    printf '    The fullscreen in-game HUD overlay will NOT render above PoE 2 on GNOME.\n'
    printf '    Headless CLI (poe2-pob-overlay price/status) & Firefox Trade Ranker still work.\n'
    if [[ "$SKIP_BUILD" -eq 0 && "$ASSUME_YES" -eq 0 && -t 0 ]]; then
      if ! prompt_yes_no "Continue building & installing for CLI / Firefox Trade Ranker?" "N"; then
        printf '  Aborted before compiling.\n'
        exit 0
      fi
    fi
  elif [[ "$is_wayland" -eq 0 && ( "$session_lc" == "x11" || -n "${DISPLAY:-}" ) ]]; then
    warn "Detected X11 session (no WAYLAND_DISPLAY)."
    printf '    The fullscreen in-game HUD requires a Wayland compositor with wlr-layer-shell\n'
    printf '    (Niri, Hyprland, Sway, River, KDE Plasma Wayland). CLI & Trade Ranker still work.\n'
    if [[ "$SKIP_BUILD" -eq 0 && "$ASSUME_YES" -eq 0 && -t 0 ]]; then
      if ! prompt_yes_no "Continue building & installing anyway?" "N"; then
        printf '  Aborted before compiling.\n'
        exit 0
      fi
    fi
  elif [[ "$is_wayland" -eq 1 ]]; then
    ok "Wayland session detected (${desk:-compositor unknown})"
    printf '    %sTip:%s Fullscreen HUD requires wlr-layer-shell support (Niri, Hyprland, Sway, River, Wayfire, KWin).\n' "$C_DIM" "$C_RESET"
  else
    warn "No active graphical session detected (SSH/TTY) — installing files; start the service inside Wayland."
  fi
}

check_pob2() {
  local mgr="$1"
  local candidates=()
  if [[ -n "${POB_MCP_INSTALL_DIR:-}" ]]; then
    candidates+=("$POB_MCP_INSTALL_DIR")
  fi
  candidates+=(
    "$HOME/.local/share/RustyPathOfBuilding2"
    "$HOME/.local/share/PathOfBuilding2"
    "$HOME/.local/share/Path of Building (PoE2)"
    "$HOME/.var/app/community.pathofbuilding.PathOfBuilding2/data/RustyPathOfBuilding2"
  )

  local found=""
  for dir in "${candidates[@]}"; do
    if [[ -d "$dir" ]]; then
      found="$dir"
      break
    fi
  done

  if [[ -n "$found" ]]; then
    ok "Path of Building 2 found: $found"
    local builds_dir=""
    if [[ -d "$found/userdata/Path of Building (PoE2)/Builds" ]]; then
      builds_dir="$found/userdata/Path of Building (PoE2)/Builds"
    elif [[ -d "$HOME/Documents/Path of Building (PoE2)/Builds" ]]; then
      builds_dir="$HOME/Documents/Path of Building (PoE2)/Builds"
    fi
    if [[ -n "$builds_dir" ]]; then
      local xml_count
      xml_count="$(find "$builds_dir" -maxdepth 2 -name '*.xml' 2>/dev/null | wc -l)"
      if [[ "$xml_count" -gt 0 ]]; then
        ok "Found $xml_count saved PoB 2 build(s) in $builds_dir"
      else
        warn "No saved PoB 2 builds yet in $builds_dir"
        printf '    Open PoB 2 → Import/Export Build → Authorize & Import your character → Save once.\n'
      fi
    fi
    return 0
  fi

  # Check if Flatpak PoB 2 is installed but not yet launched once
  if command -v flatpak >/dev/null 2>&1 && flatpak info community.pathofbuilding.PathOfBuilding2 >/dev/null 2>&1; then
    ok "Flatpak Path of Building 2 is installed (community.pathofbuilding.PathOfBuilding2)."
    warn "Launch PoB 2 once so it initializes its data directory & saved builds."
    return 0
  fi

  warn "Path of Building 2 was not detected in the standard Linux locations."
  printf '    Install native Linux Path of Building 2 before comparing items:\n'
  if [[ "$mgr" == "pacman" ]]; then
    local aur_helper="yay"
    if ! command -v yay >/dev/null 2>&1 && command -v paru >/dev/null 2>&1; then
      aur_helper="paru"
    fi
    printf '      • Arch / CachyOS / Omarchy (AUR):  %s%s -S rusty-path-of-building-2-bin%s\n' "$C_BOLD" "$aur_helper" "$C_RESET"
  fi
  if command -v flatpak >/dev/null 2>&1; then
    printf '      • Flatpak (recommended):           %sflatpak install flathub community.pathofbuilding.PathOfBuilding2%s\n' "$C_BOLD" "$C_RESET"
  else
    printf '      • Flatpak (install flatpak first): %sflatpak install flathub community.pathofbuilding.PathOfBuilding2%s\n' "$C_BOLD" "$C_RESET"
  fi
  printf '      • GitHub Releases:                 https://github.com/meehl/rusty-path-of-building/releases\n'
  printf '    (Custom location? Set pob_install_dir under [paths] in %s)\n' "$CONFIG_FILE"
}

parse_steam_library_folders() {
  local vdf_files=(
    "$HOME/.local/share/Steam/steamapps/libraryfolders.vdf"
    "$HOME/.local/share/Steam/config/libraryfolders.vdf"
    "$HOME/.steam/steam/steamapps/libraryfolders.vdf"
    "$HOME/.steam/steam/config/libraryfolders.vdf"
    "$HOME/.steam/root/steamapps/libraryfolders.vdf"
    "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/libraryfolders.vdf"
    "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/config/libraryfolders.vdf"
  )
  local vdf
  for vdf in "${vdf_files[@]}"; do
    [[ -r "$vdf" ]] || continue
    awk '
      {
        gsub(/\r/, "")
        n = split($0, parts, "\"")
        if (n >= 4) {
          key = parts[2]
          val = parts[4]
          if (key == "path" || (key ~ /^[0-9]+$/ && val ~ /^\//)) {
            gsub(/\\\\/, "\\", val)
            if (val != "") print val
          }
        }
      }
    ' "$vdf"
  done | awk '!seen[$0]++'
}

toml_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  printf '%s' "$s"
}

config_has_client_log_path() {
  local cfg="$1"
  [[ -f "$cfg" ]] || return 1
  awk '
    /^[[:space:]]*\[sync\][[:space:]]*(#.*)?$/ { in_sync=1; next }
    /^[[:space:]]*\[/                          { in_sync=0; next }
    in_sync && /^[[:space:]]*client_log_path[[:space:]]*=/ { found=1; exit 0 }
    END { exit (found ? 0 : 1) }
  ' "$cfg"
}

write_client_log_to_config() {
  local cfg="$1"
  local log_path="$2"
  local escaped
  escaped="$(toml_escape "$log_path")"
  local toml_line="client_log_path = \"${escaped}\""

  mkdir -p "$(dirname "$cfg")"
  local tmp_cfg
  tmp_cfg="$(mktemp "$(dirname "$cfg")/.config.toml.tmp.XXXXXX")"

  if [[ ! -f "$cfg" ]]; then
    cat > "$tmp_cfg" <<EOF
# poe2-pob-overlay configuration (auto-reloaded on save)
# Auto-configured by ./install.sh

[sync]
${toml_line}
EOF
  else
    TOML_LINE="$toml_line" awk '
      BEGIN { inserted = 0; line = ENVIRON["TOML_LINE"] }
      /^[[:space:]]*\[sync\][[:space:]]*(#.*)?$/ {
        print
        if (!inserted) {
          print line
          inserted = 1
        }
        next
      }
      { print }
      END {
        if (!inserted) {
          print ""
          print "[sync]"
          print line
        }
      }
    ' "$cfg" > "$tmp_cfg"
  fi

  mv "$tmp_cfg" "$cfg"
}

detect_and_configure_client_txt() {
  if config_has_client_log_path "$CONFIG_FILE"; then
    ok "PoE 2 Client.txt already configured in $CONFIG_FILE"
    return 0
  fi

  # 1. Built-in default Steam / Flatpak Steam locations (auto-found by binary)
  local default_candidates=(
    "$HOME/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"
    "$HOME/.steam/steam/steamapps/common/Path of Exile 2/logs/Client.txt"
    "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"
  )
  local p
  for p in "${default_candidates[@]}"; do
    if [[ -f "$p" ]]; then
      ok "PoE 2 Client.txt found (standard Steam): $p"
      return 0
    fi
  done

  # 2. Secondary Steam libraries from libraryfolders.vdf
  local discovered=""
  local source_label=""
  local lib
  while IFS= read -r lib; do
    [[ -n "$lib" ]] || continue
    local cand="$lib/steamapps/common/Path of Exile 2/logs/Client.txt"
    if [[ -f "$cand" ]]; then
      discovered="$cand"
      source_label="Steam libraryfolders.vdf"
      break
    fi
  done < <(parse_steam_library_folders)

  # 3. Lutris, Heroic, and custom mounts (/mnt/*, /run/media/*/*, /media/*/*)
  if [[ -z "$discovered" ]]; then
    local extra_candidates=()
    local had_nullglob=0
    if shopt -q nullglob; then
      had_nullglob=1
    fi
    shopt -s nullglob

    extra_candidates+=(
      "$HOME/Games/path-of-exile-2/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/"*"/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/"*"/drive_c/Program Files/Grinding Gear Games/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/Heroic/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/Heroic/"*"/logs/Client.txt"
      "$HOME/Games/Heroic/Prefixes/"*"/pfx/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile 2/logs/Client.txt"
      "$HOME/Games/Heroic/Prefixes/"*"/"*"/pfx/drive_c/Program Files (x86)/Grinding Gear Games/Path of Exile 2/logs/Client.txt"
      "/mnt/"*"/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/mnt/"*"/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/mnt/"*"/steam/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/mnt/"*"/Games/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/mnt/"*"/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/run/media/"*"/"*"/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/run/media/"*"/"*"/Steam/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/run/media/"*"/"*"/steam/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/run/media/"*"/"*"/Games/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/run/media/"*"/"*"/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/media/"*"/"*"/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
      "/media/"*"/"*"/steamapps/common/Path of Exile 2/logs/Client.txt"
    )

    if [[ "$had_nullglob" -eq 0 ]]; then
      shopt -u nullglob
    fi

    for p in "${extra_candidates[@]}"; do
      if [[ -f "$p" ]]; then
        discovered="$p"
        case "$p" in
          "$HOME/Games/Heroic"*) source_label="Heroic" ;;
          "$HOME/Games"*)        source_label="Lutris / Wine" ;;
          *)                     source_label="mounted drive" ;;
        esac
        break
      fi
    done
  fi

  if [[ -n "$discovered" ]]; then
    ok "PoE 2 Client.txt discovered (${source_label}): $discovered"
    write_client_log_to_config "$CONFIG_FILE" "$discovered"
    ok "Saved [sync] client_log_path to $CONFIG_FILE"
  else
    warn "PoE 2 Client.txt was not found automatically (game not launched once yet, or on an unmounted drive)."
    printf '    Auto-sync will keep checking, or set [sync] client_log_path in %s.\n' "$CONFIG_FILE"
  fi
}

check_and_hint_path() {
  case ":$PATH:" in
    *":$BIN_DIR:"*) return 0 ;;
  esac

  if [[ "$BIN_DIR" == *$'\n'* || "$BIN_DIR" == *$'\r'* ]]; then
    warn "Skipping automatic shell RC update: BIN_DIR contains newline characters."
    return 0
  fi

  local shell_name
  shell_name="$(basename "${SHELL:-sh}")"
  local is_default_bin=0
  if [[ "$BIN_DIR" == "$HOME/.local/bin" ]]; then
    is_default_bin=1
  fi
  local sq_bin="${BIN_DIR//\'/\'\\\'\'}"
  local fish_sq_bin="${BIN_DIR//\\/\\\\}"
  fish_sq_bin="${fish_sq_bin//\'/\\\'}"

  local rc_file=""
  local export_cmd=""
  local persist_line=""
  case "$shell_name" in
    fish)
      rc_file="${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/poe2-pob-overlay.fish"
      if [[ "$is_default_bin" -eq 1 ]]; then
        export_cmd='fish_add_path "$HOME/.local/bin"'
        persist_line='fish_add_path -g "$HOME/.local/bin"'
      else
        export_cmd="fish_add_path '${fish_sq_bin}'"
        persist_line="fish_add_path -g '${fish_sq_bin}'"
      fi
      ;;
    zsh)
      rc_file="${ZDOTDIR:-$HOME}/.zshrc"
      if [[ "$is_default_bin" -eq 1 ]]; then
        export_cmd='export PATH="$HOME/.local/bin:$PATH"'
      else
        export_cmd="export PATH='${sq_bin}':\"\$PATH\""
      fi
      persist_line="$export_cmd"
      ;;
    bash)
      rc_file="$HOME/.bashrc"
      if [[ "$is_default_bin" -eq 1 ]]; then
        export_cmd='export PATH="$HOME/.local/bin:$PATH"'
      else
        export_cmd="export PATH='${sq_bin}':\"\$PATH\""
      fi
      persist_line="$export_cmd"
      ;;
    *)
      rc_file="$HOME/.profile"
      if [[ "$is_default_bin" -eq 1 ]]; then
        export_cmd='export PATH="$HOME/.local/bin:$PATH"'
      else
        export_cmd="export PATH='${sq_bin}':\"\$PATH\""
      fi
      persist_line="$export_cmd"
      ;;
  esac

  printf '\n'
  warn "$BIN_DIR is not in your PATH (detected shell: $shell_name)."

  local do_add="$ADD_PATH"
  if [[ "$do_add" -eq 0 && "$ASSUME_YES" -eq 0 && -t 0 ]]; then
    if prompt_yes_no "Add $BIN_DIR to $rc_file automatically?" "Y"; then
      do_add=1
    fi
  fi

  if [[ "$do_add" -eq 1 ]]; then
    mkdir -p "$(dirname "$rc_file")"
    local already_present=0
    if [[ -f "$rc_file" ]]; then
      if grep -Fq -- "$BIN_DIR" "$rc_file" \
         || { [[ "$is_default_bin" -eq 1 ]] && grep -Fq -- '$HOME/.local/bin' "$rc_file"; }; then
        already_present=1
      fi
    fi
    if [[ "$already_present" -eq 0 ]]; then
      printf '\n# Added by poe2-pob-overlay installer\n%s\n' "$persist_line" >> "$rc_file"
      ok "Added PATH entry to $rc_file"
    else
      ok "$rc_file already references $BIN_DIR"
    fi
    printf '    Activate in this terminal now with:\n'
    printf '      %s%s%s\n' "$C_BOLD" "$export_cmd" "$C_RESET"
  else
    printf '    Run this 1-liner (and add it to %s):\n' "$rc_file"
    printf '      %s%s%s\n' "$C_BOLD" "$export_cmd" "$C_RESET"
    printf '    (Or re-run with %s./install.sh --skip-build --add-path%s)\n' "$C_BOLD" "$C_RESET"
  fi
}

resolve_cargo_target_dir() {
  local target_dir=""
  if command -v cargo >/dev/null 2>&1; then
    local meta=""
    if meta="$(cd "$SCRIPT_DIR" && cargo metadata --format-version 1 --no-deps 2>/dev/null)"; then
      if command -v python3 >/dev/null 2>&1; then
        target_dir="$(printf '%s' "$meta" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("target_directory",""))' 2>/dev/null || true)"
      elif command -v jq >/dev/null 2>&1; then
        target_dir="$(printf '%s' "$meta" | jq -r '.target_directory // empty' 2>/dev/null || true)"
      else
        target_dir="$(printf '%s' "$meta" | awk '
          match($0, /"target_directory":"([^"\\]|\\.)*"/) {
            s = substr($0, RSTART + 20, RLENGTH - 21)
            gsub(/\\"/, "\"", s)
            gsub(/\\\\/, "\\", s)
            print s
            exit
          }
        ')"
      fi
    fi
  fi
  if [[ -z "$target_dir" ]]; then
    if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
      if [[ "$CARGO_TARGET_DIR" = /* ]]; then
        target_dir="$CARGO_TARGET_DIR"
      else
        target_dir="$SCRIPT_DIR/$CARGO_TARGET_DIR"
      fi
    else
      target_dir="$SCRIPT_DIR/target"
    fi
  fi
  printf '%s' "$target_dir"
}

main() {
  printf '\n%s⚡ poe2-pob-overlay installer%s\n\n' "$C_BOLD$C_CYAN" "$C_RESET"

  # 1. Verify required repository files exist
  if [[ ! -f "$SCRIPT_DIR/lua/pob_bridge.lua" || ! -f "$SCRIPT_DIR/lua/json.lua" ]]; then
    err "Missing vendored Lua bridge in $SCRIPT_DIR/lua/ (expected pob_bridge.lua and json.lua)."
    exit 1
  fi
  if [[ ! -f "$SCRIPT_DIR/packaging/$SERVICE_NAME" ]]; then
    err "Missing systemd unit file at $SCRIPT_DIR/packaging/$SERVICE_NAME."
    exit 1
  fi

  # Pick up existing rustup installation even if current shell hasn't sourced ~/.cargo/env
  ensure_cargo_in_path

  # 2. Detect Wayland compositor upfront (warns GNOME/X11 users before spending 45s compiling)
  info "Checking graphical session / Wayland compositor..."
  check_compositor

  # 3. Check & optionally install system dependencies + Rust >= 1.92
  local mgr
  mgr="$(detect_pkg_mgr)"
  info "Checking system dependencies (detected package manager: $mgr)..."

  local missing_out=""
  if ! missing_out="$(check_dependencies)"; then
    if [[ "$INSTALL_DEPS" -eq 1 ]]; then
      install_system_deps "$mgr"
      ensure_cargo_in_path
      if [[ "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
        maybe_bootstrap_rustup || true
      fi
      if ! missing_out="$(check_dependencies)"; then
        err "Some dependencies are still missing after installation:"
        while IFS= read -r item; do
          if [[ -n "$item" ]]; then
            printf '    - %s\n' "$item" >&2
          fi
        done <<< "$missing_out"
        if [[ "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
          print_rustup_hint
        fi
        exit 1
      fi
    elif [[ "$INSTALL_RUSTUP" -eq 1 && "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
      bootstrap_rustup
      if ! missing_out="$(check_dependencies)"; then
        err "Missing required system packages:"
        while IFS= read -r item; do
          if [[ -n "$item" ]]; then
            printf '    - %s\n' "$item" >&2
          fi
        done <<< "$missing_out"
        printf '\n  Install system packages with:\n' >&2
        printf '    %s%s%s\n\n' "$C_BOLD" "$(distro_install_cmd "$mgr")" "$C_RESET" >&2
        printf '  Or re-run with: %s./install.sh --install-deps%s\n\n' "$C_BOLD" "$C_RESET" >&2
        exit 1
      fi
    else
      err "Missing required packages:"
      while IFS= read -r item; do
        [[ -n "$item" ]] && printf '    - %s\n' "$item" >&2
      done <<< "$missing_out"
      if [[ "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
        printf '\n' >&2
        print_rustup_hint
      fi
      printf '\n  Run this command to install system packages:\n' >&2
      printf '    %s%s%s\n\n' "$C_BOLD" "$(distro_install_cmd "$mgr")" "$C_RESET" >&2
      printf '  Or let the installer handle it: %s./install.sh --install-deps%s\n\n' "$C_BOLD" "$C_RESET" >&2
      exit 1
    fi
  fi
  ok "All required system packages are available."

  # 4. Check Path of Building 2 & auto-discover PoE 2 Client.txt
  info "Checking Path of Building 2 & Path of Exile 2 Client.txt..."
  check_pob2 "$mgr"
  detect_and_configure_client_txt

  # 5. Build release binary
  if [[ "$SKIP_BUILD" -eq 0 ]]; then
    info "Building release binary (cargo build --release)..."
    (cd "$SCRIPT_DIR" && cargo build --release)
    ok "Release build succeeded."
  else
    info "Skipping cargo build (--skip-build)."
  fi

  local target_dir
  target_dir="$(resolve_cargo_target_dir)"
  local bin_src="$target_dir/release/poe2-pob-overlay"
  if [[ ! -x "$bin_src" ]]; then
    err "Release binary not found at $bin_src. Run without --skip-build."
    exit 1
  fi

  # 6. Install binary, standalone Lua bridge, systemd user unit, and desktop launcher
  info "Installing files..."
  install -Dm755 "$bin_src" "$BIN_DIR/poe2-pob-overlay"
  ok "Binary installed:      $BIN_DIR/poe2-pob-overlay"

  install -Dm644 "$SCRIPT_DIR/lua/pob_bridge.lua" "$DATA_DIR/lua/pob_bridge.lua"
  install -Dm644 "$SCRIPT_DIR/lua/json.lua"       "$DATA_DIR/lua/json.lua"
  ok "Lua bridge installed:  $DATA_DIR/lua/"

  local bin_exec="$BIN_DIR/poe2-pob-overlay"
  local exec_line="ExecStart=$bin_exec"
  if [[ "$bin_exec" == *[[:space:]]* ]]; then
    exec_line="ExecStart=\"$bin_exec\""
  fi
  local tmp_unit
  tmp_unit="$(mktemp)"
  EXEC_LINE="$exec_line" awk '
    /^ExecStart=/ { print ENVIRON["EXEC_LINE"]; next }
    { print }
  ' "$SCRIPT_DIR/packaging/$SERVICE_NAME" > "$tmp_unit"
  install -Dm644 "$tmp_unit" "$SYSTEMD_USER_DIR/$SERVICE_NAME"
  rm -f "$tmp_unit"
  ok "Systemd unit installed: $SYSTEMD_USER_DIR/$SERVICE_NAME"

  if [[ -f "$SCRIPT_DIR/packaging/$DESKTOP_NAME" ]]; then
    local desktop_exec="Exec=$bin_exec trade-setup"
    if [[ "$bin_exec" == *[[:space:]]* ]]; then
      desktop_exec="Exec=\"$bin_exec\" trade-setup"
    fi
    local tmp_desktop
    tmp_desktop="$(mktemp)"
    DESKTOP_EXEC="$desktop_exec" awk '
      /^Exec=/ { print ENVIRON["DESKTOP_EXEC"]; next }
      { print }
    ' "$SCRIPT_DIR/packaging/$DESKTOP_NAME" > "$tmp_desktop"
    install -Dm644 "$tmp_desktop" "$APPS_DIR/$DESKTOP_NAME"
    rm -f "$tmp_desktop"
    if command -v update-desktop-database >/dev/null 2>&1; then
      update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
    fi
    ok "App launcher entry:    $APPS_DIR/$DESKTOP_NAME"
  fi

  # 7. Enable & start/restart systemd user service
  if [[ "$NO_START" -eq 0 ]]; then
    if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
      info "Enabling and starting $SERVICE_NAME..."
      systemctl --user daemon-reload
      systemctl --user enable "$SERVICE_NAME" >/dev/null 2>&1 || true
      systemctl --user restart "$SERVICE_NAME"
      local ready=0
      for _ in $(seq 1 16); do
        if "$bin_exec" status >/dev/null 2>&1; then
          ready=1
          break
        fi
        sleep 0.5
      done
      if [[ "$ready" -eq 1 ]]; then
        ok "Service is active and ready ($SERVICE_NAME)."
      else
        warn "Service started ($SERVICE_NAME), but daemon did not answer 'status' within 8s."
        printf '    Check logs with: journalctl --user -u %s -n 40 --no-pager\n' "$SERVICE_NAME"
      fi
    else
      warn "systemd --user session is not reachable; skipping automatic service start."
      printf '    Start later with: systemctl --user daemon-reload && systemctl --user enable --now %s\n' "$SERVICE_NAME"
    fi
  else
    info "Skipping service start (--no-start)."
  fi

  # 8. Check PATH for ~/.local/bin
  check_and_hint_path

  # 9. Next steps
  cat <<EOF

${C_GREEN}${C_BOLD}Installation complete!${C_RESET}

${C_BOLD}Next steps:${C_RESET}
  1. ${C_BOLD}Connect your PoE 2 character (one-time):${C_RESET}
     Open Path of Building 2 → Import/Export Build → Authorize with Path of Exile
     → Import your character → click ${C_BOLD}Save${C_RESET}.
     From then on, poe2-pob-overlay auto-syncs on every zone change & level-up!

  2. ${C_BOLD}Verify the setup:${C_RESET}
     poe2-pob-overlay doctor && poe2-pob-overlay status

  3. ${C_BOLD}Attach a build guide (optional — Maxroll, pobb.in, poe.ninja, .build, .xml):${C_RESET}
     poe2-pob-overlay set-guide "https://maxroll.gg/poe2/build-guides/..."

  4. ${C_BOLD}Install the 1-click Firefox Trade Ranker bookmarklet:${C_RESET}
     Launch ${C_BOLD}PoE 2 Trade Ranker Setup${C_RESET} from your app launcher, run ${C_CYAN}poe2-pob-overlay trade-setup${C_RESET},
     or open ${C_CYAN}http://127.0.0.1:${TRADE_PORT}/${C_RESET} and drag ${C_BOLD}⚡ PoB Rank${C_RESET} to your Firefox Bookmarks Bar.

  5. ${C_BOLD}In Path of Exile 2:${C_RESET}
     Hover any item and press ${C_BOLD}Ctrl+C${C_RESET} (or ${C_BOLD}Alt+Ctrl+C${C_RESET} for mod tiers)!

${C_DIM}Logs: journalctl --user -u ${SERVICE_NAME} -f${C_RESET}
EOF
}

main "$@"
