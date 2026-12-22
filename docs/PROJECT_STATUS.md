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
│   ├── [DONE] Wave 1 Audit (4 undirected reviewers) + Systemic Fix Sweep (149/149 tests)
│   ├── [DONE] Wave 2 Ping-Pong Review (4× Gemini Neon xhigh: 0 CRITICAL, 3 HIGH, 5 MEDIUM)
│   ├── [DONE] Wave 2 Systemic Fix Sweep (159/159 tests, 0 clippy warnings, 12/12 pricing gates)
│   ├── [IN PROGRESS] Wave 3 Ping-Pong Review on feat/v0.5.1-hardening (4× Gemini Neon xhigh)
│   └── [PENDING] Clean pass -> PR -> live desktop install -> tag & push v0.5.1
│
├── [Feature Track: Build Archetypes & Combo Auto-Detector]
│   └── [IN PROGRESS] PoE 2 Build Atlas (poe.ninja/Mobalytics/Maxroll/PoB2) & AoE/Boss Combo Engine (staged for feat/build-archetype-combos)
│
└── [Parallel R&D Track: v0.6 Pricing & Dataset]
    ├── [DONE] 4-paper SOTA ML benchmark (Metric-kNN, TabR, TabM, CQR-GBDT)
    ├── [DONE] Time-to-Sell survival & renewal-equilibrium benchmark (C-idx 0.717)
    ├── [DONE] Long-tail PoB ModItem.lua tier/roll/market-context ablation (-20.5% on 5+ Div)
    ├── [DONE] GPT-6.3 Astra forensic data audit & architecture blueprint
    ├── [DONE] Wave 1 + Wave 2 friend packs + local v3 ladder merged -> 4,557 unique items (canonical 12-char seller hashes)
    ├── [DONE] v0.5.2 5-improvement benchmarker (1,610 items: V4 1.2053, V6 -11.6% live retrieval)
    ├── [DONE] v0.6a Sparse-Affix prototype + GPT-6.3 Astra Independent Gate Audit (HOLD_IN_SCRATCH — 4 exact blockers identified)
    ├── [IN PROGRESS] 24h Automated Drive Mission Board — Wave 3 streaming live (pack5 unbiased natural + pack6 tail holes)
    ├── [IN PROGRESS] Scaling-Law, Market Variance Decomposition & Chao1/Heaps Coverage study (N = 4,557)
    └── [IN PROGRESS] v0.6b Hardened Candidate closing all 4 Astra release blockers -> second Astra gate audit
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

### Wave 3 — Ping-Pong Re-Verification *(IN PROGRESS on `feat/v0.5.1-hardening`)*
- **Reviewers Active:** 4× **Gemini Neon (`xhigh`)**, strictly read-only, unbounded across the entire repository + verifying every Wave-2 fix closed its root cause without introducing regressions.
- **Model Routing Policy:**
  - **Gemini Neon (`high`/`xhigh`):** All code reviews, systemic root-cause fixes, and engineering implementation.
  - **GPT-6.3 Astra (`high`):** Reserved strictly for ML pricing model audits, error forensics, and strategic modeling direction.
  - **Claude Opus 5.5 (`high`):** Reserved strictly for 2D/SVG graphics and UI/UX visual craft.
- **Target:** Repeat Wave 3 → Wave N until **0 `CRITICAL` / 0 `HIGH` / 0 `MEDIUM`** notable findings remain.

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
