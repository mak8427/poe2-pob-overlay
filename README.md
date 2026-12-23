# ⚡ poe2-pob-overlay

A **0.5-second fullscreen Wayland HUD** for **Path of Exile 2** powered by your real **Path of Building 2** calculation engine — with live GGG character auto-sync, an anti-price-fixer **In-Game Market Price Checker**, build guide progression tracking, and a 1-click Firefox Trade Batch Ranker.

Hover any item in-game, press **`Ctrl+C`** (or **`Alt+Ctrl+C`** for mod tiers), and immediately see exact DPS, EHP, Max Hit, resist cap, guide-fit deltas, and live market fair value right on top of your fullscreen game without alt-tabbing.

---

## What It Does

- **Instant Fullscreen Wayland Overlay (`gtk4-layer-shell`) & Authentic PoE 2 Visuals (v0.5.1)** — Renders above fullscreen Path of Exile 2 on Wayland compositors (Niri, Hyprland, Sway, River, KDE Plasma Wayland, etc.) with engraved PoE 2 tooltip header plates, rarity-matched endcaps, tapered dividers, corner filigree, and crisp inline currency orbs (MIT-licensed embedded SVGs plus an optional local runtime cache of official currency icons from `assets.poe.ninja` / `web.poecdn.com` into `~/.cache/poe2-pob-overlay/cdn-icons/`; set `POE2_OVERLAY_NO_CDN_ICONS=1` for 100% offline SVG-only mode).
- **PoB-Mechanics Multi-Axis Upgrade/Downgrade Tiering (v0.5.1)** — Scores every item on three PoB-calibrated combat axes (**Mapping**, **Bossing**, and **Tankiness**) against Path of Building 2's `Data/Misc.lua` encounter scaling tables and Leave-One-Out slot leverage (`U4..U1 / SIDE / D1..D3 / BLOCKED`), surfacing exact upgrade magnitude, archetype, weakest defensive vector, and `→ w/ Q20+Runes` tier promotions.
- **In-Game Market Price Checker & Wealth-Calibrated `SELL!` Strictness (v0.5.1)** — Instant **`<1 ms`** economy pricing for Currency, Uniques, Runes, Soul Cores, Essences, Fragments, and Uncut Gems (`poe.ninja` + `poe2scout`) with auto-synced live Divine/Chaos rates, plus non-blocking two-phase async rare pricing on `Ctrl+C` (`Pricing…` pill → Quick-Sell / Fair Value / Patient bands) backed by our anti-price-fixer **Learned-Huber-Metric-kNN + Weighted Split-CQR** estimator (see [docs/PRICING_BENCHMARK.md](docs/PRICING_BENCHMARK.md)). Estimates your equipped gear wealth directly from your active PoB 2 `.xml` in `<1 ms` (zero network I/O) to dynamically scale the **`SELL!`** callout threshold, with a 1-click strictness cycle pill (`Relaxed → Balanced → Strict → Uber`) in the **`Price`** tab.
- **Live GGG Character Auto-Sync** — Reads your PoB 2 OAuth session once and automatically refreshes your gear, gems, and passive tree from the official PoE 2 API every time you change zones or level up (`Client.txt` watcher).
- **Multi-Provider Build Guide Tracking** — Attach any **Maxroll**, **`pobb.in`**, **`poe.ninja`**, **`poe2db.tw`**, **Mobalytics `.build`**, or local PoB **`.xml`** guide. Tracks passive tree progression, gem links, and slot affix fit across leveling/endgame stages.
- **1-Click Firefox PoE 2 Trade Batch Ranker** — Evaluates all loaded listings on `pathofexile.com/trade2` against your live PoB 2 character in chunked LuaJIT passes, stamps inline **`★ GOD / S / A / B / C / SKIP`** badges onto the page, and opens a floating Tier List drawer with instant (<5 ms) client-side re-sorting, multi-slot Focus Skill switching, `Q20+R` normalization, and `Auto` scroll-watch (100% ToS-safe: reads only already-loaded page DOM, zero extra requests to GGG).
- **Q20 + Iron Rune Potential Normalizer** — Automatically simulates Q20 + Iron Runes on uncorrupted `Q0` / empty-socket weapons, shields, and armours (in both the HUD and the Trade Ranker) so raw drops and uncrafted trade bargains compare fairly against crafted gear.
- **Pin A vs Compare B (`[VS]`) & Instant Waystone Risk Scanner** — Lock any item as Baseline A for instant `B − A` side-by-side diffs with zero extra Lua calls, and `Ctrl+C` any **Waystone** for a `<1 ms` build-aware **`SAFE TO RUN` / `CAUTION` / `BRICK / REROLL`** mod check.
- **Standalone Distribution** — Ships with its own vendored LuaJIT PoB bridge (`lua/pob_bridge.lua` + `lua/json.lua`). No separate MCP server or Python runtime required.

---

## Quick Start (1-Command Install)

### One-Liner (Arch, Fedora, Ubuntu/Debian, openSUSE)

```bash
git clone https://github.com/mak8427/poe2-pob-overlay.git && cd poe2-pob-overlay && ./install.sh --install-deps
```

*(Unattended / scripted install: append `--yes --install-rustup --add-path`. Already have dependencies installed? Run `./install.sh`.)*

### Platform & Distro Matrix

| Platform / Distro | Recommended Install | Path of Building 2 | Notes |
|---|---|---|---|
| **Arch / CachyOS / Omarchy** | `./install.sh --install-deps` *(or `packaging/PKGBUILD` via `makepkg -si`)* | `yay -S rusty-path-of-building-2-bin` | Native `pacman` packages + AUR-ready `PKGBUILD` |
| **Fedora / Bazzite (Atomic)** | Fedora: `./install.sh --install-deps`<br>Bazzite: `nix run` or Fedora Distrobox | `flatpak install flathub community.pathofbuilding.PathOfBuilding2` | Uses `dnf` on Fedora; detects `rpm-ostree` on Atomic/Bazzite |
| **Ubuntu / Debian / Pop!_OS / Mint** | `./install.sh --install-deps` *(auto-offers `rustup` >= 1.92; add `--yes --install-rustup` for unattended)* | `flatpak install flathub community.pathofbuilding.PathOfBuilding2` | Ubuntu 25.04+/Debian 13 ship `libgtk4-layer-shell-dev`; Ubuntu 24.04/Debian 12 can build `gtk4-layer-shell` from source or use Nix |
| **openSUSE (Tumbleweed / Leap)** | `./install.sh --install-deps` | `flatpak install flathub community.pathofbuilding.PathOfBuilding2` | Uses `zypper` + `rustup` on Leap if `rustc < 1.92` |
| **NixOS** | `nix run github:mak8427/poe2-pob-overlay` *(or `nix profile install` / `nix develop`)* | Flatpak or local PoB 2 checkout | Ships first-class [`flake.nix`](flake.nix) with GTK4 + `webp-pixbuf-loader` + LuaJIT wrapped |
| **Windows 10 / 11** | **Not native yet in v0.5.1** — see [`docs/WINDOWS.md`](docs/WINDOWS.md) | Official Windows PoB 2 | WSL2 Trade Ranker/CLI guide & `v0.6.0` native Windows blueprint |

> **Wayland requirement:** The fullscreen in-game HUD uses `wlr-layer-shell` (**Niri, Hyprland, Sway, River, Wayfire, KDE Plasma Wayland**). `./install.sh` detects your compositor upfront — GNOME (Mutter) and X11 sessions are warned before compiling, while CLI pricing and the Firefox Trade Ranker still work there.

### What `./install.sh --install-deps` Automates

1. **Compositor & dependency check** — Detects your Wayland compositor upfront, installs system packages (`pacman`/`dnf`/`apt`/`zypper`), and offers/bootstraps **Rust >= 1.92** via `rustup` when needed (without overriding your default `rustup` toolchain).
2. **PoB 2 & Steam `Client.txt` auto-discovery** — Detects native & Flatpak PoB 2, parses Steam's **`libraryfolders.vdf`**, and checks Flatpak Steam, Lutris, Heroic, and secondary mounts (`/mnt/*`, `/run/media/*/*`), automatically writing `[sync] client_log_path` to `~/.config/poe2-pob-overlay/config.toml` when PoE 2 lives on a secondary drive.
3. **Build, service & launcher setup** — Compiles `cargo build --release`, installs `~/.local/bin/poe2-pob-overlay`, `~/.local/share/poe2-pob-overlay/lua/`, enables & starts `poe2-pob-overlay.service`, installs the **`PoE 2 Trade Ranker Setup`** app launcher entry (`~/.local/share/applications/poe2-pob-overlay-trade.desktop`), and checks your shell `$PATH`.

Verify everything is green:

```bash
poe2-pob-overlay doctor
poe2-pob-overlay status
```

---

### Step 2: Connect Your PoE 2 Character (One-Time)

1. Open **Path of Building 2**.
2. Go to **Import/Export Build** → click **Authorize with Path of Exile** and sign in.
3. Select your league & character, import **Passive Tree + Items + Skills**, and click **Save** once.
4. That's it! From now on:
   - `poe2-pob-overlay` automatically loads your most recently updated PoB 2 `.xml` build.
   - It watches PoE 2's `Client.txt` and **auto-syncs** your live character on every zone change and level-up (refreshing OAuth tokens cleanly back into PoB 2's `Settings.xml`).
   - You can also trigger a sync any time with `poe2-pob-overlay sync` or the **`↻ Sync`** button on the HUD.

---

### Step 3: Attach a Build Guide (Optional)

Attach any build guide URL or local file to your active build (or to a specific build name):

```bash
# Maxroll build guide or planner URL
poe2-pob-overlay set-guide "https://maxroll.gg/poe2/build-guides/..."

# pobb.in / poe.ninja / poe2db.tw / pob.codes URL
poe2-pob-overlay set-guide "https://pobb.in/..."

# Local Mobalytics / PoE 2 .build file or reference PoB .xml
poe2-pob-overlay set-guide "/path/to/reference-build.xml"

# Optional: attach only to builds whose filename matches "warrior"
poe2-pob-overlay set-guide "https://maxroll.gg/poe2/planner/..." warrior
```

The guide hot-reloads immediately into the running daemon and auto-selects the stage matching your character's current level.

---

### Step 4: Install the 1-Click Firefox Trade Ranker

Launch **`PoE 2 Trade Ranker Setup`** straight from your desktop app launcher, or run:

```bash
poe2-pob-overlay trade-setup
```

*(Or open **http://127.0.0.1:47621/** directly in Firefox.)*

1. Make sure your Firefox Bookmarks Bar is visible (`Ctrl+Shift+B`).
2. Drag the golden **`⚡ PoB Rank`** button onto your Bookmarks Bar (or click **Copy Bookmarklet URL** → right-click Bookmarks Bar → **Add Bookmark**).
3. Run any search on **`https://www.pathofexile.com/trade2`**, scroll down to load listings, and click **`⚡ PoB Rank`**!

---

## Daily Usage Cheatsheet

### In-Game Copy Shortcuts

| Keybind in PoE 2 | What You Get |
|---|---|
| **`Ctrl+C`** | Standard PoE 2 item, currency/economy item, or **Waystone** copy — instant PoB 2 DPS, EHP, Max Hit, Q20 potential, `<1 ms` economy pricing (Currency, Uniques, Runes, Soul Cores, Essences, Fragments, Gems), debounced live rare pricing, or Waystone risk card |
| **`Alt+Ctrl+C`** | Advanced PoE 2 item copy — includes exact **mod tiers (`T1`/`T2`)**, roll `%`, and affix breakdown |

### HUD Controls & Glance Language

The top verdict bar gives you an instant color-coded call:
- **Green** — Clear upgrade (`EQUIP`)
- **Amber** — Sidegrade / trade-off worth inspecting (`ANALYZE`)
- **Brick** — Downgrade (`VENDOR`)
- **Red** — Cannot equip or breaks requirements/skills (`SKIP` / `UNUSABLE`)

Header controls (left to right):
- **`‹ 1/N ›`** — Browse recently compared items in your session history.
- **`VS`** — Lock the current item as **Baseline A** (`VS ★`) so every subsequent `Ctrl+C` or history item shows direct **`B − A`** KPI, skill, and defense diffs (0 extra Lua calls).
- **Slot switcher** — For multi-slot items (Ring 1 / Ring 2, Weapon 1 / Weapon 2), click a slot pill to compare each slot individually.
- **`📌`** — Pin the HUD open (disables auto-hide and preserves your active tab across copies).
- **`↻ Sync`** — Pull your latest live gear, gems, and passive tree from GGG right now.
- **`⊟` / `⊞`** — Toggle compact vs. detailed summary view.
- **`×`** — Hide the HUD immediately.

Action button & tabs:
- **`Equip`** — Equips the candidate item directly into your active PoB 2 `.xml` build and saves it, so the very next drop you check compares against your newly equipped item!
- **`Summary`** — Headline DPS, EHP, Max Hit, multi-axis tiering (`U4..U1 / SIDE / D1..D3 / BLOCKED` across Mapping, Bossing & Tankiness), resist cap changes, blockers, **`✦ Potential (Q20 + Iron Rune)`** callout on uncrafted gear, top ranked affixes, single-line guide fit, live market price pill (`Pricing…` → live fair value with currency orb), and a wealth-calibrated **`SELL!`** callout whenever a PoB downgrade is worth selling on Trade.
- **`💰 Price`** — Live market pricing dashboard with Quick-Sell / Fair Value / Patient price bands, visual price distribution histogram, anti-price-fixer detection (**seller account dedup**, binding **Instant Buyout vs In-Person** weighting, **survival age decay**, **Half-MAD outlier rejection**, and **Learned-Huber-Metric-kNN + Theil-Sen regression** — see [docs/PRICING_BENCHMARK.md](docs/PRICING_BENCHMARK.md)), toggleable mod filters, **`Same Base`** / **`Instant Only`** / **`Corrupted`** / roll `%` switches (remembered automatically when you click **`↻ Re-price`**), a 1-click **`Sell: <Strictness>`** wealth-calibrated threshold cycle pill, and **`↗ Open on Trade`**.
- **`Breakdown`** — Per-skill DPS breakdown, all ranked affixes, defense & resist deltas, and pinned build stats.
- **`Full PoB`** — Deep PoB 2 stat comparison table.
- **`Guide` / `Guide ★`** — Current build guide stage (with wrapping stage selector pills), slot affix fit, passive tree progress, and gem setup check.

### Firefox Trade Ranker Drawer

When you click **`⚡ PoB Rank`** on a PoE 2 Trade search page:
- Every loaded listing gets an inline **`★ GOD / S / A / B / C / SKIP`** badge with DPS/EHP delta, resist summary, and listing freshness (`INSTANT`, `HOT`, `FRESH`, `RECENT`, `STALE`, `AFK`). **`★ GOD`** (prismatic violet-gold) fires only for genuine dominant outliers or massive blocker-free upgrades.
- **Skill Focus Dropdown** — Rank by `Main Skill`, any specific skill on your build (e.g. `Shield Wall`), `Combo Total DPS`, or `Tank / EHP` — re-ranks instantaneously (<5 ms) client-side.
- **Sort Pills & `1 Div = N Ex`** — Switch between `Overall`, `DPS`, `EHP`, and `Value/Ex`. Divine and Chaos→Exalt rates auto-sync from live league economy data (`poe.ninja` / `poe2scout`, falling back to `config.toml` when offline), and you can still override `1 Div = N Ex` client-side with zero extra HTTP requests.
- **`Q20+R` Pill** — Simulates Q20 + Iron Runes on uncrafted trade items before ranking.
- **`Auto` Pill** — Watches the Trade page as you scroll and automatically ranks newly loaded rows live.
- **`≤24h` Pill** — Filter out AFK sellers and stale listings older than 24 hours.
- **`↓ Jump`** — Smooth-scrolls to and highlights that listing on the Trade page so you can whisper/buy.
- **`HUD`** — Sends that trade listing straight into your desktop `poe2-pob-overlay` HUD for full PoB + Guide inspection.
- **`↻ Re-scan`** — Re-extract and re-rank all loaded rows on the page.

---

## CLI Reference

```bash
poe2-pob-overlay                                      # Run daemon + Wayland HUD in foreground
poe2-pob-overlay status                               # Show active build, profile, guide & sync status
poe2-pob-overlay sync                                 # Sync live character from GGG API right now
poe2-pob-overlay price [item|file|-]                  # Price check clipboard item (or arg/file/stdin) as JSON
poe2-pob-overlay validate-pricing <json_path>         # Run offline Rust pricing estimator on a JSON snapshot
poe2-pob-overlay set-guide <url|path> [build_match]   # Attach a build guide (hot-reloads)
poe2-pob-overlay preset <balanced|tank|dps|speed> [build_match]  # Change scoring preset
poe2-pob-overlay theme <poe2|noctalia|obsidian>       # Change HUD visual theme (live hot-reload)
poe2-pob-overlay anchor <top-right|top-left|bottom-right|bottom-left>  # Move HUD corner (live)
poe2-pob-overlay toggle-pin                           # Pin / unpin visible HUD
poe2-pob-overlay toggle-compact                       # Toggle compact / detailed mode
poe2-pob-overlay next-tab                             # Switch to next HUD tab
poe2-pob-overlay prev-tab                             # Switch to previous HUD tab
poe2-pob-overlay hist-prev                            # Step to older item in HUD history
poe2-pob-overlay hist-next                            # Step to newer item in HUD history
poe2-pob-overlay hide                                 # Dismiss visible HUD
poe2-pob-overlay reload-ui                            # Hot-reload UI config from config.toml
poe2-pob-overlay trade-setup                          # Open 1-click Trade Ranker bookmarklet page
poe2-pob-overlay doctor                               # Verify PoB 2, LuaJIT, OAuth, wl-paste & daemon
poe2-pob-overlay config-path                          # Print path to config.toml
```

---

## Customization & Compositor Keybinds

### `config.toml` (Auto-Reloaded on Save)

Config file location: `~/.config/poe2-pob-overlay/config.toml` (print with `poe2-pob-overlay config-path`).

Quick CLI tweaks (apply live without restarting):

```bash
poe2-pob-overlay theme poe2          # Switch to PoE 2 gold theme (default: "noctalia"; also "poe2", "obsidian")
poe2-pob-overlay anchor top-right    # "top-right", "top-left", "bottom-right", "bottom-left"
poe2-pob-overlay preset tank         # "balanced", "tank" (hc), "dps" (boss), "speed" (mapper)
```

Example `~/.config/poe2-pob-overlay/config.toml`:

```toml
[ui]
theme = "noctalia"          # default "noctalia"; also "poe2" (PoE 2 gold), "obsidian"
anchor = "top-right"        # "top-right", "top-left", "bottom-right", "bottom-left"
margin_x = 18
margin_y = 42
width = 510
auto_hide_ms = 14000
compact_default = false
opacity = 0.96
# Pin overlay to a specific monitor (run `wlr-randr`, `niri msg outputs`, or `hyprctl monitors`):
# monitor = "DP-1"

[sync]
auto_sync = true
sync_on_startup = true
cooldown_secs = 20
zone_settle_ms = 2500
# Auto-populated by ./install.sh when PoE 2 is on a secondary Steam SSD, Lutris, or Heroic:
# client_log_path = "/mnt/games/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"

[trade]
port = 47621
divine_exalt_rate = 100.0   # Offline fallback (auto-synced live when online)
chaos_exalt_rate = 3.0      # Offline fallback (auto-synced live when online)

[price]
enabled = true
auto_price_rares = true         # Debounced live Trade comps on rare Ctrl+C
rare_debounce_ms = 900          # Wait before querying GGG Trade API (superseded by rapid Ctrl+C)
default_min_roll_ratio = 0.75   # Default minimum roll filter ratio for rare comps (0.50..=0.95)
instant_only_default = false    # false = Instant Buyout + In-Person; true = Instant Buyout only
same_base_default = false       # Restrict rare comparables to the exact same base item by default
match_corrupted_default = false # Match item's corrupted state in Trade queries by default
# Toggling Same Base / Instant Only / Corrupted / roll % and clicking Re-price remembers these automatically.
# Optional explicit league override (auto-detected from active PoB build when omitted):
# league = "Conquerors of Wraeclast"
#
# Wealth-calibrated dynamic SELL! callout threshold (scales to equipped PoB gear wealth in <1 ms):
sell_strictness = "balanced"    # "relaxed", "balanced", "strict", "uber_strict", or "custom"
# sell_strictness_mult = 1.5    # Optional custom curve multiplier (0.15..=20.0)
# min_sell_ex = 10.0            # Optional minimum floor (in Exalts) for dynamic SELL! threshold
# max_sell_ex = 500.0           # Optional maximum cap (in Exalts) for dynamic SELL! threshold
# fixed_sell_threshold_ex = 50.0 # Optional manual fixed SELL! threshold in Exalts (bypasses wealth scaling)

[waystone]
# Optional extra Waystone mod substrings to always flag as BRICK:
danger_mods = []

[default_profile]
build_match = "*"
preset = "balanced"         # "balanced", "tank", "dps", "speed"
pinned_stats = ["armour", "block", "spirit"]

# Optional per-build profiles (matched against PoB XML filename, longest match wins):
[[profiles]]
build_match = "warbringer"
character_name = "MyWarbringer"
guide_source = "https://maxroll.gg/poe2/build-guides/..."
preset = "tank"
pinned_stats = ["armour", "block", "ele_armour", "spirit"]
```

> **Offline SVG-only currency icons:** Set `POE2_OVERLAY_NO_CDN_ICONS=1` in your environment (or systemd unit) to skip downloading official currency icons from `assets.poe.ninja` / `web.poecdn.com` and use only the bundled MIT-licensed SVG orbs.

### Compositor IPC Keybinds

Bind HUD actions to global keys so you never need to take your mouse off the game!

#### Niri (`~/.config/niri/config.kdl`)

```kdl
binds {
    Mod+Alt+P { spawn "poe2-pob-overlay" "toggle-pin"; }
    Mod+Alt+C { spawn "poe2-pob-overlay" "toggle-compact"; }
    Mod+Alt+Right { spawn "poe2-pob-overlay" "next-tab"; }
    Mod+Alt+Left  { spawn "poe2-pob-overlay" "prev-tab"; }
    Mod+Alt+BracketLeft  { spawn "poe2-pob-overlay" "hist-prev"; }
    Mod+Alt+BracketRight { spawn "poe2-pob-overlay" "hist-next"; }
    Mod+Alt+H { spawn "poe2-pob-overlay" "hide"; }
    Mod+Alt+S { spawn "poe2-pob-overlay" "sync"; }
}
```

#### Hyprland (`~/.config/hypr/hyprland.conf`)

```ini
bind = SUPER ALT, P, exec, poe2-pob-overlay toggle-pin
bind = SUPER ALT, C, exec, poe2-pob-overlay toggle-compact
bind = SUPER ALT, Right, exec, poe2-pob-overlay next-tab
bind = SUPER ALT, Left, exec, poe2-pob-overlay prev-tab
bind = SUPER ALT, bracketleft, exec, poe2-pob-overlay hist-prev
bind = SUPER ALT, bracketright, exec, poe2-pob-overlay hist-next
bind = SUPER ALT, H, exec, poe2-pob-overlay hide
bind = SUPER ALT, S, exec, poe2-pob-overlay sync
```

---

## Troubleshooting FAQ

### The overlay doesn't appear or shows behind Path of Exile 2
- **Wayland vs. X11:** `poe2-pob-overlay` uses `gtk4-layer-shell` on the `Overlay` layer, which requires a Wayland compositor supporting `wlr-layer-shell` (Niri, Hyprland, Sway, River, KDE Plasma Wayland). GNOME (Mutter) and X11 sessions do not support `wlr-layer-shell`.
- **Multi-monitor setups:** If the HUD appears on the wrong screen, find your game monitor's connector name (`niri msg outputs`, `hyprctl monitors`, or `wlr-randr`) and set `monitor = "DP-1"` under `[ui]` in `~/.config/poe2-pob-overlay/config.toml`, then run `poe2-pob-overlay reload-ui`.
- **Gamescope:** If you launch PoE 2 inside nested `gamescope -f`, make sure Gamescope isn't capturing the overlay or run PoE 2 in Borderless Windowed / native Wayland fullscreen on your compositor.
- **Clipboard watcher:** Make sure `wl-clipboard` is installed (`which wl-paste`). Test by pressing `Ctrl+C` on an item and running `wl-paste` in a terminal — it should print `Item Class: ...`.

### GGG OAuth auto-sync fails or says "not authorized"
- Open **Path of Building 2** → **Import/Export Build** → re-click **Authorize with Path of Exile**, import your character, and **Save** the build XML once.
- Run `poe2-pob-overlay sync` in a terminal to see the exact error message.
- If you have multiple characters in the same league and the wrong one matches, set `character_name = "ExactCharName"` under `[default_profile]` or `[[profiles]]` in `config.toml`.

### Auto-sync doesn't trigger when changing zones (Custom Steam Library)
`./install.sh` automatically parses Steam's `libraryfolders.vdf` and scans Flatpak Steam, Lutris, Heroic, and `/mnt/*` / `/run/media/*/*`, saving `[sync] client_log_path` into `~/.config/poe2-pob-overlay/config.toml` whenever PoE 2 is on a secondary drive.

If your drive was unmounted during installation (or PoE 2 hadn't been launched once yet to create `Client.txt`), set it explicitly in `~/.config/poe2-pob-overlay/config.toml`:

```toml
[sync]
client_log_path = "/mnt/games/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"
```

Then restart the service: `systemctl --user restart poe2-pob-overlay.service`.

### Firefox Trade Ranker says "Could not reach local PoB 2 daemon"
- Check that the service is running: `systemctl --user status poe2-pob-overlay.service` and `curl -s http://127.0.0.1:47621/status`.
- If you use strict Firefox privacy/HTTPS-Only extensions (e.g. uMatrix, NoScript, or HTTPS-Only Mode blocking `http://127.0.0.1`), allow requests from `www.pathofexile.com` to `http://127.0.0.1:47621`.
- Need a different port? Set `port = 47622` under `[trade]` in `~/.config/poe2-pob-overlay/config.toml` (survives `./install.sh` upgrades), restart the service (`systemctl --user restart poe2-pob-overlay.service`), and re-drag the bookmarklet from `http://127.0.0.1:47622/`.

### Checking live daemon logs

```bash
journalctl --user -u poe2-pob-overlay.service -f
```

### Updating or Uninstalling

To update after pulling new commits:
```bash
./install.sh
```

To uninstall cleanly (preserves your `config.toml` by default; pass `--purge` to delete configs & cache too):
```bash
./uninstall.sh
```

---

## Project Layout

```text
src/
├── main.rs            # Daemon, CLI, wl-paste watcher, Unix IPC & Client.txt sync loop
├── config.rs          # config.toml loading, auto-detection & per-build profiles
├── types.rs           # Shared PoB, affix, guide, and Waystone data structures
├── affix.rs           # PoE 2 prefix/suffix classifier, Alt+Ctrl+C tier/roll parser
├── guide.rs           # Maxroll, pobb.in, poe.ninja, poe2db.tw, Mobalytics & XML guides
├── sync.rs            # GGG OAuth token refresh & live character XML sync
├── trade_http.rs      # Localhost Trade Ranker HTTP server & bookmarklet builder
├── price/             # Economy cache (poe.ninja/poe2scout), trade2 comps & anti-fixer estimator
├── pob/               # LuaJIT bridge, item/rune normalizer, scoring & Waystone scanner
└── ui/                # GTK4 + gtk4-layer-shell Wayland HUD, themes & [VS] diffing
assets/
├── trade_ranker.js    # In-page PoE 2 Trade Tier List drawer & badge stamper
└── trade_setup.html   # Local 1-click bookmarklet installer page
lua/
├── pob_bridge.lua     # Standalone headless Path of Building 2 LuaJIT RPC bridge
└── json.lua           # Bundled LuaJIT 5.1 JSON encoder/decoder
packaging/
├── poe2-pob-overlay.service       # systemd --user service unit
├── poe2-pob-overlay-trade.desktop # Desktop launcher for 1-click Trade Ranker setup
└── PKGBUILD                       # Arch Linux / AUR package recipe (v0.5.1)
docs/
├── PRICING_BENCHMARK.md           # SOTA PoE 2 rare pricing benchmark & Learned-Huber-Metric-kNN architecture
└── WINDOWS.md                     # Honest Windows status, WSL2 guide & v0.6.0 native porting blueprint
flake.nix              # NixOS package + devShell flake
install.sh             # Cross-distro zero-friction installer
uninstall.sh           # Clean uninstaller (--purge optional)
```

## License & Credits

Licensed under the [MIT License](LICENSE).

- Powered by [Path of Building Community (PoE 2)](https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2) (`lua/pob_bridge.lua` derives from its MIT-licensed `HeadlessWrapper.lua`).
- Built to pair seamlessly with [Rusty Path of Building 2](https://github.com/meehl/rusty-path-of-building) on Linux.
