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
│   ├── [DONE] Wave 1 Audit — 4 undirected full-repo reviewers
│   ├── [DONE] Wave 1 Systemic Fix Sweep (149/149 tests, 0 clippy warnings, 12/12 pricing gates)
│   ├── [IN PROGRESS] Wave 2 Ping-Pong Review on feat/v0.5.1-hardening (4× Gemini Neon xhigh)
│   └── [PENDING] Clean pass -> PR -> live desktop install -> tag & push v0.5.1
│
└── [Parallel R&D Track: v0.6 Pricing & Dataset]
    ├── [DONE] 4-paper SOTA ML benchmark (Metric-kNN, TabR, TabM, CQR-GBDT)
    ├── [DONE] Time-to-Sell survival & renewal-equilibrium benchmark (C-idx 0.717)
    ├── [DONE] Long-tail PoB ModItem.lua tier/roll/market-context ablation (-20.5% on 5+ Div)
    ├── [DONE] GPT-6.3 Astra forensic data audit & architecture blueprint
    ├── [DONE] Wave 1 friend packs merged -> 2,671 unique real PoE 2 items (25 categories)
    ├── [DONE] Wave 2 & Wave 3 targeted prompts prepared
    ├── [DONE] v0.5.2 5-improvement benchmarker (1,610 items: V4 1.2053, V6 -11.6% live retrieval)
    ├── [IN PROGRESS] Polite single-machine v3 price-ladder collector (1,850+ local items)
    ├── [IN PROGRESS] Wave 2 friend packs streaming into Drive (pack3 1.6 MB, pack4 1.4 MB)
    └── [IN PROGRESS] v0.6 Astra architecture prototype (Sparse Affix + FM + Consensus Gate, 2,671 items)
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

### Wave 2 — Ping-Pong Re-Verification *(IN PROGRESS on `feat/v0.5.1-hardening`)*
- **Reviewers Active:** 4× **Gemini Neon (`xhigh`)**, unbounded across the entire repository + explicitly auditing whether every Wave 1 root cause was closed cleanly without band-aids or new regressions.
- **Model Routing Policy:**
  - **Gemini Neon (`high`/`xhigh`):** All code reviews, systemic root-cause fixes, and engineering implementation.
  - **GPT-6.3 Astra (`high`):** Reserved strictly for ML pricing model audits, error forensics, and strategic modeling direction.
  - **Claude Opus 5.5 (`high`):** Reserved strictly for 2D/SVG graphics and UI/UX visual craft.
- **Target:** Repeat Wave 2 → Wave N until **0 `CRITICAL` / 0 `HIGH` / 0 `MEDIUM`** notable findings remain.

---

## 5. Dataset & Pricing Model Tracker

| Milestone | Dataset Size | Categories | Held-Out Overall Log-MAE | `5+ Div` Tail Log-MAE | Mean / p95 Adv Shift | 2× Shock Track | Status |
|---|---:|---:|---:|---:|---:|---:|---|
| `v0.5.0` Rust (old parser) | 780 | 18 | 1.9124 | — | 14.24% mean | — | Shipped (`18558e6`) |
| `v0.5.1` Rust (Wave 1 retrained) | **2,671** | **25** | 1.4810 *(tune-only 25-cat)* | — | 5.22% mean | 99% live / 100% div | Wave 1 committed (`7.67 KB`) |
| `tail_bench` M3 (`<7 KB`) | 1,290 | 22 | 1.2067 | 1.5860 | 2.58% mean | — | Completed R&D |
| Astra Sparse Blend `G` | 1,650 | 22 | 1.2984 *(5-split)* | 1.6965 *(5-split)* | Cartel p95 55% | 26.5% *(gate fail)* | Shadow reference |
| `v0.5.2` `V4` / `V6` Tier-Aware | 1,610 | 22 | **1.2053** *(V6 1.238)* | **1.468** *(V6 1.424)* | **1.76% mean** | **100.4% tight** | Completed (`9.71 KB` + `48 KB` gz tiers) |
| `v0.6` Sparse+FM+Consensus | **2,671** | **25** | *running…* | *running…* | *running…* | Target `>= 75%` | Running (`ddc945e1`) |

*Dataset packs merged so far:* `local_expanded` (1,650) + Wave 1 `pack1_weapons` (+496) + `pack2_caster_armour` (+525) = **2,671 unique items**. Wave 2 (~1,100 items) & Wave 3 (~1,100 items + 24h longitudinal) prompts ready.
