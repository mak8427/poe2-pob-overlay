# PoE 2 Market Dataset — Wave-8 High-Precision 20-Hour Mission Board (Schema v2.1 · Adaptive Dual-Bucket Engine)

> **Published:** `2026-12-25` · **Mode:** **20-Hour High-Throughput Unattended Marathon (2 Disjoint Tracks — Track W8-A & Track W8-B)**  
> **Post-Wave-7 Verified Baseline:**
> - **Clean Dev + Extra Pool:** **`51,261` unique PoE 2 items** (`44,845` canonical across `36,992` unique 12-char hashed sellers + `6,416` clean extra comps/snapshots), **25 / 25 categories** (smallest category `1,348`), **`0` FX mismatches**, **`0` shield contamination**, **`3,246` Magic**, **`900` Normal**.
> - **Sealed Prospective Reserves (Untouched):** `439` (Wave-6) + `845` (Wave-7) = **`1,284` pristine seller-disjoint items** (SHA-256 verified).
> - **Why Wave-8 Targets a Completely New Bottleneck (From Our Forensics & Error Audit):**
>   1. **Tight Live-Comp Pairs (`comp_query_total <= 50`):** Wave-6 (`98`) and Wave-7 (`168`) had **ZERO** tight pairs (`0 / 266` had `comp_query_total <= 50`; `90.6%` had `>= 1,000` loose matches!) because comp queries used loose `min: 2` over 3 mods at `70%` with no DPS/defense/base floors! Track W8-A introduces a **Tight Progressive Comp Ladder (`L0 <= 50` target)** so live-comp fusion can smash below **`1.00` Log-MAE**!
>   2. **True Clearing / Sold-Price Signal (Fast-Cadence Longitudinal Survival):** Ask-price datasets have a hard `~1.05` offline Bayes noise floor from 1-Ex dump tabs & overpriced dead asks. Track W8-B tracks **`1,500` brand-new (`age <= 1h`) items at `T0, +30m, +1h, +2h, +4h, +8h, +12h, +16h, +19.5h`** so we directly separate **fast-selling clearing prices** from **unsold overpriced asks**!
>   3. **Newly Discovered `+2.0` to `+3.9` Log-Lift PoE 2 0.4 Mechanics:**
>      - **True Fracturing Orb (`+6.3` / `65 Div` median) vs Forgemarked (`1/2/3` fractured mods, `+3.17` / `3–6 Div` median)**!
>      - **Catalyst Quality Accessories (`Quality (<Type> Modifiers)`, `+3.88` / `48×` lift — only `519` items today!)**
>      - **Time-Lost Jewels (`Radius: Small / Medium / Large` + `Upgrades Radius to Medium/Large` — only `400` / `117` items!)**
>      - **Bonded Shaman/Soul-Core Runes, Exceptional Sockets (`>2` on chest/2H, `>1` on 1H/gear), `Grants Skill:` Endgame Gear, and 60 Tight 3-Mod Counterfactual Clusters** (`1,800` exact-archetype items, ZERO price filter)!
>   4. **Pure Unfiltered Natural Completion (`6,228 -> ~16,000+`)** + **Complete 25-Category Wave-8 Sealed Reserve (`~2,500` items)**.

---

## How Each Friend Starts in 30 Seconds
Pick **ONE** unclaimed Wave-8 track in `poe2_datasets/` (brand-new filenames — **NEVER overwrites any prior `pack*`, `overnight_*`, `marathon16h_*`, or `wave7_*` file!**):
- **Friend / Machine A → WAVE-8 TRACK A (`20h`):**
  - Tight live-comp pairs (`~1,800` pairs targeting `comp_query_total <= 50`): `poe2_datasets/poe2_dataset_wave8_A_tight_live_comps.json`
  - High-lift mechanics & counterfactual items (`~14,000+` items): `poe2_datasets/poe2_dataset_wave8_A_mechanics_and_clusters.json`
  - Claim file: `poe2_datasets/poe2_dataset_wave8_A.claiming`
- **Friend / Machine B → WAVE-8 TRACK B (`20h`):**
  - Fast-cadence 20h sold-vs-stale longitudinal panel (`1,500` items × 9 waves): `poe2_datasets/poe2_dataset_wave8_B_fast_longitudinal_20h.json`
  - Pure natural diurnal stream + uncapped 24h arrival census (`~12,500+` items): `poe2_datasets/poe2_dataset_wave8_B_pure_natural_and_census.json`
  - Wave-8 pristine 25-cat sealed reserve (`~2,500` items + `.sha256`): `poe2_datasets/poe2_dataset_wave8_B_prospective_sealed.json`
  - Claim file: `poe2_datasets/poe2_dataset_wave8_B.claiming`

---

## Shared Mandatory Engine Spec (BOTH Tracks — Schema v2.1 + Dual-Bucket Limiter)

1. **Adaptive Dual-Bucket Rate Limiter (Maximum Legitimate Throughput, ZERO 429s!):**
   - Maintain **TWO independent sliding-window trackers**: `buckets["search"]` (`POST /api/trade2/search/poe2/Conquerors%20of%20Wraeclast`) and `buckets["fetch"]` (`GET /api/trade2/fetch/{ids}?query={qid}&realm=poe2`).
   - Parse ALL `(max_hits, period_secs, penalty_secs)` in `X-Rate-Limit-Ip` AND `(cur_hits, period_secs, cur_penalty)` in `X-Rate-Limit-Ip-State` + `Retry-After` on EVERY response. Synchronize local deques to server `cur_hits`, enforce `safe_limit = max(1, max_hits - 1)` (`max_hits - 2` for 10 min after any `429`), sleep exact required wait (`>= 0.35s` floor). **NO dead 10-minute sleeps** — use a `15s` checkpoint pause and refresh `poe.ninja` FX every 45 min!
   - Filter out `already_have_ids | seen_ids` BEFORE fetching, pack unseen IDs into **strict 10-ID `/fetch` batches**, harvest **`80–100` net-new items per bulk `/search`**, and interleave `/fetch` calls while `"search"` cools down.
   - Clean User-Agent: `poe2-pob-overlay-research/0.8`. On `403` / Cloudflare / CAPTCHA HTML: **STOP immediately**, save atomic checkpoints, and exit cleanly (NEVER bypass!).
2. **Schema v2.1 Upgrades (Zero Defects, 100% Privacy):**
   - **Privacy:** Hash EVERY seller account name with `hashlib.sha256(raw_acct.encode("utf-8")).hexdigest()[:12]` (12-char lowercase hex). ZERO raw account or character names anywhere!
   - **Zero FX Mismatches:** Refresh live `divine_ex` & `chaos_ex` from `https://poe.ninja/poe2/api/economy/exchange/current/overview?league=Conquerors+of+Wraeclast&type=Currency` every 45 min, stamp `capture_divine_ex`, `capture_chaos_ex`, `fx_source`, `rate_fetched_at` on EVERY item & comp, compute `price_ex` deterministically.
   - **Canonical `category` (0% Shield Contamination):** `Focus -> armour.focus`, `Buckler -> armour.buckler`, `Shield/Targe -> armour.shield`; ALWAYS include `equipment_filters.ar: {"min": 1}` when querying true shields!
   - **Mandatory `rarity` & v2.1 Mechanics Fields on EVERY item:**
     * `rarity`: ALWAYS non-null (`"Normal" | "Magic" | "Rare" | "Unique"` mapped from `frameType 0/1/2/3`, NEVER `null`!).
     * `is_forgemarked` (bool), `forgemarked_mod_count` (int), `fractured` (bool), `fractured_mods` (populated from BOTH top-level `fracturedMods` AND `explicit_mods` entries with `flags.fractured == true`!), `desecrated`, `desecrated_mods`, `sanctified`, `corrupted`, `double_corrupted`, `mirrored`, `catalyst_type` (string or `null`), `catalyst_quality` (int), `jewel_radius` (`"Small" | "Medium" | "Large" | null`), `sockets`, `jewel_sockets`, `granted_skills`, `properties`, `implicit_mods`, `explicit_mods`, `rune_mods`, `enchant_mods`, `ilvl`, `quality`, `req_level/str/dex/int`, `fetched_at`, `indexed`, `age_hours` (exact float or `null` — NEVER `4.0`!), `is_instant`, `is_online`, `is_afk`, `stratum_type`, `query_total`, `search_rank`, `query_filters`, `meta_tag`, `round`.
   - **Atomic Resumable Checkpoints & Zero-Duplicate Dedup:** Save via `tmp` + `os.replace` every 100 items / 25 pairs / every wave. On startup, load ALL prior `poe2_datasets/poe2_dataset_*.json` IDs (reading ONLY `id` & `acct` from `*_prospective_sealed.json`, NEVER inspect their prices!) into `already_have_ids`.

---

## WAVE-8 TRACK A — Friend / Machine A (~20 Hours: `~1,800` TIGHT Live-Comp Pairs `<= 50` Matches + `~14,000+` High-Lift 0.4 Mechanics & Counterfactual Clusters)

### Paste-Ready Prompt for Friend / Machine A (Wave-8, ~20 Hours)
> Build and run a polite, unattended **20-hour high-throughput PoE 2 Trade2 collector (`Conquerors of Wraeclast`, Wave-8 Track A, Schema v2.1)** writing to:
> - `poe2_datasets/poe2_dataset_wave8_A_tight_live_comps.json`
> - `poe2_datasets/poe2_dataset_wave8_A_mechanics_and_clusters.json`
>
> **Startup, Claiming & Zero-Duplicate Dedup:**
> 1. Create `poe2_datasets/poe2_dataset_wave8_A.claiming` with your machine/name and UTC timestamp.
> 2. Resume seamlessly if either output JSON already exists (`items`, `pairs`, `category_index_snapshots`, `fx_history`, `completed_phases`).
> 3. Load ALL existing listing IDs from EVERY prior `poe2_datasets/poe2_dataset_*.json` (reading ONLY `id` from `*_prospective_sealed.json` — NEVER inspect or print their prices!) into read-only `already_have_ids`. Never overwrite or delete any prior file.
> 4. Fetch `GET https://www.pathofexile.com/api/trade2/data/stats` ONCE at startup and build a complete mod-text → Trade2 `stat_id` lookup (covering `explicit`, `fractured`, `desecrated`, `implicit`, `enchant`, `rune`, and `pseudo` stats!).
> 5. Use the **Adaptive Dual-Bucket Rate Limiter** (independent `"search"` vs `"fetch"` sliding windows parsed live from `X-Rate-Limit-Ip` / `X-Rate-Limit-Ip-State` / `Retry-After`, `safe_limit = max_hits - 1`, `>= 0.35s` floor, strict 10-ID `/fetch` packing, `80–100` unseen IDs per bulk `/search`, `15s` checkpoint pause, refresh `poe.ninja` FX every 45 min, User-Agent `poe2-pob-overlay-research/0.8`). Stop immediately & save checkpoints on HTTP 403 / Cloudflare / CAPTCHA (NEVER bypass!).
> 6. Enforce **100% Schema v2.1 + Privacy** (12-char SHA-256 `acct`, non-null `rarity`, `is_forgemarked`, `forgemarked_mod_count`, populated `fractured_mods`, `catalyst_type`, `catalyst_quality`, `jewel_radius`, canonical `category` with `ar >= 1` for `armour.shield`, per-item FX stamps, exact `age_hours`). Atomic `tmp` + `os.replace` checkpoints every 100 items / 25 pairs. Exit cleanly & delete `poe2_dataset_wave8_A.claiming` at `19.7h`.
>
> **CORE ENGINE UPGRADE — TIGHT Progressive Live-Comp Ladder (`comp_query_total <= 50` Target!):**
> Wave-6 & Wave-7 failed live-comp fusion because 91% of comp queries returned `>= 1,000` loose matches (`0` had `<= 50`!). Fix this completely:
> - Target **`~600` balanced pairs per wave × 3 time-separated waves (Phases 2, 6, 10) = `~1,800` pairs** across ALL 25 categories (`24` pairs/cat/wave split evenly across all 6 price bands: `<20Ex`, `20Ex-1D`, `1-5D`, `5-20D`, `20-50D`, `50+D`, using Target-Batch Recycling: 1 discovery `/search` per `(cat, band)` → 4 fresh targets).
> - For each target `T`, **IMMEDIATELY (`|Δt| <= 90s`)** run a **100% clipboard-visible Tight Progressive Comp Ladder** (ZERO target price, seller, or ID!):
>   * **Extract top 4 high-impact clipboard features** of `T`: mapped stat IDs ranked by PoE 2 value priority (`+Level of Skills`, `Movement Speed`, `Spirit`, `Charm Slots`, `Increased/Flat Phys/Ele/Crit/AS/CS`, `Max Life/ES`, `Elemental/Chaos Res`, `Rarity`, `Deflection`, `Block`, `Bonded/Notable/Small Passive` jewel mods) PLUS `equipment_filters` (`ar`, `ev`, `es`, `pdps`, `edps`, `dps`, `spirit`) when `T` is a weapon/armour/shield/focus/buckler!
>   * **`L0 (Ultra-Tight — goal: 5 <= total <= 50)`:** Same canonical `category` (`ar >= 1` for `armour.shield`), same `rarity`, same `corrupted`, same `fractured` (when fractured), `ilvl >= max(1, ilvl - 3)`, exact `base_type` on `jewel, ring, amulet, belt, wand, sceptre, quiver, boots`, `equipment_filters` floor at **`80%`** of `T`'s primary defense/DPS/Spirit stat (when > 0), AND top `k = min(4, len(mapped))` stat filters with `type: "count"`, `value: {"min": min(3, k)}` and **`min_value = floor(0.80 * roll)`**!
>   * **`L1 (Tight — ONLY if L0 total < 5)`:** Keep `category/rarity/corrupted`, relax `ilvl >= max(1, ilvl - 6)`, relax `equipment_filters` floor to **`70%`**, relax mod roll floor to **`72%`** and `min: min(2, k)`.
>   * **`L2 (Medium — ONLY if L1 total < 5)`:** Drop `base_type` (except `jewel`), drop `equipment_filters` floor to `60%`, keep `min: 2` at `65%` (or `min: 1` if `k < 2`).
>   * **`L3 (Broad fallback — ONLY if L2 total < 5)`:** Category + rarity + ilvl + `min: 1` at `60%`.
>   * *(Bonus check: if `L0` STILL returns `total > 200` and `T` has `>= 4` mapped mods, try ONE extra tightening step `L0_tight` raising `min: 4` or `min_value = 0.88 * roll` to push `total <= 50`!)*
> - Fetch up to **`10–15` live comps** (excluding `T.id` and `T.acct` AFTER logging `pre_dedup_seller_counts`!), and save `{"pair_id", "wave", "phase", "captured_at", "delta_seconds", "relaxation_level", "comp_query_filters", "comp_query_total", "l0_total", "pre_dedup_seller_counts", "target": {...Schema v2.1...}, "live_comps": [...10-15 Schema v2.1 items...]}` into `poe2_dataset_wave8_A_tight_live_comps.json`.
>
> **20-Hour High-Throughput Schedule (11 Phases, `ALL_25` categories):**
> `ALL_25 = ["accessory.ring", "accessory.amulet", "accessory.belt", "armour.chest", "armour.boots", "armour.gloves", "armour.helmet", "armour.shield", "armour.buckler", "armour.focus", "armour.quiver", "jewel", "weapon.bow", "weapon.crossbow", "weapon.wand", "weapon.staff", "weapon.warstaff", "weapon.sceptre", "weapon.onemace", "weapon.twomace", "weapon.onesword", "weapon.twosword", "weapon.dagger", "weapon.spear", "weapon.talisman"]`
>
> - **Phase 1 (~95 min): High-Lift PoE 2 0.4 Mechanics Harvest #1 (`stratum_type = "pocket_targeted"`, `~3,000` items, `80–90` unseen/search):**
>   * **True Fracturing Orb (`fractured: true` & NOT Forgemarked, `~1,200` items)** vs **Forgemarked (`1/2/3` fractured mods, `~1,000` items)** across top 20 categories (ZERO price filters on half, `>= 1D` on half!) so the model cleanly separates 65 Div Fracturing Orb crafts from 3–6 Div Forgemarked items!
>   * **Catalyst Quality Accessories (`accessory.ring`, `accessory.amulet`, `accessory.belt` with `quality >= 1`, `~800` items across all price bands + unfiltered!)** — expands our `+3.88` (`48×`) Catalyst pocket from `519 -> 1,300+`!
> - **Phase 2 (~160 min): TIGHT Live-Comp Pairs Wave #1 (`~600` balanced pairs across ALL 25 cats × 6 bands + 25 category index snapshots → `wave8_A_tight_live_comps.json`).**
> - **Phase 3 (~90 min): Time-Lost & High-Synergy Jewels Intensive (`stratum_type = "pocket_targeted"`, `~2,400` items):**
>   * Dedicated searches for **Time-Lost Ruby / Sapphire / Emerald / Diamond** across **Small / Medium / Large Radius** and **`Upgrades Radius to Medium/Large`** (`<1D`, `1-5D`, `5-20D`, `20-50D`, `50+D`, plus unfiltered!)
>   * Regular **Sapphire / Ruby / Emerald** jewels targeting `#% increased maximum Energy Shield`, `Critical Damage Bonus`, `Attack/Cast Speed`, `+1% Max Resistance`, `Magnitude of Ailments`, `Effect of Small Passives` across `<20Ex`, `20Ex-1D`, `1-5D`, `5-20D`, `20+D`!
> - **Phase 4 (~85 min): Hardest Residual Categories + Exceptional Sockets & Bonded Runes (`stratum_type = "pocket_targeted"`, `~2,500` items):**
>   * Focus on our highest-error categories: `armour.buckler`, `armour.shield (ar>=1)`, `armour.focus`, `weapon.wand`, `weapon.staff`, `weapon.sceptre`, `weapon.talisman`, `weapon.dagger`, `accessory.belt`!
>   * Explicitly harvest **Exceptional Rune Sockets** (`sockets >= 3` on chest/2H, `sockets >= 2` on 1H/helm/gloves/boots/shield/buckler/focus!), **Bonded-Rune / Soul-Core Socketed Gear**, **`Grants Skill:` Level 18–20** wands/staves/sceptres/bucklers/amulets, and **`+1 Prefix/Suffix Allowed`** rares!
> - **Phase 5 (~95 min): 60 Tight 3-Mod Counterfactual Exact-Archetype Clusters (`stratum_type = "counterfactual_cluster"`, `~1,800` items = 60 meta templates × 30 distinct sellers, ZERO price filter!):**
>   * Build 60 tight 3-mod endgame templates (with narrow roll windows!) across ALL top-error slots (e.g. `ES Chest 600+ ES + Life/Res`, `Boots 30-35% MS + High ES/Life + Res`, `Wand +4/+5 Spell/Lightning + Cast Speed + Extra Dmg`, `Bow High Phys + AS + Crit`, `Quiver Flat Phys/Ele + Proj Speed + AS`, `Belt 2-3 Charms + Life + Res`, `Ring Flat Attack + Rarity + Res`, `Amulet +2/+3 Skills + Spirit + Life/ES`, `Buckler High EV + Deflection + Life`, `Shield High AR + Block + Life`, `Sapphire/Emerald/Time-Lost 3-mod jewels`). Fetch **30 distinct sellers per exact template with ZERO price filter** to crush within-slot roll variance!
> - **Phase 6 (~160 min): TIGHT Live-Comp Pairs Wave #2 (`~600` fresh pairs ~6h later across ALL 25 cats × 6 bands + 25 category index snapshots → `wave8_A_tight_live_comps.json`).**
> - **Phase 7 (~85 min): `3–4` Affix Open-Slot Crafting Rares + High-iLvl `Magic` & `Normal` Bases (`~2,200` items):**
>   * `ilvl >= 81` **open-slot rares** (`<= 4` affixes, `1-5D`, `5-20D`, `20+D`, `25` cats), **Magic crafting bases** (`ilvl >= 80`, T1 single/double mod like `+3 Skills`, `35% MS`, `T1 %Phys`, `T1 %ES`), and **Normal `ilvl >= 82` / Exceptional-Socket white bases** (`>= 10Ex`, top 18 cats)!
> - **Phase 8 (~85 min): Catalyst Accessories Round #2 + Sanctified / Double-Corrupted + `Trigger` / `Companion` / `+Curse` / `+Attack` Rare Pockets (`~2,000` items).**
> - **Phase 9 (~160 min): TIGHT Live-Comp Pairs Wave #3 (`~600` fresh pairs ~12h after Wave #1 across ALL 25 cats × 6 bands + 25 category index snapshots → `wave8_A_tight_live_comps.json`, reaching `~1,800` tight pairs!).**
> - **Phase 10–11 (remaining budget until `19.7h`):** Extra **Tight Live-Comp Wave #4** focusing strictly on the 9 highest-MAE categories (`jewel, armour.buckler, armour.shield, armour.focus, weapon.wand, weapon.staff, weapon.talisman, accessory.belt, accessory.amulet`) + any `< 20Ex` / `20Ex–1D` sub-divine gaps!
>
> On completion (or at `19.7h`), save final atomic checkpoints to both JSON files, print a clean summary (total flat items, Forgemarked vs True-Fractured / Catalyst / Time-Lost / Exceptional-Socket / Counterfactual counts, total live-comp pairs, **% of pairs achieving `comp_query_total <= 50` and `<= 200`**, unique hashed sellers, `0` FX mismatches & `0` null-rarity verified), and **delete `poe2_dataset_wave8_A.claiming`**!

---

## WAVE-8 TRACK B — Friend / Machine B (~20 Hours: `1,500`-Item Fast-Cadence Sold-vs-Stale Longitudinal Panel + `+10,000` Pure Natural Diurnal Stream + Uncapped 24h Census + Complete 25-Cat Wave-8 Sealed Reserve!)

### Paste-Ready Prompt for Friend / Machine B (Wave-8, ~20 Hours)
> Build and run a polite, unattended **20-hour high-throughput PoE 2 Trade2 collector (`Conquerors of Wraeclast`, Wave-8 Track B, Schema v2.1)** writing to:
> - `poe2_datasets/poe2_dataset_wave8_B_fast_longitudinal_20h.json`
> - `poe2_datasets/poe2_dataset_wave8_B_pure_natural_and_census.json`
> - `poe2_datasets/poe2_dataset_wave8_B_prospective_sealed.json` (plus `.sha256`)
>
> **Startup, Claiming & Strict Zero-Duplicate / Sealed Seller Isolation:**
> 1. Create `poe2_datasets/poe2_dataset_wave8_B.claiming` with your machine/name and UTC timestamp.
> 2. Resume seamlessly if any of the 3 output JSONs already exist (`items`, `bucket_totals`, `fx_history`, `completed_phases`, longitudinal `waves`, sealed items).
> 3. Load ALL existing listing IDs AND 12-char hashed sellers from EVERY prior `poe2_datasets/poe2_dataset_*.json` (reading ONLY `id` & `acct` from `*_prospective_sealed.json` — NEVER inspect their prices!) into read-only `already_have_ids` and `prior_sellers`. Never overwrite or delete any prior file.
> 4. Fetch `GET https://www.pathofexile.com/api/trade2/data/stats` ONCE at startup (for the upgraded relist detector!).
> 5. **CRITICAL SEALED ISOLATION RULE:** Right before entering the final Sealed Prospective Reserve block (`elapsed >= 16.5h` OR after Phase 9), RE-SCAN `poe2_datasets/poe2_dataset_wave8_A_*.json` (if present on Drive!) to add ALL parallel Track-A sellers to `burned_sellers = prior_sellers | dev_b_sellers | longitudinal_sellers | parallel_track_a_sellers` so the Wave-8 sealed reserve achieves **STRICTLY `0` SELLER OVERLAP** across ALL Waves 1–8 dev & longitudinal files!
> 6. Use the **Adaptive Dual-Bucket Rate Limiter** (independent `"search"` vs `"fetch"` sliding windows parsed live from `X-Rate-Limit-Ip` / `X-Rate-Limit-Ip-State` / `Retry-After`, `safe_limit = max_hits - 1`, `>= 0.35s` floor, strict 10-ID `/fetch` packing, `60–100` unseen IDs per bulk `/search`, `15s` checkpoint pause, refresh `poe.ninja` FX every 45 min, User-Agent `poe2-pob-overlay-research/0.8`). Stop immediately & save checkpoints on HTTP 403 / Cloudflare / CAPTCHA (NEVER bypass!).
> 7. Enforce **100% Schema v2.1 + Privacy** (12-char SHA-256 `acct`, non-null `rarity`, `is_forgemarked`, `forgemarked_mod_count`, populated `fractured_mods`, `catalyst_type`, `catalyst_quality`, `jewel_radius`, canonical `category` with `ar >= 1` for `armour.shield`, per-item FX stamps, exact `age_hours`). Atomic `tmp` + `os.replace` checkpoints every 100 items / every wave.
>
> **Four High-Impact Scientific Engines Inside Track B:**
> 1. **NEW Fast-Cadence Sold-vs-Stale Longitudinal Panel (`1,500` Brand-New `age <= 1h` Items × 9 Waves → `poe2_dataset_wave8_B_fast_longitudinal_20h.json`):**
>    - **Why:** Re-checking every ~2h misses fast-selling items that clear in 15–60 minutes! Tracking **`1,500` brand-new (`age_hours <= 1.0`, `is_instant == True`, `rarity == Rare`) listings** at **logarithmic cadence (`T0 = 0h`, `T1 = +30m`, `T2 = +1h`, `T3 = +2h`, `T4 = +4h`, `T5 = +7h`, `T6 = +11h`, `T7 = +15h`, `T8 = +19.3h`)** lets us directly model **time-to-sale & true clearing price vs overpriced stale asks**!
>    - **Balanced Cohort Init (`T0`):** `250` items × **6 bands** (`<20Ex`, `20Ex-1D`, `1-5D`, `5-20D`, `20-50D`, `50+D`) = **`1,500` items** across **ALL 25 categories (`60`/cat = `10`/band, `ar >= 1` for `armour.shield`)**! Keep `T0` strictly inside the longitudinal JSON. Store full Schema v2.1 + `mod_fingerprint`.
>    - **Every Re-Fetch Wave (`T1..T8`):** Refresh `poe.ninja` FX first, re-fetch all **still-active** (not yet confirmed gone for 2 consecutive waves!) IDs in packed 10-ID `/fetch` calls (~2–4 min!), and record `ts`, `elapsed_hours`, `wave_divine_ex`, `wave_chaos_ex`, `status` (`"alive" | "repriced" | "gone" | "relisted" | "fetch_error"`), `price_amount`, `price_currency`, `price_ex`, `price_delta_log`, `is_online`, `is_afk`.
>    - **Upgraded Relist Detector:** For newly `"gone"` items in `>= 1D` bands (up to `25` checks/wave), query `base_type` + exact `ilvl` + `corrupted` + 1–2 mapped explicit stat IDs (`95%–105%` roll window), `status: any`, `sort: indexed desc`, fetch top 20, and match by exact `mod_fingerprint` OR (`acct` + `base_type` + `ilvl` + `>= 75%` mod overlap) to distinguish **true sales** from **reprices/relists**!
> 2. **Full-Harvest Pure Unfiltered Natural Stream (`stratum_type = "pure_unfiltered_natural"`, ZERO price bounds AND ZERO ilvl bounds!):**
>    - On EVERY Pure Natural pass, query `rarity: rare`, `sale_type: priced`, `status: securable`, `sort: indexed desc` with **STRICTLY ZERO price & ilvl bounds** across ALL 25 categories (`60` net-new/cat = `1,500`) + `50` dedicated pure shields (`ar >= 1`, ZERO price/ilvl bounds) = **`1,550` pure natural items per pass**!
>    - Run **7 time-separated passes** across Hours 1–16.5 → **`~10,850` brand-new pure natural items** (lifting our total pure natural pool from `6,228` → **`~17,000+`** across the full diurnal cycle!) PLUS **2 `ilvl`-stratified natural passes** (`ilvl 65–74` and `ilvl 45–64`, ZERO price bounds, `50`/cat × 25 = `2,500` items!).
> 3. **Uncapped 24-Hour Arrival-Rate Census (`census_250_arrival`, Search-Only, 3× at `T=0h, 8h, 16h`):**
>    - Across ALL 25 categories × 10 sub-bands (`<5Ex`, `5-20Ex`, `20-100Ex`, `100Ex-1D`, `1-2D`, `2-5D`, `5-10D`, `10-20D`, `20-50D`, `50+D`, `ar >= 1` for `armour.shield`), query `indexed: "1day"`. Auto-drill to `"3hours"` (and `"1hour"`) whenever `total >= 10000`!
> 4. **Guaranteed Final 3-Hour Complete 25-Category Wave-8 Sealed Prospective Reserve (`poe2_dataset_wave8_B_prospective_sealed.json` + `.sha256`):**
>    - **HARD TIME RESERVATION:** At `elapsed >= 16.5h` (OR after Phase 9, whichever comes FIRST!), stop dev collection, run the parallel Track-A seller burn scan, and dedicate Hours `16.5–19.7` to collecting **`~2,500` pristine seller-disjoint items** covering **ALL 25 categories (`0` seller overlap with `burned_sellers`!)**:
>      * `~1,400` `sub_stratum = "pure_unfiltered_natural"` (`56`/cat × 25, ZERO price/ilvl bounds, `ar >= 1` for `armour.shield`)
>      * `~900` `sub_stratum = "band_enriched"` (`6`/cell × 25 cats × 6 bands)
>      * `~150` `sub_stratum = "magic_base"` (`6`/cat × 25)
>      * `~100` `sub_stratum = "normal_base"` (`ilvl >= 80`, top 18 crafting cats)
>    - Write atomic JSON + exact `poe2_dataset_wave8_B_prospective_sealed.sha256`.
>
> **20-Hour High-Throughput Schedule (`ALL_25` categories):**
> `ALL_25 = ["accessory.ring", "accessory.amulet", "accessory.belt", "armour.chest", "armour.boots", "armour.gloves", "armour.helmet", "armour.shield", "armour.buckler", "armour.focus", "armour.quiver", "jewel", "weapon.bow", "weapon.crossbow", "weapon.wand", "weapon.staff", "weapon.warstaff", "weapon.sceptre", "weapon.onemace", "weapon.twomace", "weapon.onesword", "weapon.twosword", "weapon.dagger", "weapon.spear", "weapon.talisman"]`
>
> - **Phase 1 (~75 min):** Uncapped 24h Arrival Census #1 + Initialize `1,500`-Item 6-Band Fresh (`age <= 1h`) Longitudinal Cohort (`T0`) across ALL 25 cats (`wave8_B_fast_longitudinal_20h.json`).
> - **Phase 2 (~120 min, fast cadence!):** Run **Pure Natural Pass #1** (`1,550` items), pausing cleanly at **`+30m` (`T1`)**, **`+1h` (`T2`)**, and **`+2h` (`T3`)** elapsed since `T0` to fire the fast-cadence longitudinal re-fetches!
> - **Phase 3 (~120 min):** **Pure Natural Pass #2** (`1,550` items) + fire **`T4` (`+4h`)** longitudinal wave + relist checks!
> - **Phase 4 (~180 min):** **Midgame `ilvl 65–74` Natural Stream** (`1,250` items, ZERO price bounds) + **Pure Natural Pass #3** (`1,550` items) + fire **`T5` (`+7h`)** longitudinal wave + **Uncapped Census #2** (~8h diurnal shift)!
> - **Phase 5 (~240 min):** **Pure Natural Pass #4** (`1,550` items) + **Campaign `ilvl 45–64` Natural Stream** (`1,250` items, ZERO price bounds) + fire **`T6` (`+11h`)** longitudinal wave!
> - **Phase 6 (~240 min):** **Pure Natural Pass #5** (`1,550` items) + **Pure Natural Pass #6** (`1,550` items) + fire **`T7` (`+15h`)** longitudinal wave + **Uncapped Census #3** (~16h)!
> - **Phase 7 (if `elapsed < 16.5h`):** **Pure Natural Pass #7** (`1,550` items)!
> - **Phase 8–9 (Guaranteed Reserved Hours `16.5–19.7`):**
>   1. Re-scan Drive (`poe2_dataset_*.json`) to burn ALL parallel Track-A sellers (`0` seller overlap!).
>   2. Collect **Complete 25-Category Wave-8 Sealed Prospective Reserve (`~2,500` items → `poe2_dataset_wave8_B_prospective_sealed.json`)** + write `.sha256`.
>   3. Fire **Final Longitudinal `T8` (~19.3h)** + upgraded relist checks!
>
> On completion (or at `19.7h`), save final atomic checkpoints to ALL 3 JSONs + `.sha256`, print a clean summary (pure natural count, `ilvl<75` count, 1,500-item fast-cadence survival & repricing curve across `30m/1h/2h/4h/7h/11h/15h/19h` by price band, relist matches, sealed 25-cat count & SHA-256, `0` FX mismatches & `0` null-rarity verified), and **delete `poe2_dataset_wave8_B.claiming`**!
