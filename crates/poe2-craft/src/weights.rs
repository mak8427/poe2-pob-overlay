//! Clean-room MIT PoE 2 1.0 modifier weight curves, 3-tier weight provenance,
//! and optional user override JSON loader.
//!
//! GGG keeps Path of Exile 2 modifier spawn weights strictly server-side, so
//! `Data/Mod*.lua` only ships binary `{0, 1}` eligibility flags. This module
//! NEVER claims "Exact Weights" for random roll odds — every probability carries
//! an explicit `WeightProvenance`:
//! - `Deterministic`: 100% exact game rules (Essence, Fracture, Annul, Whittling target).
//! - `CalibratedEst`: Clean-room relative rarity curves (±15% est.) or user overrides.
//! - `UnweightedRange`: Uncalibrated pool sweeping tier-decay `alpha in [0.15, 0.35, 0.55]`
//!   to report an honest `(low, high)` sensitivity range.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::CraftError;
use crate::data::{EligibleMod, ModPoolKind};
use poe2_core::text::clamp_prob;

/// Lower tier-decay sweep bound (flatter weights -> T1 mods relatively more common).
pub const ALPHA_LO: f64 = 0.15;
/// Midpoint tier-decay prior.
pub const ALPHA_MID: f64 = 0.35;
/// Upper tier-decay sweep bound (steeper decay -> T1 mods relatively rarer).
pub const ALPHA_HI: f64 = 0.55;

/// Explicit 3-tier uncertainty provenance for all crafting probabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum WeightProvenance {
    /// 100% exact by PoE 2 mechanics (Essences, Fracturing Orb, Annul, Whittling target).
    Deterministic,
    /// Relative PoE 2 rarity curves or user-supplied overrides (Est. ±15%).
    CalibratedEst,
    /// Uncalibrated pool — sweeps tier-decay `alpha in [0.15, 0.55]` to report a `(low, high)` range.
    #[default]
    UnweightedRange,
}

impl WeightProvenance {
    /// Short plain-English badge shown next to hit odds in the HUD.
    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Deterministic => "Exact",
            Self::CalibratedEst => "Est. (±15%)",
            Self::UnweightedRange => "Est. Range",
        }
    }

    /// Concise tooltip explaining where the probability came from.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Deterministic => {
                "Guaranteed by game rules. Does not depend on hidden spawn weights."
            }
            Self::CalibratedEst => {
                "Estimated from PoE 2 relative rarity tiers (roughly ±15%). GGG keeps exact spawn weights server-side."
            }
            Self::UnweightedRange => {
                "Estimated mod pool: shows low-to-high odds across tier rarity assumptions."
            }
        }
    }

    /// Combines two provenances conservatively (least-certain wins, except both Deterministic).
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::UnweightedRange, _) | (_, Self::UnweightedRange) => Self::UnweightedRange,
            (Self::CalibratedEst, _) | (_, Self::CalibratedEst) => Self::CalibratedEst,
            (Self::Deterministic, Self::Deterministic) => Self::Deterministic,
        }
    }
}

/// Probability estimate carrying midpoint, honest sensitivity bounds, and provenance tier.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProbabilityEstimate {
    pub mid: f64,
    pub low: f64,
    pub high: f64,
    pub provenance: WeightProvenance,
}

impl ProbabilityEstimate {
    pub fn deterministic(p: f64) -> Self {
        let clamped = clamp_prob(p);
        Self {
            mid: clamped,
            low: clamped,
            high: clamped,
            provenance: WeightProvenance::Deterministic,
        }
    }

    /// Formats the probability cleanly for the Craft HUD:
    /// - `Deterministic`: `"100%"`, `"25%"`, `"33.3%"`
    /// - `CalibratedEst`: `"31%"`, `"<1%"`
    /// - `UnweightedRange`: `"18%–33%"`
    pub fn format_label(self) -> String {
        match self.provenance {
            WeightProvenance::Deterministic => format_exact_pct(self.mid),
            WeightProvenance::CalibratedEst => format_est_pct(self.mid),
            WeightProvenance::UnweightedRange => {
                let lo = (self.low * 100.0).clamp(0.0, 100.0);
                let hi = (self.high * 100.0).clamp(0.0, 100.0);
                if hi < 0.5 && hi > 0.0 {
                    "<1%".to_string()
                } else {
                    let lo_r = lo.round() as u32;
                    let hi_r = hi.round() as u32;
                    if lo_r == hi_r {
                        format!("{lo_r}%")
                    } else {
                        format!("{lo_r}%–{hi_r}%")
                    }
                }
            }
        }
    }
}

fn format_exact_pct(p: f64) -> String {
    let pct = (p * 100.0).clamp(0.0, 100.0);
    if pct >= 99.95 {
        "100%".to_string()
    } else if pct <= 0.05 {
        "0%".to_string()
    } else if (pct - pct.round()).abs() <= 0.05 {
        format!("{:.0}%", pct.round())
    } else {
        format!("{pct:.1}%")
    }
}

fn format_est_pct(p: f64) -> String {
    let pct = (p * 100.0).clamp(0.0, 100.0);
    if pct >= 99.5 {
        "100%".to_string()
    } else if pct <= 0.01 {
        "0%".to_string()
    } else if pct < 1.0 {
        "<1%".to_string()
    } else {
        format!("{pct:.0}%")
    }
}

/// Parametric clean-room relative weight curve for a mod group family.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GroupWeightCurve {
    /// Relative weight at the lowest (most common) tier of this group.
    pub base_weight: f64,
    /// Per-tier rarity steepness as `tier_rank` approaches T1 (`1`).
    pub tier_decay: f64,
}

impl GroupWeightCurve {
    #[inline]
    pub fn weight_for_tier(self, tier_rank: u8, total_tiers: u8) -> f64 {
        let steps_from_bottom = total_tiers.saturating_sub(tier_rank.max(1)) as f64;
        let denom = 1.0 + self.tier_decay.max(0.0) * steps_from_bottom;
        (self.base_weight.max(1.0) / denom).max(1.0)
    }
}

/// Smooth uncalibrated tier-decay prior:
/// `w(alpha) = 1000.0 / (1.0 + alpha * (total_tiers - tier_rank))`.
#[inline]
pub fn tier_decay_prior(tier_rank: u8, total_tiers: u8, alpha: f64) -> f64 {
    let steps_from_bottom = total_tiers.saturating_sub(tier_rank.max(1)) as f64;
    let denom = 1.0 + alpha.max(0.0) * steps_from_bottom;
    (1000.0 / denom).max(1.0)
}

/// Optional JSON override file schema loaded from
/// `~/.config/poe2-pob-overlay/craft_weights_override.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeightOverrideFile {
    /// Exact overrides keyed by `"ModId|base_tag"` or `"ModId"` (wildcard base).
    pub exact: HashMap<String, f64>,
    /// Group curve overrides keyed by `"GroupOrFamily|base_bucket"` or `"GroupOrFamily"`.
    pub group_curves: HashMap<String, GroupWeightCurve>,
}

/// Clean-room MIT weight table with 3-step patch-resilient lookup cascade:
/// 1. Exact `(mod_id, base_tag)` or `(mod_id, "*")` override
/// 2. Calibrated `(group_or_family, tier_rank_from_top, base_bucket)` curve
/// 3. Smooth tier-decay prior `w(alpha) = 1000 / (1 + alpha * (total_tiers - tier_rank))`
#[derive(Debug, Clone)]
pub struct WeightTable {
    /// Outer key: `mod_id`, inner key: lowercase `base_bucket` or `"*"`.
    exact_overrides: HashMap<String, HashMap<String, f64>>,
    /// Outer key: lowercase `group_or_family`, inner key: lowercase `base_bucket` or `"any"`.
    calibrated_curves: HashMap<String, HashMap<String, GroupWeightCurve>>,
    has_group_overrides: bool,
    override_count: usize,
}

impl Default for WeightTable {
    fn default() -> Self {
        Self::builtin_clean_room()
    }
}

impl WeightTable {
    /// Builds the clean-room MIT PoE 2 1.0 relative rarity curve table.
    ///
    /// Reflects well-known PoE 2 1.0 rarity tiers (e.g. `+Skill Levels`, `35% MS`,
    /// `T1 Hybrid Phys`, `Additional Arrows`, and `Spirit` rarer than flat Res / Life /
    /// Stun Threshold) with zero copied third-party data.
    pub fn builtin_clean_room() -> Self {
        let mut curves: HashMap<String, HashMap<String, GroupWeightCurve>> = HashMap::new();
        let mut add = |family: &str, bucket: &str, base_weight: f64, tier_decay: f64| {
            curves
                .entry(family.to_ascii_lowercase())
                .or_default()
                .insert(
                    bucket.to_ascii_lowercase(),
                    GroupWeightCurve {
                        base_weight,
                        tier_decay,
                    },
                );
        };

        // --- Chase / Ultra-Rare families ---
        add("skill_levels", "any", 220.0, 0.55);
        add("skill_levels", "caster", 200.0, 0.58);
        add("skill_levels", "weapon", 220.0, 0.55);
        add("skill_levels", "amulet", 180.0, 0.60);
        add("additional_proj", "weapon", 150.0, 0.65);
        add("additional_proj", "any", 160.0, 0.60);
        add("hybrid_phys", "weapon", 340.0, 0.52);
        add("hybrid_phys", "any", 360.0, 0.50);
        add("movement_speed", "boots", 480.0, 0.48);
        add("movement_speed", "any", 480.0, 0.48);
        add("spirit", "any", 360.0, 0.45);
        add("spirit", "amulet", 320.0, 0.48);
        add("spirit", "armour", 340.0, 0.45);
        add("spirit", "caster", 380.0, 0.42);
        add("max_res", "shield", 220.0, 0.55);
        add("max_res", "any", 200.0, 0.55);
        add("rarity", "any", 420.0, 0.38);

        // --- Medium-Rare Offense & Defense families ---
        add("local_phys_pct", "weapon", 580.0, 0.45);
        add("local_phys_pct", "any", 600.0, 0.45);
        add("local_flat_dmg", "weapon", 760.0, 0.35);
        add("local_flat_dmg", "any", 760.0, 0.35);
        add("spell_dmg", "caster", 640.0, 0.40);
        add("spell_dmg", "any", 650.0, 0.40);
        add("crit", "any", 600.0, 0.40);
        add("crit", "weapon", 580.0, 0.42);
        add("crit", "caster", 580.0, 0.42);
        add("speed", "any", 660.0, 0.38);
        add("speed", "weapon", 640.0, 0.38);
        add("speed", "caster", 640.0, 0.38);
        add("weapon_ele_dmg", "any", 700.0, 0.35);
        add("flat_ele_attack", "any", 760.0, 0.34);
        add("chaos_res", "any", 540.0, 0.42);
        add("all_res", "any", 480.0, 0.44);
        add("all_attr", "any", 500.0, 0.42);
        add("armour_to_ele", "armour", 560.0, 0.38);
        add("armour_to_ele", "shield", 560.0, 0.38);
        add("armour_to_ele", "any", 560.0, 0.38);
        add("block", "shield", 620.0, 0.36);
        add("block", "any", 620.0, 0.36);
        add("minion", "any", 680.0, 0.34);
        add("cooldown", "any", 520.0, 0.40);
        add("penetration", "any", 520.0, 0.40);
        add("aoe", "any", 640.0, 0.34);

        // --- Common Core families ---
        add("life", "any", 1000.0, 0.25);
        add("mana", "any", 1000.0, 0.22);
        add("ele_res", "any", 1000.0, 0.25);
        add("local_defence", "armour", 1000.0, 0.28);
        add("local_defence", "boots", 1000.0, 0.28);
        add("local_defence", "shield", 1000.0, 0.28);
        add("local_defence", "caster", 980.0, 0.28);
        add("local_defence", "any", 1000.0, 0.28);
        add("attributes", "any", 1000.0, 0.22);
        add("stun_thresh", "any", 1120.0, 0.18);
        add("accuracy", "any", 1050.0, 0.20);
        add("regen_leech", "any", 960.0, 0.22);
        add("flask_charm", "belt", 980.0, 0.22);
        add("flask_charm", "any", 980.0, 0.22);
        add("reduced_req", "any", 1020.0, 0.15);

        Self {
            exact_overrides: HashMap::new(),
            calibrated_curves: curves,
            has_group_overrides: false,
            override_count: 0,
        }
    }

    /// Default override JSON path: `~/.config/poe2-pob-overlay/craft_weights_override.json`.
    pub fn default_override_path() -> PathBuf {
        poe2_core::config::config_path()
            .parent()
            .map(|p| p.join("craft_weights_override.json"))
            .unwrap_or_else(|| {
                poe2_core::config::home_dir()
                    .join(".config")
                    .join("poe2-pob-overlay")
                    .join("craft_weights_override.json")
            })
    }

    /// Loads built-in clean-room curves and applies the optional user override JSON if present.
    /// Missing override files are silently skipped; malformed JSON logs a clean warning.
    pub fn load_default() -> Self {
        Self::load_with_override_path(&Self::default_override_path())
    }

    /// Loads built-in clean-room curves and merges an override JSON file from `path` if present.
    pub fn load_with_override_path(path: &Path) -> Self {
        let mut table = Self::builtin_clean_room();
        match fs::read_to_string(path) {
            Ok(raw) => {
                if let Err(err) = table.apply_override_json(&raw) {
                    eprintln!(
                        "Warning: ignoring invalid craft weights override {}: {err}",
                        path.display()
                    );
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                eprintln!(
                    "Warning: could not read craft weights override {}: {err}",
                    path.display()
                );
            }
        }
        table
    }

    /// Parses and merges user weight overrides from JSON. Returns number of entries merged.
    pub fn apply_override_json(&mut self, json: &str) -> Result<usize, CraftError> {
        let parsed: WeightOverrideFile = serde_json::from_str(json)?;
        let mut applied = 0usize;

        for (raw_key, weight) in parsed.exact {
            if !weight.is_finite() || weight <= 0.0 {
                continue;
            }
            let (mod_id, base_tag) = split_override_key(&raw_key, "*");
            if mod_id.is_empty() {
                continue;
            }
            self.exact_overrides
                .entry(mod_id)
                .or_default()
                .insert(base_tag, weight);
            applied += 1;
        }

        for (raw_key, curve) in parsed.group_curves {
            if !curve.base_weight.is_finite()
                || curve.base_weight <= 0.0
                || !curve.tier_decay.is_finite()
                || curve.tier_decay < 0.0
            {
                continue;
            }
            let (group_key, bucket) = split_override_key(&raw_key, "any");
            if group_key.is_empty() {
                continue;
            }
            self.calibrated_curves
                .entry(group_key.to_ascii_lowercase())
                .or_default()
                .insert(bucket, curve);
            self.has_group_overrides = true;
            applied += 1;
        }

        self.override_count += applied;
        Ok(applied)
    }

    pub fn override_count(&self) -> usize {
        self.override_count
    }

    /// Zero-allocation lookup helper for `(family_or_group_lower, bucket_lower)`.
    #[inline]
    fn lookup_curve(&self, key_lower: &str, bucket_lower: &str) -> Option<GroupWeightCurve> {
        let by_bucket = self.calibrated_curves.get(key_lower)?;
        by_bucket
            .get(bucket_lower)
            .or_else(|| by_bucket.get("any"))
            .copied()
    }

    /// Returns `true` if any exact per-mod-id user overrides are loaded.
    #[inline]
    pub fn has_exact_overrides(&self) -> bool {
        !self.exact_overrides.is_empty()
    }

    /// Looks up an exact `(mod_id, bucket_lower)` or `(mod_id, "*")` override without lowercasing `bucket_lower`.
    #[inline]
    pub fn exact_override_for_lower_bucket(&self, mod_id: &str, bucket_lower: &str) -> Option<f64> {
        if self.exact_overrides.is_empty() {
            return None;
        }
        let by_tag = self.exact_overrides.get(mod_id)?;
        by_tag
            .get(bucket_lower)
            .or_else(|| by_tag.get("*"))
            .copied()
    }

    /// Looks up the calibrated `GroupWeightCurve` for `(group, bucket_lower)` (exact group override
    /// or clean-room family curve when `!is_uncalibrated_pool`), suitable for caching per-group
    /// across all tiers of the same mod group.
    #[inline]
    pub fn group_curve_for_lower_bucket(
        &self,
        group: &str,
        bucket_lower: &str,
        is_uncalibrated_pool: bool,
    ) -> Option<GroupWeightCurve> {
        if group.is_empty() {
            return None;
        }
        if self.has_group_overrides {
            let exact_group_curve =
                with_ascii_lower(group, |g_low| self.lookup_curve(g_low, bucket_lower));
            if exact_group_curve.is_some() {
                return exact_group_curve;
            }
        }
        if !is_uncalibrated_pool && let Some(family) = classify_group_family(group) {
            return self.lookup_curve(family, bucket_lower);
        }
        None
    }

    /// Looks up a modifier's relative weight and provenance under the 3-step cascade:
    /// 1. Exact `(mod_id, base_bucket)` or `(mod_id, "*")` override
    /// 2. Calibrated `(group, base_bucket)` / `(group_family, base_bucket)` curve
    /// 3. Smooth tier-decay prior `w(alpha) = 1000 / (1 + alpha * (total_tiers - tier_rank))`
    pub fn mod_weight(
        &self,
        em: &EligibleMod<'_>,
        base_bucket: &str,
        alpha: f64,
    ) -> (f64, WeightProvenance) {
        with_ascii_lower(base_bucket.trim(), |bucket| {
            let mod_id = em.mod_entry.id.as_str();

            // 1. Exact (mod_id, base_tag) -> (mod_id, "*") override (zero-alloc when empty!)
            if let Some(w) = self.exact_override_for_lower_bucket(mod_id, bucket) {
                return (w, WeightProvenance::CalibratedEst);
            }

            // Veiled / Bloodmarked / Jewel pools without explicit user overrides always stay
            // honestly marked as UnweightedRange (never disguised as calibrated!).
            let is_uncalibrated_pool = matches!(
                em.mod_entry.pool,
                ModPoolKind::Veiled | ModPoolKind::Bloodmarked | ModPoolKind::Jewel
            );

            // 2. Exact group name curve override or built-in clean-room family curve
            if let Some(curve) =
                self.group_curve_for_lower_bucket(&em.mod_entry.group, bucket, is_uncalibrated_pool)
            {
                return (
                    curve.weight_for_tier(em.tier_rank, em.total_tiers_for_base),
                    WeightProvenance::CalibratedEst,
                );
            }

            // 3. Smooth tier-decay prior (UnweightedRange)
            (
                tier_decay_prior(em.tier_rank, em.total_tiers_for_base, alpha),
                WeightProvenance::UnweightedRange,
            )
        })
    }
}

/// Stack-buffered ASCII lowercase helper (zero heap allocations for strings `<= 128` bytes).
#[inline]
fn with_ascii_lower<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 128 {
            let mut buf = [0u8; 128];
            for (dst, &src) in buf.iter_mut().zip(s.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            let lower = std::str::from_utf8(&buf[..s.len()]).unwrap_or(s);
            return f(lower);
        }
    }
    let owned = s.to_ascii_lowercase();
    f(&owned)
}

/// Normalizes a PoE 2 `item_type` string into a clean base-class bucket for weight lookup.
pub fn normalize_base_bucket(item_type: &str) -> &'static str {
    match item_type.trim() {
        "Wand" | "Staff" | "Sceptre" | "Focus" => "caster",
        "Bow" | "Crossbow" | "One Hand Sword" | "Two Hand Sword" | "One Hand Axe"
        | "Two Hand Axe" | "One Hand Mace" | "Two Hand Mace" | "Quarterstaff" | "Warstaff"
        | "Spear" | "Dagger" | "Claw" | "Flail" | "Talisman" | "Trap" | "Trap Tool" => "weapon",
        "Boots" => "boots",
        "Body Armour" | "Helmet" | "Gloves" => "armour",
        "Shield" => "shield",
        "Ring" => "ring",
        "Amulet" => "amulet",
        "Belt" => "belt",
        "Quiver" => "quiver",
        "Jewel" => "jewel",
        _ => "any",
    }
}

/// Computes single-roll hit probability with honest 3-tier provenance and sensitivity bounds.
///
/// - Deterministic (`0%` or `100%` pools): exact point probability with `low == mid == high`.
/// - Calibrated pools: midpoint from clean-room curves / overrides with ±15% relative weight band.
/// - Uncalibrated pools: sweeps tier-decay `alpha in [0.15, 0.35, 0.55]` to return a guaranteed
///   monotonic `(low <= mid <= high)` interval.
pub fn hit_prob_with_range(
    eligible: &[EligibleMod<'_>],
    is_target: impl Fn(&EligibleMod<'_>) -> bool,
    weights: &WeightTable,
    base_bucket: &str,
) -> ProbabilityEstimate {
    if eligible.is_empty() {
        return ProbabilityEstimate::deterministic(0.0);
    }

    let mut target_flags = Vec::with_capacity(eligible.len());
    let mut target_count = 0usize;
    for em in eligible {
        let hit = is_target(em);
        if hit {
            target_count += 1;
        }
        target_flags.push(hit);
    }

    if target_count == 0 {
        return ProbabilityEstimate::deterministic(0.0);
    }
    if target_count == eligible.len() {
        return ProbabilityEstimate::deterministic(1.0);
    }

    let mut tw_mid = 0.0f64;
    let mut tot_mid = 0.0f64;
    let mut uncalibrated_weight = 0.0f64;
    let mut any_target_uncalibrated = false;

    for (em, &is_hit) in eligible.iter().zip(target_flags.iter()) {
        let (w_mid, prov) = weights.mod_weight(em, base_bucket, ALPHA_MID);
        tot_mid += w_mid;
        if is_hit {
            tw_mid += w_mid;
        }

        if prov == WeightProvenance::UnweightedRange {
            uncalibrated_weight += w_mid;
            if is_hit {
                any_target_uncalibrated = true;
            }
        }
    }

    if tot_mid <= 0.0 {
        return ProbabilityEstimate::deterministic(0.0);
    }

    let p_mid = clamp_prob(tw_mid / tot_mid);
    let uncalibrated_share = uncalibrated_weight / tot_mid;

    if !any_target_uncalibrated && uncalibrated_share < 0.25 {
        // Calibrated pool: apply symmetric ±15% relative weight uncertainty around midpoint.
        let nw_mid = (tot_mid - tw_mid).max(0.0);
        let p_low = clamp_prob((0.85 * tw_mid) / (0.85 * tw_mid + 1.15 * nw_mid));
        let p_high = clamp_prob((1.15 * tw_mid) / (1.15 * tw_mid + 0.85 * nw_mid));
        return ProbabilityEstimate {
            mid: p_mid,
            low: p_low.min(p_mid),
            high: p_high.max(p_mid),
            provenance: WeightProvenance::CalibratedEst,
        };
    }

    // UnweightedRange: pure alpha sweep over [0.15, 0.35, 0.55] on the whole eligible pool
    // so both low and high bounds are consistent and guaranteed low <= mid <= high.
    let (s_lo, s_mid, s_hi) =
        sweep_alpha_probabilities(eligible, &target_flags, weights, base_bucket);
    let mut low = s_lo.min(s_mid).min(s_hi);
    let mut high = s_lo.max(s_mid).max(s_hi);

    // Single-tier uncalibrated pools (Jewels, Veiled, Bloodmarked) have `total_tiers == 1`
    // where tier-decay `alpha` is invariant; apply a `[0.5x, 2.0x]` relative target-group
    // weight sensitivity envelope whenever all mods are single-tier or `high - low < 0.02`.
    let all_single_tier = eligible.iter().all(|em| em.total_tiers_for_base <= 1);
    if all_single_tier || (high - low) < 0.02 {
        let (env_lo, env_hi) = unweighted_sensitivity_envelope(s_mid);
        low = low.min(env_lo);
        high = high.max(env_hi);
    }

    ProbabilityEstimate {
        mid: s_mid,
        low: low.min(s_mid),
        high: high.max(s_mid),
        provenance: WeightProvenance::UnweightedRange,
    }
}

/// `[0.5x, 2.0x]` relative target-group weight sensitivity envelope for `UnweightedRange`
/// single-tier / narrow-sweep pools:
/// - `0.5x` target weight -> `p / (2 - p)`
/// - `2.0x` target weight -> `(2 * p) / (1 + p)`
#[inline]
pub fn unweighted_sensitivity_envelope(p_mid: f64) -> (f64, f64) {
    let p = clamp_prob(p_mid);
    if p <= 0.0 {
        return (0.0, 0.0);
    }
    if p >= 1.0 {
        return (1.0, 1.0);
    }
    let lo = clamp_prob(p / (2.0 - p));
    let hi = clamp_prob((2.0 * p) / (1.0 + p));
    (lo.min(p), hi.max(p))
}

/// Enforces the `[0.5x, 2.0x]` sensitivity envelope on an `UnweightedRange` estimate whenever
/// all mods are single-tier or the alpha-sweep spread collapses below `0.02`.
#[inline]
pub fn ensure_unweighted_envelope(
    est: ProbabilityEstimate,
    all_single_tier: bool,
) -> ProbabilityEstimate {
    if est.provenance != WeightProvenance::UnweightedRange {
        return est;
    }
    let mid = clamp_prob(est.mid);
    if mid <= 0.0 || mid >= 1.0 {
        return ProbabilityEstimate {
            mid,
            low: mid,
            high: mid,
            provenance: est.provenance,
        };
    }
    let mut low = clamp_prob(est.low).min(mid);
    let mut high = clamp_prob(est.high).max(mid);
    if all_single_tier || (high - low) < 0.02 {
        let (env_lo, env_hi) = unweighted_sensitivity_envelope(mid);
        low = low.min(env_lo);
        high = high.max(env_hi);
    }
    ProbabilityEstimate {
        mid,
        low: low.min(mid),
        high: high.max(mid),
        provenance: WeightProvenance::UnweightedRange,
    }
}

fn sweep_alpha_probabilities(
    eligible: &[EligibleMod<'_>],
    target_flags: &[bool],
    weights: &WeightTable,
    base_bucket: &str,
) -> (f64, f64, f64) {
    let eval = |alpha: f64| -> f64 {
        let mut tw = 0.0f64;
        let mut tot = 0.0f64;
        for (em, &is_hit) in eligible.iter().zip(target_flags.iter()) {
            let (w, prov) = weights.mod_weight(em, base_bucket, alpha);
            // If a mod had no calibration, `mod_weight` already used `tier_decay_prior(alpha)`.
            // For calibrated mods inside a largely uncalibrated pool, blend sensitivity gently
            // by scaling their tier decay with (alpha / ALPHA_MID) so the sweep stays responsive.
            let eff_w = if prov == WeightProvenance::UnweightedRange {
                w
            } else {
                let scale = tier_decay_prior(em.tier_rank, em.total_tiers_for_base, alpha)
                    / tier_decay_prior(em.tier_rank, em.total_tiers_for_base, ALPHA_MID);
                (w * scale).max(1.0)
            };
            tot += eff_w;
            if is_hit {
                tw += eff_w;
            }
        }
        if tot <= 0.0 {
            0.0
        } else {
            clamp_prob(tw / tot)
        }
    };
    (eval(ALPHA_LO), eval(ALPHA_MID), eval(ALPHA_HI))
}

fn split_override_key(raw: &str, default_bucket: &str) -> (String, String) {
    if let Some((a, b)) = raw.split_once('|') {
        let k = a.trim().to_string();
        let v = b.trim().to_ascii_lowercase();
        (
            k,
            if v.is_empty() {
                default_bucket.to_string()
            } else {
                v
            },
        )
    } else {
        (raw.trim().to_string(), default_bucket.to_string())
    }
}

/// Maps PoE 2 1.0 `CraftMod.group` names to clean-room MIT rarity families.
/// Returns `None` for unfamiliar/new/uncalibrated groups so they fall through
/// honestly to `WeightProvenance::UnweightedRange`.
pub fn classify_group_family(group: &str) -> Option<&'static str> {
    let g = group.trim();
    if g.is_empty() {
        return None;
    }
    with_ascii_lower(g, classify_group_family_lower)
}

fn classify_group_family_lower(low: &str) -> Option<&'static str> {
    // Ultra-rare / Chase families
    if low.contains("skillgemlevel")
        || low.contains("spelllevelhybrid")
        || low.contains("meleelevel")
        || low.contains("skilllevel")
    {
        return Some("skill_levels");
    }
    if low.contains("additionalarrow")
        || low.contains("additionalprojectile")
        || low.contains("additionalbolt")
        || low.contains("additionalammo")
    {
        return Some("additional_proj");
    }
    if low.contains("movementvelocity") {
        return Some("movement_speed");
    }
    if low.contains("physicaldamagepercentandaccuracy") {
        return Some("hybrid_phys");
    }
    if low.contains("spirit") && !low.contains("reservation") {
        return Some("spirit");
    }
    if low.contains("resistanceandmax") || low.contains("maximumresistance") {
        return Some("max_res");
    }
    if low.contains("itemfoundrarity") {
        return Some("rarity");
    }

    // Medium-rare offense & defense
    if low == "localphysicaldamagepercent" {
        return Some("local_phys_pct");
    }
    if low.starts_with("local")
        && (low.contains("physicaldamage")
            || low.contains("firedamage")
            || low.contains("colddamage")
            || low.contains("lightningdamage")
            || low.contains("chaosdamage"))
        && !low.contains("reductionrating")
    {
        return Some("local_flat_dmg");
    }
    if low.contains("spelldamage")
        || low.contains("spelladded")
        || low.ends_with("damageweaponprefix")
        || low.contains("damagegainedas")
    {
        return Some("spell_dmg");
    }
    if low.contains("criticalstrike") || low.contains("basecriticalhit") {
        return Some("crit");
    }
    if low.contains("attackspeed") || low.contains("castspeed") {
        return Some("speed");
    }
    if low.contains("weaponelementaldamage")
        || low == "attackdamage"
        || low.ends_with("damagepercentage")
        || low == "increasedchaosdamage"
    {
        return Some("weapon_ele_dmg");
    }
    if matches!(
        low,
        "firedamage" | "colddamage" | "lightningdamage" | "physicaldamage"
    ) {
        return Some("flat_ele_attack");
    }
    if low == "chaosresistance" || low.contains("andchaosdamageresistance") {
        return Some("chaos_res");
    }
    if low == "allresistances" {
        return Some("all_res");
    }
    if low == "allattributes" {
        return Some("all_attr");
    }
    if low.contains("armourappliestoelemental") {
        return Some("armour_to_ele");
    }
    if low.contains("blockpercentage") || low.contains("chanceblock") {
        return Some("block");
    }
    if low.starts_with("minion") || low.starts_with("alliesinpresence") {
        return Some("minion");
    }
    if low.contains("cooldownrecovery") || low.contains("cooldownspeed") {
        return Some("cooldown");
    }
    if low.contains("penetration") {
        return Some("penetration");
    }
    if low.contains("areaofeffect") {
        return Some("aoe");
    }

    // Common core families
    if low == "increasedlife" {
        return Some("life");
    }
    if low == "increasedmana" || low == "manaregeneration" {
        return Some("mana");
    }
    if matches!(
        low,
        "fireresistance" | "coldresistance" | "lightningresistance"
    ) {
        return Some("ele_res");
    }
    if low.contains("physicaldamagereductionrating")
        || low.contains("energyshield")
        || low.contains("evasion")
        || low.contains("localarmour")
        || low.contains("localbasearmour")
        || low.contains("localincreasedarmour")
    {
        return Some("local_defence");
    }
    if matches!(low, "strength" | "dexterity" | "intelligence") {
        return Some("attributes");
    }
    if low.contains("stunthreshold") || low.starts_with("avoid") {
        return Some("stun_thresh");
    }
    if low.contains("accuracy") || low.contains("lightradius") {
        return Some("accuracy");
    }
    if low.contains("liferegeneration")
        || low.contains("leech")
        || low.contains("lifegain")
        || low.contains("managain")
    {
        return Some("regen_leech");
    }
    if low.starts_with("beltflask")
        || low.starts_with("beltincreasedcharm")
        || low.starts_with("allflask")
    {
        return Some("flask_charm");
    }
    if low.contains("attributerequirements") {
        return Some("reduced_req");
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CraftMod;

    fn mk_mod(id: &str, pool: ModPoolKind, group: &str, level: u8) -> CraftMod {
        CraftMod {
            id: id.into(),
            pool,
            affix: "Prefix".into(),
            name: id.into(),
            group: group.into(),
            level,
            stats: vec![format!("Stat {id}")],
            weight_keys: vec!["default".into()],
            weight_vals: vec![1],
            mod_tags: vec![],
            added_tags: vec![],
            trade_hashes: vec![],
        }
    }

    #[test]
    fn rarity_hierarchy_skill_levels_and_ms_rarer_than_life_and_res() {
        let wt = WeightTable::builtin_clean_room();
        let m_life = mk_mod("IncreasedLife13", ModPoolKind::Item, "IncreasedLife", 80);
        let m_res = mk_mod("FireResist8", ModPoolKind::Item, "FireResistance", 82);
        let m_stun = mk_mod("StunThresh8", ModPoolKind::Item, "StunThreshold", 80);
        let m_ms = mk_mod(
            "MovementVelocity6",
            ModPoolKind::Item,
            "MovementVelocity",
            82,
        );
        let m_skills = mk_mod(
            "GlobalFireSpellGemsLevelWeaponPrefix4",
            ModPoolKind::Item,
            "GlobalIncreaseFireSpellSkillGemLevelWeapon",
            75,
        );
        let m_hybrid = mk_mod(
            "LocalPhysHybrid8",
            ModPoolKind::Item,
            "LocalIncreasedPhysicalDamagePercentAndAccuracyRating",
            81,
        );
        let m_spirit = mk_mod("BaseSpirit9", ModPoolKind::Item, "BaseSpirit", 78);

        fn em(m: &CraftMod, rank: u8, total: u8) -> EligibleMod<'_> {
            EligibleMod {
                mod_entry: m,
                tier_rank: rank,
                total_tiers_for_base: total,
            }
        }

        let (w_life, p_life) = wt.mod_weight(&em(&m_life, 1, 8), "armour", ALPHA_MID);
        let (w_res, p_res) = wt.mod_weight(&em(&m_res, 1, 8), "armour", ALPHA_MID);
        let (w_stun, _) = wt.mod_weight(&em(&m_stun, 1, 8), "armour", ALPHA_MID);
        let (w_ms, p_ms) = wt.mod_weight(&em(&m_ms, 1, 6), "boots", ALPHA_MID);
        let (w_skills, p_sk) = wt.mod_weight(&em(&m_skills, 1, 6), "caster", ALPHA_MID);
        let (w_hybrid, _) = wt.mod_weight(&em(&m_hybrid, 1, 8), "weapon", ALPHA_MID);
        let (w_spirit, _) = wt.mod_weight(&em(&m_spirit, 1, 8), "amulet", ALPHA_MID);

        assert_eq!(p_life, WeightProvenance::CalibratedEst);
        assert_eq!(p_res, WeightProvenance::CalibratedEst);
        assert_eq!(p_ms, WeightProvenance::CalibratedEst);
        assert_eq!(p_sk, WeightProvenance::CalibratedEst);

        assert!(w_skills < w_life && w_skills < w_res);
        assert!(w_ms < w_life && w_ms < w_stun);
        assert!(w_hybrid < w_life);
        assert!(w_spirit < w_life);
        assert!(w_stun > w_life);
    }

    #[test]
    fn provenance_tiers_and_monotonic_sensitivity_bounds() {
        let wt = WeightTable::builtin_clean_room();

        // 1. Calibrated pool -> CalibratedEst with low <= mid <= high
        let m1 = mk_mod("IncreasedLife13", ModPoolKind::Item, "IncreasedLife", 80);
        let m2 = mk_mod("IncreasedMana10", ModPoolKind::Item, "IncreasedMana", 65);
        let m3 = mk_mod("StunThresh5", ModPoolKind::Item, "StunThreshold", 50);
        let cal_pool = vec![
            EligibleMod {
                mod_entry: &m1,
                tier_rank: 1,
                total_tiers_for_base: 8,
            },
            EligibleMod {
                mod_entry: &m2,
                tier_rank: 2,
                total_tiers_for_base: 8,
            },
            EligibleMod {
                mod_entry: &m3,
                tier_rank: 4,
                total_tiers_for_base: 8,
            },
        ];
        let est = hit_prob_with_range(
            &cal_pool,
            |em| em.mod_entry.group == "IncreasedLife",
            &wt,
            "armour",
        );
        assert_eq!(est.provenance, WeightProvenance::CalibratedEst);
        assert!(est.low <= est.mid && est.mid <= est.high);
        assert!(est.low > 0.0 && est.high < 1.0);

        // 2. Uncalibrated pool (unknown groups / veiled) -> UnweightedRange with monotonic sweep
        let u1 = mk_mod("VeiledA1", ModPoolKind::Veiled, "NewAbyssModA", 75);
        let u2 = mk_mod("VeiledA5", ModPoolKind::Veiled, "NewAbyssModA", 20);
        let u3 = mk_mod("VeiledB5", ModPoolKind::Veiled, "NewAbyssModB", 20);
        let uncal_pool = vec![
            EligibleMod {
                mod_entry: &u1,
                tier_rank: 1,
                total_tiers_for_base: 6,
            },
            EligibleMod {
                mod_entry: &u2,
                tier_rank: 6,
                total_tiers_for_base: 6,
            },
            EligibleMod {
                mod_entry: &u3,
                tier_rank: 6,
                total_tiers_for_base: 6,
            },
        ];
        let range_t1 =
            hit_prob_with_range(&uncal_pool, |em| em.mod_entry.id == "VeiledA1", &wt, "ring");
        assert_eq!(range_t1.provenance, WeightProvenance::UnweightedRange);
        assert!(range_t1.low < range_t1.mid && range_t1.mid < range_t1.high);
        assert!(range_t1.format_label().contains('–'));

        // Also test targeting bottom tier (flipped alpha direction still stays low <= mid <= high!)
        let range_low =
            hit_prob_with_range(&uncal_pool, |em| em.mod_entry.id == "VeiledB5", &wt, "ring");
        assert_eq!(range_low.provenance, WeightProvenance::UnweightedRange);
        assert!(range_low.low <= range_low.mid && range_low.mid <= range_low.high);

        // 3. Deterministic 100% and 0% edge cases
        let det_all = hit_prob_with_range(&uncal_pool, |_| true, &wt, "ring");
        assert_eq!(det_all.provenance, WeightProvenance::Deterministic);
        assert_eq!(det_all.format_label(), "100%");

        let det_none = hit_prob_with_range(&uncal_pool, |_| false, &wt, "ring");
        assert_eq!(det_none.provenance, WeightProvenance::Deterministic);
        assert_eq!(det_none.format_label(), "0%");
    }

    #[test]
    fn override_json_loader_and_invalid_json_resilience() {
        let mut wt = WeightTable::builtin_clean_room();
        let json = r#"{
            "exact": {
                "MovementVelocity6|boots": 125.0,
                "CustomBloodMod1": 450.0
            },
            "group_curves": {
                "NewGroupX|ring": { "base_weight": 800.0, "tier_decay": 0.30 }
            }
        }"#;
        let count = wt.apply_override_json(json).unwrap();
        assert_eq!(count, 3);
        assert_eq!(wt.override_count(), 3);

        let m_ms = mk_mod(
            "MovementVelocity6",
            ModPoolKind::Item,
            "MovementVelocity",
            82,
        );
        let (w_ms, prov) = wt.mod_weight(
            &EligibleMod {
                mod_entry: &m_ms,
                tier_rank: 1,
                total_tiers_for_base: 6,
            },
            "boots",
            ALPHA_MID,
        );
        assert!((w_ms - 125.0).abs() < 1e-9);
        assert_eq!(prov, WeightProvenance::CalibratedEst);

        let m_blood = mk_mod("CustomBloodMod1", ModPoolKind::Bloodmarked, "BloodX", 65);
        let (w_b, p_b) = wt.mod_weight(
            &EligibleMod {
                mod_entry: &m_blood,
                tier_rank: 1,
                total_tiers_for_base: 1,
            },
            "ring",
            ALPHA_MID,
        );
        assert!((w_b - 450.0).abs() < 1e-9);
        assert_eq!(p_b, WeightProvenance::CalibratedEst);

        // Invalid JSON fails cleanly on apply_override_json and falls back via load_with_override_path.
        assert!(wt.apply_override_json("{not valid json").is_err());

        let tmp =
            std::env::temp_dir().join(format!("poe2_weights_test_{}.json", std::process::id()));
        fs::write(&tmp, "{broken").unwrap();
        let safe_loaded = WeightTable::load_with_override_path(&tmp);
        assert_eq!(safe_loaded.override_count(), 0);
        let _ = fs::remove_file(&tmp);

        // Missing file silently skipped
        let missing = std::env::temp_dir().join("poe2_weights_definitely_missing_99999.json");
        let silent = WeightTable::load_with_override_path(&missing);
        assert_eq!(silent.override_count(), 0);
    }

    #[test]
    fn never_claims_exact_weights_for_random_odds() {
        assert!(
            !WeightProvenance::CalibratedEst
                .badge_label()
                .contains("Exact")
        );
        assert!(
            !WeightProvenance::UnweightedRange
                .badge_label()
                .contains("Exact")
        );
    }

    #[test]
    fn single_tier_jewel_veiled_bloodmarked_apply_half_to_double_envelope() {
        let wt = WeightTable::builtin_clean_room();
        let j1 = mk_mod("JewelCrit1", ModPoolKind::Jewel, "JewelCrit", 1);
        let j2 = mk_mod("JewelRes1", ModPoolKind::Jewel, "JewelRes", 1);
        let j3 = mk_mod("JewelArmour1", ModPoolKind::Jewel, "JewelArmour", 1);
        let j4 = mk_mod("JewelMana1", ModPoolKind::Jewel, "JewelMana", 1);
        let jewel_pool = vec![
            EligibleMod {
                mod_entry: &j1,
                tier_rank: 1,
                total_tiers_for_base: 1,
            },
            EligibleMod {
                mod_entry: &j2,
                tier_rank: 1,
                total_tiers_for_base: 1,
            },
            EligibleMod {
                mod_entry: &j3,
                tier_rank: 1,
                total_tiers_for_base: 1,
            },
            EligibleMod {
                mod_entry: &j4,
                tier_rank: 1,
                total_tiers_for_base: 1,
            },
        ];
        let est = hit_prob_with_range(
            &jewel_pool,
            |em| em.mod_entry.id == "JewelCrit1",
            &wt,
            "jewel",
        );
        assert_eq!(est.provenance, WeightProvenance::UnweightedRange);
        assert!((est.mid - 0.25).abs() < 1e-9);
        assert!(
            (est.low - (1.0 / 7.0)).abs() < 1e-9,
            "0.5x target weight on 1/4 = 1/7"
        );
        assert!(
            (est.high - 0.40).abs() < 1e-9,
            "2.0x target weight on 1/4 = 2/5"
        );
        assert!(
            est.format_label().contains('–'),
            "must render honest range, got {}",
            est.format_label()
        );
    }

    #[test]
    fn additional_ammo_and_essence_skill_level_classify_to_chase_buckets() {
        assert_eq!(
            classify_group_family("AdditionalAmmo"),
            Some("additional_proj")
        );
        assert_eq!(
            classify_group_family("EssenceAttackSkillLevel"),
            Some("skill_levels")
        );
        assert_eq!(
            classify_group_family("EssenceSpellSkillLevel"),
            Some("skill_levels")
        );
        assert_eq!(
            classify_group_family("LocalIncreasedArmourAndLife"),
            Some("local_defence")
        );
        assert_eq!(normalize_base_bucket("Warstaff"), "weapon");
        assert_eq!(normalize_base_bucket("Trap"), "weapon");
        assert_eq!(normalize_base_bucket("Trap Tool"), "weapon");
    }
}
