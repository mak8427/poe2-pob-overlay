#!/usr/bin/env bash
set -euo pipefail

# poe2-pob-overlay installer
# Builds the release binary, installs the standalone PoB 2 LuaJIT bridge,
# and configures the systemd user service. Safe to re-run for upgrades.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/poe2-pob-overlay"
SYSTEMD_USER_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
SERVICE_NAME="poe2-pob-overlay.service"
TRADE_PORT="${POE2_OVERLAY_HTTP_PORT:-47621}"

INSTALL_DEPS=0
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

Install or upgrade poe2-pob-overlay (Wayland PoB 2 HUD + Trade Ranker).

Options:
  --install-deps   Automatically install missing system dependencies via pacman/dnf/apt
  --skip-build     Skip 'cargo build --release' (use existing target/release/poe2-pob-overlay)
  --no-start       Install files & unit without starting/restarting the systemd user service
  -h, --help       Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --install-deps) INSTALL_DEPS=1; shift ;;
    --skip-build)   SKIP_BUILD=1; shift ;;
    --no-start)     NO_START=1; shift ;;
    -h|--help)      usage; exit 0 ;;
    *)
      err "Unknown option: $1"
      usage
      exit 2
      ;;
  esac
done

MIN_RUSTC_MAJOR=1
MIN_RUSTC_MINOR=85

rustc_version_str() {
  if ! command -v rustc >/dev/null 2>&1; then
    return 1
  fi
  rustc --version 2>/dev/null | awk '{print $2}'
}

rustc_version_ok() {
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

print_rustup_hint() {
  local found=""
  found="$(rustc_version_str || true)"
  if [[ -n "$found" ]]; then
    err "rustc $found is too old (poe2-pob-overlay requires Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} for edition = \"2024\")."
  else
    err "Rust >= ${MIN_RUSTC_MAJOR}.${MIN_RUSTC_MINOR} is required (for edition = \"2024\"), but rustc/cargo were not found."
  fi
  printf '\n  Install an up-to-date Rust toolchain via rustup:\n' >&2
  printf '    %scurl --proto '\''=https'\'' --tlsv1.2 -sSf https://sh.rustup.rs | sh%s\n' "$C_BOLD" "$C_RESET" >&2
  printf '    %ssource "$HOME/.cargo/env"%s\n' "$C_BOLD" "$C_RESET" >&2
  printf '  Then re-run: %s./install.sh%s\n\n' "$C_BOLD" "$C_RESET" >&2
}

detect_pkg_mgr() {
  if command -v pacman >/dev/null 2>&1; then
    echo "pacman"
  elif command -v dnf >/dev/null 2>&1; then
    echo "dnf"
  elif command -v apt-get >/dev/null 2>&1; then
    echo "apt"
  else
    echo "unknown"
  fi
}

distro_install_cmd() {
  local mgr="$1"
  case "$mgr" in
    pacman)
      echo "sudo pacman -S --needed luajit gtk4 gtk4-layer-shell wl-clipboard curl zlib pkgconf rust"
      ;;
    dnf)
      echo "sudo dnf install -y luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl zlib-ng-compat-devel pkgconf-pkg-config gcc cargo rust"
      ;;
    apt)
      echo "sudo apt-get update && sudo apt-get install -y luajit libgtk-4-dev libgtk4-layer-shell-dev wl-clipboard curl zlib1g-dev pkg-config build-essential  # plus Rust >= 1.85 via https://rustup.rs"
      ;;
    *)
      echo "Install: luajit, gtk4 (+ dev headers), gtk4-layer-shell (+ dev headers), wl-clipboard, curl, zlib, pkg-config, cargo/rustc"
      ;;
  esac
}

install_system_deps() {
  local mgr="$1"
  case "$mgr" in
    pacman)
      info "Installing dependencies via pacman..."
      local pkgs=(luajit gtk4 gtk4-layer-shell wl-clipboard curl zlib pkgconf)
      if ! command -v cargo >/dev/null 2>&1; then
        pkgs+=(rust)
      fi
      sudo pacman -S --needed "${pkgs[@]}"
      ;;
    dnf)
      info "Installing dependencies via dnf..."
      local pkgs=(luajit gtk4-devel gtk4-layer-shell-devel wl-clipboard curl pkgconf-pkg-config gcc)
      if dnf list --available zlib-ng-compat-devel >/dev/null 2>&1; then
        pkgs+=(zlib-ng-compat-devel)
      else
        pkgs+=(zlib-devel)
      fi
      if ! command -v cargo >/dev/null 2>&1; then
        pkgs+=(cargo rust)
      fi
      sudo dnf install -y "${pkgs[@]}"
      ;;
    apt)
      info "Installing dependencies via apt..."
      local pkgs=(luajit libgtk-4-dev libgtk4-layer-shell-dev wl-clipboard curl zlib1g-dev pkg-config build-essential)
      if ! command -v awk >/dev/null 2>&1; then
        pkgs+=(mawk)
      fi
      sudo apt-get update
      sudo apt-get install -y "${pkgs[@]}"
      if [[ "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
        print_rustup_hint
        exit 1
      fi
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

check_pob2() {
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
    local builds_dir="$found/userdata/Path of Building (PoE2)/Builds"
    if [[ -d "$builds_dir" ]]; then
      local xml_count
      xml_count="$(find "$builds_dir" -maxdepth 2 -name '*.xml' 2>/dev/null | wc -l)"
      if [[ "$xml_count" -gt 0 ]]; then
        ok "Found $xml_count saved PoB 2 build(s) in $builds_dir"
      else
        warn "No saved PoB 2 builds yet in $builds_dir"
        printf '    Open PoB 2 → Import/Export Build → Authorize & Import your character → Save once.\n'
      fi
    fi
  else
    warn "Path of Building 2 was not detected in the standard Linux locations."
    cat <<'EOF'
    Install Rusty Path of Building 2 (native Linux PoB 2) before comparing items:
      • Arch / CachyOS / Omarchy (AUR):  yay -S rusty-path-of-building-2-bin
      • Flatpak (any distro):            flatpak install flathub community.pathofbuilding.PathOfBuilding2
      • GitHub Releases:                 https://github.com/meehl/rusty-path-of-building/releases
    (If installed elsewhere, set pob_install_dir under [paths] in ~/.config/poe2-pob-overlay/config.toml)
EOF
  fi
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

  # 2. Check & optionally install system dependencies
  local mgr
  mgr="$(detect_pkg_mgr)"
  info "Checking system dependencies (detected package manager: $mgr)..."

  local missing_out=""
  if ! missing_out="$(check_dependencies)"; then
    if [[ "$INSTALL_DEPS" -eq 1 ]]; then
      install_system_deps "$mgr"
      # Re-verify after installing
      if ! missing_out="$(check_dependencies)"; then
        err "Some dependencies are still missing after installation:"
        while IFS= read -r item; do
          [[ -n "$item" ]] && printf '    - %s\n' "$item" >&2
        done <<< "$missing_out"
        if [[ "$SKIP_BUILD" -eq 0 ]] && ! rustc_version_ok; then
          print_rustup_hint
        fi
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
      printf '  Or re-run this script with: %s./install.sh --install-deps%s\n\n' "$C_BOLD" "$C_RESET" >&2
      exit 1
    fi
  fi
  ok "All required system packages are available."

  # 3. Check Path of Building 2 presence (non-fatal so users can install PoB 2 right after)
  info "Checking Path of Building 2..."
  check_pob2

  # 4. Build release binary
  if [[ "$SKIP_BUILD" -eq 0 ]]; then
    info "Building release binary (cargo build --release)..."
    (cd "$SCRIPT_DIR" && cargo build --release)
    ok "Release build succeeded."
  else
    info "Skipping cargo build (--skip-build)."
  fi

  local bin_src="$SCRIPT_DIR/target/release/poe2-pob-overlay"
  if [[ ! -x "$bin_src" ]]; then
    err "Release binary not found at $bin_src. Run without --skip-build."
    exit 1
  fi

  # 5. Install binary, standalone Lua bridge, and systemd user unit
  info "Installing files..."
  install -Dm755 "$bin_src" "$BIN_DIR/poe2-pob-overlay"
  ok "Binary installed:      $BIN_DIR/poe2-pob-overlay"

  install -Dm644 "$SCRIPT_DIR/lua/pob_bridge.lua" "$DATA_DIR/lua/pob_bridge.lua"
  install -Dm644 "$SCRIPT_DIR/lua/json.lua"       "$DATA_DIR/lua/json.lua"
  ok "Lua bridge installed:  $DATA_DIR/lua/"

  local bin_exec="$BIN_DIR/poe2-pob-overlay"
  local bridge_lua="$DATA_DIR/lua/pob_bridge.lua"
  local env_line="Environment=POB_BRIDGE_LUA=$bridge_lua"
  local exec_line="ExecStart=$bin_exec"
  if [[ "$bridge_lua" == *[[:space:]]* ]]; then
    env_line="Environment=\"POB_BRIDGE_LUA=$bridge_lua\""
  fi
  if [[ "$bin_exec" == *[[:space:]]* ]]; then
    exec_line="ExecStart=\"$bin_exec\""
  fi
  local tmp_unit
  tmp_unit="$(mktemp)"
  ENV_LINE="$env_line" EXEC_LINE="$exec_line" awk '
    /^Environment=POB_BRIDGE_LUA=/ { print ENVIRON["ENV_LINE"]; next }
    /^ExecStart=/                  { print ENVIRON["EXEC_LINE"]; next }
    { print }
  ' "$SCRIPT_DIR/packaging/$SERVICE_NAME" > "$tmp_unit"
  install -Dm644 "$tmp_unit" "$SYSTEMD_USER_DIR/$SERVICE_NAME"
  rm -f "$tmp_unit"
  ok "Systemd unit installed: $SYSTEMD_USER_DIR/$SERVICE_NAME"

  # 6. Enable & start/restart systemd user service
  if [[ "$NO_START" -eq 0 ]]; then
    if command -v systemctl >/dev/null 2>&1 && systemctl --user status >/dev/null 2>&1; then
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

  # 7. Check PATH for ~/.local/bin
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
      printf '\n'
      warn "$BIN_DIR is not in your PATH."
      printf '    Add this line to ~/.bashrc or ~/.zshrc:\n'
      printf '      export PATH="%s:$PATH"\n' "$BIN_DIR"
      ;;
  esac

  # 8. Next steps
  cat <<EOF

${C_GREEN}${C_BOLD}Installation complete!${C_RESET}

${C_BOLD}Next steps:${C_RESET}
  1. ${C_BOLD}Connect your PoE 2 character (one-time):${C_RESET}
     Open Path of Building 2 → Import/Export Build → Authorize with Path of Exile
     → Import your character → click ${C_BOLD}Save${C_RESET}.
     From then on, poe2-pob-overlay auto-syncs on every zone change & level-up!

  2. ${C_BOLD}Verify the daemon:${C_RESET}
     poe2-pob-overlay status

  3. ${C_BOLD}Attach a build guide (optional — Maxroll, pobb.in, poe.ninja, .build, .xml):${C_RESET}
     poe2-pob-overlay set-guide "https://maxroll.gg/poe2/build-guides/..."

  4. ${C_BOLD}Install the 1-click Firefox Trade Ranker bookmarklet:${C_RESET}
     Run:  ${C_CYAN}poe2-pob-overlay trade-setup${C_RESET}
     Or open: ${C_CYAN}http://127.0.0.1:${TRADE_PORT}/${C_RESET}
     Drag the golden ${C_BOLD}⚡ PoB Rank${C_RESET} button onto your Firefox Bookmarks Bar.

  5. ${C_BOLD}In Path of Exile 2:${C_RESET}
     Hover any item and press ${C_BOLD}Ctrl+C${C_RESET} (or ${C_BOLD}Alt+Ctrl+C${C_RESET} for mod tiers)!

${C_DIM}Logs: journalctl --user -u ${SERVICE_NAME} -f${C_RESET}
EOF
}

main "$@"
