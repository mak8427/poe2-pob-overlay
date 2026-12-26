<div align="center">

# poe2-pob-overlay

**In-game Path of Building 2 overlay, anti-fixer price checker, and EU5-style tooltips for Path of Exile 2.**

Hover any item, press `Ctrl+C`, and see real PoB 2 DPS/EHP deltas, live market value, guide fit, and Waystone brick warnings right on top of fullscreen PoE 2 — in under half a second, with zero alt-tabbing.

[![License: MIT](https://img.shields.io/badge/License-MIT-d4af37.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-1.93%2B-orange.svg)](Cargo.toml)
[![Wayland GTK4](https://img.shields.io/badge/Linux-Wayland%20%2F%20GTK4-4a86cf.svg)](docs/FAST_SETUP.md)
[![CI](https://github.com/mak8427/poe2-pob-overlay/actions/workflows/ci.yml/badge.svg)](https://github.com/mak8427/poe2-pob-overlay/actions/workflows/ci.yml)

[Quick Start](#quick-start) · [Features](#what-it-does) · [Smart Lifecycle](#runs-only-while-poe-2-is-open) · [Shortcuts](#daily-controls) · [Trade Ranker](#firefox-trade-ranker) · [Fast Setup Guide](docs/FAST_SETUP.md)

<br />

<img src="docs/images/hero-summary.png" alt="poe2-pob-overlay Summary HUD showing a Shield Wall Warbringer upgrade with PoB 2 DPS, EHP, Q20 potential, ranked affixes, and live price" width="540" />

</div>

---

## Why Use It

- **Real PoB 2 math, not guesswork.** Runs your actual character through Path of Building 2's LuaJIT engine locally — including multi-skill combos (like Shield Wall fissure shatter), passive keystones, resists, Q20 + Iron Rune crafting potential, and Jewels (even previewing your first socket before you allocate it).
- **Know when to sell a downgrade.** Instant `<1 ms` pricing for currency, uniques, runes, soul cores, essences, fragments, and uncut gems — plus live rare comparables with seller deduplication and price-fixer filtering. A wealth-calibrated `SELL!` badge flags drops worth listing even when they're bad for your build.
- **Stop alt-tabbing to the wiki.** Hover any stat, affix, badge, or control for a plain-English EU5-style tooltip that locks in place, cascades into nested concepts, and links straight to the PoE 2 Wiki.
- **Zero idle RAM.** Does not start at system boot. Launches automatically when PoE 2 opens and shuts down cleanly 6 seconds after you close the game.

---

## What It Does

### Real PoB 2 Comparisons & Multi-Axis Scoring

Press `Ctrl+C` (or `Alt+Ctrl+C` to include exact `T1`–`T9` affix tiers and roll `%`) on any item in-game:

- **Mapping · Bossing · Tankiness axes** — Scores drops separately for clear, single-target bossing, and survivability (`MAJOR UPGRADE` through `DOWNGRADE` / `BLOCKED`) using PoB 2's own encounter tables and slot leverage.
- **Q20 + Iron Rune normalizer** — Automatically previews `Q20` and empty rune sockets on raw drops so an uncrafted ground drop compares fairly against your finished gear.
- **4-tier affix highlighting** — Ranks every prefix and suffix by how much it matters to your current build and guide, color-coded from core build-drivers down to filler rolls.
- **Live GGG character auto-sync** — Reads your PoB 2 OAuth session once and quietly refreshes your gear, gems, and passive tree from the official PoE 2 API whenever you change zones or level up.
- **Pin A vs Compare B (`VS`) & 1-click `Equip`** — Lock any item as Baseline A for instant `B − A` diffs, or click `Equip` to write the upgrade directly into your active PoB 2 `.xml`.

---

### EU5-Style Nested Hover Tooltips & PoE 2 Wiki Links

Hover over any stat, modifier line, tier tag, or HUD control to see what it actually does in combat — local vs global scaling, Armour vs hits, Block vs slams, Resistance overcap, Chaos damage, and more.

Hold the pointer for **450 ms** (or middle-click) to lock the card, hover any highlighted gold term or concept chip to chain up to 4 nested tooltips deep, or click **`↗ PoE 2 Wiki`** to jump straight to the matching wiki page.

<p align="center">
  <img src="docs/images/eu5-tooltips.png" alt="EU5-style nested hover tooltips explaining Armour Rating and Local vs Global Modifiers with PoE 2 Wiki links" width="880" />
</p>

---

### Anti-Price-Fixer Market Pricing

- **Economy items (`<1 ms`)** — Currency, Uniques, Runes, Soul Cores, Essences, Fragments, and Uncut Gems price instantly from cached `poe.ninja` + `poe2scout` rates with live Divine/Chaos conversion.
- **Live rare comps** — Queries PoE 2 Trade with a 900 ms debounce (rapid `Ctrl+C` skips stale lookups), deduplicates listings by seller account, weights binding **Instant Buyout** higher than In-Person whispers, decays stale listings, and rejects lowball price-fixer bait automatically. See [docs/PRICING_BENCHMARK.md](docs/PRICING_BENCHMARK.md) for the offline benchmark and estimator design.
- **Compact `SEARCH CRITERIA`** — Shows the top 2 selected mods by default; click **`Edit all (N) ▾`** whenever you want to toggle mods, adjust minimum roll `%`, or switch `Same Base` / `Instant Only` / `Corrupted`.
- **Wealth-calibrated `SELL!` badge** — Estimates your equipped gear value from your PoB `.xml` in `<1 ms` (no network call) and scales the `SELL!` threshold to your progression (`Relaxed` / `Balanced` / `Strict` / `Uber`).

<p align="center">
  <img src="docs/images/price-tab.png" alt="Price tab showing Quick-Sell, Fair Value, Patient bands, price distribution histogram, price-fixer bait exclusion, and collapsible Search Criteria" width="460" />
</p>

---

### Build Archetypes, Skill Combos & Linked Guides

- **Auto-detects 35 PoE 2 archetypes** from your real PoB tree, ascendancy, and skills, showing a **Skill Combo Matrix** (`✓ Active` vs `⚠ Partial`) plus targeted AoE clear, single-target bossing, and defense tips.
- **Attach any build guide** — Works with **Maxroll**, **`pobb.in`**, **`poe.ninja`**, **`poe2db.tw`**, **Mobalytics `.build`**, or a local reference PoB **`.xml`**. Tracks passive progression, gem links, and per-slot target affixes for your current level stage.

<p align="center">
  <img src="docs/images/guide-archetype.png" alt="Guide tab showing Shield Wall Warbringer archetype detection, Skill Combo Matrix, AoE/Boss/Defense tips, and linked Maxroll guide checklist" width="460" />
</p>

---

### Waystone Brick Scanner, Themes & Window Controls

- **Waystone risk check (`<1 ms`)** — Press `Ctrl+C` on any Waystone to check its mods against your character's real weak spots (`SAFE TO RUN`, `CAUTION`, or `✕ BRICK / REROLL`).
- **Three built-in themes** — Switch live between **`PoE 2 Gold`**, **`Obsidian`**, and **`Noctalia`** (`poe2-pob-overlay theme poe2`).
- **Move, scale, and stay out of the way** — Drag the center grip in the top bar to place the HUD anywhere (position is saved), drag any corner or press `Ctrl+Scroll` to zoom (`Auto-scale` adapts to 1080p/1440p/4K automatically), and let focus tracking auto-hide the HUD the moment you alt-tab or switch workspaces.

<p align="center">
  <img src="docs/images/waystone-and-themes.png" alt="T15 Waystone brick scan in PoE 2 Gold alongside Obsidian and Noctalia HUD themes" width="880" />
</p>

---

## Runs Only While PoE 2 Is Open

Just like Exiled Exchange 2, `poe2-pob-overlay` does **not** sit in RAM from boot:

1. **Auto-start on game launch** — `./install.sh` enables `poe2-pob-overlay.path` (not `.service`), a zero-RAM kernel `inotify` watcher on PoE 2's `Client.txt`. The second PoE 2 opens, systemd starts the overlay.
2. **Auto-exit on game close** — Watches `/proc` directly (zero forks) for PoE 2's process. Six seconds after PoE 2 closes, the daemon exits cleanly on its own.
3. **Optional instant Steam launch** — Set Steam Launch Options for Path of Exile 2 to:
   ```text
   poe2-pob-launch %command%
   ```
   to start the overlay simultaneously with the game before the login screen even finishes loading.
4. **Want it running 24/7 instead?** Pass `--always-on` or set `exit_when_game_closes = false` under `[sync]` in `config.toml`.

---

## Quick Start

### Linux (Fastest Path)

```bash
git clone https://github.com/mak8427/poe2-pob-overlay.git && cd poe2-pob-overlay
./scripts/setup-pob2.sh && ./install.sh --install-deps
```

Or run both in one call (`./install.sh --install-deps --install-pob2`). Add `--yes --install-rustup --add-path` for a fully unattended install. Want zero Rust compile time? Use `--prebuilt` once a tagged release is published (see [docs/FAST_SETUP.md](docs/FAST_SETUP.md#4-prebuilt-linux-releases-zero-compile)).

### Distro & Platform Matrix

All package IDs below match live upstream repositories (`rusty-path-of-building` on AUR/Nixpkgs, `community.pathofbuilding.PathOfBuilding` on Flathub):

| Platform / Distro | Fast PoB 2 Setup | Overlay Install | Notes |
|---|---|---|---|
| **Arch / CachyOS / Omarchy** | `./scripts/setup-pob2.sh` *(or `paru -S rusty-path-of-building`)* | `./install.sh --install-deps` *(or `packaging/PKGBUILD`)* | All deps in official repos |
| **Fedora / KDE** | `./scripts/setup-pob2.sh` *(Flathub user install, no sudo)* | `./install.sh --install-deps` | `dnf` ships `gtk4-layer-shell-devel` + `luajit` |
| **Fedora Atomic / Bazzite** | `./scripts/setup-pob2.sh` *(Flathub user install)* | Prebuilt tarball, `nix run`, or Fedora Distrobox | No `rpm-ostree` reboot needed |
| **Ubuntu 25.04+ / Debian 13 / Pop!_OS** | `./scripts/setup-pob2.sh` *(Flatpak or `--method=headless`)* | `./install.sh --install-deps --install-rustup` | Ubuntu 24.04/Debian 12: see [FAST_SETUP.md](docs/FAST_SETUP.md) |
| **openSUSE (Tumbleweed / Leap)** | `./scripts/setup-pob2.sh` *(Flathub user install)* | `./install.sh --install-deps` | Add `--install-rustup` on Leap |
| **NixOS** | `nix profile install nixpkgs#rusty-path-of-building` | `nix run github:mak8427/poe2-pob-overlay` | Ships [`flake.nix`](flake.nix) |
| **SteamOS / Steam Deck** | `./scripts/setup-pob2.sh --method=flatpak` | Prebuilt tarball or Nix (Desktop Mode) | HUD works on Desktop KDE Wayland, not Gaming Mode `gamescope` |
| **Windows 10 / 11** | `.\scripts\setup-windows.ps1 -ConfigureWsl` | **WSL2 bridge today** (Trade Ranker, Sync, CLI); native HUD planned for `v0.6.0` | Full details in [FAST_SETUP.md](docs/FAST_SETUP.md#5-honest-windows-10--11-status--wsl2-setup) & [WINDOWS.md](docs/WINDOWS.md) |

> **Wayland note:** The fullscreen in-game HUD uses `wlr-layer-shell` (**Niri, Hyprland, Sway, River, Wayfire, KDE Plasma Wayland**). GNOME (Mutter) and X11 do not support `wlr-layer-shell`; CLI pricing and the Firefox Trade Ranker still work there.
>
> **Fast headless PoB 2 engine:** Already have a `.xml` build or just want the fastest setup? `./scripts/setup-pob2.sh --method=headless` downloads only PoB 2's Lua/Data tree (~32 MiB, ~10 seconds) and skips ~440 MiB of GUI textures.

---

### First-Time Setup (1 Minute)

1. **Authorize PoB 2 once** — Open Path of Building 2 (`rusty-path-of-building poe2` or `flatpak run community.pathofbuilding.PathOfBuilding poe2`) → **Import/Export Build** → **Authorize with Path of Exile** → import your character → **Save**. After that, `poe2-pob-overlay` auto-syncs your character in the background on every zone change and level-up.
2. **Verify install** — Run:
   ```bash
   poe2-pob-overlay doctor
   ```
3. **Optional: Attach a build guide** —
   ```bash
   poe2-pob-overlay set-guide "https://maxroll.gg/poe2/build-guides/..."
   # Also supports pobb.in, poe.ninja, poe2db.tw, Mobalytics .build, or a local .xml
   ```

---

## Firefox Trade Ranker

Rank every loaded listing on `pathofexile.com/trade2` against your live PoB 2 build with one click (100% ToS-safe: reads only rows already loaded in your browser tab, zero extra requests to GGG):

1. Open **`PoE 2 Trade Ranker Setup`** from your app launcher, or run:
   ```bash
   poe2-pob-overlay trade-setup
   ```
   *(Opens `http://127.0.0.1:47621/`.)*
2. Drag **`⚡ PoB Rank`** onto your Firefox Bookmarks Bar (`Ctrl+Shift+B`).
3. Run any search on `pathofexile.com/trade2` and click **`⚡ PoB Rank`**.

Every listing gets an inline **`★ GOD / S / A / B / C / SKIP`** badge plus a floating Tier List drawer with `<5 ms` client-side sorting (`Overall`, `DPS`, `EHP`, `Value/Ex`), Focus Skill switching, `Q20+R` normalization, `≤24h` stale filtering, `Auto` scroll-watch, `↓ Jump` to row, and `HUD` send-to-overlay.

---

## Daily Controls

| Action | How |
|---|---|
| Evaluate item / currency / Waystone | Hover item in PoE 2 → **`Ctrl+C`** |
| Evaluate with exact mod tiers (`T1`–`T9`) & roll `%` | Hover item in PoE 2 → **`Alt+Ctrl+C`** |
| Lock & drill into nested EU5 tooltips | Hover **450 ms** (or middle-click) → hover gold terms / chips |
| Move the HUD | Drag the **6-dot grip** in the middle of the top bar (position saves automatically) |
| Resize / zoom the HUD | Drag any corner, or **`Ctrl + Mouse Wheel`** |
| Compare two drops side-by-side | Click **`VS`** to pin Item A, then `Ctrl+C` Item B |
| Pin HUD open / switch compact view | Click **`📌`** (pin) or **`⊟` / `⊞`** (compact) |
| Equip upgrade into your PoB `.xml` | Click **`Equip <Slot>`** |
| Pull latest gear & tree immediately | Click **`↻ Sync`** (or `poe2-pob-overlay sync`) |

---

## Reference & Configuration

<details>
<summary><strong>CLI Reference</strong></summary>

```bash
poe2-pob-overlay                                      # Run daemon + Wayland HUD in foreground
poe2-pob-overlay --follow-game                        # Auto-exit when PoE 2 closes (used by systemd)
poe2-pob-overlay --always-on                          # Stay running even after PoE 2 closes
poe2-pob-overlay is-game-running                      # Exit 0 if PoE 2 is running, 1 otherwise
poe2-pob-overlay status                               # Active build, profile, guide & sync state
poe2-pob-overlay sync                                 # Sync live character from GGG API now
poe2-pob-overlay price [item|file|-]                  # Price check clipboard / arg / file / stdin as JSON
poe2-pob-overlay validate-pricing <json_path>         # Run offline Rust pricing estimator on a dataset
poe2-pob-overlay set-guide <url|path> [build_match]   # Attach build guide (hot-reloads)
poe2-pob-overlay preset <balanced|tank|dps|speed> [build_match]
poe2-pob-overlay theme <poe2|noctalia|obsidian>       # Switch HUD theme live
poe2-pob-overlay anchor <top-right|top-left|bottom-right|bottom-left>
poe2-pob-overlay toggle-pin | toggle-compact | hide
poe2-pob-overlay next-tab | prev-tab | hist-prev | hist-next
poe2-pob-overlay reload-ui                            # Hot-reload config.toml UI settings
poe2-pob-overlay trade-setup                          # Open 1-click Trade Ranker bookmarklet page
poe2-pob-overlay doctor                               # Check PoB 2, LuaJIT, OAuth, wl-paste & units
poe2-pob-overlay config-path                          # Print path to config.toml
```

</details>

<details>
<summary><strong>Full <code>config.toml</code> Reference</strong> (auto-reloaded on save)</summary>

Location: `~/.config/poe2-pob-overlay/config.toml` (check with `poe2-pob-overlay config-path`).

```toml
[ui]
theme = "noctalia"          # "poe2" (PoE 2 Gold), "obsidian", or "noctalia"
anchor = "top-right"        # "top-right", "top-left", "bottom-right", "bottom-left"
margin_x = 18
margin_y = 42
# Saved automatically when you drag the HUD (clear to revert to anchor):
# pos_x = 1360
# pos_y = 48
width = 510
scale = 1.0                 # Manual zoom multiplier (0.65..=2.25); saved on resize / Ctrl+Scroll
auto_scale = true           # Adapt width, icons & fonts to monitor resolution (1080p/1440p/4K)
hide_on_focus_loss = true   # Auto-hide HUD on alt-tab or virtual desktop switch
auto_hide_ms = 14000
compact_default = false
opacity = 0.96
# GSK renderer: "auto" (default, hardware GPU Vulkan/GL), "vulkan", "gl", "ngl", or "cairo" (low-RAM CPU).
# Requires daemon restart to take effect; POE2_OVERLAY_GSK_RENDERER env var overrides everything.
renderer = "auto"
# Optional Wayland output name (`niri msg outputs`, `hyprctl monitors`, `wlr-randr`):
# monitor = "DP-1"

[sync]
auto_sync = true
sync_on_startup = true
exit_when_game_closes = true # Auto-exit daemon 6s after PoE 2 closes
cooldown_secs = 20
zone_settle_ms = 2500
# Auto-detected across Steam libraryfolders.vdf, Flatpak Steam, Lutris, Heroic & secondary mounts:
# client_log_path = "/mnt/games/SteamLibrary/steamapps/common/Path of Exile 2/logs/Client.txt"

[trade]
port = 47621
divine_exalt_rate = 100.0   # Offline fallback (auto-synced live when online)
chaos_exalt_rate = 3.0      # Offline fallback (auto-synced live when online)

[price]
enabled = true
auto_price_rares = true
rare_debounce_ms = 900
default_min_roll_ratio = 0.75
instant_only_default = false
same_base_default = false
match_corrupted_default = false
# league = "Conquerors of Wraeclast"   # Optional override (auto-detected from PoB build)
sell_strictness = "balanced"           # "relaxed", "balanced", "strict", "uber_strict", "custom"
# sell_strictness_mult = 1.5
# min_sell_ex = 10.0
# max_sell_ex = 500.0
# fixed_sell_threshold_ex = 50.0       # Bypass wealth scaling with a fixed Exalt threshold

[waystone]
danger_mods = []            # Extra Waystone mod substrings to always flag as BRICK

[default_profile]
build_match = "*"
preset = "balanced"         # "balanced", "tank", "dps", "speed"
pinned_stats = ["armour", "block", "spirit"]

# Optional per-build overrides (matched against PoB XML filename, longest match wins):
[[profiles]]
build_match = "warbringer"
character_name = "MyWarbringer"
guide_source = "https://maxroll.gg/poe2/build-guides/..."
preset = "tank"
pinned_stats = ["armour", "block", "ele_armour", "spirit"]
```

> **100% offline SVG mode:** Set `POE2_OVERLAY_NO_CDN_ICONS=1` to disable the optional local currency icon cache from `assets.poe.ninja` / `web.poecdn.com` and use only the bundled MIT-licensed SVG orbs.

</details>

<details>
<summary><strong>Compositor Keybinds (Niri &amp; Hyprland)</strong></summary>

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

</details>

<details>
<summary><strong>Troubleshooting FAQ</strong></summary>

**Overlay doesn't show or sits behind PoE 2**
- Needs a Wayland compositor supporting `wlr-layer-shell` (**Niri, Hyprland, Sway, River, Wayfire, KDE Plasma Wayland**). On KDE Plasma Wayland, use Borderless / Windowed Fullscreen if KWin hides overlays above exclusive fullscreen.
- Multi-monitor: set `monitor = "DP-1"` (connector name from `niri msg outputs`, `hyprctl monitors`, or `wlr-randr`) under `[ui]` in `config.toml`, then run `poe2-pob-overlay reload-ui`.
- Clipboard check: press `Ctrl+C` on an item and run `wl-paste` in a terminal — it should print `Item Class: ...`.

**Overlay didn't auto-start when I launched PoE 2**
- Check `systemctl --user status poe2-pob-overlay.path` and `poe2-pob-overlay doctor`.
- If PoE 2 is on a secondary drive that wasn't mounted during install, set `client_log_path` under `[sync]` in `config.toml` and re-run `./install.sh --skip-build` (or set Steam Launch Options to `poe2-pob-launch %command%`).

**GGG OAuth auto-sync fails or says "not authorized"**
- Open PoB 2 → **Import/Export Build** → re-authorize with Path of Exile → import your character → **Save** once.
- Run `poe2-pob-overlay sync` in a terminal to see the exact API response. If you have multiple characters in the same league, pin `character_name = "ExactName"` in `config.toml`.

**Firefox Trade Ranker can't reach `127.0.0.1:47621`**
- Remember the daemon runs while PoE 2 is open (or start it manually with `poe2-pob-overlay --always-on`).
- If strict privacy / HTTPS-Only extensions block loopback HTTP from `www.pathofexile.com`, allow `http://127.0.0.1:47621`.

**Logs, updating & uninstalling**
```bash
journalctl --user -u poe2-pob-overlay.service -f   # Live logs
./install.sh                                       # Upgrade after git pull
./uninstall.sh                                     # Clean uninstall (--purge removes config & cache)
```

</details>

<details>
<summary><strong>Project Layout</strong></summary>

```text
src/
├── main.rs            # Daemon, CLI, wl-paste watcher, Unix IPC & Client.txt sync loop
├── game_watch.rs      # Zero-fork /proc PoE 2 process watcher (auto-exit on game close)
├── focus_watch.rs     # Compositor focus/workspace watcher (auto-hide on alt-tab)
├── config.rs          # config.toml loading, auto-detection, window/scale persistence
├── types.rs           # Shared PoB, affix, guide, and Waystone types
├── affix.rs           # PoE 2 prefix/suffix classifier & Alt+Ctrl+C tier/roll parser
├── guide.rs           # Maxroll, pobb.in, poe.ninja, poe2db.tw, Mobalytics & XML guides
├── sync.rs            # GGG OAuth token refresh & live character XML sync
├── trade_http.rs      # Localhost Trade Ranker HTTP server & bookmarklet page
├── price/             # Economy cache (poe.ninja/poe2scout), trade2 comps & anti-fixer estimator
├── pob/               # LuaJIT bridge, item/rune normalizer, archetypes, scoring & Waystones
└── ui/                # GTK4 layer-shell HUD, EU5 nested tooltips, Wiki glossary & themes
assets/
├── poe2/              # Bundled MIT-licensed SVG ornaments & icons
├── pricing/           # Embedded zero-copy POE2M4 offline pricing model binary
├── builds/            # 35 PoE 2 build archetypes & skill combo matrices
├── trade_ranker.js    # In-page PoE 2 Trade Tier List drawer & badge stamper
└── trade_setup.html   # Local 1-click bookmarklet installer page
lua/
├── pob_bridge.lua     # Standalone headless Path of Building 2 LuaJIT RPC bridge
└── json.lua           # Bundled LuaJIT 5.1 JSON encoder/decoder
scripts/
├── check.sh           # Single-command clippy, tests, syntax & release parity gate
├── setup-pob2.sh      # Multi-distro fast PoB 2 installer (AUR / Flathub / Nix / Headless)
└── setup-windows.ps1  # Windows PoB 2 installer & WSL2 bridge configurator
packaging/
├── poe2-pob-overlay.service       # On-demand systemd --user service (--follow-game)
├── poe2-pob-overlay.path          # Zero-RAM Client.txt inotify launcher
├── poe2-pob-launch                # Optional Steam `%command%` wrapper
├── poe2-pob-overlay-trade.desktop # Desktop launcher for Trade Ranker setup
└── PKGBUILD                       # Arch Linux / AUR package recipe
docs/
├── FAST_SETUP.md                  # Multi-distro Linux & Windows/WSL2 setup guide
├── PRICING_BENCHMARK.md           # PoE 2 rare pricing benchmark & estimator architecture
├── WINDOWS.md                     # Windows status & v0.6.0 native porting blueprint
└── images/                        # Real GTK4 HUD showcase renders (MIT SVGs only)
```

</details>

---

## License & Credits

Licensed under the [MIT License](LICENSE). Zero copyrighted GGG assets are bundled in this repository (all UI ornaments, icons, and README screenshots use MIT-licensed SVGs from [`assets/poe2/`](assets/poe2/)).

- Calculation engine powered by [Path of Building Community (PoE 2)](https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2) (`lua/pob_bridge.lua` derives from its MIT-licensed `HeadlessWrapper.lua`).
- Built to pair cleanly with [Rusty Path of Building 2](https://github.com/meehl/rusty-path-of-building) on Linux.
