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
│   ├── [DONE] Wave 4 Ping-Pong Review (0 CRIT) + Final Polish Sweep (215/215 tests, 0 clippy warnings, 12/12 pricing gates, E2E pass)
│   ├── [IN PROGRESS] Wave 5 Ping-Pong Verification on feat/v0.5.1-hardening (4× Gemini Neon xhigh)
│   └── [PENDING] Clean PASS -> PR -> merge -> tag & push v0.5.1
│
├── [Feature Track: Build Archetypes & Combo Auto-Detector]
│   └── [STAGED] PoE 2 v1.0 Build Atlas (35 builds, 27/27 ascendancies, 99.83% poe.ninja share, archetypes.rs 9/9 tests) -> ready for feat/build-archetype-combos
│
└── [Parallel R&D Track: v0.6 Pricing, Filter Optimizer & Dataset]
    ├── [DONE] 4-paper SOTA ML benchmark (Metric-kNN, TabR, TabM, CQR-GBDT)
    ├── [DONE] Time-to-Sell survival & renewal-equilibrium benchmark (C-idx 0.717)
    ├── [DONE] Long-tail PoB ModItem.lua tier/roll/market-context ablation (-20.5% on 5+ Div)
    ├── [DONE] GPT-6.3 Astra forensic data audit & architecture blueprint
    ├── [DONE] Wave 1 + Wave 2 + Wave 3 packs merged -> 5,771 unique items across 25/25 categories (5,513 canonical 12-char hashed sellers; pack5 natural prevalence 40.0% <20Ex / 30.6% 20Ex-1D / 19.1% 1-5D / 5.8% 5-20D / 2.8% 20-50D / 1.7% 50+D)
    ├── [DONE] Scaling-Law & Market Variance Decomposition (53.4% R² = 98.4% of tree ceiling; 78.3% Bayes floor; 15k–25k sweet spot; IPW label-shift proof)
    ├── [DONE] Learned Trade2 Auto-Filter Optimizer F4 (13.7 KB pure-Rust, 0.206 ms p99, 100% parity, 1-shot 77.7% -> 95.3%, zero-match 4.91% -> 0.14%, junk mods 16.1% -> 0.42%, Book MAE -0.273)
    ├── [DONE] v0.6a Sparse-Affix prototype + GPT-6.3 Astra Independent Gate Audit (HOLD_IN_SCRATCH — 4 exact blockers)
    ├── [IN PROGRESS] 24h Automated Drive Mission Board — Wave 4 live (pack8 gap closure + pack9 2-affix/budget/requirements + bucket_totals; pack7 24h longitudinal running)
    └── [IN PROGRESS] v0.6b Hardened Candidate (closing all 4 Astra blockers + IPW + Soft Residual MoE + full zero-blind-spot item schema) -> second Astra gate audit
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

### Wave 5 — Final Ping-Pong Verification Gate *(IN PROGRESS on `feat/v0.5.1-hardening`)*
- **Reviewers Active:** 4× **Gemini Neon (`xhigh`)**, strictly read-only, unbounded across the entire repository.
- **Target:** Clean `VERDICT: PASS` (0 `CRITICAL` / 0 `HIGH` / 0 `MEDIUM`) → PR → `main` → tag `v0.5.1`.

---

## 5. Dataset & Pricing Model Tracker

| Milestone | Dataset Size | Categories | Held-Out Overall Log-MAE | `5+ Div` / `50+ Div` Tail Log-MAE | Adv Shift (Cartel / Mean) | 2× Shock Track | Status |
|---|---:|---:|---:|---:|---:|---:|---|
| `v0.5.0` Rust (old parser) | 780 | 18 | 1.9124 | — | 14.24% mean | — | Shipped (`18558e6`) |
| `v0.5.1` Rust (Wave 1/2 binary) | **2,671** | **25** | 1.4935 *(5-split Astra)* | 2.4104 (`≥50 Div`) | 1.46% mean (val gate) | 99% live / 100% div | Active on `feat/v0.5.1-hardening` (`7.67 KB`) |
| `tail_bench` M3 (`<7 KB`) | 1,290 | 22 | 1.2067 | 1.5860 (`≥5 Div`) | 2.58% mean | — | Completed R&D |
| Astra Sparse Blend `G` | 1,650 | 22 | 1.2984 *(5-split)* | 1.6965 (`≥5 Div`) | Cartel p95 55% | 26.5% *(gate fail)* | Shadow reference |
| `v0.5.2` `V4` / `V6` Tier-Aware | 1,610 | 22 | **1.2053** *(V6 1.238)* | **1.468** *(V6 1.424)* | **1.76% mean** | **100.4% tight** | Completed (`9.71 KB` + `48 KB` gz tiers) |
| `v0.6a` Compact `A3` (Astra Audit) | **2,671** | **25** | **1.3061** *(5-split Astra)* | **1.5236** (`≥50 Div`) | **BLOCKED** *(8/10 cartel)* | Needs shock/cartel split | **`HOLD_IN_SCRATCH`** (4 Astra blockers) |
| `v0.6b` Hardened Candidate | **4,557+** | **25** | *in progress…* | *in progress…* | Target: crush 8/10 & 10/14 cartel | Target `>= 75%` + CQR on frozen export | In progress (closing all 4 Astra blockers) |

*Dataset packs merged so far:* `local_expanded` + Wave 1 (`pack1`, `pack2`) + Wave 2 (`pack3`, `pack4`) = **4,557 unique items** (`4,395` unique sellers normalized to canonical 12-char SHA-256 prefixes). **Wave 3 (`pack5` unbiased natural prevalence + `pack6` tail holes)** is streaming live via the 24h Drive Mission Board.
