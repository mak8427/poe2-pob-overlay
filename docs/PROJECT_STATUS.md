# `poe2-pob-overlay` — Living Project Status, Git Tree & Review Ledger

> Lightweight single source of truth for **current objectives**, **git branch/commit hygiene**, **ping-pong review ↔ systemic fix waves**, and **parallel ML pricing / dataset work**. Updated automatically at every milestone without slowing development down.

---

## 1. Current Objective

1. **Ship a rock-solid `v0.5.1`** (`feat/v0.5.1-hardening` → PR → `main` + tag `v0.5.1`):
   - PoE 2 Trade visual fidelity + runtime official CDN orb cache (`assets/poe2/`, `src/ui/*`)
   - PoB-mechanics multi-axis upgrade/downgrade tiering (`src/pob/tiering.rs`, `lua/pob_bridge.lua`)
   - Wealth-calibrated dynamic `SELL!` strictness (`src/price/wealth.rs`)
   - Upgraded Rust `Learned-Huber-Metric k-NN` pricing engine (`src/price/estimator.rs`, `assets/pricing/metric_knn_v051.json`)
   - **Zero notable (`CRITICAL`/`HIGH`/`MEDIUM`) findings** verified via multi-model unbounded **Review ↔ Systemic Root-Cause Fix Ping-Pong**.
2. **Research & Build `v0.6` Next-Gen Pricing Architecture** (isolated R&D, merged only once release gates pass):
   - Expand live PoE 2 benchmark dataset past **3,700+ items** across all active classes & price tiers (including unfiltered natural prevalence & `20–800 Div` ultra-tail).
   - Prototype & verify **Sparse Affix + `1/Tier` + Rank-4 FM + Consensus-Gated Residual Fusion + Ordinal `5/20/50 Div` Tail Head** (keeping Cartel/Troll p95 shift crushed *and* `>= 75%` 2× market-shock tracking).

---

## 2. Lightweight Git & PR Workflow

Simple branch hygiene that keeps `main` always releasable while leaving a clean audit trail:

```text
main (v0.5.0 @ 18558e6, always green & tagged)
 └── feat/v0.5.1-hardening
      ├── commit: feat(ui): PoE 2 Trade visuals & runtime official orb cache
      ├── commit: feat(pob+price): multi-axis tiering, wealth SELL strictness & metric-kNN v0.5.1
      ├── commit: fix(wave-1): systemic root-cause hardening (4-reviewer audit)
      ├── commit: fix(wave-2): ping-pong re-verification fixes (if any)
      └── PR -> main -> tag v0.5.1 (only after clean unbounded review wave + full checks)
 └── feat/v0.6-sparse-affix-pricing (next branch, after v0.5.1 ships & R&D gates pass)
```

**Rules:**
- Never commit directly to `main` mid-wave; cut `feat/v0.5.1-hardening` as soon as Wave 1 compiles cleanly.
- One clean commit per logical feature slice or review-fix wave (never dump 50 unrelated edits into `"wip"`).
- Every commit before PR merge must pass: `cargo clippy --all-targets -- -D warnings`, `cargo test`, `tests/validate_pricing.py`, and `git status` check (zero secrets, zero copyrighted GGG files, zero raw seller account names).

---

## 3. Workstream Tree (Live State)

```text
poe2-pob-overlay
├── [Release Track: v0.5.1]
│   ├── [DONE] Trade visual overhaul & runtime CDN orb cache (Opus 5.5)
│   ├── [DONE] PoB-mechanics multi-axis tiering + HUD wiring
│   ├── [DONE] Wealth-calibrated dynamic SELL! strictness + HUD wiring
│   ├── [DONE] Rust Learned-Huber-Metric k-NN port + docs/PRICING_BENCHMARK.md
│   ├── [DONE] Wave 1 Audit (4 reviewers) + Systemic Fix Sweep (149/149 tests)
│   ├── [DONE] Wave 2 Ping-Pong Review (0 CRIT, 3 HIGH, 5 MED) + Fix Sweep (159/159 tests)
│   ├── [DONE] Wave 3 Ping-Pong Review + Live In-Game Test Fixes (192/192 tests)
│   ├── [DONE] Wave 4 Ping-Pong Review (0 CRIT) + Polish Sweep (215/215 tests, 0 clippy warnings, 12/12 pricing gates, E2E 7/7 pass, p50 3.7 ms)
│   ├── [DONE] Wave 5 Ping-Pong Gate (Reviewer #4: PASS 0/0/0/0; Reviewers #1 & #3 3 tiny surgical fixes landed in `c8d653d` + Final Neon Verifier: **PASS 0/0/0**, 223/223 tests, 0 clippy warnings, 12/12 pricing gates)
│   └── [DONE — TAGGED LOCALLY] Merged `feat/v0.5.1-hardening -> main` & tagged **`v0.5.1`** (ready to `git push origin main --tags` once KWallet unlocks)
│
├── [Feature Track: Build Archetypes & Combo Auto-Detector]
│   └── [READY TO LAND] PoE 2 v1.0 Build Atlas (35 builds, 27/27 ascendancies, 99.83% poe.ninja share, archetypes.rs 9/9 tests) -> cut branch feat/build-archetype-combos
│
└── [Parallel R&D Track: v0.6 / v0.7 Pricing, Filter Optimizer & Dataset]
    ├── [DONE] 4-paper SOTA ML benchmark (Metric-kNN, TabR, TabM, CQR-GBDT) + Time-to-Sell survival (C-idx 0.717)
    ├── [DONE] GPT-6.3 Astra forensic data audit & v0.6a Gate Audit (HOLD_IN_SCRATCH — 4 exact blockers)
    ├── [DONE] Wave 1–4 merged -> 7,107 unique items across 25/25 categories (6,771 canonical 12-char hashed sellers, 1,336 native requirements, 56 bucket_totals)
    ├── [DONE] Scaling-Law & Market Variance Decomposition (53.4% R² = 98.4% of tree ceiling; 78.3% Bayes floor; 15k–25k sweet spot; IPW label-shift proof)
    ├── [DONE] Learned Trade2 Auto-Filter Optimizer F4 @ N = 7,107 (14.0 KB pure-Rust, 0.204 ms p99, 100% parity 1435/1435, 1-shot 81.1% -> 96.2%, zero-match 3.85% -> 0.23%, junk mods 13.3% -> 0.42%, Pure-Book MAE -0.327 vs F0)
    ├── [DONE @ 5.8k] v0.6b_moe Hardened Candidate (18.2 KB, 18/19 Astra gates PASS: Overall 1.4707 vs Rust 1.6091, 0/1731 cartel false-high/blowups, 81.9% 2× shock, 50.0%/79.6% frozen CQR, 0/5771 clipboard drift)
    ├── [RUNNING OVERNIGHT] 2× 8-Hour Overnight Drive Tracks (Track A: ~5k tail/2-affix; Track B: ~5k unbiased natural + 2× 150-cell census + 300-item 8h survival/repricing tracker -> targeting ~16k–18k total)
    └── [HANDED OFF TO CACHYOS] Retrain v0.6b_moe on 7.1k/18k with tempered IPW (19/19 PASS) -> GPT-6.3 Astra 2nd audit gate + run 3 parallel v0.7 R&D experiments (see docs/NEXT_MACHINE_HANDOFF.md)
```

---

## 4. Ping-Pong Review ↔ Systemic Fix Ledger

### Wave 1 — Initial Full-Repo Audit (`v0.5.1` pre-hardening)
- **Reviewers:** 4 independent undirected full-repo reviewers (read-only).
- **Headline Root Causes Identified (Deduplicated):**
  - **CRITICAL (6):**
    1. LuaJIT FFI 1-byte heap buffer overflow / `SIGSEGV` on empty input in `ffiDeflate`/`ffiInflate` (`lua/pob_bridge.lua`).
    2. Wrong raw-deflate `wbits = -15` breaking standard zlib PoB 2/`pobb.in`/Maxroll share codes + 6.5 GB zip-bomb OOM (`lua/pob_bridge.lua`).
    3. Auto-sync silently overwriting unrelated/theorycrafted `.xml` builds when `lastCharacterHash` is empty/unmatched (`src/sync.rs`).
    4. `use_domain_q` regime switch misfiring on narrow live Trade2 queries (`0.36 * prior_sigma`), bypassing v0.5.1 ML model & anti-fixer hardening (`src/price/estimator.rs`).
    5. 6-hour `listing.indexed` gap clustering fabricating 5-minute ages for stale multi-day outliers in `train_pricing_model.py`/`validate_pricing.py`.
    6. Persisted rare filters skipping `<1 ms` Currency/Exchange cache & live Unique queries shrunk toward Rare priors (`src/price/mod.rs`, `estimator.rs`).
  - **HIGH (Major Systemic Clusters):**
    - **PoB 2 Mechanics:** `*ResistMax` keys don't exist in PoB 2 (`Missing*Resist` synthesis needed); `HeavyStunBuildupAvg` ~1,000× unit mismatch; `ManaPerSecondCost` vs `ManaCost * Speed`; Minion `output.Minion` 0-DPS; Weapon Set 2 `weaponSet` missing; raw `str/dex/int` vs `strMod/dexMod/intMod`; Lv 50 Iron Rune blocking `<Lv 50` chars; `cachedBasePlayerDB` mutation; bridge crash recovery cross-build overwrite & missing reload; Unidentified/Defensive-Crit Waystones; `Stun and Block Recovery` misclassified as Prefix/Shield Core.
    - **Pricing / Trade API / Wealth:** Stage 1 dedup spoofing `is_instant` on In-Person bait; Stage 4 Pigeonhole weight cap for `n=4..7`; Python↔Rust feature/Mahalanobis/Split-CQR drift; `PriceService` dead 24h `trade2_stats.json` TTL & stale `EconomySnapshot`; `Retry-After` `Instant` overflow panic; `wealth.rs` XML attr infinite loop & `Aegis Quarterstaff` classification.
    - **UI / Trade HTTP / JS:** GTK4 Price-tab GObject ref-cycle leak; missing `gtk4_layer_shell::is_supported()` / `hide_on_close` / `app.hold()`; contradictory verdict/`SELL!`/`[VS]` colors & slots; synchronous GTK main-thread CDN icon disk I/O; Trade HTTP Slowloris/pre-auth 2 MiB read/headers; `11h/31h`→`1h`, `.5 div`→`5 div`, `Mirror Shard`→`Mirror`; stale bookmarklet `DEFAULT_DIV_RATE` overriding live rates; broken `Auto` `MutationObserver` & base-type swallowing.
    - **Daemon / Security / Installer:** `guide.rs` substring URL SSRF & mutex held across 12–24s `curl`; OAuth Bearer via `-L` helper & raw error body leak; `CycleSellStrictness` config reload race & `PriceUpdate` gen race; `install.sh` Rust `1.92` MSRV, `systemctl show-environment` on degraded sessions, Arch `gcc`, Ubuntu 24.04 `libgtk4-layer-shell-dev` guard.
- **Wave 1 Fix Status:** **DONE & VERIFIED** (`cargo clippy --all-targets -- -D warnings`: `0` warnings; `cargo test`: **`149/149` pass** [+37 regression tests]; `validate_pricing.py --rust-bin`: **`12/12` pass**, `96.1%` fixer recall; `luajit` FFI/PoB smoke: **PASS**; `node --check assets/trade_ranker.js`: **PASS**; `bash -n install.sh uninstall.sh`: **PASS**; `metric_knn_v051.json` retrained on 2,671 items / 25 categories, `7.67 KB`).

### Wave 2 — Ping-Pong Re-Verification & Systemic Fix Sweep (`DONE & VERIFIED`)
- **Reviewers:** 4× **Gemini Neon (`xhigh`)**, unbounded across the entire repository + verifying every Wave-1 root cause.
- **Findings (`0 CRITICAL`, `3 HIGH`, `5 MEDIUM`, plus Low polish):**
  - **HIGH (3):**
    1. `TradeRateLimiter::update_from_headers_at` flattening long-window hits into one `VecDeque` at `now` → replaced with independent per-`(RateScope::{Ip,Account}, period_secs)` `WindowState` (`src/price/trade_api.rs`).
    2. Body Armour Spirit anchor emitting invalid `equip.spirit` filter → restricted `equip.spirit` to Sceptres; Body Armour uses `query.stats` (`src/price/trade_api.rs`).
    3. Superseded `PriceJob` leaving prior history items stuck on `loading: true` → added `UiEvent::PriceCancelled` + `clear_other_history_loading` (`src/main.rs`, `src/ui/mod.rs`).
  - **MEDIUM (5):**
    1. Weapon Set 1/2/3 baseline mismatch, Giant's Blood `StrRequirementsOn` on Weapon Swap/Set 3, and hybrid Minion+Hit skills (`Unearth`) → per-weapon-set cached baselines, `normalizeReqSlotName`, `weaponSet` propagation in secondary calcs, and PoB 2-exact player+minion summation (`lua/pob_bridge.lua`, `src/pob/mod.rs`).
    2. Remaining locked guide `curl` fetches in `reload_guide`/socket/profile switches → split `fetch_guide_unlocked` + `try_load_cached_or_local_guide` + single-flight background fetch + `loaded_guide_source` tracking (`src/guide.rs`, `src/pob/mod.rs`, `src/main.rs`).
    3. Frozen `PriceService.cfg` on config reload + hardcoded `DEFAULT_POE2_LEAGUE` shadowing `detect_current_league()` → `RwLock<PriceConfig>` + `update_config` + cold-cache self-healing + live league resolution (`src/price/mod.rs`, `src/main.rs`).
    4. `/inspect` & `attach_sell_policy` parity + missing `Ring 3` / `Weapon 1/2 Set 3` slots + `'S'+'A'` sockets + `Mirrored`/`Sanctified` in `from_clipboard` + `1.0×` Divine format parity (`src/main.rs`, `src/price/{estimator,wealth}.rs`, `src/ui/format.rs`, `src/trade_http.rs`).
    5. Trade Ranker JS `fee > 0` / `securable` / `Offline` parsing + `benchmark_matrix.py` global `idx` + `PRICING_BENCHMARK.md` formula fix (`assets/trade_ranker.js`, `tests/benchmark_matrix.py`, `docs/PRICING_BENCHMARK.md`).
- **Wave 2 Fix Status:** **DONE & VERIFIED** (`cargo clippy --all-targets -- -D warnings`: `0` warnings; `cargo test`: **`159/159` pass** [+10 Wave-2 regression tests]; `validate_pricing.py --rust-bin`: **`12/12` pass**, `96.1%` fixer recall; `node --check assets/trade_ranker.js`: **PASS**; `bash -n install.sh uninstall.sh`: **PASS**).

### Wave 3 — Ping-Pong Re-Verification & Live In-Game Feedback Sweep (`DONE & VERIFIED`)
- **Reviewers + Live Testing:** 4× **Gemini Neon (`xhigh`)** unbounded full-repo reviewers + live Path of Exile 2 in-game verification (`The Wall.xml`).
- **Headline Root Causes Closed:**
  - **LIVE CRITICAL #1 (`lua/pob_bridge.lua`):** `SKILL_ACCEL` omitted `requirementsItems = true`, causing PoB 2's `CalcSetup` to stack equipped item modifiers `(k+1)×` across secondary skills (making identical self-compares report `-24.8% DOWNGRADE`) → fixed to match PoB 2 `Modules/Calcs.lua` (`requirementsItems = true` + `restoreEnvItemMods`); verified **`0.000000%`** self-compare delta across all 7 skills & exact match to unaccelerated PoB 2! Also applied `itemLib.applyRange` so Uniques display actual rolled values (`73%`) instead of `(50-100)%` templates.
  - **LIVE CRITICAL #2 (`src/price/trade_api.rs`):** `is_valid_trade_token` capped query IDs at `128` chars, silently rejecting PoE 2's compressed `150–600+` char `H4sI...` search IDs and returning 0 comps on `10,000`-match queries → split `is_valid_trade_query_id` (`<= 4096`, `[A-Za-z0-9_=-]`) vs `is_valid_trade_listing_id` (`<= 128`), added 2-step progressive relaxation, concise smart defaults + **FULL selectable equipment/mod filter list** (`<= 16` filters), option-stat index guard, and explicit-only Spirit & Boots MS anchors! Verified live on GGG Trade2 (`Dusk Duty`: `18` instant comps, `0.24 Ex HIGH`; `Storm Stride`: `13` comps, `12.2 Ex HIGH`).
  - **LIVE UX (`src/ui/{tabs,mod,theme}.rs`, `src/main.rs`):** Scrollable **interactive editable modifier filter list** (`✓`/`○` toggle + editable `≥ [min]` `Entry` with Wayland `KeyboardMode::OnDemand` + `Enter` re-price + `ROLL: 65/75/85%` sync) and **1-click `[◧/◨]` Left/Right HUD dock flip** persisted to `config.toml`.
  - **Wave-3 Review HIGH/MEDIUM Sweep:** Error cards now preserve `candidate_raw`/`item_header`/`build_file`; `AverageDamage` fallback in `scoring::pick_dps`; `PriceService::resolve_league` `verified_live` + background auto-detect + `effective_league()` + `ensure_trade_stats` backoff + `currency_rates_live` partial-outage guard; `Mirrored`/`Sanctified`/`doubleCorrupted` + jewel-socket + `Bonded:`/`Grants Skill:` parity across Rust, JS & Python; `TradeRateLimiter` period-matched state, unclamped keys & concurrent in-flight grace window; `enqueue`-after-`Show` + generation-stamped `PriceCancelled`; guide clear `UiEvent::GuideUpdate(None)` + interstitial validation + sandboxed test; `TradeHttp` batch freshness, `/inspect` cancel, gold-fee price parsing & `trade_ranker.js` v7 parity; `flake.nix` `preCheck`, `install.sh` `rust`/`rustup` guard, `resolve_bridge_lua` sibling precedence, `Dualstring Bow` whole-word match, no downgrade promotions, dual-resist affix ranking, and build-adaptive `test_e2e.py`.
- **Wave 3 Fix Status:** **DONE & VERIFIED** (`cargo clippy --all-targets -- -D warnings`: `0` warnings; `cargo test`: **`192/192` pass** [+33 new Wave-3 regression tests]; `validate_pricing.py --rust-bin`: **`12/12` pass**; live Trade2 + PoB 2 verified!).

### Wave 4 — Ping-Pong Re-Verification & Systemic Edge-Case Polish (`DONE & VERIFIED`)
- **Reviewers:** 4× **Gemini Neon (`xhigh`)** unbounded full-repo reviewers — all 4 reported **`0 CRITICAL`**, converging on surgical Trade2 schema, GTK4 focus/re-entrancy, Lua `SKILL_ACCEL`, SSRF redirect, and test isolation polish.
- **Headline Root Causes Closed:**
  - **Trade2 API & Live Schema (`src/price/trade_api.rs`, `src/price/mod.rs`, `src/price/estimator.rs`, `src/price/wealth.rs`):** Fixed all 6 wrong `BUILTIN_EXPLICIT_STATS` IDs (verified 40/40 + 8/8 against live `trade2_stats.json`), added category-aware `(Local)` vs global stat disambiguation (`lookup_mod_for_category`), fixed `insert_explicit_canonical` signed/unsigned override, moved `ilvl` to official PoE 2 `type_filters.filters.ilvl`, made user-edited `custom_filters` strict `AND` (never `COUNT(N-1)` OR!), ensured monotonic Step-2 relaxation, added `rarity: "nonunique"` + Magic/Normal `same_base` guard + `account.online: false`, added 60s single-flight sync backoff to `resolve_league` / `ensure_economy_snapshot`, and fixed `Block Chance`/`Evasion` CI, Relic `frameType: 9`, Unique `Sockets: S S`, `open_affixes`, `(unscalable)`, and `wealth.rs` `Mirrored`/`Sanctified` parity.
  - **PoB 2 Lua & Engine (`lua/pob_bridge.lua`, `src/pob/{mod,bridge,item_parse}.rs`, `src/types.rs`):** Preserved `HollowPalm`/`EnergyBlade`/`SocketProperty`/`GroupProperty`/keystone `CannotGainSpiritFromEquipment`/`requirementsTableGems` under `SKILL_ACCEL`, fixed `displayValueScalar` + `m.disabled` + inactive `Bonded:` + jewel sockets in `extractItemSummary`, fixed Jarngreipr & `IgnoreAttributeRequirements`, trusted exact PoB `runeCount` + slot-aware `single_rune_cap` (`Perfect Mind Rune` / `2× Citaqualotl`), sandboxed `make_stub_engine()` & guide tests, absolutized `pob_dir`, derived `PartialEq` on `GuideProgress`, and threaded `allow_stale_fallback` for forced refreshes.
  - **HUD, Daemon, Guide Security & Trade Ranker (`src/ui/*`, `src/{main,guide,trade_http}.rs`, `assets/trade_ranker.js`):** Eliminated GTK4 `RefCell` focus re-entrancy (`try_borrow` + drop before `set_sensitive`), gated `KeyboardMode::OnDemand` strictly on `has_editable_entries`, added `PriceDraft.filters_edited` dirty flag, serialized `PriceDispatcher` lock-held sends & monotonic generation drain + `SetAnchor`/`PriceItem` config locking, replaced `curl -L` in `guide.rs` with Rust hop-by-hop allowlist redirect validation + dual-resist/enemy-mod guards + active weapon set XML, and added cross-request `build_rev` drift detection to Trade Ranker v8.
  - **Packaging, Installer & Tests (`src/config.rs`, `packaging/PKGBUILD`, `install.sh`, `tests/{test_e2e,validate_pricing}.py`):** Crate-wide `test_env_lock()` + `ConfigEnvGuard` restore + `expand_tilde()`, sandboxed `PKGBUILD` `check()`, `install.sh` `cargo` check / `CARGO_TARGET_DIR` / `fish` escaping / `.cargo/bin` precedence, `test_e2e.py` safe-mod `reason` fix, and `validate_pricing.py` `is_unique` / `extended.category` parity.
- **Wave 4 Fix Status:** **DONE & VERIFIED** (`cargo clippy --all-targets -- -D warnings`: `0` warnings; `cargo test --frozen`: **`215/215` pass** across 3 consecutive parallel runs; `validate_pricing.py --rust-bin`: **`12/12` pass**; `test_e2e.py`: **100% PASS**).

### Wave 5 — Final Ping-Pong Verification Gate (`DONE & VERIFIED — SHIPPED AS v0.5.1`)
- **Reviewer #4:** **`VERDICT: PASS` (`0 CRITICAL`, `0 HIGH`, `0 MEDIUM`, `0 LOW`)** across all 69 tracked files!
- **Reviewer #1 & #3 Findings (`0 CRITICAL`, `1 HIGH`, `2 MEDIUM` total) — ALL FIXED in `c8d653d`:**
  1. **HIGH — Unchecked UTF-8 byte-index slicing** in `src/price/estimator.rs` (`clean_mod_line`), `src/price/trade_api.rs` (`strip_local_suffix`), `src/guide.rs` (all 7 sites), and `src/price/wealth.rs` → fixed with UTF-8-safe `strip_ascii_prefix_ci` / `strip_ascii_suffix_ci` + multi-byte UTF-8 tests (`"Erhöhte Rüstung"` etc.).
  2. **MEDIUM — `PriceDraft.filters_edited` re-hydration (`src/ui/tabs.rs`):** Added `PriceDraft::from_estimate(p)` initializing `filters_edited: p.options.custom_filters.is_some()` + regression test.
  3. **MEDIUM — Non-equipment wildcard Trade2 fallback (`src/price/mod.rs`, `src/price/trade_api.rs`):** Added `validate_live_trade_target` + `is_unique_rarity` (`Unique` | `Relic`) blocking nameless wildcard searches on carved Skill Gems, Djinn Baryas, Inscribed Ultimatums, and unmapped non-equipment items while preserving `<1 ms` `poe.ninja` hits + regression tests.
  4. **LOW Polish:** Case-insensitive `"Block Chance:"` matching in `src/price/wealth.rs` and `Rarity: Relic` support in `economy.rs`/`trade_api.rs`/`wealth.rs`.
- **Final Neon Verification Pass (`c8d653d`):** **`VERDICT: PASS` (`0 CRITICAL`, `0 HIGH`, `0 MEDIUM`)**; `cargo clippy --all-targets --frozen -- -D warnings`: `0` warnings; `cargo test --frozen`: **`223/223` pass**; `validate_pricing.py --rust-bin`: **`12/12` pass**. Merged to `main` and tagged **`v0.5.1`** locally (pending `git push origin main --tags`).

---

## 5. Dataset & Pricing Model Tracker

| Milestone | Dataset Size | Categories | Held-Out Overall Log-MAE | `5+ Div` / `50+ Div` Tail Log-MAE | Adv Shift (Cartel / Mean) | 2× Shock Track | Status |
|---|---:|---:|---:|---:|---:|---:|---|
| `v0.5.0` Rust (old parser) | 780 | 18 | 1.9124 | — | 14.24% mean | — | Shipped (`18558e6`) |
| `v0.5.1` Rust (Wave 4 binary) | **2,671** | **25** | 1.6091 *(5-split @ 5.8k)* | 1.9146 (`≥50 Div`) | 1.46% mean (val gate) | 65%–99% | Live on `feat/v0.5.1-hardening` (`7.67 KB`, 215 tests, E2E 7/7 pass) |
| `v0.6a` Compact `A3` (Astra Audit) | 2,671 | 25 | 1.3061 *(5-split Astra)* | 1.5236 (`≥50 Div`) | BLOCKED *(8/10 cartel)* | Needs split | `HOLD_IN_SCRATCH` (4 Astra blockers) |
| `v0.6b_moe` Hardened (`18.2 KB`) | **5,771** | **25** | **1.4707** (`1.3808` covered) | **1.6777** (`≥50 Div`) | **0/1731** cartel blowups! | **81.9% up / 81.8% dn** | **18/19 Astra gates PASS** (needs tempered IPW for `1–5D` → 19/19) |
| `F4` Auto-Filter Optimizer (`14.0 KB`) | **7,107** | **26** | Pure-Book **1.9286** (`-0.327` vs F0) | 1-Shot **96.2%** (`0.23%` zero) | Junk mods **0.42%** (vs 13.3%) | **0.204 ms** p99 Rust | **100% Python↔Rust parity (`1435/1435`)** |
| `v0.6b` + `v0.7` Lab on CachyOS | **7,107 → ~18k** | **25+** | Target `<1.25` raw / `<0.85` clearing | — | 19/19 + Astra Audit | Target `>= 75%` | Ready to resume on CachyOS (`docs/NEXT_MACHINE_HANDOFF.md`) |

*Dataset packs merged so far:* `local_expanded` (2,410) + Waves 1–4 (`pack1..pack6`, `pack8`, `pack9`) = **7,107 unique items** (`6,771` canonical 12-char hashed sellers, `1,336` with native `requirements`, `56` `bucket_totals` records). **2× 8-Hour Overnight Tracks (`Track A` + `Track B`)** are actively streaming toward `~16k–18k` items + 150-cell census + 300-item 8h survival/repricing tracker!
