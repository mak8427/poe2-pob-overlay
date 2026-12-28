//! Build-aware modifier desirability scoring (`BuildModScorer`) and stat/group display helpers.

use std::collections::HashMap;

use crate::data::{CraftMod, CraftPool, EligibleMod};
use crate::item_state::ResolvedCraftMod;
use crate::weights::normalize_base_bucket;
use poe2_core::types::StatSensitivity;

/// Normalized build desirability scoring context built once per item evaluation.
#[derive(Debug, Clone)]
pub struct BuildModScorer {
    sens_weights: HashMap<&'static str, f64>,
    has_live_sens: bool,
    guide_tokens: Vec<String>,
    item_type: String,
    base_bucket: &'static str,
}

impl BuildModScorer {
    pub fn new(
        item_type: &str,
        sensitivities: &[StatSensitivity],
        guide_targets: &[String],
    ) -> Self {
        let mut raw_impacts: HashMap<&'static str, f64> = HashMap::new();
        let mut max_impact = 0.0f64;

        for s in sensitivities {
            let Some(canon_key) = canonical_sensitivity_key(&s.key) else {
                continue;
            };
            let impact = s.dps_pct.max(0.0) * 1.15
                + s.ehp_pct.max(0.0) * 0.90
                + s.max_hit_pct.max(0.0) * 0.60;
            if impact.is_finite() {
                let entry = raw_impacts.entry(canon_key).or_insert(0.0);
                if impact > *entry {
                    *entry = impact;
                }
                if impact > max_impact {
                    max_impact = impact;
                }
            }
        }

        let has_live_sens = max_impact > 0.05;
        let mut sens_weights = HashMap::with_capacity(raw_impacts.len());
        if has_live_sens {
            for (k, v) in raw_impacts {
                // Smooth concave scaling so second/third strongest stats stay relevant.
                let norm = (v / max_impact).clamp(0.0, 1.0).powf(0.65);
                sens_weights.insert(k, norm);
            }
        }

        let guide_tokens: Vec<String> = guide_targets
            .iter()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();

        Self {
            sens_weights,
            has_live_sens,
            guide_tokens,
            item_type: item_type.to_string(),
            base_bucket: normalize_base_bucket(item_type),
        }
    }

    /// Returns normalized build desirability `[0.0..=1.0]` for a modifier's group/stat.
    pub fn score_mod(&self, m: &CraftMod) -> f64 {
        let primary = m.primary_stat();
        if m.stats.len() <= 1 {
            with_ascii_lower_buf(&m.group, |group_low| {
                with_ascii_lower_buf(primary, |stat_low| {
                    self.score_lower_pair(group_low, stat_low)
                })
            })
        } else {
            let joined = m.joined_stats().to_ascii_lowercase();
            with_ascii_lower_buf(&m.group, |group_low| {
                self.score_lower_pair(group_low, &joined)
            })
        }
    }

    fn score_lower_pair(&self, group_low: &str, stat_low: &str) -> f64 {
        // 1. Live PoB StatSensitivity signal
        let (sens_keys, key_len) = mod_to_sensitivity_keys(group_low, stat_low);
        let sens_score = if self.has_live_sens && key_len > 0 {
            let mut best = 0.0f64;
            let mut saw_any_key = false;
            for &k in &sens_keys[..key_len] {
                if let Some(&w) = self.sens_weights.get(k) {
                    saw_any_key = true;
                    if w > best {
                        best = w;
                    }
                }
            }
            if saw_any_key { Some(best) } else { None }
        } else {
            None
        };

        // 2. Universal PoE 2 slot-aware baseline
        let universal = universal_mod_score(group_low, stat_low, &self.item_type, self.base_bucket);

        // 3. Combine live sensitivity (75%) with universal slot baseline (25%)
        let mut score = match sens_score {
            Some(s) => {
                // If PoB explicitly measured 0% impact for this stat while other stats matter,
                // keep universal value heavily damped so dead stats (e.g. ES on Life/Armour,
                // Spell dmg on Attack build) are not chased.
                if s <= 0.02 {
                    universal * 0.15
                } else {
                    (0.75 * s + 0.25 * universal).clamp(0.0, 1.0)
                }
            }
            None => universal,
        };

        // 4. Guide target boost
        if !self.guide_tokens.is_empty()
            && matches_any_guide_target(group_low, stat_low, &self.guide_tokens)
        {
            score = (score + 0.40).clamp(0.0, 1.0);
        }

        score.clamp(0.0, 1.0)
    }

    /// Evaluates whether an eligible modifier counts as a "useful hit" for this build
    /// (top build-relevant mod group AND `tier_rank <= 3` or small-tier group).
    pub fn is_useful_hit(&self, em: &EligibleMod<'_>, threshold: f64) -> bool {
        let group_score = self.score_mod(em.mod_entry);
        if group_score < threshold {
            return false;
        }
        em.tier_rank <= 3 || em.total_tiers_for_base <= 3
    }

    /// Continuous build value `[0.0..=1.0]` combining group desirability and tier rank.
    pub fn mod_value(&self, em: &EligibleMod<'_>) -> f64 {
        let base = self.score_mod(em.mod_entry);
        base * tier_quality_factor(em.tier_rank, em.total_tiers_for_base)
    }

    /// Estimates how valuable an existing explicit mod on the item is (`[0.0..=1.0]`).
    pub fn existing_mod_value(&self, m: &ResolvedCraftMod, pool: &CraftPool) -> f64 {
        if m.is_unrevealed_desecrated {
            return 0.35;
        }
        let base_score = if let Some(ref mid) = m.mod_id
            && let Some(cm) = pool.find_mod(mid)
        {
            self.score_mod(cm)
        } else {
            with_ascii_lower_buf(&m.group, |group_low| {
                with_ascii_lower_buf(&m.line, |line_low| {
                    self.score_lower_pair(group_low, line_low)
                })
            })
        };

        let tier_mult = match m.tier_rank {
            Some(1) => 1.0,
            Some(2) => 0.85,
            Some(3) => 0.68,
            Some(4) => 0.45,
            Some(_) => 0.25,
            None => match m.tier_ilvl {
                Some(lvl) if lvl >= 72 => 0.90,
                Some(lvl) if lvl >= 50 => 0.65,
                Some(lvl) if lvl >= 30 => 0.40,
                Some(_) => 0.22,
                None => 0.60,
            },
        };
        (base_score * tier_mult).clamp(0.0, 1.0)
    }
}

#[inline]
pub(super) fn tier_quality_factor(tier_rank: u8, total_tiers: u8) -> f64 {
    if total_tiers <= 1 {
        return 1.0;
    }
    match tier_rank {
        0 | 1 => 1.0,
        2 => 0.82,
        3 => 0.64,
        4 => 0.35,
        _ => 0.15,
    }
}

pub(super) fn friendly_group_name(group: &str, primary_stat: &str) -> String {
    let low = group.to_ascii_lowercase();
    if low == "increasedlife" {
        return "Max Life".to_string();
    }
    if low == "increasedmana" {
        return "Max Mana".to_string();
    }
    if low == "movementvelocity" {
        return "Move Speed".to_string();
    }
    if low == "fireresistance" {
        return "Fire Res".to_string();
    }
    if low == "coldresistance" {
        return "Cold Res".to_string();
    }
    if low == "lightningresistance" {
        return "Lightning Res".to_string();
    }
    if low == "chaosresistance" {
        return "Chaos Res".to_string();
    }
    if low == "allresistances" {
        return "All Ele Res".to_string();
    }
    if low == "localphysicaldamagereductionrating" {
        return "Flat Armour".to_string();
    }
    if low == "localphysicaldamagereductionratingpercent" {
        return "% Armour".to_string();
    }
    if low == "localenergyshield" {
        return "Flat ES".to_string();
    }
    if low == "localenergyshieldpercent" || low == "globalenergyshieldpercent" {
        return "% ES".to_string();
    }
    if low == "localevasionrating" {
        return "Flat Evasion".to_string();
    }
    if low == "localevasionratingpercent" {
        return "% Evasion".to_string();
    }
    if low == "localphysicaldamagepercent" {
        return "% Phys Dmg".to_string();
    }
    if low == "localphysicaldamage" {
        return "Flat Phys Dmg".to_string();
    }
    if low.contains("physicaldamagepercentandaccuracy") {
        return "Hybrid % Phys".to_string();
    }
    if low.contains("skillgemlevel") || low.contains("skilllevel") {
        return "+Skill Levels".to_string();
    }
    if low.contains("spirit") {
        return "Spirit".to_string();
    }
    if low.contains("attackspeed") {
        return "Attack Speed".to_string();
    }
    if low.contains("castspeed") {
        return "Cast Speed".to_string();
    }
    if low.contains("criticalstrikechance") || low.contains("basecriticalhit") {
        return "Crit Chance".to_string();
    }
    if low.contains("criticalstrikemultiplier") {
        return "Crit Damage".to_string();
    }
    if low.contains("armourappliestoelemental") {
        return "Armour to Ele".to_string();
    }
    if low.contains("additionalarrow")
        || low.contains("additionalbolt")
        || low.contains("additionalammo")
    {
        return "+Projectiles".to_string();
    }
    if low.contains("additionalphysicaldamagereduction")
        || low == "physicaldamagereduction"
        || low.contains("physicaldamagereductionpercent")
    {
        return "Phys DR".to_string();
    }
    if low.contains("blockchance") || low.contains("blockpercent") || low == "block" {
        return "Block %".to_string();
    }
    if low.contains("stunthreshold") {
        return "Stun Thresh".to_string();
    }
    if low.contains("ailmentthreshold") {
        return "Ailment Thresh".to_string();
    }
    if low.contains("liferegeneration") {
        return "Life Regen".to_string();
    }
    if low.contains("manaregeneration") {
        return "Mana Regen".to_string();
    }
    if low.contains("itemfoundrarity") || low.contains("itemrarity") {
        return "Rarity".to_string();
    }
    if low.contains("thorns") {
        return "Thorns".to_string();
    }
    if low == "allattributes" || low.contains("allattributes") {
        return "All Attr".to_string();
    }
    if low == "strength" || low == "additionalstrength" {
        return "Str".to_string();
    }
    if low == "dexterity" || low == "additionaldexterity" {
        return "Dex".to_string();
    }
    if low == "intelligence" || low == "additionalintelligence" {
        return "Int".to_string();
    }
    short_stat_line(primary_stat)
}

pub(super) fn short_stat_line(stat: &str) -> String {
    let mut clean = stat.trim();
    // Strip leading numeric roll/range tokens like `6% `, `+# `, `+#% `, `+(10-20)% ` so compact
    // target notes show the stat name rather than a raw roll prefix.
    if let Some((first_tok, rest)) = clean.split_once(char::is_whitespace) {
        let is_leading_num_tok = !first_tok.is_empty()
            && first_tok.bytes().any(|b| b.is_ascii_digit() || b == b'#')
            && first_tok.bytes().all(|b| {
                b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'%' | b'.' | b'#' | b'(' | b')')
            });
        if is_leading_num_tok {
            let trimmed_rest = rest.trim_start();
            if !trimmed_rest.is_empty() {
                clean = trimmed_rest;
            }
        }
    }
    if clean.chars().count() <= 24 {
        return clean.to_string();
    }
    // Truncate strictly on a word boundary (`<= 23` chars) with `…` (never mid-word `R...`).
    let mut last_space_byte = None;
    let mut cutoff_byte = clean.len();
    for (ci, (byte_idx, ch)) in clean.char_indices().enumerate() {
        if ci == 23 {
            cutoff_byte = byte_idx;
            break;
        }
        if ch.is_whitespace() && ci > 0 {
            last_space_byte = Some(byte_idx);
        }
    }
    let slice_end = last_space_byte.filter(|&b| b >= 6).unwrap_or(cutoff_byte);
    let prefix = clean[..slice_end].trim_end();
    format!("{prefix}…")
}

fn canonical_sensitivity_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "life" => Some("life"),
        "es" => Some("es"),
        "armour" => Some("armour"),
        "evasion" => Some("evasion"),
        "block" => Some("block"),
        "armour_ele" => Some("armour_ele"),
        "spirit" => Some("spirit"),
        "all_lvls" => Some("all_lvls"),
        "atk_spd" => Some("atk_spd"),
        "cast_spd" => Some("cast_spd"),
        "crit" => Some("crit"),
        "crit_dmg" => Some("crit_dmg"),
        "phys_dmg" => Some("phys_dmg"),
        "ele_dmg" => Some("ele_dmg"),
        "spell_dmg" => Some("spell_dmg"),
        "minion_dmg" => Some("minion_dmg"),
        "dot_dmg" => Some("dot_dmg"),
        "ele_res" => Some("ele_res"),
        "chaos_res" => Some("chaos_res"),
        _ => None,
    }
}

/// Stack-buffered ASCII lowercase helper (zero heap allocations for strings `<= 160` bytes).
#[inline]
fn with_ascii_lower_buf<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 160 {
            let mut buf = [0u8; 160];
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

pub(super) fn mod_to_sensitivity_keys(
    group_low: &str,
    stat_low: &str,
) -> ([&'static str; 6], usize) {
    let mut keys = [""; 6];
    let mut len = 0usize;
    let mut push = |k: &'static str| {
        if len < keys.len() {
            keys[len] = k;
            len += 1;
        }
    };
    if group_low.contains("skillgemlevel")
        || group_low.contains("skilllevel")
        || group_low.contains("spelllevelhybrid")
        || stat_low.contains("to level of all")
    {
        push("all_lvls");
    }
    if group_low == "increasedlife"
        || (stat_low.contains("to maximum life") && !stat_low.contains("minion"))
    {
        push("life");
    }
    if group_low.contains("energyshield") || stat_low.contains("energy shield") {
        push("es");
    }
    if group_low.contains("armourappliestoelemental")
        || stat_low.contains("armour also applies to elemental")
    {
        push("armour_ele");
    } else if group_low.contains("physicaldamagereductionrating")
        || group_low.contains("localarmour")
        || group_low.contains("localbasearmour")
        || (stat_low.contains("armour")
            && !stat_low.contains("break")
            && !stat_low.contains("broken"))
    {
        push("armour");
    }
    if group_low.contains("evasion") || stat_low.contains("evasion rating") {
        push("evasion");
    }
    if group_low.contains("block") || stat_low.contains("chance to block") {
        push("block");
    }
    if group_low.contains("spirit")
        || stat_low.contains("to spirit")
        || stat_low.contains("increased spirit")
    {
        push("spirit");
    }
    if group_low.contains("attackspeed") || stat_low.contains("attack speed") {
        push("atk_spd");
    }
    if group_low.contains("castspeed") || stat_low.contains("cast speed") {
        push("cast_spd");
    }
    if group_low.contains("criticalstrikechance")
        || group_low.contains("basecriticalhit")
        || stat_low.contains("critical hit chance")
    {
        push("crit");
    }
    if group_low.contains("criticalstrikemultiplier") || stat_low.contains("critical damage bonus")
    {
        push("crit_dmg");
    }
    let is_phys_defensive_or_leech = group_low.contains("thorns")
        || group_low.contains("reflect")
        || group_low.contains("reduction")
        || group_low.contains("taken")
        || group_low.contains("leech")
        || stat_low.contains("thorns")
        || stat_low.contains("reflect")
        || stat_low.contains("reduction")
        || stat_low.contains("taken")
        || stat_low.contains("leech");
    if !is_phys_defensive_or_leech
        && (group_low.contains("physicaldamage") || stat_low.contains("physical damage"))
    {
        push("phys_dmg");
    }
    let is_ele_defensive = group_low.contains("armourappliestoelemental")
        || group_low.contains("resistance")
        || group_low.contains("taken")
        || stat_low.contains("armour also applies")
        || stat_low.contains("taken")
        || stat_low.contains("resistance");
    if !is_ele_defensive
        && (group_low.contains("firedamage")
            || group_low.contains("colddamage")
            || group_low.contains("lightningdamage")
            || group_low.contains("weaponelementaldamage")
            || group_low.contains("damagegainedasfire")
            || group_low.contains("damagegainedascold")
            || group_low.contains("damagegainedaslightning")
            || stat_low.contains("elemental damage"))
    {
        push("ele_dmg");
    }
    if group_low.contains("spelldamage")
        || group_low.contains("spelladded")
        || group_low.ends_with("damageweaponprefix")
        || stat_low.contains("spell damage")
    {
        push("spell_dmg");
    }
    if group_low.starts_with("minion")
        || group_low.starts_with("alliesinpresence")
        || stat_low.contains("minions ")
        || stat_low.contains("allies in your presence")
    {
        push("minion_dmg");
    }
    let is_dot_defensive = group_low.contains("threshold")
        || group_low.contains("resistance")
        || group_low.contains("reduced")
        || stat_low.contains("threshold")
        || stat_low.contains("resistance")
        || stat_low.contains("on you")
        || stat_low.contains("reduced");
    if !is_dot_defensive
        && (group_low.contains("chaosdamage")
            || group_low.contains("ailment")
            || group_low.contains("ignite")
            || group_low.contains("bleed")
            || group_low.contains("poison"))
    {
        push("dot_dmg");
    }
    if matches!(
        group_low,
        "fireresistance" | "coldresistance" | "lightningresistance" | "allresistances"
    ) || stat_low.contains("to fire resistance")
        || stat_low.contains("to cold resistance")
        || stat_low.contains("to lightning resistance")
        || stat_low.contains("to all elemental resistances")
    {
        push("ele_res");
    }
    if group_low.contains("chaosresistance")
        || group_low.contains("chaosdamageresistance")
        || stat_low.contains("to chaos resistance")
    {
        push("chaos_res");
    }
    (keys, len)
}

pub(crate) fn universal_mod_score(
    group_low: &str,
    stat_low: &str,
    item_type: &str,
    base_bucket: &str,
) -> f64 {
    if group_low.contains("movementvelocity") || stat_low.contains("movement speed") {
        return if item_type.eq_ignore_ascii_case("Boots") {
            0.95
        } else {
            0.70
        };
    }
    if group_low.contains("skillgemlevel")
        || group_low.contains("skilllevel")
        || stat_low.contains("to level of all")
    {
        return 0.90;
    }
    if group_low.contains("additionalarrow")
        || group_low.contains("additionalbolt")
        || group_low.contains("additionalammo")
    {
        return 0.92;
    }
    if group_low == "localphysicaldamagepercent"
        || group_low.contains("physicaldamagepercentandaccuracy")
        || group_low == "localphysicaldamage"
    {
        return if base_bucket == "weapon" { 0.86 } else { 0.45 };
    }
    if group_low.contains("spelldamage")
        || group_low.ends_with("damageweaponprefix")
        || stat_low.contains("gain ") && stat_low.contains("as extra ")
    {
        return if base_bucket == "caster" || stat_low.contains("as extra ") {
            0.86
        } else {
            0.40
        };
    }
    if stat_low.contains("effect of socketed") || stat_low.contains("increased global defences") {
        return 0.88;
    }
    if group_low == "increasedlife" {
        return 0.82;
    }
    if group_low.contains("spirit") {
        return 0.84;
    }
    if group_low.contains("resistanceandmax") {
        return 0.80;
    }
    if matches!(
        group_low,
        "fireresistance"
            | "coldresistance"
            | "lightningresistance"
            | "allresistances"
            | "chaosresistance"
    ) {
        return 0.72;
    }
    if group_low.contains("armourappliestoelemental") {
        return 0.76;
    }
    if group_low.contains("localenergyshield") {
        return 0.80;
    }
    if group_low.contains("localphysicaldamagereductionrating")
        || group_low.contains("localevasion")
        || group_low.contains("localarmour")
    {
        return 0.74;
    }
    if group_low.contains("attackspeed")
        || group_low.contains("castspeed")
        || stat_low.contains("skill speed")
        || group_low.contains("criticalstrike")
        || group_low.contains("basecriticalhit")
        || stat_low.contains("critical damage bonus")
    {
        return 0.80;
    }
    if group_low.contains("localfire")
        || group_low.contains("localcold")
        || group_low.contains("locallightning")
        || group_low == "increasedweaponelementaldamagepercent"
    {
        return 0.72;
    }
    if matches!(
        group_low,
        "allattributes" | "strength" | "dexterity" | "intelligence"
    ) {
        return 0.46;
    }
    if group_low == "increasedmana" || group_low == "manaregeneration" {
        return 0.42;
    }
    if group_low.contains("itemfoundrarity") {
        return 0.52;
    }
    if item_type.eq_ignore_ascii_case("Flask") || item_type.eq_ignore_ascii_case("Charm") {
        if stat_low.contains("instant")
            || stat_low.contains("more recovery")
            || stat_low.contains("increased amount recovered")
            || stat_low.contains("increased recovery")
            || group_low.contains("flaskrecovery")
        {
            return 0.82;
        }
        if stat_low.contains("charges")
            || stat_low.contains("duration")
            || stat_low.contains("guard")
            || stat_low.contains("immunity")
            || group_low.contains("flaskcharges")
            || group_low.contains("charm")
        {
            return 0.72;
        }
    }
    if group_low.contains("stunthreshold")
        || group_low.contains("lightradius")
        || group_low.contains("attributerequirements")
    {
        return 0.12;
    }
    0.32
}

fn matches_any_guide_target(group_low: &str, stat_low: &str, guide_tokens: &[String]) -> bool {
    for tok in guide_tokens {
        if stat_low.contains(tok.as_str()) || group_low.contains(tok.as_str()) {
            return true;
        }
        // Common shorthand aliases in build guides
        if (tok == "life" || tok == "max life" || tok == "hp") && group_low == "increasedlife" {
            return true;
        }
        if (tok == "ms" || tok == "move speed" || tok == "movement speed")
            && group_low.contains("movementvelocity")
        {
            return true;
        }
        if (tok == "res" || tok == "resist" || tok == "ele res" || tok == "resistances")
            && (group_low.ends_with("resistance") || group_low == "allresistances")
        {
            return true;
        }
        if (tok == "es" || tok == "energy shield") && group_low.contains("energyshield") {
            return true;
        }
        if (tok == "phys" || tok == "physical" || tok == "pdps")
            && (group_low.contains("physicaldamage") && !group_low.contains("reductionrating"))
        {
            return true;
        }
        if (tok == "skills" || tok == "+skills" || tok == "gem level")
            && group_low.contains("skillgemlevel")
        {
            return true;
        }
    }
    false
}
