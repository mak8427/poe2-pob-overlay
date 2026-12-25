#!/usr/bin/env bash
set -euo pipefail

# setup-pob2.sh — Fast cross-distro Linux bootstrapper for Path of Building 2
#
# Checks for an existing PoB 2 installation first (<0.2s), ensures LuaJIT's
# `lua-utf8` module is available for poe2-pob-overlay's headless bridge, and
# installs PoB 2 via the fastest verified source for the current distro:
#   - Arch / CachyOS / Omarchy / EndeavourOS (AUR): rusty-path-of-building
#   - Universal Linux (Flathub, no sudo):           community.pathofbuilding.PathOfBuilding
#   - NixOS (nixpkgs):                              nixpkgs#rusty-path-of-building
#   - Headless / universal fast fallback (~32 MiB): PathOfBuildingCommunity/PathOfBuilding-PoE2

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
XDG_DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
XDG_CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}"
CONFIG_FILE="${POE2_OVERLAY_CONFIG:-$XDG_CONFIG_DIR/poe2-pob-overlay/config.toml}"

AUR_PKG="rusty-path-of-building"
FLATPAK_ID="community.pathofbuilding.PathOfBuilding"
FLATHUB_REPO_URL="https://dl.flathub.org/repo/flathub.flatpakrepo"
POB2_REPO_URL="https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2.git"
POB2_API_LATEST="https://api.github.com/repos/PathOfBuildingCommunity/PathOfBuilding-PoE2/releases/latest"

METHOD="auto"
HEADLESS_DIR="$XDG_DATA_DIR/PathOfBuilding2"
CUSTOM_DIR_SET=0
ASSUME_YES=0
DRY_RUN=0
FORCE=0
UPDATE_CONFIG=1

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
ok()   { printf '%s[OK]%s %s\n' "$C_GREEN$C_BOLD" "$C_RESET" "$*"; }
warn() { printf '%s[WARN]%s %s\n' "$C_YELLOW$C_BOLD" "$C_RESET" "$*"; }
err()  { printf '%s[ERR]%s %s\n' "$C_RED$C_BOLD" "$C_RESET" "$*" >&2; }

usage() {
  cat <<EOF
Usage: ./scripts/setup-pob2.sh [OPTIONS]

Fast Path of Building 2 setup for poe2-pob-overlay on Linux (Arch, Fedora,
Bazzite, Ubuntu/Debian, openSUSE, NixOS, SteamOS, WSL2).

Options:
  --method=MODE     Install method: auto (default), aur, flatpak, nix, headless
  --dir PATH        Target directory for --method=headless
                    (default: ~/.local/share/PathOfBuilding2)
  -y, --yes         Non-interactive mode (auto-accept prompts)
  --dry-run         Print planned commands and config changes without applying them
  --force           Reinstall/refresh even if PoB 2 is already detected
  --no-config       Do not update [paths] in config.toml
  -h, --help        Show this help message

Methods:
  auto      Picks the fastest available method for this system:
              1. AUR ($AUR_PKG) when pacman + paru/yay are present
              2. Flathub ($FLATPAK_ID, user install, no sudo) when flatpak is present
              3. Nix (nixpkgs#$AUR_PKG) on NixOS
              4. Headless engine (~32 MiB sparse download, works anywhere)
  aur       Install native GUI + PoB 2 runtime via paru/yay ($AUR_PKG)
  flatpak   Install native GUI + PoB 2 runtime via Flathub user remote
  nix       Install native GUI + PoB 2 runtime via nixpkgs#$AUR_PKG
  headless  Download only the official PoB 2 Lua/Data calculation engine
            (~32 MiB, ~10s, skips 440 MiB of GUI textures, zero compilation)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --method=*)
      METHOD="${1#--method=}"
      shift
      ;;
    --method)
      [[ $# -ge 2 ]] || { err "--method requires a value"; exit 2; }
      METHOD="$2"
      shift 2
      ;;
    --dir=*)
      HEADLESS_DIR="${1#--dir=}"
      CUSTOM_DIR_SET=1
      shift
      ;;
    --dir)
      [[ $# -ge 2 ]] || { err "--dir requires a path"; exit 2; }
      HEADLESS_DIR="$2"
      CUSTOM_DIR_SET=1
      shift 2
      ;;
    -y|--yes)
      ASSUME_YES=1
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    --force)
      FORCE=1
      shift
      ;;
    --no-config)
      UPDATE_CONFIG=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      err "Unknown option: $1"
      usage >&2
      exit 2
      ;;
  esac
done

case "$METHOD" in
  auto|aur|flatpak|nix|headless) ;;
  *)
    err "Invalid --method '$METHOD' (expected: auto, aur, flatpak, nix, headless)"
    exit 2
    ;;
esac

expand_tilde() {
  local p="$1"
  if [[ "$p" == "~" ]]; then
    printf '%s' "$HOME"
  elif [[ "$p" == "~/"* ]]; then
    printf '%s' "$HOME/${p#\~/}"
  else
    printf '%s' "$p"
  fi
}

canonicalize_path() {
  local p="$1"
  [[ -n "$p" ]] || return 1
  if command -v realpath >/dev/null 2>&1; then
    realpath -m -- "$p" 2>/dev/null && return 0
  fi
  if command -v python3 >/dev/null 2>&1; then
    python3 -c 'import os, sys; print(os.path.abspath(sys.argv[1]))' "$p" 2>/dev/null && return 0
  fi
  if [[ "$p" != /* ]]; then
    p="$PWD/$p"
  fi
  local parent base
  parent="$(dirname -- "$p")"
  base="$(basename -- "$p")"
  if [[ -d "$parent" ]]; then
    parent="$(cd "$parent" && pwd -P)"
    if [[ "$parent" == "/" ]]; then
      printf '/%s' "$base"
    else
      printf '%s/%s' "$parent" "$base"
    fi
  else
    printf '%s' "$p"
  fi
}

HEADLESS_DIR="$(expand_tilde "$HEADLESS_DIR")"
if [[ -z "${HEADLESS_DIR//[[:space:]]/}" ]]; then
  err "Target --dir path cannot be empty."
  exit 2
fi
HEADLESS_DIR="$(canonicalize_path "$HEADLESS_DIR")"
while [[ "$HEADLESS_DIR" != "/" && "$HEADLESS_DIR" == */ ]]; do
  HEADLESS_DIR="${HEADLESS_DIR%/}"
done
if [[ -z "$HEADLESS_DIR" || "$HEADLESS_DIR" == "/" ]]; then
  err "Refusing to use empty path or root '/' as --dir."
  exit 2
fi

prompt_yes_no() {
  local question="$1"
  local default="${2:-Y}"
  local hint="[Y/n]"
  [[ "$default" == "N" ]] && hint="[y/N]"

  if [[ "$ASSUME_YES" -eq 1 || "$DRY_RUN" -eq 1 ]]; then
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

is_valid_pob2_dir() {
  local d="$1"
  [[ -d "$d" && -f "$d/Launch.lua" && -d "$d/Data" && -d "$d/Modules" && -d "$d/Classes" && -d "$d/lua" ]]
}

read_config_path_key() {
  local cfg="$1"
  local key="$2"
  [[ -f "$cfg" ]] || return 1
  KEY="$key" awk '
    BEGIN { k = ENVIRON["KEY"]; in_paths = 0 }
    /^[[:space:]]*\[paths\][[:space:]]*(#.*)?$/ { in_paths = 1; next }
    /^[[:space:]]*\[/                           { in_paths = 0; next }
    in_paths {
      line = $0
      sub(/^[[:space:]]+/, "", line)
      if (index(line, k) == 1) {
        rest = substr(line, length(k) + 1)
        if (rest ~ /^[[:space:]]*=/) {
          sub(/^[[:space:]]*=[[:space:]]*/, "", rest)
          if (substr(rest, 1, 1) == "\"") {
            sub(/^"/, "", rest)
            out = ""
            esc = 0
            for (i = 1; i <= length(rest); i++) {
              c = substr(rest, i, 1)
              if (esc) { out = out c; esc = 0 }
              else if (c == "\\") { esc = 1 }
              else if (c == "\"") { break }
              else { out = out c }
            }
            if (out != "") { print out; exit 0 }
          } else if (substr(rest, 1, 1) == "'"'"'") {
            sub(/^'"'"'/, "", rest)
            sub(/'"'"'.*$/, "", rest)
            if (rest != "") { print rest; exit 0 }
          }
        }
      }
    }
  ' "$cfg"
}

toml_escape() {
  local s="$1"
  s="${s//\\/\\\\}"
  s="${s//\"/\\\"}"
  printf '%s' "$s"
}

config_has_paths_key() {
  local cfg="$1"
  local key="$2"
  [[ -f "$cfg" ]] || return 1
  KEY="$key" awk '
    BEGIN { k = ENVIRON["KEY"]; in_paths = 0; found = 0 }
    /^[[:space:]]*\[paths\][[:space:]]*(#.*)?$/ { in_paths = 1; next }
    /^[[:space:]]*\[/                           { in_paths = 0; next }
    in_paths {
      line = $0
      sub(/^[[:space:]]+/, "", line)
      if (index(line, k) == 1) {
        rest = substr(line, length(k) + 1)
        if (rest ~ /^[[:space:]]*=/) { found = 1; exit 0 }
      }
    }
    END { exit (found ? 0 : 1) }
  ' "$cfg"
}

set_config_paths_key() {
  local cfg="$1"
  local key="$2"
  local val="$3"
  local replace="${4:-0}"

  if [[ "$UPDATE_CONFIG" -eq 0 ]]; then
    return 0
  fi
  local has_key=0
  if config_has_paths_key "$cfg" "$key"; then
    has_key=1
    if [[ "$replace" -eq 0 ]]; then
      return 0
    fi
  fi

  local escaped
  escaped="$(toml_escape "$val")"
  local toml_line="${key} = \"${escaped}\""

  if [[ "$DRY_RUN" -eq 1 ]]; then
    if [[ "$has_key" -eq 1 ]]; then
      info "[dry-run] Would update in $cfg under [paths]: $toml_line"
    else
      info "[dry-run] Would add to $cfg under [paths]: $toml_line"
    fi
    return 0
  fi

  mkdir -p "$(dirname "$cfg")"
  local tmp_cfg
  tmp_cfg="$(mktemp "$(dirname "$cfg")/.config.toml.tmp.XXXXXX")"

  if [[ ! -f "$cfg" ]]; then
    cat > "$tmp_cfg" <<EOF
# poe2-pob-overlay configuration (auto-reloaded on save)
# Auto-configured by scripts/setup-pob2.sh

[paths]
${toml_line}
EOF
  else
    TOML_KEY="$key" TOML_LINE="$toml_line" awk '
      BEGIN {
        inserted = 0
        in_paths = 0
        key = ENVIRON["TOML_KEY"]
        line = ENVIRON["TOML_LINE"]
      }
      /^[[:space:]]*\[paths\][[:space:]]*(#.*)?$/ {
        in_paths = 1
        print
        next
      }
      /^[[:space:]]*\[/ {
        if (in_paths && !inserted) {
          print line
          inserted = 1
        }
        in_paths = 0
        print
        next
      }
      in_paths {
        trimmed = $0
        sub(/^[[:space:]]+/, "", trimmed)
        if (index(trimmed, key) == 1) {
          rest = substr(trimmed, length(key) + 1)
          if (rest ~ /^[[:space:]]*=/) {
            if (!inserted) {
              print line
              inserted = 1
            }
            next
          }
        }
      }
      { print }
      END {
        if (!inserted) {
          if (in_paths) {
            print line
          } else {
            print ""
            print "[paths]"
            print line
          }
        }
      }
    ' "$cfg" > "$tmp_cfg"
  fi

  mv "$tmp_cfg" "$cfg"
  ok "Saved [paths] ${key} to $cfg"
}

# PoB 2's Modules/Common.lua calls require('lua-utf8'). Native rusty-path-of-building
# embeds luautf8 in-process in Rust, so standalone luajit needs either lua-utf8.so
# (e.g. Arch's lua51-luautf8) or a pure-Lua compatibility module in <pob_dir>/lua/.
ensure_lua_utf8() {
  local pob_dir="$1"
  [[ -d "$pob_dir/lua" ]] || return 0

  # Fast check: already works via lua-utf8.so, existing lua/lua-utf8.lua, or system module
  if [[ -f "$pob_dir/lua-utf8.so" || -f "$pob_dir/lua/lua-utf8.lua" ]]; then
    return 0
  fi
  if command -v luajit >/dev/null 2>&1; then
    if LUA_PATH="$pob_dir/lua/?.lua;$pob_dir/lua/?/init.lua;;" \
       LUA_CPATH="$pob_dir/?.so;$pob_dir/?.dll;;" \
       luajit -e "require('lua-utf8')" >/dev/null 2>&1; then
      return 0
    fi
  fi

  # Check common system Lua 5.1 luautf8 locations before falling back to pure-Lua shim
  local sys_so
  for sys_so in \
    /usr/lib/lua/5.1/lua-utf8.so \
    /usr/lib64/lua/5.1/lua-utf8.so \
    /usr/lib/x86_64-linux-gnu/lua/5.1/lua-utf8.so \
    /usr/lib/aarch64-linux-gnu/lua/5.1/lua-utf8.so; do
    if [[ -f "$sys_so" ]]; then
      if [[ "$DRY_RUN" -eq 1 ]]; then
        info "[dry-run] Would symlink $sys_so -> $pob_dir/lua-utf8.so"
      else
        ln -sf "$sys_so" "$pob_dir/lua-utf8.so"
        ok "Linked system lua-utf8.so into $pob_dir"
      fi
      return 0
    fi
  done

  if [[ "$DRY_RUN" -eq 1 ]]; then
    info "[dry-run] Would install pure-Lua UTF-8 shim at $pob_dir/lua/lua-utf8.lua"
    return 0
  fi

  cat > "$pob_dir/lua/lua-utf8.lua" <<'LUAEOF'
-- Pure-Lua UTF-8 compatibility shim for poe2-pob-overlay's headless LuaJIT bridge.
-- Implements the subset of starwing/luautf8 required by Path of Building 2
-- (Modules/Common.lua, Classes/EditControl.lua) when lua-utf8.so is absent.
local M = {}

local function charlen(s, i)
	local b = string.byte(s, i)
	if not b then return 0 end
	if b < 0x80 then return 1
	elseif b < 0xE0 then return 2
	elseif b < 0xF0 then return 3
	else return 4 end
end

local function split_chars(s)
	local t, i, n = {}, 1, #s
	while i <= n do
		local l = charlen(s, i)
		if l < 1 then l = 1 end
		t[#t + 1] = string.sub(s, i, i + l - 1)
		i = i + l
	end
	return t
end

local function byte_to_char_idx(s, byte_idx)
	local i, c = 1, 0
	while i <= byte_idx and i <= #s do
		c = c + 1
		local l = charlen(s, i)
		i = i + (l > 0 and l or 1)
	end
	return c
end

local function char_to_byte_idx(s, char_idx)
	local n = #s
	if char_idx == nil or char_idx == 1 then return 1 end
	if char_idx < 0 then
		local chars = split_chars(s)
		char_idx = #chars + char_idx + 1
	end
	if char_idx <= 1 then return 1 end
	local i, c = 1, 1
	while i <= n and c < char_idx do
		local l = charlen(s, i)
		i = i + (l > 0 and l or 1)
		c = c + 1
	end
	return i
end

function M.len(s)
	return #split_chars(s)
end

function M.reverse(s)
	if type(s) ~= "string" or #s <= 1 then return s end
	local chars = split_chars(s)
	local rev = {}
	for i = #chars, 1, -1 do
		rev[#rev + 1] = chars[i]
	end
	return table.concat(rev)
end

function M.sub(s, i, j)
	local chars = split_chars(s)
	local n = #chars
	i = i or 1
	j = j or n
	if i < 0 then i = n + i + 1 end
	if j < 0 then j = n + j + 1 end
	if i < 1 then i = 1 end
	if j > n then j = n end
	if i > j then return "" end
	return table.concat(chars, "", i, j)
end

function M.next(s, i, step)
	i = i or 1
	step = step or 1
	local n = #s
	if step == 0 then return i end
	if step > 0 then
		for _ = 1, step do
			if i > n then return nil end
			local l = charlen(s, i)
			i = i + (l > 0 and l or 1)
		end
		return i <= n + 1 and i or nil
	else
		for _ = 1, -step do
			if i <= 1 then return nil end
			i = i - 1
			while i > 1 do
				local b = string.byte(s, i)
				if not b or b < 0x80 or b >= 0xC0 then break end
				i = i - 1
			end
		end
		return i >= 1 and i or nil
	end
end

function M.find(s, pattern, init, plain)
	local binit = init and char_to_byte_idx(s, init) or 1
	local res = { string.find(s, pattern, binit, plain and true or false) }
	local bs, be = res[1], res[2]
	if not bs then return nil end
	local cs = (bs > #s) and (M.len(s) + 1) or byte_to_char_idx(s, bs)
	local ce = (be >= bs) and byte_to_char_idx(s, be) or (cs - 1)
	if #res > 2 then
		return cs, ce, unpack(res, 3)
	end
	return cs, ce
end

function M.gsub(s, pattern, repl, n)
	return string.gsub(s, pattern, repl, n)
end

function M.match(s, pattern, init)
	local binit = init and char_to_byte_idx(s, init) or 1
	return string.match(s, pattern, binit)
end

function M.gmatch(s, pattern)
	return string.gmatch(s, pattern)
end

local function encode_utf8(cp)
	cp = math.floor(tonumber(cp) or 0)
	if cp < 0 or cp > 0x10FFFF then
		error("bad argument to 'char' (value out of range)", 2)
	end
	if cp < 0x80 then
		return string.char(cp)
	elseif cp < 0x800 then
		return string.char(
			0xC0 + math.floor(cp / 0x40),
			0x80 + (cp % 0x40)
		)
	elseif cp < 0x10000 then
		return string.char(
			0xE0 + math.floor(cp / 0x1000),
			0x80 + (math.floor(cp / 0x40) % 0x40),
			0x80 + (cp % 0x40)
		)
	else
		return string.char(
			0xF0 + math.floor(cp / 0x40000),
			0x80 + (math.floor(cp / 0x1000) % 0x40),
			0x80 + (math.floor(cp / 0x40) % 0x40),
			0x80 + (cp % 0x40)
		)
	end
end

function M.lower(s) return string.lower(s) end
function M.upper(s) return string.upper(s) end
function M.byte(s, i, j) return string.byte(s, i, j) end
function M.char(...)
	local n = select("#", ...)
	local out = {}
	for i = 1, n do
		out[i] = encode_utf8(select(i, ...))
	end
	return table.concat(out)
end

return M
LUAEOF
  ok "Installed pure-Lua lua-utf8.lua compatibility shim in $pob_dir/lua/"
}

find_existing_pob2() {
  local candidates=()
  if [[ -n "${POB_MCP_INSTALL_DIR:-}" ]]; then
    candidates+=("$(expand_tilde "$POB_MCP_INSTALL_DIR")")
  fi
  local cfg_pob=""
  cfg_pob="$(read_config_path_key "$CONFIG_FILE" "pob_install_dir" 2>/dev/null || true)"
  if [[ -n "$cfg_pob" ]]; then
    candidates+=("$(expand_tilde "$cfg_pob")")
  fi
  if [[ "$CUSTOM_DIR_SET" -eq 1 ]]; then
    candidates+=("$HEADLESS_DIR")
  fi
  candidates+=(
    "$XDG_DATA_DIR/RustyPathOfBuilding2"
    "$XDG_DATA_DIR/PathOfBuilding2"
    "$XDG_DATA_DIR/Path of Building (PoE2)"
    "$HOME/.var/app/$FLATPAK_ID/data/RustyPathOfBuilding2"
    "$HOME/.var/app/community.pathofbuilding.PathOfBuilding2/data/RustyPathOfBuilding2"
  )

  local d
  for d in "${candidates[@]}"; do
    if is_valid_pob2_dir "$d"; then
      printf '%s' "$d"
      return 0
    fi
  done
  return 1
}

needs_explicit_config_dir() {
  local d="$1"
  case "$d" in
    "$HOME/.local/share/RustyPathOfBuilding2"|\
    "$HOME/.local/share/PathOfBuilding2"|\
    "$HOME/.local/share/Path of Building (PoE2)")
      return 1
      ;;
    *)
      return 0
      ;;
  esac
}

smoke_test_bridge() {
  local pob_dir="$1"
  command -v luajit >/dev/null 2>&1 || return 0

  local bridge=""
  local cand
  for cand in \
    "$SCRIPT_DIR/../lua/pob_bridge.lua" \
    "$XDG_DATA_DIR/poe2-pob-overlay/lua/pob_bridge.lua" \
    "/usr/share/poe2-pob-overlay/lua/pob_bridge.lua"; do
    if [[ -f "$cand" ]]; then
      bridge="$cand"
      break
    fi
  done
  [[ -n "$bridge" ]] || return 0

  local zlib_path=""
  for cand in /usr/lib/libz.so.1 /usr/lib64/libz.so.1 /lib/x86_64-linux-gnu/libz.so.1 /lib/aarch64-linux-gnu/libz.so.1; do
    if [[ -f "$cand" ]]; then
      zlib_path="$cand"
      break
    fi
  done

  info "Verifying headless PoB 2 LuaJIT bridge boot..."
  local out=""
  if out="$(cd "$pob_dir" && \
      LUA_PATH="$pob_dir/lua/?.lua;$pob_dir/lua/?/init.lua;;" \
      LUA_CPATH="$pob_dir/?.so;$pob_dir/?.dll;;" \
      POB_MCP_ZLIB_PATH="${zlib_path:-libz.so.1}" \
      luajit "$bridge" <<< '{"id":1,"method":"ping","params":{}}' 2>/dev/null)"; then
    if [[ "$out" == *'"ok":true'* || "$out" == *'"ok": true'* ]]; then
      ok "PoB 2 LuaJIT calculation engine booted and passed ping check."
      return 0
    fi
  fi
  warn "PoB 2 files are installed, but bridge ping check did not succeed (run 'poe2-pob-overlay doctor' for details)."
}

detect_auto_method() {
  if command -v pacman >/dev/null 2>&1 && { command -v paru >/dev/null 2>&1 || command -v yay >/dev/null 2>&1; }; then
    echo "aur"
  elif command -v flatpak >/dev/null 2>&1; then
    echo "flatpak"
  elif [[ -f /etc/NIXOS ]] && command -v nix >/dev/null 2>&1; then
    echo "nix"
  else
    echo "headless"
  fi
}

install_via_aur() {
  local helper=""
  if command -v paru >/dev/null 2>&1; then
    helper="paru"
  elif command -v yay >/dev/null 2>&1; then
    helper="yay"
  else
    err "AUR install requested, but neither 'paru' nor 'yay' was found."
    printf '  Install an AUR helper or run: ./scripts/setup-pob2.sh --method=headless\n' >&2
    exit 1
  fi

  local flags=(--needed)
  [[ "$ASSUME_YES" -eq 1 ]] && flags+=(--noconfirm)

  info "Installing native Path of Building 1 & 2 runtime from AUR ($AUR_PKG)..."
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '  [dry-run] %s -S %s %s\n' "$helper" "${flags[*]}" "$AUR_PKG"
    return 0
  fi

  "$helper" -S "${flags[@]}" "$AUR_PKG"
  ok "Installed $AUR_PKG."

  local data_dir="$XDG_DATA_DIR/RustyPathOfBuilding2"
  if is_valid_pob2_dir "$data_dir"; then
    ensure_lua_utf8 "$data_dir"
    smoke_test_bridge "$data_dir"
  else
    warn "Launch PoB 2 once to download game data & authorize your PoE 2 account:"
    printf '    %srusty-path-of-building poe2%s\n' "$C_BOLD" "$C_RESET"
    printf '  Then re-run %s./scripts/setup-pob2.sh%s (takes <0.2s) to ensure lua-utf8 is ready.\n' "$C_BOLD" "$C_RESET"
    printf '  (Need the calculation engine right now without opening a GUI? Run %s./scripts/setup-pob2.sh --method=headless%s)\n' "$C_BOLD" "$C_RESET"
  fi
}

install_via_flatpak() {
  if ! command -v flatpak >/dev/null 2>&1; then
    err "Flatpak install requested, but 'flatpak' is not installed."
    printf '  Install flatpak or run: ./scripts/setup-pob2.sh --method=headless\n' >&2
    exit 1
  fi

  info "Installing Path of Building (PoE 1 & PoE 2) via Flathub user remote (no sudo required)..."
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '  [dry-run] flatpak remote-add --user --if-not-exists flathub %s\n' "$FLATHUB_REPO_URL"
    printf '  [dry-run] flatpak install --user -y flathub %s\n' "$FLATPAK_ID"
  else
    flatpak remote-add --user --if-not-exists flathub "$FLATHUB_REPO_URL"
    flatpak install --user -y flathub "$FLATPAK_ID"
    ok "Installed Flatpak $FLATPAK_ID."
  fi

  local fp_dir="$HOME/.var/app/$FLATPAK_ID/data/RustyPathOfBuilding2"

  if [[ "$DRY_RUN" -eq 1 ]]; then
    if is_valid_pob2_dir "$fp_dir"; then
      set_config_paths_key "$CONFIG_FILE" "pob_install_dir" "$fp_dir"
    else
      info "[dry-run] Skipping [paths] pob_install_dir until Flatpak PoB 2 is launched once and creates $fp_dir"
    fi
    return 0
  fi

  if is_valid_pob2_dir "$fp_dir"; then
    set_config_paths_key "$CONFIG_FILE" "pob_install_dir" "$fp_dir"
    ensure_lua_utf8 "$fp_dir"
    smoke_test_bridge "$fp_dir"
  else
    warn "Launch PoB 2 once to initialize its data directory & authorize your PoE 2 account:"
    printf '    %sflatpak run %s poe2%s\n' "$C_BOLD" "$FLATPAK_ID" "$C_RESET"
    printf '  (Or open "Path of Building PoE 2" from your app launcher.)\n'
    printf '  Then re-run %s./scripts/setup-pob2.sh%s (<0.2s) to save [paths] pob_install_dir and install the lua-utf8 bridge shim.\n' "$C_BOLD" "$C_RESET"
  fi
}

install_via_nix() {
  if ! command -v nix >/dev/null 2>&1; then
    err "Nix install requested, but 'nix' command was not found."
    exit 1
  fi

  info "Installing rusty-path-of-building from nixpkgs..."
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '  [dry-run] nix profile install nixpkgs#%s\n' "$AUR_PKG"
    return 0
  fi

  nix profile install "nixpkgs#${AUR_PKG}"
  ok "Installed nixpkgs#${AUR_PKG}."
  warn "Launch PoB 2 once to download game data: rusty-path-of-building poe2"
}

resolve_latest_pob2_tag() {
  if ! command -v curl >/dev/null 2>&1; then
    printf 'master'
    return 0
  fi
  local tag=""
  tag="$(curl -fsSL --max-time 10 -H 'Accept: application/vnd.github+json' "$POB2_API_LATEST" 2>/dev/null \
    | sed -n 's/^[[:space:]]*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1 || true)"
  if [[ -n "$tag" && "$tag" =~ ^[A-Za-z0-9._-]+$ && "$tag" != -* && "$tag" != *..* ]]; then
    printf '%s' "$tag"
  else
    printf 'master'
  fi
}

git_supports_sparse() {
  command -v git >/dev/null 2>&1 || return 1
  local ver major minor
  ver="$(git --version 2>/dev/null | awk '{print $3}')"
  IFS='.' read -r major minor _ <<< "$ver"
  [[ "${major:-0}" =~ ^[0-9]+$ && "${minor:-0}" =~ ^[0-9]+$ ]] || return 1
  (( major > 2 || (major == 2 && minor >= 25) ))
}

install_via_headless() {
  local dest="$HEADLESS_DIR"
  while [[ "$dest" != "/" && "$dest" == */ ]]; do
    dest="${dest%/}"
  done
  if [[ -z "$dest" || "$dest" == "/" ]]; then
    err "Refusing to install headless PoB 2 into empty or root directory."
    exit 2
  fi
  local ref
  ref="$(resolve_latest_pob2_tag)"

  local replace_stale_cfg=0
  local cfg_pob_existing=""
  cfg_pob_existing="$(read_config_path_key "$CONFIG_FILE" "pob_install_dir" 2>/dev/null || true)"
  if [[ -n "$cfg_pob_existing" ]] && ! is_valid_pob2_dir "$(expand_tilde "$cfg_pob_existing")"; then
    replace_stale_cfg=1
  fi

  info "Installing headless Path of Building 2 engine ($ref) into $dest..."
  if [[ "$DRY_RUN" -eq 1 ]]; then
    if git_supports_sparse; then
      printf '  [dry-run] git clone --depth 1 --branch %s --filter=blob:none --no-checkout %s <tmp>\n' "$ref" "$POB2_REPO_URL"
      printf '  [dry-run] sparse-checkout src/ + runtime/lua/ (skipping ~440 MiB of .dds.zst GUI textures)\n'
    else
      printf '  [dry-run] curl -fsSL https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/archive/%s.tar.gz | tar -xz (Lua/Data only)\n' "$ref"
    fi
    printf '  [dry-run] stage into %s + install lua/lua-utf8.lua shim\n' "$dest"
    if [[ "$replace_stale_cfg" -eq 1 ]] || needs_explicit_config_dir "$dest"; then
      set_config_paths_key "$CONFIG_FILE" "pob_install_dir" "$dest" "$replace_stale_cfg"
    fi
    return 0
  fi

  mkdir -p "$(dirname "$dest")"
  SETUP_WORK_DIR="$(mktemp -d "$(dirname "$dest")/.pob2-setup.XXXXXX")"
  trap 'if [[ -n "${SETUP_WORK_DIR:-}" && -d "$SETUP_WORK_DIR" ]]; then rm -rf "$SETUP_WORK_DIR"; fi' EXIT

  local stage="$SETUP_WORK_DIR/stage"
  mkdir -p "$stage"

  if git_supports_sparse; then
    local repo="$SETUP_WORK_DIR/repo"
    info "Fetching calculation engine via sparse shallow clone (~32 MiB, skipping 440 MiB GUI textures)..."
    git clone --depth 1 --branch "$ref" --filter=blob:none --no-checkout --quiet "$POB2_REPO_URL" "$repo"
    git -C "$repo" sparse-checkout init --no-cone
    git -C "$repo" sparse-checkout set --stdin <<'SPARSE'
/src/*.lua
/src/Classes/
/src/Data/
/src/Modules/
/src/TreeData/
!/src/TreeData/**/*.dds.zst
!/src/TreeData/**/*.dds
!/src/TreeData/**/*.png
!/src/TreeData/**/*.jpg
!/src/TreeData/**/*.webp
/runtime/lua/
/manifest.xml
SPARSE
    git -C "$repo" checkout --quiet
    cp -a "$repo/src/." "$stage/"
    mkdir -p "$stage/lua"
    cp -a "$repo/runtime/lua/." "$stage/lua/"
    [[ -f "$repo/manifest.xml" ]] && cp -a "$repo/manifest.xml" "$stage/"
  else
    command -v curl >/dev/null 2>&1 || { err "Neither git >= 2.25 nor curl is available to download PoB 2."; exit 1; }
    command -v tar  >/dev/null 2>&1 || { err "'tar' is required for tarball fallback."; exit 1; }
    local tar_url
    if [[ "$ref" == "master" ]]; then
      tar_url="https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/archive/refs/heads/master.tar.gz"
    else
      tar_url="https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2/archive/refs/tags/${ref}.tar.gz"
    fi
    info "Downloading release archive from $tar_url (extracting Lua/Data only)..."
    local extract_dir="$SETUP_WORK_DIR/extract"
    mkdir -p "$extract_dir"
    curl -fsSL "$tar_url" | tar -xz -C "$extract_dir" \
      --exclude='*.dds.zst' --exclude='*.dds' --exclude='*.png' \
      --exclude='*.jpg' --exclude='*.webp' --exclude='*.dll' \
      --exclude='*.exe' --exclude='*.zip'
    local top_dir
    top_dir="$(find "$extract_dir" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
    [[ -n "$top_dir" && -d "$top_dir/src" ]] || { err "Unexpected archive structure from $tar_url"; exit 1; }
    cp -a "$top_dir/src/." "$stage/"
    mkdir -p "$stage/lua"
    cp -a "$top_dir/runtime/lua/." "$stage/lua/"
    [[ -f "$top_dir/manifest.xml" ]] && cp -a "$top_dir/manifest.xml" "$stage/"
  fi

  if ! is_valid_pob2_dir "$stage"; then
    err "Downloaded PoB 2 directory is missing required files (Launch.lua, Data/, Modules/, Classes/, lua/)."
    exit 1
  fi

  # Preserve existing userdata/ (saved builds & Settings.xml) when refreshing an existing directory
  if [[ -d "$dest/userdata" ]]; then
    cp -a "$dest/userdata" "$stage/userdata"
  else
    mkdir -p "$stage/userdata/Path of Building (PoE2)/Builds"
  fi
  if [[ -f "$dest/lua-utf8.so" ]]; then
    cp -a "$dest/lua-utf8.so" "$stage/lua-utf8.so"
  fi

  local backup=""
  if [[ -e "$dest" ]]; then
    backup="${dest}.old.$$"
    mv "$dest" "$backup"
  fi
  if ! mv "$stage" "$dest"; then
    if [[ -n "$backup" && -e "$backup" && ! -e "$dest" ]]; then
      mv "$backup" "$dest" || warn "Failed to restore previous installation from $backup"
    fi
    err "Failed to move staged PoB 2 files into $dest"
    exit 1
  fi
  [[ -n "$backup" ]] && rm -rf "$backup"

  rm -rf "$SETUP_WORK_DIR"
  SETUP_WORK_DIR=""
  trap - EXIT

  ensure_lua_utf8 "$dest"
  ok "Headless PoB 2 engine ($ref) ready at: $dest"
  if [[ "$replace_stale_cfg" -eq 1 ]] || needs_explicit_config_dir "$dest"; then
    set_config_paths_key "$CONFIG_FILE" "pob_install_dir" "$dest" "$replace_stale_cfg"
  fi
  smoke_test_bridge "$dest"
  printf '\n  %sNote:%s Headless mode provides the full PoB 2 calculation engine with zero GUI.\n' "$C_BOLD" "$C_RESET"
  printf '  Place or export your PoB 2 character .xml build into:\n'
  printf '    %s%s/userdata/Path of Building (PoE2)/Builds/%s\n' "$C_BOLD" "$dest" "$C_RESET"
  printf '  (Or point [paths] pob_builds_dir in %s at an existing Builds/ folder.)\n' "$CONFIG_FILE"
}

main() {
  # 1. Fast path (<0.2s): check for existing valid PoB 2 engine install
  if [[ "$FORCE" -eq 0 ]]; then
    local existing=""
    if existing="$(find_existing_pob2)"; then
      ok "Path of Building 2 already installed: $existing"
      ensure_lua_utf8 "$existing"
      if needs_explicit_config_dir "$existing"; then
        set_config_paths_key "$CONFIG_FILE" "pob_install_dir" "$existing"
      fi
      exit 0
    fi
  fi

  # 2. Check if GUI runtime is installed but never initialized once yet
  if [[ "$FORCE" -eq 0 && "$METHOD" == "auto" ]]; then
    if command -v rusty-path-of-building >/dev/null 2>&1; then
      warn "rusty-path-of-building is installed, but PoB 2 data has not been downloaded yet."
      printf '  Run once to initialize GUI + OAuth: %srusty-path-of-building poe2%s\n' "$C_BOLD" "$C_RESET"
      printf '  Or download the headless engine immediately: %s./scripts/setup-pob2.sh --method=headless%s\n' "$C_BOLD" "$C_RESET"
      exit 0
    fi
    if command -v flatpak >/dev/null 2>&1 && flatpak info "$FLATPAK_ID" >/dev/null 2>&1; then
      warn "Flatpak $FLATPAK_ID is installed, but PoB 2 has not been launched once yet."
      printf '  Run once to initialize GUI + OAuth: %sflatpak run %s poe2%s\n' "$C_BOLD" "$FLATPAK_ID" "$C_RESET"
      printf '  Or download the headless engine immediately: %s./scripts/setup-pob2.sh --method=headless%s\n' "$C_BOLD" "$C_RESET"
      exit 0
    fi
  fi

  # 3. Resolve install method
  local chosen="$METHOD"
  if [[ "$chosen" == "auto" ]]; then
    chosen="$(detect_auto_method)"
    info "Detected fastest Path of Building 2 install method: $chosen"
    if [[ "$ASSUME_YES" -eq 0 && "$DRY_RUN" -eq 0 && -t 0 ]]; then
      if ! prompt_yes_no "Install Path of Building 2 using '$chosen' now?" "Y"; then
        printf '  Aborted. Re-run with --method=aur|flatpak|nix|headless to pick another method.\n'
        exit 0
      fi
    fi
  fi

  case "$chosen" in
    aur)      install_via_aur ;;
    flatpak)  install_via_flatpak ;;
    nix)      install_via_nix ;;
    headless) install_via_headless ;;
  esac
}

main "$@"
