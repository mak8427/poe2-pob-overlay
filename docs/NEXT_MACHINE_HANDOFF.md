# Next-Machine (CachyOS) Handoff & Resume Guide

> **Created:** `2026-12-23 01:00 CET` · **Branch:** `feat/v0.5.1-hardening` · **Base Release:** `v0.5.0` (`18558e6`)
> Everything needed to resume seamlessly on a quiet desktop machine (CachyOS) with **zero lost context, zero lost scripts, and zero lost datasets**.

---

## 0. Portable Files & Setup on the New Machine

1. **Git repo (all production Rust/Lua/JS/GTK4 code & docs):**
   ```bash
   git clone https://github.com/mak8427/poe2-pob-overlay.git
   cd poe2-pob-overlay
   git checkout feat/v0.5.1-hardening
   git pull origin feat/v0.5.1-hardening
   ```
2. **Google Drive portable ML Lab & Dataset Bundle** (mounted at `<DRIVE>/poe2_datasets/`):
   - `<DRIVE>/poe2_datasets/NEXT_PROMPTS.md` & `STATUS.json` — live 8-hour overnight mission board (Track A + Track B running from 2 friends' machines toward `~16,000–18,000+` items!).
   - `<DRIVE>/poe2_datasets/_ml_lab_bundle/` — complete portable snapshot of all scratch R&D work from the previous machine (100% SHA-256 hashed sellers, zero raw account names):
     * `market_benchmark_merged.json` (`7,107` unique items across 25/25 categories, `6,771` canonical 12-char hashed sellers, `1,336` native `requirements`, `56` `bucket_totals` records).
     * `v06b_hardened/` — `run_v06b_benchmark.py`, `canonical_parser_v06b.py`, `models_v06b.py`, `export_v06b.py`, `v06b_report.md`, `v06b_compact_export.json` (`18.2 KB`), `v06b_results.json`.
     * `filter_optimizer/` — `run_filter_benchmark.py`, `item_featurizer.py`, `trade_simulator.py`, `policies.py`, `filter_optimizer.rs` (`0.204 ms` p99, `100%` parity), `filter_optimizer_model.json` (`14.0 KB`), `filter_benchmark_report.md`.
     * `build_archetypes/` — `poe2_archetypes.json` (`35` PoE 2 v1.0 builds, `27/27` ascendancies, `99.83%` live `poe.ninja` share, `57.3 KB`), `archetypes.rs` (`9/9` tests, `0` Clippy warnings), `INTEGRATION_PLAN.md`, `atlas_sources_report.md`.
     * `scaling_laws/` — `results_scaling.json` & `scaling_and_variance_dashboard.html`.
     * `astra_v06_audit/` — `v06_audit_report.md` (GPT-6.3 Astra's first independent `v0.6a` audit report).
     * `longitudinal_sold_t0_t1.json` + `<DRIVE>/poe2_datasets/poe2_dataset_pack7_longitudinal_24h.json` (real longitudinal disappearance/repricing ground truth).
3. **Python ML venv (create once on CachyOS if running ML benchmarks):**
   ```bash
   python3 -m venv ~/.cache/poe2-ml-venv
   ~/.cache/poe2-ml-venv/bin/pip install numpy scipy scikit-learn lightgbm xgboost torch --index-url https://download.pytorch.org/whl/cpu
   ```

---

## 1. Strict Model Routing & Engineering Rules (User Mandate)

- **Gemini Neon (`high` / `xhigh`):** ALL code reviews, systemic root-cause fixes, tests, and implementation.
- **GPT-6.3 Astra (`high`):** STRICTLY ML pricing model audits, error forensics, and strategic modeling direction (NEVER for Rust/UI/Lua code reviews).
- **Claude Opus 5.5 (`high`):** STRICTLY 2D/SVG assets and UI/UX visual craft (only if UI polish is requested).
- **No Band-Aid Patches:** Every fix closes the root cause (parser/type/invariant boundary) with targeted regression tests.
- **Always push verified commits to GitHub** and keep `docs/PROJECT_STATUS.md` updated.
- **Compliance & Privacy:** Never bypass CAPTCHAs, Cloudflare, or GGG API rate limits; never commit copyrighted GGG art/CSS, OAuth tokens/secrets, personal home paths, or unhashed account names; no GenAI HUD images.

---

## 2. Track A — Finish & Ship `v0.5.1` (Only 3 Tiny Surgical Fixes Left!)

`feat/v0.5.1-hardening` @ `5c277a1` already passes `cargo clippy --all-targets -- -D warnings` (0 warnings), `cargo test --frozen` (`215/215` across 3 parallel runs), `validate_pricing.py --rust-bin` (`12/12`), and `test_e2e.py` (`7/7`, p50 `3.7 ms`).

Wave-5 Reviewer #4 returned **`VERDICT: PASS` (`0/0/0/0`)**. Reviewers #1 and #3 surfaced **only 3 small surgical fixes** remaining before shipping `v0.5.1`:

1. **[HIGH] Unchecked UTF-8 byte-index slicing (panics under `panic = "abort"`):**
   - `src/price/estimator.rs:2698-2701` (`clean_mod_line`): `s[s.len() - tag.len()..]` panics on multi-byte UTF-8 (reproduced live on `"Erhöhte Rüstung"`!).
   - `src/price/trade_api.rs:111-112` (`strip_local_suffix`): `trimmed[trimmed.len() - 7..]`.
   - `src/guide.rs:161, 169, 171, 203, 289, 449, 451` (`resolve_and_validate_redirect`, `http_get_with`, `parse_allowed_url`): `url[..8]`, `loc[..7]`, `loc[..8]`, etc.
   - **Fix:** Replace all raw byte slices with `.get(..n)` / `.get(len - n..)` (or `strip_ascii_prefix_ci` / `strip_ascii_suffix_ci` helpers) + add multi-byte UTF-8 regression tests for all 3 modules!
2. **[MEDIUM] `PriceDraft.filters_edited` resets on re-hydration (`src/ui/tabs.rs:2478`):**
   - `build_price_body` reconstructs `PriceDraft` with hardcoded `filters_edited: false` after `show_price_update` clears the draft — silently dropping user custom filters on `Retry` (after 429/error) or option toggle (`Instant Only` / `Same Base` / `Corrupted`).
   - **Fix:** Initialize `filters_edited: p.options.custom_filters.is_some()` + add regression test!
3. **[MEDIUM] Non-equipment wildcard Trade2 fallback (`src/price/mod.rs:480-528`, `src/price/trade_api.rs:1449-1524`):**
   - CLI `poe2-pob-overlay price` / RPC `"price"` on carved Skill Gems, Djinn Baryas, Inscribed Ultimatums, or unmapped non-equipment items missing from `poe.ninja` fall through to `build_trade_query` with empty `category` & no `name`/`type` + `rarity: "nonunique"`, firing a server-wide wildcard search!
   - **Fix:** Guard `price_item_live` / `fetch_live_comps` so non-equipment/unmapped items either return a clean `ok: false` error or exact `query.type` lookup (never a nameless wildcard search!) + add regression test!
4. *(Optional tiny LOW polish while touching those files)*: `src/price/wealth.rs:638` match `"Block Chance:"` case-insensitively, and recognize `Rarity: Relic` alongside `Unique` in `economy.rs` / `trade_api.rs`.

**Ship Checklist once those 3 fixes land:**
- `cargo clippy --all-targets -- -D warnings && cargo test --frozen` (0 warnings, 100% pass)
- `python3 tests/validate_pricing.py --rust-bin target/debug/poe2-pob-overlay` (12/12 pass)
- Quick final Neon verification wave confirming `VERDICT: PASS` (0 CRIT / 0 HIGH / 0 MED)
- Clean audit (`git status`, zero secrets/personal paths/copyrighted GGG files)
- Open & merge PR `feat/v0.5.1-hardening -> main`, tag **`v0.5.1`**, push `origin main --tags`, update `packaging/PKGBUILD` sha256 if needed!

---

## 3. Track B — Land `feat/build-archetype-combos` Branch

Once `v0.5.1` is tagged on `main`, cut branch **`feat/build-archetype-combos`** from `main` and integrate the already-tested prototype from `<DRIVE>/poe2_datasets/_ml_lab_bundle/build_archetypes/`:
- `assets/builds/poe2_archetypes.json` (`57.3 KB`, `35` PoE 2 v1.0 builds across `27/27` ascendancies, `99.83%` live `poe.ninja` share, verified against PoB 2 1.0 `Gems.lua`/`Uniques`/`tree.json`).
- `src/pob/archetypes.rs` (`archetypes.rs` already passed `9/9` tests and `0` Clippy warnings!) — auto-detects player archetype, active/partial/missing skill combos, Weapon Set 1 Clear vs Set 2 Boss optimization tips, AND hovered item cross-build demand (`"Wanted by: Master at Arms (23%), Deadeye LA (6%)"` + 6 clipboard-safe pricing features).
- Follow `INTEGRATION_PLAN.md` cleanly, run a Neon review pass, and push `origin/feat/build-archetype-combos`!

---

## 4. Track C — Overnight Dataset Merge (`7,107 → ~16k–18k+`), `v0.6b` (`19/19` → GPT-6.3 Astra Gate Audit) & `F4` Auto-Filter

1. **Merge Overnight Drive Packs:**
   Check `<DRIVE>/poe2_datasets/` for completed/grown `poe2_dataset_overnight_A_tail_and_2affix.json`, `poe2_dataset_overnight_B_natural_and_census.json`, `poe2_dataset_overnight_B_longitudinal_8h.json`, `poe2_dataset_pack10_*.json`, and `poe2_dataset_pack11_*.json`. Merge atomically (canonical 12-char SHA-256 `acct[:12].lower()`, 0 raw names, reconcile bare `"weapon"` via PoB 2 `Data/Bases/*.lua`).
2. **Close Gate #19 in `v0.6b_moe` (`18/19 → 19/19` ALL GREEN):**
   - At `N = 5,771`, `v06b_moe` (`18.19 KB`, `0.0050%` quant error, `4.39/5.09 ms` warm latency) already passed **18/19 Astra gates**:
     * Overall Log-MAE **`1.4707`** vs compiled Rust `v0.5.1` `1.6091` (`-0.1384`), Covered MAE **`1.3808`**, `<20 Ex` `-0.327`, `≥50 Div` `-0.236`.
     * **0 / 1,731** false high support AND **0 / 1,731** emitted `>2×` blowups on every 8/10 & 10/14 online/stale cartel, floor10, stale, and anonymous control book!
     * Genuine 2× up / 0.5× down shock tracking **`81.9% / 81.8%`**, 2× Divine equivariance `5.3e-15`, frozen-quantized CQR **`50.0% / 79.6%`**, `0/5771` API-strip & clipboard round-trip drift, `0/5771` zero-feature blind spots!
   - Only missed Gate #19 (`1–5 Div`: `1.427` vs Rust `1.400`) because full `ipw_alpha = 1.0` shifted bias to `-0.169` (unweighted hit `1.332`!).
   - **Fix:** Sweep tempered IPW exponent `ipw_alpha ∈ {0.0, 0.25, 0.40, 0.55, 0.70, 1.0}` strictly inside inner val folds + consume native Wave-4/Overnight `requirements` & `bucket_totals` on the full merged `7,107+` / `16k+` dataset!
3. **Submit `19/19`-passing `v0.6b_moe` to `GPT-6.3 Astra (high)` for the Second Independent Release-Gate Audit (`PROMOTE` vs `HOLD`):**
   - If Astra returns **`PROMOTE`**, cut branch **`feat/v0.6-sparse-affix-pricing`** from `main`, port BOTH **`v0.6b_moe` (`< 20 KB`)** AND **`F4` Learned Auto-Filter Optimizer (`14.0 KB`, `0.204 ms` p99, `96.2%` 1-shot, `-0.327` Pure-Book MAE, `0.42%` junk mods)** cleanly into pure Rust with a Neon ping-pong review pass!

---

## 5. Track D — `v0.7` Clearing-Price & SOTA R&D Lab (Paused From Laptop, Ready for Quiet CachyOS!)

Run these **3 parallel leak-free R&D subagents** (5-split canonical 12-char seller-grouped CV, isolated `scratch/exp_*` folders) once the overnight `16k–18k` dataset + Track B's 8-hour longitudinal survival/repricing data are merged:

1. **Experiment 1 — Econometric Clearing-Price, Seller Random Effects & Age-Censored (Tobit) Loss:**
   - **Nuisance-Variable Partialling Out:** Fit `y_ask = f_item(x) + β_age*ln(1+age_h) + β_inperson*I(!instant) + β_offline*I(!online) + β_afk*I(afk) + β_round*I(round_div)` on Train only; zero out nuisance terms at test time (`+0 B`, `+0 ms`!).
   - **Seller Random Effects (`u_seller ~ N(0, σ_u²)`) + Dump-Tab Indicator** on repeat hashed sellers (`u_seller = 0` for unseen test sellers).
   - **Asymmetric Age-Censored (Tobit) Loss** calibrated on `pack7` + Track B's 300-item `T0..T5` disappeared/repriced cohort (stale unsold asks act as soft upper bounds `P_clearing <= P_ask`!).
   - **Live Comp-Book Seller Credibility Weighting** (preserving 0/N cartel immunity!).
2. **Experiment 2 — PoE 2 Physics-Valid Augmentation & Roll-Tier Features:**
   - **Q20 + Optimal Rune Potential Canonicalization** for uncorrupted weapons/armour (`pDPS_pot`, `armour_pot`, `es_pot`, `ev_pot`, `craft_gap`).
   - **Within-Tier Roll Percentile (`roll_pct ∈ [0,1]` from PoB 2 `Data/ModItem.lua`)** + `t1_count`, `t1_prefix_count`, `t1_suffix_count`, `fractured_is_t1`, `co_occurring_t1_pair`, `is_high_ilvl_open_base`.
   - **Elemental & Attribute Symmetry Data Augmentation** (`Fire ↔ Cold ↔ Lightning` rotations strictly inside Train with tuned weight `w ∈ {0.10, 0.20, 0.35}`).
   - **Economic Monotonicity Constraints** (`β >= 0` on strictly beneficial core stats & `1/Tier` via bounded L-BFGS-B; track pairwise dominance violation rate).
3. **Experiment 3 — SOTA Tabular & Retrieval Architectures (`N = 7k → 18k`):**
   - **Rank-4 / Rank-8 Factorization Machine (`FM-8`) + Soft Residual MoE** (expected decisive win past `N > 8k`!).
   - **TabR-Lite:** Compact `< 20 KB` learned 16-d metric projection `E(x)` + attention-weighted residual retrieval over same-category context/live comps!
   - **TabM-Mini:** 8-member PyTorch BatchEnsemble MLP with PLR embeddings + multi-head Huber/Quantile loss + native epistemic uncertainty for abstention/CQR!
   - **Boosted Tree + Sparse-Affix OOF Residual Ceiling** (measuring % of ceiling captured by `< 25 KB` pure-Rust models!).

---

## 6. Paste-Ready Kickoff Prompt for the New CachyOS Thread

> Read `docs/PROJECT_STATUS.md` and `docs/NEXT_MACHINE_HANDOFF.md` in `poe2-pob-overlay` (branch `feat/v0.5.1-hardening`) and inspect my Google Drive folder `poe2_datasets/` (including `_ml_lab_bundle/` and any completed overnight Track A / Track B JSON packs).
> Strictly obey the Model Routing policy (Gemini Neon high/xhigh for code/reviews/fixes, GPT-6.3 Astra high strictly for ML model audits, Claude Opus 5.5 high strictly for 2D/UI craft).
> Please continue autonomously in parallel:
> 1. Fix the 3 tiny Wave-5 findings (UTF-8 byte slicing, `PriceDraft.filters_edited` re-hydration, non-equipment wildcard guard), verify all tests/gates, run final Neon verification, and ship `v0.5.1` (`PR -> main -> tag v0.5.1`).
> 2. Merge all newly landed overnight Drive packs (`Track A` + `Track B` + `pack10`/`pack11`) with canonical 12-char hashed sellers, retrain `v0.6b_moe` with tempered IPW to hit `19/19` PASS, retrain `F4` Auto-Filter Optimizer, and run the **GPT-6.3 Astra (`high`)** independent release-gate audit.
> 3. Run the 3 parallel `v0.7` R&D experiments (Econometric Clearing-Price/Seller Effects, PoE 2 Physics Augmentation, and SOTA FM-8/TabR-Lite/TabM Architectures) in isolated scratch dirs and chart the scaling-law & model progression!
