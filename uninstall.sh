#!/usr/bin/env bash
set -euo pipefail

# poe2-pob-overlay uninstaller
# Safely stops and removes the service, binary, desktop launcher, and standalone Lua bridge.
# Preserves ~/.config/poe2-pob-overlay unless --purge is passed.

BIN_PATH="${XDG_BIN_HOME:-$HOME/.local/bin}/poe2-pob-overlay"
LAUNCHER_PATH="${XDG_BIN_HOME:-$HOME/.local/bin}/poe2-pob-launch"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/poe2-pob-overlay"
APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
DESKTOP_PATH="$APPS_DIR/poe2-pob-overlay-trade.desktop"
STATE_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/pob-compare"
CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/poe2-pob-overlay"
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/poe2-pob-overlay"
SERVICE_NAME="poe2-pob-overlay.service"
PATH_NAME="poe2-pob-overlay.path"
SERVICE_PATH="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$SERVICE_NAME"
PATH_UNIT_PATH="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/$PATH_NAME"
if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
  TMP_SOCK_DIR=""
  SOCK_PATH="$XDG_RUNTIME_DIR/pob-overlay.sock"
else
  TMP_SOCK_DIR="/tmp/poe2-pob-overlay-$(id -u)"
  SOCK_PATH="$TMP_SOCK_DIR/pob-overlay.sock"
fi

PURGE=0

if [[ -t 1 ]]; then
  C_RESET=$'\033[0m'
  C_BOLD=$'\033[1m'
  C_GREEN=$'\033[32m'
  C_YELLOW=$'\033[33m'
  C_CYAN=$'\033[36m'
else
  C_RESET="" C_BOLD="" C_GREEN="" C_YELLOW="" C_CYAN=""
fi

info() { printf '%s==>%s %s\n' "$C_CYAN$C_BOLD" "$C_RESET" "$*"; }
ok()   { printf '  %s✓%s %s\n' "$C_GREEN$C_BOLD" "$C_RESET" "$*"; }
note() { printf '  %s•%s %s\n' "$C_YELLOW" "$C_RESET" "$*"; }

usage() {
  cat <<EOF
Usage: ./uninstall.sh [OPTIONS]

Remove poe2-pob-overlay binary, standalone Lua bridge, desktop launcher, and systemd user service.

Options:
  --purge     Also delete user config (~/.config/poe2-pob-overlay),
              guide cache (~/.cache/poe2-pob-overlay), and state (~/.local/share/pob-compare)
  -h, --help  Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --purge)   PURGE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      printf 'Unknown option: %s\n' "$1" >&2
      usage
      exit 2
      ;;
  esac
done

printf '\n%spoe2-pob-overlay uninstaller%s\n\n' "$C_BOLD" "$C_RESET"

# 1. Stop and disable systemd user path watcher & service
if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  if systemctl --user is-active --quiet "$PATH_NAME" 2>/dev/null \
     || systemctl --user is-enabled --quiet "$PATH_NAME" 2>/dev/null; then
    info "Stopping and disabling $PATH_NAME..."
    systemctl --user disable --now "$PATH_NAME" >/dev/null 2>&1 || true
    ok "Path watcher stopped and disabled."
  fi
  if systemctl --user is-active --quiet "$SERVICE_NAME" 2>/dev/null \
     || systemctl --user is-enabled --quiet "$SERVICE_NAME" 2>/dev/null; then
    info "Stopping and disabling $SERVICE_NAME..."
    systemctl --user disable --now "$SERVICE_NAME" >/dev/null 2>&1 || true
    ok "Service stopped and disabled."
  fi
fi

# 2. Remove installed files
info "Removing installed files..."
removed_unit=0
if [[ -f "$PATH_UNIT_PATH" ]]; then
  rm -f "$PATH_UNIT_PATH"
  ok "Removed $PATH_UNIT_PATH"
  removed_unit=1
fi
if [[ -f "$SERVICE_PATH" ]]; then
  rm -f "$SERVICE_PATH"
  ok "Removed $SERVICE_PATH"
  removed_unit=1
fi
if [[ "$removed_unit" -eq 1 ]] && command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
  systemctl --user daemon-reload >/dev/null 2>&1 || true
fi

if [[ -f "$DESKTOP_PATH" ]]; then
  rm -f "$DESKTOP_PATH"
  ok "Removed $DESKTOP_PATH"
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
  fi
fi

if [[ -f "$BIN_PATH" ]]; then
  rm -f "$BIN_PATH"
  ok "Removed $BIN_PATH"
fi

if [[ -f "$LAUNCHER_PATH" ]]; then
  rm -f "$LAUNCHER_PATH"
  ok "Removed $LAUNCHER_PATH"
fi

if [[ -d "$DATA_DIR" ]]; then
  rm -rf "$DATA_DIR"
  ok "Removed $DATA_DIR"
fi

if [[ -S "$SOCK_PATH" && -O "$SOCK_PATH" ]]; then
  rm -f "$SOCK_PATH"
  ok "Removed runtime socket $SOCK_PATH"
fi
if [[ -n "$TMP_SOCK_DIR" && -d "$TMP_SOCK_DIR" && -O "$TMP_SOCK_DIR" ]]; then
  rmdir "$TMP_SOCK_DIR" 2>/dev/null || true
fi

# 3. Optional purge of config/cache/state
if [[ "$PURGE" -eq 1 ]]; then
  info "Purging config, cache, and state (--purge)..."
  for d in "$CONFIG_DIR" "$CACHE_DIR" "$STATE_DIR"; do
    if [[ -d "$d" ]]; then
      rm -rf "$d"
      ok "Removed $d"
    fi
  done
else
  printf '\n'
  note "Kept user configuration and cache (pass --purge to remove them too):"
  [[ -d "$CONFIG_DIR" ]] && printf '    %s\n' "$CONFIG_DIR" || true
  [[ -d "$CACHE_DIR"  ]] && printf '    %s\n' "$CACHE_DIR" || true
  [[ -d "$STATE_DIR"  ]] && printf '    %s\n' "$STATE_DIR" || true
fi

printf '\n%s%sUninstall complete.%s\n' "$C_GREEN" "$C_BOLD" "$C_RESET"
printf 'Note: If you added the "⚡ PoB Rank" bookmarklet to Firefox, right-click and delete it from your Bookmarks Bar.\n\n'
