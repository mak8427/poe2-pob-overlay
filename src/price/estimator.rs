use crate::affix::{is_downside_mod, is_property_line, max_affix_caps_from_raw};
#[cfg(test)]
use crate::item_text::clean_mod_line;
use crate::item_text::{
    clean_mod_line_fast, first_signed_num as first_signed_number, strip_bracket_markup_fast,
};
use crate::types::{ComparableListing, ItemHeader, PriceBucket, PriceConfidence};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::OnceLock;

const METRIC_KNN_MODEL_JSON: &str = include_str!("../../assets/pricing/metric_knn_v051.json");
const N_NONLINEAR_FEATS: usize = 46;

#[inline]
fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

/// Zero-allocation header slice parser matching `crate::pob::parse_item_header` identically.
#[inline]
fn parse_item_header_slices(item_text: &str) -> (&str, &str, &str, &str) {
    let mut lines = item_text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .peekable();
    let mut item_class = "";
    let mut rarity = "";
    let mut name = "";
    let mut base = "";
    if let Some(&first) = lines.peek()
        && first.starts_with("Item Class:")
    {
        if let Some((_, v)) = first.split_once(':') {
            item_class = v.trim();
        }
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && next.starts_with("Rarity:")
    {
        if let Some((_, v)) = next.split_once(':') {
            rarity = v.trim();
        }
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && !next.starts_with("--------")
    {
        name = next;
        lines.next();
    }
    if let Some(&next) = lines.peek()
        && !next.starts_with("--------")
    {
        base = next;
    }
    (item_class, rarity, name, base)
}

/// Output of [`estimate_offline_price`]: `<1 ms` pure-Rust offline market prior + Split-CQR band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OfflinePriceEstimate {
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    pub confidence: PriceConfidence,
    pub confidence_pct: u8,
}

/// Returns `true` for PoE 2 equipment categories modeled by the embedded offline pricing prior.
pub fn is_offline_model_category(category: &str) -> bool {
    let cat = category.trim();
    starts_with_ascii_ci(cat, "armour.")
        || starts_with_ascii_ci(cat, "weapon.")
        || starts_with_ascii_ci(cat, "accessory.")
        || cat.eq_ignore_ascii_case("jewel")
}

/// Produces an instant `<1 ms` pure-Rust offline market estimate (Q25 Quick-Sell, Q50 Fair Value,
/// Q75 Patient) using the embedded Divine-equivariant learned-Huber prior and Split-CQR margin.
///
/// Returns `None` for Uniques/Relics (priced via economy index or live Trade2 by exact name),
/// non-equipment categories (Currency/Gems/Waystones/Flasks), or invalid outputs.
pub fn estimate_offline_price(
    target: &ItemFeatures,
    rates: &CurrencyRates,
) -> Option<OfflinePriceEstimate> {
    if target.is_unique || target.unidentified || !is_offline_model_category(&target.category) {
        return None;
    }

    // Fast path: full zero-copy Wave-7/8 `POE2M4` 0..1 CDF ensemble with exact finite-sample
    // disjoint Split-CQR `[Q25, Q75]`.
    if let Some(v3) = target.v3_pred {
        let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
            rates.divine_ex
        } else {
            v3.ref_divine_ex
        };
        let shift = (live_div / v3.ref_divine_ex).ln();
        let q50_ln = (v3.q50_ln + shift).clamp(-10.0, 20.0);
        let q25_ln = (v3.q25_ln + shift).min(q50_ln).clamp(-10.0, 20.0);
        let q75_ln = (v3.q75_ln + shift).max(q50_ln).clamp(-10.0, 20.0);
        let quick_sell_ex = q25_ln.exp();
        let fair_ex = q50_ln.exp();
        let patient_ex = q75_ln.exp();
        if fair_ex.is_finite()
            && fair_ex > 0.0
            && quick_sell_ex.is_finite()
            && quick_sell_ex > 0.0
            && patient_ex.is_finite()
            && patient_ex > 0.0
        {
            let confidence_pct =
                (((-0.55 * v3.cat_sigma.max(0.25)).exp() * 65.0).round() as u8).clamp(20, 44);
            return Some(OfflinePriceEstimate {
                quick_sell_ex: quick_sell_ex.min(fair_ex),
                fair_ex,
                patient_ex: patient_ex.max(fair_ex),
                confidence: PriceConfidence::Low,
                confidence_pct,
            });
        }
    }

    // Fallback for raw-JSON synthetic inputs without clipboard/Trade2 payload (`v3_pred == None`).
    let model = learned_metric_model()?;
    let cm = model.category_model(&target.category);
    let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
        rates.divine_ex
    } else {
        model.ref_divine_ex
    };
    let shift = (live_div / model.ref_divine_ex).ln();
    let x_t = target.nonlinear_features();
    let y50_raw = cm.score(&x_t) + shift;
    if !y50_raw.is_finite() {
        return None;
    }

    let prior_sigma = cm.sigma_res.max(0.25);
    let half_band = (0.6745 * prior_sigma + model.cqr_margin.max(0.0)).clamp(0.18, 1.35);
    let q50_ln = y50_raw.clamp(-10.0, 20.0);
    let q25_ln = (q50_ln - half_band).clamp(-10.0, 20.0);
    let q75_ln = (q50_ln + half_band).clamp(-10.0, 20.0);

    let quick_sell_ex = q25_ln.exp();
    let fair_ex = q50_ln.exp();
    let patient_ex = q75_ln.exp();
    if !fair_ex.is_finite()
        || fair_ex <= 0.0
        || !quick_sell_ex.is_finite()
        || quick_sell_ex <= 0.0
        || !patient_ex.is_finite()
        || patient_ex <= 0.0
    {
        return None;
    }

    // Honest offline-only confidence: clearly capped in LOW range until live comps confirm it.
    let confidence_pct = (((-0.55 * prior_sigma).exp() * 65.0).round() as u8).clamp(20, 42);
    Some(OfflinePriceEstimate {
        quick_sell_ex: quick_sell_ex.min(fair_ex),
        fair_ex,
        patient_ex: patient_ex.max(fair_ex),
        confidence: PriceConfidence::Low,
        confidence_pct,
    })
}

/// Live exchange rates normalized into Exalted Orbs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CurrencyRates {
    pub divine_ex: f64,
    pub chaos_ex: f64,
}

impl Default for CurrencyRates {
    fn default() -> Self {
        Self {
            divine_ex: 100.0,
            chaos_ex: 3.0,
        }
    }
}

#[inline]
fn write_price_ex_into(out: &mut String, ex: f64, div_rate: f64) {
    if !ex.is_finite() || ex <= 0.0 {
        out.push_str("0 Ex");
        return;
    }
    if div_rate.is_finite() && div_rate > 1.0 && ex >= div_rate {
        let div = ex / div_rate;
        if div >= 100.0 {
            let _ = write!(out, "{div:.0} Div");
        } else if div >= 10.0 {
            let start = out.len();
            let _ = write!(out, "{div:.1}");
            trim_trailing_zero_from(out, start);
            out.push_str(" Div");
        } else {
            let start = out.len();
            let _ = write!(out, "{div:.2}");
            trim_trailing_zero_from(out, start);
            out.push_str(" Div");
        }
    } else if ex >= 10.0 {
        let _ = write!(out, "{ex:.0} Ex");
    } else if ex >= 1.0 {
        let start = out.len();
        let _ = write!(out, "{ex:.1}");
        trim_trailing_zero_from(out, start);
        out.push_str(" Ex");
    } else {
        let _ = write!(out, "{ex:.2} Ex");
    }
}

/// Formats a price in Exalted Orbs into a compact, player-friendly PoE 2 label (`45 Ex`, `1.5 Div`).
pub fn format_price_ex(ex: f64, div_rate: f64) -> String {
    if !ex.is_finite() || ex <= 0.0 {
        return "0 Ex".to_string();
    }
    let mut out = String::with_capacity(16);
    write_price_ex_into(&mut out, ex, div_rate);
    out
}

#[inline]
fn trim_trailing_zero_from(s: &mut String, start: usize) {
    if s[start..].contains('.') {
        let trimmed_len = start + s[start..].trim_end_matches('0').trim_end_matches('.').len();
        s.truncate(trimmed_len);
    }
}

/// Maps a PoE 2 `Item Class:` string to the official GGG Trade2 category slug.
pub fn map_item_class_to_category(item_class: &str) -> &'static str {
    let s = item_class.trim();
    if s.is_empty() {
        return "";
    }
    // Fast exact path for standard PoE 2 English Item Class strings (zero scan).
    match s {
        "Body Armours" => return "armour.chest",
        "Helmets" => return "armour.helmet",
        "Gloves" => return "armour.gloves",
        "Boots" => return "armour.boots",
        "Bucklers" => return "armour.buckler",
        "Shields" => return "armour.shield",
        "Foci" => return "armour.focus",
        "Quivers" => return "armour.quiver",
        "Rings" => return "accessory.ring",
        "Amulets" => return "accessory.amulet",
        "Belts" => return "accessory.belt",
        "Two Hand Maces" => return "weapon.twomace",
        "One Hand Maces" => return "weapon.onemace",
        "Two Hand Axes" => return "weapon.twoaxe",
        "One Hand Axes" => return "weapon.oneaxe",
        "Two Hand Swords" => return "weapon.twosword",
        "One Hand Swords" => return "weapon.onesword",
        "Crossbows" => return "weapon.crossbow",
        "Bows" => return "weapon.bow",
        "Quarterstaves" => return "weapon.warstaff",
        "Wands" => return "weapon.wand",
        "Sceptres" => return "weapon.sceptre",
        "Staves" => return "weapon.staff",
        "Spears" => return "weapon.spear",
        "Flails" => return "weapon.flail",
        "Daggers" => return "weapon.dagger",
        "Claws" => return "weapon.claw",
        "Talismans" => return "weapon.talisman",
        "Jewels" => return "jewel",
        "Waystones" => return "map.waystone",
        "Stackable Currency" => return "currency",
        _ => {}
    }
    if contains_ascii_ci(s, "body armour") {
        return "armour.chest";
    }
    if contains_ascii_ci(s, "helmet") {
        return "armour.helmet";
    }
    if contains_ascii_ci(s, "glove") {
        return "armour.gloves";
    }
    if contains_ascii_ci(s, "boot") {
        return "armour.boots";
    }
    if contains_ascii_ci(s, "buckler") {
        return "armour.buckler";
    }
    if contains_ascii_ci(s, "shield") {
        return "armour.shield";
    }
    if contains_ascii_ci(s, "foci") || contains_ascii_ci(s, "focus") {
        return "armour.focus";
    }
    if contains_ascii_ci(s, "quiver") {
        return "armour.quiver";
    }
    if contains_ascii_ci(s, "ring") {
        return "accessory.ring";
    }
    if contains_ascii_ci(s, "amulet") {
        return "accessory.amulet";
    }
    if contains_ascii_ci(s, "belt") {
        return "accessory.belt";
    }
    if contains_ascii_ci(s, "two hand mace") {
        return "weapon.twomace";
    }
    if contains_ascii_ci(s, "one hand mace")
        || s.eq_ignore_ascii_case("maces")
        || s.eq_ignore_ascii_case("mace")
    {
        return "weapon.onemace";
    }
    if contains_ascii_ci(s, "two hand axe") {
        return "weapon.twoaxe";
    }
    if contains_ascii_ci(s, "one hand axe")
        || s.eq_ignore_ascii_case("axes")
        || s.eq_ignore_ascii_case("axe")
    {
        return "weapon.oneaxe";
    }
    if contains_ascii_ci(s, "two hand sword") {
        return "weapon.twosword";
    }
    if contains_ascii_ci(s, "one hand sword")
        || s.eq_ignore_ascii_case("swords")
        || s.eq_ignore_ascii_case("sword")
    {
        return "weapon.onesword";
    }
    if contains_ascii_ci(s, "crossbow") {
        return "weapon.crossbow";
    }
    if contains_ascii_ci(s, "bow") {
        return "weapon.bow";
    }
    if contains_ascii_ci(s, "quartersta") || contains_ascii_ci(s, "warsta") {
        return "weapon.warstaff";
    }
    if contains_ascii_ci(s, "wand") {
        return "weapon.wand";
    }
    if contains_ascii_ci(s, "sceptre") {
        return "weapon.sceptre";
    }
    if contains_ascii_ci(s, "staves") || contains_ascii_ci(s, "staff") {
        return "weapon.staff";
    }
    if contains_ascii_ci(s, "spear") {
        return "weapon.spear";
    }
    if contains_ascii_ci(s, "flail") {
        return "weapon.flail";
    }
    if contains_ascii_ci(s, "dagger") {
        return "weapon.dagger";
    }
    if contains_ascii_ci(s, "claw") {
        return "weapon.claw";
    }
    if contains_ascii_ci(s, "talisman") {
        return "weapon.talisman";
    }
    if contains_ascii_ci(s, "jewel") {
        return "jewel";
    }
    if contains_ascii_ci(s, "waystone") {
        return "map.waystone";
    }
    if contains_ascii_ci(s, "tablet") {
        return "map.tablet";
    }
    if contains_ascii_ci(s, "charm") {
        return "flask.charm";
    }
    if contains_ascii_ci(s, "life flask") {
        return "flask.life";
    }
    if contains_ascii_ci(s, "mana flask") {
        return "flask.mana";
    }
    if contains_ascii_ci(s, "flask") {
        return "flask";
    }
    if contains_ascii_ci(s, "gem") {
        return "gem";
    }
    if contains_ascii_ci(s, "currency") {
        return "currency";
    }
    ""
}

/// Normalized feature vector extracted from either clipboard item text or a GGG Trade2 JSON item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFeatures {
    pub category: String,
    pub base_type: String,
    pub is_unique: bool,
    pub ilvl: i64,
    #[serde(default)]
    pub req_lvl: i64,
    pub corrupted: bool,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub sanctified: bool,
    pub sockets: i64,
    pub pdps: f64,
    pub edps: f64,
    pub armour: f64,
    pub evasion: f64,
    pub es: f64,
    pub block: f64,
    pub spirit: f64,
    pub life: f64,
    pub mana: f64,
    pub total_ele_res: f64,
    pub chaos_res: f64,
    pub move_speed: f64,
    pub plus_skills: f64,
    pub attack_cast_speed: f64,
    pub crit: f64,
    pub total_attrs: f64,
    pub rarity_pct: f64,
    pub open_affixes: f64,
    /// `true` when the item is explicitly `Unidentified` (`identified == false` in Trade2 JSON
    /// or `Unidentified` line in clipboard), so mixed-batch hedonic scoring does not score it
    /// as a 0-mod blank rare.
    #[serde(default)]
    pub unidentified: bool,
    /// Precomputed offline `POE2M4` prediction (populated from clipboard or Trade2 JSON).
    #[serde(skip)]
    pub v3_pred: Option<crate::price::model_v3::V3Prediction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemArchetype {
    Boots,
    BodyArmour,
    Helmet,
    Gloves,
    ShieldOrFocus,
    Quiver,
    MartialWeapon,
    CasterWeapon,
    Amulet,
    Ring,
    Belt,
    Jewel,
    Generic,
}

impl ItemFeatures {
    /// Returns `true` for any uncraftable item state (`Corrupted`, `Mirrored`, or `Sanctified`).
    pub fn is_uncraftable(&self) -> bool {
        self.corrupted || self.mirrored || self.sanctified
    }

    /// Extracts normalized features from raw PoE 2 clipboard item text (including `model_v3`).
    #[allow(dead_code)]
    pub fn from_clipboard(raw: &str) -> Self {
        let (item_class, rarity, name, base) = parse_item_header_slices(raw);
        Self::from_clipboard_parts(raw, item_class, rarity, name, base, true)
    }

    /// Extracts normalized features from raw PoE 2 clipboard item text WITHOUT evaluating the
    /// offline `POE2M4` pricing ensemble (for callers like Ange safety and build-wealth estimation
    /// that never consume `v3_pred`).
    pub fn from_clipboard_light(raw: &str) -> Self {
        let (item_class, rarity, name, base) = parse_item_header_slices(raw);
        Self::from_clipboard_parts(raw, item_class, rarity, name, base, false)
    }

    /// Extracts normalized features from raw PoE 2 clipboard item text reusing an already-parsed
    /// [`ItemHeader`] so `PriceService` avoids parsing the header twice on every `Ctrl+C`.
    pub(crate) fn from_clipboard_with_header(raw: &str, hdr: &ItemHeader) -> Self {
        Self::from_clipboard_parts(
            raw,
            &hdr.item_class,
            hdr.rarity.as_str(),
            &hdr.name,
            &hdr.base,
            true,
        )
    }

    fn from_clipboard_parts(
        raw: &str,
        hdr_item_class: &str,
        hdr_rarity: &str,
        hdr_name: &str,
        hdr_base: &str,
        eval_v3: bool,
    ) -> Self {
        let category = map_item_class_to_category(hdr_item_class).to_string();
        let base_type = if !hdr_base.is_empty() {
            hdr_base.to_string()
        } else {
            hdr_name.to_string()
        };

        let mut feat = Self {
            category,
            base_type,
            is_unique: hdr_rarity.eq_ignore_ascii_case("unique")
                || hdr_rarity.eq_ignore_ascii_case("relic"),
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;
        let mut explicit_mod_count = 0usize;
        let mut adv_block_count = 0usize;
        let mut unrevealed_desecrated_lines = 0usize;
        let mut in_flavor_or_note = false;
        let mut unidentified = false;

        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();
        let mut non_empty_sec_idx = 0usize;

        for raw_sec in raw.split("--------") {
            let mut in_rune_adv_block = false;
            let mut has_any = false;
            for line in raw_sec.lines().map(str::trim) {
                if !line.is_empty() {
                    has_any = true;
                    break;
                }
            }
            if !has_any {
                continue;
            }
            let sec_idx = non_empty_sec_idx;
            non_empty_sec_idx += 1;
            // Skip header block (section 0)
            if sec_idx == 0 {
                continue;
            }
            // Skip pure unique flavor-text block (prose with no digits), but NEVER skip
            // `Sockets:` sections (e.g. `Sockets: S S` has no digits!) or item status flags.
            if feat.is_unique
                && raw_sec
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .all(|l| {
                        !l.as_bytes().iter().any(u8::is_ascii_digit)
                            && !starts_with_ascii_ci(l, "sockets:")
                            && !l.eq_ignore_ascii_case("corrupted")
                            && !l.eq_ignore_ascii_case("twice corrupted")
                            && !l.eq_ignore_ascii_case("mirrored")
                            && !l.eq_ignore_ascii_case("sanctified")
                            && !l.eq_ignore_ascii_case("unidentified")
                    })
            {
                continue;
            }

            for line in raw_sec.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if in_flavor_or_note {
                    continue;
                }
                let bytes = line.as_bytes();
                let first_b = bytes[0];
                let last_b = bytes[bytes.len() - 1];
                if first_b == b'{' && last_b == b'}' {
                    in_rune_adv_block = contains_ascii_ci(line, "rune modifier");
                    if contains_ascii_ci(line, "prefix modifier")
                        || contains_ascii_ci(line, "suffix modifier")
                        || contains_ascii_ci(line, "desecrated prefix")
                        || contains_ascii_ci(line, "desecrated suffix")
                    {
                        adv_block_count += 1;
                    }
                    continue;
                }
                if first_b == b'(' && last_b == b')' {
                    // Reminder text
                    continue;
                }
                if line.eq_ignore_ascii_case("desecrated prefix")
                    || line.eq_ignore_ascii_case("desecrated suffix")
                    || line.eq_ignore_ascii_case("unrevealed desecrated prefix")
                    || line.eq_ignore_ascii_case("unrevealed desecrated suffix")
                {
                    unrevealed_desecrated_lines += 1;
                    continue;
                }
                if line.eq_ignore_ascii_case("corrupted")
                    || line.eq_ignore_ascii_case("twice corrupted")
                {
                    feat.corrupted = true;
                    continue;
                }
                if line.eq_ignore_ascii_case("mirrored") {
                    feat.mirrored = true;
                    continue;
                }
                if line.eq_ignore_ascii_case("sanctified") {
                    feat.sanctified = true;
                    continue;
                }
                if line.eq_ignore_ascii_case("unidentified") {
                    unidentified = true;
                    continue;
                }
                if let Some((prop_key_raw, rest)) = line.split_once(':') {
                    let prop_key = prop_key_raw.trim();
                    if prop_key.eq_ignore_ascii_case("note") {
                        in_flavor_or_note = true;
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("item level") {
                        if let Some(v) = parse_leading_number(rest) {
                            feat.ilvl = v.round() as i64;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("requires")
                        || prop_key.eq_ignore_ascii_case("requirements")
                    {
                        if let Some(lv) = parse_inline_req_level(rest) {
                            feat.req_lvl = lv;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("level") {
                        if let Some(v) = parse_leading_number(rest) {
                            feat.req_lvl = v.round() as i64;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("sockets") {
                        // Count ONLY 'S' (rune/soul core) and 'A' (abyssal/augment) tokens;
                        // ignore 'J' jewel sockets (matching `pob::item_parse`).
                        let sa_count = rest
                            .split(|c: char| c.is_whitespace() || c == '-')
                            .filter(|tok| matches!(*tok, "S" | "A"))
                            .count() as i64;
                        feat.sockets = feat.sockets.max(sa_count);
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("armour") {
                        if let Some(v) = parse_leading_number(rest) {
                            feat.armour = v;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("evasion rating")
                        || prop_key.eq_ignore_ascii_case("evasion")
                    {
                        if let Some(v) = parse_leading_number(rest) {
                            feat.evasion = v;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("energy shield") {
                        if let Some(v) = parse_leading_number(rest) {
                            prop_es = v;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("block chance")
                        || prop_key.eq_ignore_ascii_case("chance to block")
                    {
                        if let Some(v) = parse_leading_number(rest) {
                            feat.block = v;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("spirit") {
                        if let Some(v) = parse_leading_number(rest) {
                            prop_spirit = v;
                        }
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("physical damage") {
                        phys_avg += parse_damage_ranges_avg(rest);
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("elemental damage")
                        || prop_key.eq_ignore_ascii_case("fire damage")
                        || prop_key.eq_ignore_ascii_case("cold damage")
                        || prop_key.eq_ignore_ascii_case("lightning damage")
                        || prop_key.eq_ignore_ascii_case("chaos damage")
                    {
                        ele_avg += parse_damage_ranges_avg(rest);
                        continue;
                    } else if prop_key.eq_ignore_ascii_case("attacks per second") {
                        if let Some(v) = parse_leading_number(rest) {
                            aps = v;
                        }
                        continue;
                    }
                }

                if starts_with_ascii_ci(line, "requires ") {
                    let rest = &line["requires ".len()..];
                    if let Some(lv) = parse_inline_req_level(rest) {
                        feat.req_lvl = lv;
                    }
                    continue;
                }

                if in_flavor_or_note || is_property_line(line) || line == hdr_name || line == hdr_base
                {
                    continue;
                }

                let cleaned = clean_mod_line_fast(
                    line,
                    &mut b_stack,
                    &mut c_stack,
                    &mut bracket_buf,
                    &mut clean_buf,
                );
                if is_ignored_clean_mod(cleaned) {
                    continue;
                }

                let is_rune_or_bonded = in_rune_adv_block
                    || crate::item_text::strip_ascii_suffix_ci(line, "(rune)").is_some()
                    || starts_with_ascii_ci(line, "bonded:");
                let is_non_explicit =
                    crate::item_text::strip_ascii_suffix_ci(line, "(implicit)").is_some()
                        || crate::item_text::strip_ascii_suffix_ci(line, "(enchant)").is_some()
                        || is_rune_or_bonded;
                if !is_non_explicit {
                    explicit_mod_count += 1;
                }
                // Never fold removable socketed `(rune)` / `Bonded:` bonuses into native item
                // features: 95% of Trade2 listings have empty sockets, so counting cheap runes
                // inflates search thresholds and matches plain gear against expensive twinks.
                if is_rune_or_bonded {
                    continue;
                }
                accumulate_mod_line_clean(
                    &mut feat,
                    cleaned,
                    &mut mod_spirit,
                    &mut mod_es,
                    &mut low_buf,
                );
            }
        }

        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        feat.es = if prop_es > 0.0 { prop_es } else { mod_es };
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let affix_cap = affix_cap_for(hdr_rarity, &feat.category, &feat.base_type, raw);
        if affix_cap > 0 && !unidentified {
            let used = if adv_block_count > 0 {
                adv_block_count + unrevealed_desecrated_lines
            } else {
                explicit_mod_count + unrevealed_desecrated_lines
            };
            if used > 0 {
                feat.open_affixes = affix_cap.saturating_sub(used) as f64;
            }
        }

        feat.unidentified = unidentified;
        feat.clamp_non_negative();
        if eval_v3 && !unidentified {
            feat.v3_pred = crate::price::model_v3::evaluate_v3_from_clipboard(
                raw,
                &feat.category,
                hdr_rarity,
                hdr_name,
                hdr_base,
            );
        }
        feat
    }

    /// Extracts normalized features from a GGG Trade2 JSON `item` object using the same stat rules.
    #[allow(dead_code)]
    pub fn from_trade_json(item: &Value, fallback_category: &str) -> Self {
        let base_type = item
            .get("baseType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| item.get("typeLine").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();

        let ilvl = item.get("ilvl").and_then(Value::as_i64).unwrap_or(0);
        let corrupted = item
            .get("corrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("doubleCorrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            || item
                .get("double_corrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mirrored = item
            .get("duplicated")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || item
                .get("mirrored")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let sanctified = item
            .get("sanctified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sockets = item
            .get("sockets")
            .and_then(Value::as_array)
            .map_or(0, |arr| {
                arr.iter()
                    .filter(|s| !is_jewel_socket_json(s))
                    .count() as i64
            });

        let category = extract_trade_json_category(item, fallback_category);
        let frame_type = item.get("frameType").and_then(Value::as_u64);
        let is_unique = matches!(frame_type, Some(3 | 9))
            || item
                .get("rarity")
                .and_then(Value::as_str)
                .is_some_and(|r| {
                    r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
                });

        let mut feat = Self {
            category,
            base_type,
            is_unique,
            ilvl,
            corrupted,
            mirrored,
            sanctified,
            sockets,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;

        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();

        if let Some(props) = item.get("properties").and_then(Value::as_array) {
            for prop in props {
                let raw_name = prop
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let clean_name = if raw_name.contains('[') {
                    strip_bracket_markup_fast(raw_name, &mut b_stack, &mut bracket_buf).trim()
                } else {
                    raw_name
                };
                let values = prop.get("values").and_then(Value::as_array);
                let first_val = values
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_array)
                    .and_then(|pair| pair.first())
                    .and_then(Value::as_str)
                    .unwrap_or("");

                if clean_name.eq_ignore_ascii_case("armour") {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.armour = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("evasion rating")
                    || clean_name.eq_ignore_ascii_case("evasion")
                {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.evasion = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("energy shield") {
                    if let Some(v) = parse_leading_number(first_val) {
                        prop_es = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("block chance")
                    || clean_name.eq_ignore_ascii_case("chance to block")
                {
                    if let Some(v) = parse_leading_number(first_val) {
                        feat.block = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("spirit") {
                    if let Some(v) = parse_leading_number(first_val) {
                        prop_spirit = v;
                    }
                } else if clean_name.eq_ignore_ascii_case("physical damage") {
                    if let Some(arr) = values {
                        for pair in arr {
                            if let Some(s) = pair
                                .as_array()
                                .and_then(|p| p.first())
                                .and_then(Value::as_str)
                            {
                                phys_avg += parse_damage_ranges_avg(s);
                            }
                        }
                    }
                } else if clean_name.eq_ignore_ascii_case("elemental damage")
                    || clean_name.eq_ignore_ascii_case("fire damage")
                    || clean_name.eq_ignore_ascii_case("cold damage")
                    || clean_name.eq_ignore_ascii_case("lightning damage")
                    || clean_name.eq_ignore_ascii_case("chaos damage")
                {
                    if let Some(arr) = values {
                        for pair in arr {
                            if let Some(s) = pair
                                .as_array()
                                .and_then(|p| p.first())
                                .and_then(Value::as_str)
                            {
                                ele_avg += parse_damage_ranges_avg(s);
                            }
                        }
                    }
                } else if clean_name.eq_ignore_ascii_case("attacks per second")
                    && let Some(v) = parse_leading_number(first_val)
                {
                    aps = v;
                }
            }
        }

        if let Some(reqs) = item.get("requirements").and_then(Value::as_array) {
            for r in reqs {
                let r_name = r.get("name").and_then(Value::as_str).unwrap_or("").trim();
                if r_name.eq_ignore_ascii_case("level") {
                    if let Some(first_val) = r
                        .get("values")
                        .and_then(Value::as_array)
                        .and_then(|v| v.first())
                        .and_then(Value::as_array)
                        .and_then(|p| p.first())
                        .and_then(Value::as_str)
                        && let Some(lv) = parse_leading_number(first_val)
                    {
                        feat.req_lvl = lv.round() as i64;
                    }
                    break;
                }
            }
        }

        // Compute current-quality DPS from raw `properties` first so Trade2 comps match clipboard
        // quality scaling 1:1. Only fall back to GGG's 20%-quality `extended` stats when raw
        // `properties` were omitted (e.g. minimal payloads / synthetic tests).
        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        let ext_obj = item.get("extended");
        if let Some(ext) = ext_obj {
            if feat.pdps <= 0.0
                && let Some(v) = ext.get("pdps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.pdps = v;
            }
            if feat.edps <= 0.0
                && let Some(v) = ext.get("edps").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.edps = v;
            }
            if feat.armour <= 0.0
                && let Some(v) = ext.get("ar").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.armour = v;
            }
            if feat.evasion <= 0.0
                && let Some(v) = ext.get("ev").and_then(Value::as_f64)
                && v > 0.0
            {
                feat.evasion = v;
            }
            if prop_es <= 0.0
                && let Some(v) = ext.get("es").and_then(Value::as_f64)
                && v > 0.0
            {
                prop_es = v;
            }
        }

        let mut explicit_count = 0usize;
        let mut cap_mod_lines: Vec<String> = Vec::new();
        for (key, is_explicit_key) in [
            ("implicitMods", false),
            ("enchantMods", false),
            ("runeMods", false),
            ("fracturedMods", true),
            ("explicitMods", true),
            ("craftedMods", true),
            ("desecratedMods", true),
        ] {
            if let Some(arr) = item.get(key).and_then(Value::as_array) {
                for m in arr {
                    let mod_str = m
                        .as_str()
                        .or_else(|| m.get("description").and_then(Value::as_str))
                        .or_else(|| m.get("text").and_then(Value::as_str));
                    if let Some(line) = mod_str {
                        let cleaned = clean_mod_line_fast(
                            line,
                            &mut b_stack,
                            &mut c_stack,
                            &mut bracket_buf,
                            &mut clean_buf,
                        );
                        if contains_ascii_ci(cleaned, "modifier") {
                            let tagged = match key {
                                "runeMods" => format!("{cleaned} (rune)"),
                                "enchantMods" => format!("{cleaned} (enchant)"),
                                "implicitMods" => format!("{cleaned} (implicit)"),
                                _ => cleaned.to_string(),
                            };
                            cap_mod_lines.push(tagged);
                        }
                        if is_ignored_clean_mod(cleaned)
                            || key == "runeMods"
                            || starts_with_ascii_ci(cleaned, "bonded:")
                        {
                            continue;
                        }
                        if is_explicit_key {
                            explicit_count += 1;
                        }
                        accumulate_mod_line_clean(
                            &mut feat,
                            cleaned,
                            &mut mod_spirit,
                            &mut mod_es,
                            &mut low_buf,
                        );
                    }
                }
            }
        }

        feat.es = if prop_es > 0.0 { prop_es } else { mod_es };
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let rarity_label = match frame_type {
            Some(1) => "Magic",
            Some(2) => "Rare",
            Some(3 | 9) => "Unique",
            _ => item.get("rarity").and_then(Value::as_str).unwrap_or(""),
        };
        let identified = item
            .get("identified")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let affix_cap = if rarity_label.eq_ignore_ascii_case("rare")
            || rarity_label.eq_ignore_ascii_case("magic")
        {
            if cap_mod_lines.is_empty() {
                // Zero-allocation fast path (>99% of Trade2 listings have no affix-cap modifier).
                let is_jewel = feat.category.starts_with("jewel");
                let is_magic = rarity_label.eq_ignore_ascii_case("magic");
                let static_raw = match (is_jewel, is_magic, feat.corrupted) {
                    (true, true, true) => "Item Class: Jewels\nRarity: Magic\n--------\nCorrupted\n",
                    (true, true, false) => "Item Class: Jewels\nRarity: Magic\n",
                    (true, false, true) => "Item Class: Jewels\nRarity: Rare\n--------\nCorrupted\n",
                    (true, false, false) => "Item Class: Jewels\nRarity: Rare\n",
                    (false, true, true) => "Rarity: Magic\n--------\nCorrupted\n",
                    (false, true, false) => "Rarity: Magic\n",
                    (false, false, true) => "Rarity: Rare\n--------\nCorrupted\n",
                    (false, false, false) => "Rarity: Rare\n",
                };
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, static_raw)
            } else {
                let mut buf = String::with_capacity(64 + cap_mod_lines.len() * 36);
                if feat.category.starts_with("jewel") {
                    buf.push_str("Item Class: Jewels\n");
                }
                let _ = writeln!(buf, "Rarity: {rarity_label}");
                buf.push_str("--------\n");
                for cl in &cap_mod_lines {
                    buf.push_str(cl);
                    buf.push('\n');
                }
                if feat.corrupted {
                    buf.push_str("Corrupted\n");
                }
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, &buf)
            }
        } else {
            0
        };
        if affix_cap > 0 && identified && explicit_count > 0 {
            let ext_prefixes = ext_obj
                .and_then(|e| e.get("prefixes"))
                .and_then(Value::as_u64);
            let ext_suffixes = ext_obj
                .and_then(|e| e.get("suffixes"))
                .and_then(Value::as_u64);
            if let (Some(p), Some(s)) = (ext_prefixes, ext_suffixes) {
                let used = p.saturating_add(s) as usize;
                feat.open_affixes = affix_cap.saturating_sub(used) as f64;
            } else {
                feat.open_affixes = affix_cap.saturating_sub(explicit_count) as f64;
            }
        } else {
            feat.open_affixes = 0.0;
        }

        feat.unidentified = !identified;
        feat.clamp_non_negative();
        if identified {
            feat.v3_pred = crate::price::model_v3::evaluate_v3_from_trade_json_mode(
                item,
                &feat.category,
                crate::price::model_v3::V3EvalMode::NatOnly,
            );
        }
        feat
    }

    /// Extracts normalized features directly from a typed [`TradeFetchItemDto`] without building
    /// an untyped `serde_json::Value` DOM, evaluating `model_v3` in fast `NatOnly` mode.
    pub(crate) fn from_trade_item_dto(
        item: &crate::price::model_v3::TradeFetchItemDto,
        fallback_category: &str,
    ) -> Self {
        let base_type = item
            .base_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(item.type_line.as_deref())
            .unwrap_or("")
            .to_string();

        let ilvl = item.ilvl.unwrap_or(0);
        let corrupted = item.corrupted || item.double_corrupted || item.double_corrupted_snake;
        let mirrored = item.duplicated || item.mirrored;
        let sanctified = item.sanctified;
        let sockets = item
            .sockets
            .iter()
            .filter(|s| !is_jewel_socket_dto(s))
            .count() as i64;

        let category = extract_trade_dto_category(item, fallback_category);
        let frame_type = item.frame_type;
        let is_unique = matches!(frame_type, Some(3 | 9))
            || item.rarity.as_deref().is_some_and(|r| {
                r.eq_ignore_ascii_case("unique") || r.eq_ignore_ascii_case("relic")
            });

        let mut feat = Self {
            category,
            base_type,
            is_unique,
            ilvl,
            corrupted,
            mirrored,
            sanctified,
            sockets,
            ..Default::default()
        };

        let mut prop_spirit = 0.0f64;
        let mut mod_spirit = 0.0f64;
        let mut prop_es = 0.0f64;
        let mut mod_es = 0.0f64;
        let mut phys_avg = 0.0f64;
        let mut ele_avg = 0.0f64;
        let mut aps = 0.0f64;

        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut bracket_buf = String::new();
        let mut clean_buf = String::new();
        let mut low_buf = String::new();

        for req in &item.requirements {
            if req.name.trim().eq_ignore_ascii_case("level") {
                if let Some(first_val) = req.values.first().map(|v| v.0.as_str())
                    && let Some(lv) = parse_leading_number(first_val)
                {
                    feat.req_lvl = lv.round() as i64;
                }
                break;
            }
        }

        for prop in &item.properties {
            let raw_name = prop.name.trim();
            let clean_name = if raw_name.contains('[') {
                strip_bracket_markup_fast(raw_name, &mut b_stack, &mut bracket_buf).trim()
            } else {
                raw_name
            };
            let first_val = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");

            if clean_name.eq_ignore_ascii_case("armour") {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.armour = v;
                }
            } else if clean_name.eq_ignore_ascii_case("evasion rating")
                || clean_name.eq_ignore_ascii_case("evasion")
            {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.evasion = v;
                }
            } else if clean_name.eq_ignore_ascii_case("energy shield") {
                if let Some(v) = parse_leading_number(first_val) {
                    prop_es = v;
                }
            } else if clean_name.eq_ignore_ascii_case("block chance")
                || clean_name.eq_ignore_ascii_case("chance to block")
            {
                if let Some(v) = parse_leading_number(first_val) {
                    feat.block = v;
                }
            } else if clean_name.eq_ignore_ascii_case("spirit") {
                if let Some(v) = parse_leading_number(first_val) {
                    prop_spirit = v;
                }
            } else if clean_name.eq_ignore_ascii_case("physical damage") {
                for pv in &prop.values {
                    if !pv.0.is_empty() {
                        phys_avg += parse_damage_ranges_avg(&pv.0);
                    }
                }
            } else if clean_name.eq_ignore_ascii_case("elemental damage")
                || clean_name.eq_ignore_ascii_case("fire damage")
                || clean_name.eq_ignore_ascii_case("cold damage")
                || clean_name.eq_ignore_ascii_case("lightning damage")
                || clean_name.eq_ignore_ascii_case("chaos damage")
            {
                for pv in &prop.values {
                    if !pv.0.is_empty() {
                        ele_avg += parse_damage_ranges_avg(&pv.0);
                    }
                }
            } else if clean_name.eq_ignore_ascii_case("attacks per second")
                && let Some(v) = parse_leading_number(first_val)
            {
                aps = v;
            }
        }

        // Compute current-quality DPS from raw `properties` first so Trade2 DTO comps match
        // clipboard scaling 1:1; fall back to 20%-quality `extended` only when raw props absent.
        let effective_aps = if aps > 0.0 { aps } else { 1.0 };
        if phys_avg > 0.0 {
            feat.pdps = phys_avg * effective_aps;
        }
        if ele_avg > 0.0 {
            feat.edps = ele_avg * effective_aps;
        }
        if let Some(ref ext) = item.extended {
            if feat.pdps <= 0.0
                && let Some(v) = ext.pdps
                && v > 0.0
            {
                feat.pdps = v;
            }
            if feat.edps <= 0.0
                && let Some(v) = ext.edps
                && v > 0.0
            {
                feat.edps = v;
            }
            if feat.armour <= 0.0
                && let Some(v) = ext.ar
                && v > 0.0
            {
                feat.armour = v;
            }
            if feat.evasion <= 0.0
                && let Some(v) = ext.ev
                && v > 0.0
            {
                feat.evasion = v;
            }
            if prop_es <= 0.0
                && let Some(v) = ext.es
                && v > 0.0
            {
                prop_es = v;
            }
        }

        let mut explicit_count = 0usize;
        let mut cap_mod_lines: Vec<String> = Vec::new();
        for (tag_kind, is_explicit_key, mods) in [
            ("implicit", false, item.implicit_mods.as_slice()),
            ("enchant", false, item.enchant_mods.as_slice()),
            ("rune", false, item.rune_mods.as_slice()),
            ("fractured", true, item.fractured_mods.as_slice()),
            ("explicit", true, item.explicit_mods.as_slice()),
            ("crafted", true, item.crafted_mods.as_slice()),
            ("desecrated", true, item.desecrated_mods.as_slice()),
        ] {
            for m in mods {
                let line = m.text.as_str();
                if line.is_empty() {
                    continue;
                }
                let cleaned = clean_mod_line_fast(
                    line,
                    &mut b_stack,
                    &mut c_stack,
                    &mut bracket_buf,
                    &mut clean_buf,
                );
                if contains_ascii_ci(cleaned, "modifier") {
                    let tagged = match tag_kind {
                        "rune" => format!("{cleaned} (rune)"),
                        "enchant" => format!("{cleaned} (enchant)"),
                        "implicit" => format!("{cleaned} (implicit)"),
                        _ => cleaned.to_string(),
                    };
                    cap_mod_lines.push(tagged);
                }
                if is_ignored_clean_mod(cleaned)
                    || tag_kind == "rune"
                    || starts_with_ascii_ci(cleaned, "bonded:")
                {
                    continue;
                }
                if is_explicit_key {
                    explicit_count += 1;
                }
                accumulate_mod_line_clean(
                    &mut feat,
                    cleaned,
                    &mut mod_spirit,
                    &mut mod_es,
                    &mut low_buf,
                );
            }
        }

        feat.es = if prop_es > 0.0 { prop_es } else { mod_es };
        feat.spirit = if prop_spirit > 0.0 {
            prop_spirit
        } else {
            mod_spirit
        };

        let rarity_label = match frame_type {
            Some(1) => "Magic",
            Some(2) => "Rare",
            Some(3 | 9) => "Unique",
            _ => item.rarity.as_deref().unwrap_or(""),
        };
        let identified = item.identified.unwrap_or(true);
        let affix_cap = if rarity_label.eq_ignore_ascii_case("rare")
            || rarity_label.eq_ignore_ascii_case("magic")
        {
            if cap_mod_lines.is_empty() {
                let is_jewel = feat.category.starts_with("jewel");
                let is_magic = rarity_label.eq_ignore_ascii_case("magic");
                let static_raw = match (is_jewel, is_magic, feat.corrupted) {
                    (true, true, true) => "Item Class: Jewels\nRarity: Magic\n--------\nCorrupted\n",
                    (true, true, false) => "Item Class: Jewels\nRarity: Magic\n",
                    (true, false, true) => "Item Class: Jewels\nRarity: Rare\n--------\nCorrupted\n",
                    (true, false, false) => "Item Class: Jewels\nRarity: Rare\n",
                    (false, true, true) => "Rarity: Magic\n--------\nCorrupted\n",
                    (false, true, false) => "Rarity: Magic\n",
                    (false, false, true) => "Rarity: Rare\n--------\nCorrupted\n",
                    (false, false, false) => "Rarity: Rare\n",
                };
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, static_raw)
            } else {
                let mut buf = String::with_capacity(64 + cap_mod_lines.len() * 36);
                if feat.category.starts_with("jewel") {
                    buf.push_str("Item Class: Jewels\n");
                }
                let _ = writeln!(buf, "Rarity: {rarity_label}");
                buf.push_str("--------\n");
                for cl in &cap_mod_lines {
                    buf.push_str(cl);
                    buf.push('\n');
                }
                if feat.corrupted {
                    buf.push_str("Corrupted\n");
                }
                affix_cap_for(rarity_label, &feat.category, &feat.base_type, &buf)
            }
        } else {
            0
        };
        if affix_cap > 0 && identified && explicit_count > 0 {
            let ext_prefixes = item.extended.as_ref().and_then(|e| e.prefixes);
            let ext_suffixes = item.extended.as_ref().and_then(|e| e.suffixes);
            if let (Some(p), Some(s)) = (ext_prefixes, ext_suffixes) {
                let used = p.saturating_add(s) as usize;
                feat.open_affixes = affix_cap.saturating_sub(used) as f64;
            } else {
                feat.open_affixes = affix_cap.saturating_sub(explicit_count) as f64;
            }
        } else {
            feat.open_affixes = 0.0;
        }

        feat.unidentified = !identified;
        feat.clamp_non_negative();
        if identified {
            feat.v3_pred = crate::price::model_v3::evaluate_v3_from_trade_item_dto(
                item,
                &feat.category,
                crate::price::model_v3::V3EvalMode::NatOnly,
            );
        }
        feat
    }

    fn clamp_non_negative(&mut self) {
        self.pdps = non_neg_finite(self.pdps);
        self.edps = non_neg_finite(self.edps);
        self.armour = non_neg_finite(self.armour);
        self.evasion = non_neg_finite(self.evasion);
        self.es = non_neg_finite(self.es);
        self.block = non_neg_finite(self.block);
        self.spirit = non_neg_finite(self.spirit);
        self.life = non_neg_finite(self.life);
        self.mana = non_neg_finite(self.mana);
        self.total_ele_res = non_neg_finite(self.total_ele_res);
        self.chaos_res = non_neg_finite(self.chaos_res);
        self.move_speed = non_neg_finite(self.move_speed);
        self.plus_skills = non_neg_finite(self.plus_skills);
        self.attack_cast_speed = non_neg_finite(self.attack_cast_speed);
        self.crit = non_neg_finite(self.crit);
        self.total_attrs = non_neg_finite(self.total_attrs);
        self.rarity_pct = non_neg_finite(self.rarity_pct);
        self.open_affixes = non_neg_finite(self.open_affixes);
    }

    #[inline]
    fn archetype(&self) -> ItemArchetype {
        let cat = self.category.as_str();
        // Fast exact path for canonical lowercase Trade2 category slugs (zero allocation).
        match cat {
            "armour.boots" => return ItemArchetype::Boots,
            "armour.chest" => return ItemArchetype::BodyArmour,
            "armour.helmet" => return ItemArchetype::Helmet,
            "armour.gloves" => return ItemArchetype::Gloves,
            "armour.shield" | "armour.buckler" | "armour.focus" => {
                return ItemArchetype::ShieldOrFocus;
            }
            "armour.quiver" => return ItemArchetype::Quiver,
            "weapon.wand" | "weapon.staff" | "weapon.sceptre" => {
                return ItemArchetype::CasterWeapon;
            }
            "weapon.onemace" | "weapon.twomace" | "weapon.oneaxe" | "weapon.twoaxe"
            | "weapon.onesword" | "weapon.twosword" | "weapon.bow" | "weapon.crossbow"
            | "weapon.warstaff" | "weapon.quarterstaff" | "weapon.spear" | "weapon.flail"
            | "weapon.dagger" | "weapon.claw" | "weapon.talisman" => {
                return ItemArchetype::MartialWeapon;
            }
            "accessory.amulet" => return ItemArchetype::Amulet,
            "accessory.ring" => return ItemArchetype::Ring,
            "accessory.belt" => return ItemArchetype::Belt,
            "jewel" => return ItemArchetype::Jewel,
            _ => {}
        }
        if contains_ascii_ci(cat, "boot") {
            ItemArchetype::Boots
        } else if contains_ascii_ci(cat, "chest") || contains_ascii_ci(cat, "body") {
            ItemArchetype::BodyArmour
        } else if contains_ascii_ci(cat, "helmet") {
            ItemArchetype::Helmet
        } else if contains_ascii_ci(cat, "glove") {
            ItemArchetype::Gloves
        } else if contains_ascii_ci(cat, "shield")
            || contains_ascii_ci(cat, "buckler")
            || contains_ascii_ci(cat, "focus")
        {
            ItemArchetype::ShieldOrFocus
        } else if contains_ascii_ci(cat, "quiver") {
            ItemArchetype::Quiver
        } else if contains_ascii_ci(cat, "wand")
            || contains_ascii_ci(cat, "sceptre")
            || (contains_ascii_ci(cat, "staff")
                && !contains_ascii_ci(cat, "warstaff")
                && !contains_ascii_ci(cat, "quarter"))
        {
            ItemArchetype::CasterWeapon
        } else if starts_with_ascii_ci(cat, "weapon") {
            ItemArchetype::MartialWeapon
        } else if contains_ascii_ci(cat, "amulet") {
            ItemArchetype::Amulet
        } else if contains_ascii_ci(cat, "ring") {
            ItemArchetype::Ring
        } else if contains_ascii_ci(cat, "belt") {
            ItemArchetype::Belt
        } else if starts_with_ascii_ci(cat, "jewel") {
            ItemArchetype::Jewel
        } else {
            ItemArchetype::Generic
        }
    }

    /// Visits `(value_self, value_other, scale, weight)` entries strictly for features relevant
    /// to this item's category archetype with zero heap allocations.
    #[inline]
    fn for_each_relevant_feature(
        &self,
        other: Option<&Self>,
        mut visit: impl FnMut(f64, f64, f64, f64),
    ) {
        let mut emit = |a: f64, b: f64, scale: f64, weight: f64| {
            visit(a, b, scale, weight);
        };
        let sockets = |s: &Self| s.sockets.max(0) as f64;
        let ilvl_bonus = |s: &Self| (s.ilvl.saturating_sub(65)).max(0) as f64;

        macro_rules! p {
            ($field:ident, $scale:expr, $weight:expr) => {
                emit(self.$field, other.map_or(0.0, |o| o.$field), $scale, $weight);
            };
        }

        match self.archetype() {
            ItemArchetype::Boots => {
                p!(move_speed, 35.0, 3.0);
                p!(life, 120.0, 2.0);
                p!(total_ele_res, 90.0, 2.0);
                p!(chaos_res, 30.0, 1.4);
                p!(es, 200.0, 1.2);
                p!(armour, 400.0, 0.8);
                p!(evasion, 400.0, 0.8);
                p!(mana, 120.0, 0.5);
                p!(total_attrs, 50.0, 0.6);
                p!(rarity_pct, 25.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.2);
            }
            ItemArchetype::BodyArmour => {
                p!(es, 650.0, 2.2);
                p!(armour, 1400.0, 1.5);
                p!(evasion, 1400.0, 1.5);
                p!(spirit, 60.0, 2.0);
                p!(life, 160.0, 2.2);
                p!(total_ele_res, 100.0, 2.0);
                p!(chaos_res, 35.0, 1.4);
                p!(total_attrs, 60.0, 0.7);
                emit(sockets(self), other.map_or(0.0, sockets), 2.0, 0.5);
                p!(open_affixes, 2.0, 0.35);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.2);
            }
            ItemArchetype::Helmet => {
                p!(plus_skills, 2.0, 2.5);
                p!(es, 350.0, 2.0);
                p!(life, 140.0, 2.0);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.3);
                p!(rarity_pct, 30.0, 1.5);
                p!(armour, 500.0, 1.0);
                p!(evasion, 500.0, 1.0);
                p!(crit, 30.0, 1.0);
                p!(mana, 140.0, 0.7);
                p!(total_attrs, 50.0, 0.6);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Gloves => {
                p!(plus_skills, 2.0, 2.8);
                p!(attack_cast_speed, 16.0, 1.8);
                p!(life, 120.0, 1.8);
                p!(total_ele_res, 90.0, 1.7);
                p!(chaos_res, 30.0, 1.2);
                p!(es, 220.0, 1.3);
                p!(armour, 400.0, 0.8);
                p!(evasion, 400.0, 0.8);
                p!(crit, 30.0, 0.9);
                p!(rarity_pct, 25.0, 0.9);
                p!(total_attrs, 50.0, 0.6);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::ShieldOrFocus => {
                p!(plus_skills, 2.0, 2.6);
                p!(es, 350.0, 2.0);
                p!(block, 35.0, 1.8);
                p!(armour, 700.0, 1.4);
                p!(evasion, 600.0, 1.2);
                p!(life, 140.0, 1.8);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.2);
                p!(attack_cast_speed, 20.0, 1.2);
                p!(crit, 40.0, 1.0);
                p!(spirit, 40.0, 1.0);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Quiver => {
                p!(plus_skills, 2.0, 3.0);
                p!(attack_cast_speed, 16.0, 1.8);
                p!(crit, 40.0, 1.6);
                p!(pdps, 40.0, 1.2);
                p!(edps, 60.0, 1.2);
                p!(life, 100.0, 1.2);
                p!(total_attrs, 50.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::MartialWeapon => {
                p!(pdps, 450.0, 3.2);
                p!(edps, 450.0, 2.8);
                p!(plus_skills, 4.0, 2.5);
                p!(crit, 40.0, 1.5);
                p!(attack_cast_speed, 25.0, 1.2);
                emit(sockets(self), other.map_or(0.0, sockets), 2.0, 0.6);
                p!(total_attrs, 50.0, 0.5);
                p!(open_affixes, 2.0, 0.3);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.25);
            }
            ItemArchetype::CasterWeapon => {
                p!(plus_skills, 4.0, 3.5);
                p!(spirit, 140.0, 2.4);
                p!(attack_cast_speed, 25.0, 1.8);
                p!(crit, 60.0, 1.5);
                p!(mana, 150.0, 1.0);
                p!(total_attrs, 50.0, 0.7);
                p!(open_affixes, 2.0, 0.3);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.25);
            }
            ItemArchetype::Amulet => {
                p!(plus_skills, 3.0, 3.5);
                p!(spirit, 50.0, 2.6);
                p!(life, 130.0, 1.8);
                p!(total_ele_res, 90.0, 1.6);
                p!(total_attrs, 70.0, 1.5);
                p!(rarity_pct, 35.0, 1.4);
                p!(chaos_res, 30.0, 1.3);
                p!(es, 60.0, 1.2);
                p!(crit, 35.0, 1.0);
                p!(mana, 140.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Ring => {
                p!(total_ele_res, 100.0, 2.2);
                p!(life, 120.0, 2.0);
                p!(rarity_pct, 35.0, 1.8);
                p!(chaos_res, 30.0, 1.6);
                p!(total_attrs, 65.0, 1.5);
                p!(attack_cast_speed, 12.0, 1.2);
                p!(mana, 130.0, 1.0);
                p!(pdps, 30.0, 0.8);
                p!(edps, 40.0, 0.8);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Belt => {
                p!(life, 140.0, 2.2);
                p!(total_ele_res, 90.0, 2.0);
                p!(chaos_res, 30.0, 1.5);
                p!(total_attrs, 50.0, 1.2);
                p!(mana, 120.0, 0.8);
                p!(rarity_pct, 25.0, 0.8);
                p!(armour, 250.0, 0.6);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Jewel => {
                p!(crit, 30.0, 1.8);
                p!(attack_cast_speed, 8.0, 1.8);
                p!(es, 20.0, 1.6);
                p!(move_speed, 5.0, 1.5);
                p!(life, 20.0, 1.4);
                p!(total_ele_res, 30.0, 1.2);
                p!(chaos_res, 15.0, 1.2);
                p!(total_attrs, 20.0, 1.0);
                p!(rarity_pct, 15.0, 1.0);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Generic => {
                p!(plus_skills, 3.0, 2.5);
                p!(pdps, 450.0, 2.0);
                p!(edps, 450.0, 2.0);
                p!(move_speed, 35.0, 2.0);
                p!(spirit, 60.0, 2.0);
                p!(life, 130.0, 1.8);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.3);
                p!(es, 300.0, 1.2);
                p!(armour, 600.0, 1.0);
                p!(evasion, 600.0, 1.0);
                p!(attack_cast_speed, 20.0, 1.2);
                p!(crit, 40.0, 1.2);
                p!(total_attrs, 60.0, 1.0);
                p!(rarity_pct, 30.0, 1.0);
            }
        }
    }

    /// Clean category-aware scalar quality metric combining the relevant normalized stats.
    /// Typically ranges from ~0.3 (low rare) to ~3.5 (mirror-tier rare), so roll upgrades
    /// cleanly exceed the `0.12` Theil-Sen separation threshold.
    pub fn quality_score(&self) -> f64 {
        let mut weighted_sum = 0.0f64;
        self.for_each_relevant_feature(None, |val, _, scale, weight| {
            weighted_sum += weight * (val / scale).clamp(0.0, 3.0);
        });
        // Divide by a stable category normalization constant (~4.5) so typical items span ~0.5..3.0.
        weighted_sum / 4.5
    }

    /// True when the item is a PoE 2 Runeforged / Runemastered variant (special augmented
    /// socket/rune scaling that trades in a separate tier from plain craftable bases).
    pub fn is_runeforged(&self) -> bool {
        starts_with_ascii_ci(&self.base_type, "runeforged ")
            || starts_with_ascii_ci(&self.base_type, "runemastered ")
    }

    /// Weighted normalized L2 distance across category-relevant features, ignoring irrelevant
    /// stats (like pDPS on boots or Armour on rings).
    pub fn feature_distance(&self, other: &ItemFeatures) -> f64 {
        let mut sq_sum = 0.0f64;
        let mut active_w = 0.0f64;
        self.for_each_relevant_feature(Some(other), |a, b, scale, weight| {
            if a > 0.0 || b > 0.0 {
                let diff = (a - b) / scale;
                sq_sum += weight * diff * diff;
                active_w += weight;
            }
        });
        // Structural penalties for special item variants (Corrupted/Mirrored/Sanctified,
        // Runeforged/Runemastered) and base-type mismatches so plain gear does not treat
        // corrupted or Runeforged twink variants as 95% identical twins.
        if self.is_uncraftable() != other.is_uncraftable() {
            sq_sum += 0.55;
            active_w += 0.7;
        }
        if self.is_runeforged() != other.is_runeforged() {
            sq_sum += 1.0;
            active_w += 1.0;
        }
        if !self.base_type.is_empty()
            && !other.base_type.is_empty()
            && !self.base_type.eq_ignore_ascii_case(&other.base_type)
            && matches!(
                self.archetype(),
                ItemArchetype::MartialWeapon
                    | ItemArchetype::CasterWeapon
                    | ItemArchetype::BodyArmour
                    | ItemArchetype::ShieldOrFocus
            )
        {
            sq_sum += 0.16;
            active_w += 0.4;
        }

        let denom = active_w.max(4.0);
        (sq_sum / denom).sqrt()
    }

    /// Pure-arithmetic 46-dimensional nonlinear PoE 2 feature vector matching
    /// `tests/train_pricing_model.py::extract_nonlinear_features` bit-for-bit.
    pub fn nonlinear_features(&self) -> [f64; N_NONLINEAR_FEATS] {
        let ilvl_a = ((self.ilvl as f64) - 65.0).max(0.0);
        let ilvl_ge81 = if self.ilvl >= 81 { 1.0 } else { 0.0 };
        let sock = self.sockets.max(0) as f64;
        let sock_ge2 = if self.sockets >= 2 { 1.0 } else { 0.0 };
        let pdps = non_neg_finite(self.pdps);
        let edps = non_neg_finite(self.edps);
        let arm = non_neg_finite(self.armour);
        let eva = non_neg_finite(self.evasion);
        let es = non_neg_finite(self.es);
        let blk = non_neg_finite(self.block);
        let blk_a = (blk - 20.0).max(0.0);
        let spi = non_neg_finite(self.spirit);
        let life = non_neg_finite(self.life);
        let mana = non_neg_finite(self.mana);
        let eres = non_neg_finite(self.total_ele_res);
        let cres = non_neg_finite(self.chaos_res);
        let ms = non_neg_finite(self.move_speed);
        let skl = non_neg_finite(self.plus_skills);
        let spd = non_neg_finite(self.attack_cast_speed);
        let crit = non_neg_finite(self.crit);
        let attrs = non_neg_finite(self.total_attrs);
        let rar = non_neg_finite(self.rarity_pct);
        let open_af = non_neg_finite(self.open_affixes);
        let full6 = if open_af <= 0.5 { 1.0 } else { 0.0 };
        let corr = if self.is_uncraftable() { 1.0 } else { 0.0 };
        let qual = non_neg_finite(self.quality_score());
        let blk_19 = (blk - 19.0).max(0.0);

        [
            ilvl_a / 20.0,
            ilvl_ge81,
            sock,
            sock_ge2,
            pdps.ln_1p(),
            edps.ln_1p(),
            arm.ln_1p(),
            eva.ln_1p(),
            es.ln_1p(),
            blk_a / 15.0,
            spi / 45.0,
            life / 100.0,
            mana.ln_1p(),
            eres / 90.0,
            cres / 30.0,
            ms / 30.0,
            skl,
            spd / 15.0,
            crit / 35.0,
            attrs / 50.0,
            rar / 30.0,
            open_af,
            full6,
            corr,
            pdps / 350.0,
            edps / 250.0,
            (arm + eva) / 800.0,
            es / 300.0,
            // Nonlinear pairwise & 3-way synergies (18)
            (ms / 30.0) * (life / 85.0),
            (ms / 30.0) * (eres / 90.0),
            (ms / 30.0) * (life / 85.0) * (eres / 95.0),
            (if ms >= 30.0 { 1.0 } else { 0.0 }) * (cres / 25.0),
            (life / 85.0) * (eres / 95.0),
            (life / 85.0) * (cres / 30.0),
            (rar / 30.0) * (eres / 95.0),
            (pdps / 350.0) * (1.0 + 0.5 * skl),
            (pdps / 350.0) * (crit / 40.0),
            (edps / 250.0) * (spd / 20.0),
            (arm / 500.0) * (blk_19 / 15.0),
            (arm / 550.0) * (blk_19 / 15.0) * (life / 100.0),
            (spi / 45.0) * skl,
            (spi / 45.0) * (es / 500.0 + life / 130.0),
            (skl / 2.0) * (crit / 40.0),
            (ilvl_a / 20.0) * qual,
            sock * (1.0 + 0.5 * skl),
            qual,
        ]
    }

    /// Concise one-line stat summary for display in comparable listing rows.
    pub fn summarize(&self) -> String {
        let mut out = String::with_capacity(32);
        let mut count = 0usize;
        macro_rules! push_part {
            ($($arg:tt)*) => {
                if count < 4 {
                    if count > 0 {
                        out.push_str(" · ");
                    }
                    let _ = write!(out, $($arg)*);
                    count += 1;
                }
            };
        }
        match self.archetype() {
            ItemArchetype::MartialWeapon => {
                if self.pdps >= 20.0 {
                    push_part!("{:.0} pDPS", self.pdps);
                }
                if self.edps >= 20.0 {
                    push_part!("{:.0} eDPS", self.edps);
                }
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.crit >= 10.0 {
                    push_part!("{:.0} Crit", self.crit);
                }
            }
            ItemArchetype::CasterWeapon => {
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.spirit >= 10.0 {
                    push_part!("{:.0} Spirit", self.spirit);
                }
                if self.attack_cast_speed >= 5.0 {
                    push_part!("{:.0}% Speed", self.attack_cast_speed);
                }
                if self.crit >= 10.0 {
                    push_part!("{:.0} Crit", self.crit);
                }
            }
            _ => {
                if self.move_speed >= 5.0 {
                    push_part!("{:.0}% MS", self.move_speed);
                }
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.spirit >= 10.0 {
                    push_part!("{:.0} Spirit", self.spirit);
                }
                if self.life >= 20.0 {
                    push_part!("{:.0} Life", self.life);
                }
                if self.es >= 80.0 {
                    push_part!("{:.0} ES", self.es);
                } else if self.armour >= 200.0 {
                    push_part!("{:.0} AR", self.armour);
                } else if self.evasion >= 200.0 {
                    push_part!("{:.0} EV", self.evasion);
                }
                if self.block >= 20.0 {
                    push_part!("{:.0}% Blk", self.block);
                }
                if self.total_ele_res >= 15.0 {
                    push_part!("{:.0}% Res", self.total_ele_res);
                }
                if self.chaos_res >= 10.0 {
                    push_part!("{:.0}% Chaos", self.chaos_res);
                }
                if self.rarity_pct >= 12.0 {
                    push_part!("{:.0}% IIR", self.rarity_pct);
                }
                if self.total_attrs >= 25.0 {
                    push_part!("{:.0} Attrs", self.total_attrs);
                }
            }
        }
        if count < 4 {
            if self.corrupted {
                push_part!("Corrupted");
            } else if self.mirrored {
                push_part!("Mirrored");
            } else if self.sanctified {
                push_part!("Sanctified");
            }
        }
        if count == 0 {
            if !self.base_type.is_empty() {
                let _ = write!(out, "{} (iLvl {})", self.base_type, self.ilvl);
            } else {
                out.push_str("Comparable listing");
            }
        }
        out
    }
}

/// Normalized market listing input to the robust valuation estimator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MarketListing {
    pub price_ex: f64,
    pub price_display: String,
    pub seller_hash: String,
    pub is_instant: bool,
    pub is_online: bool,
    pub is_afk: bool,
    pub age_hours: f64,
    pub age_label: String,
    pub features: ItemFeatures,
    pub summary: String,
    #[serde(default)]
    pub listing_url: Option<String>,
}

/// Tunable parameters for the 5-stage SOTA robust market valuation pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EstimatorParams {
    pub fixer_ratio: f64,
    pub fixer_min_age_hours: f64,
    pub mad_floor: f64,
    pub mad_z_low: f64,
    pub mad_z_high: f64,
    pub in_person_weight: f64,
    pub afk_weight: f64,
    pub instant_age_decay: f64,
    pub in_person_age_decay: f64,
    pub sim_sigma: f64,
    pub theil_sen_min_dq: f64,
    pub theil_sen_max_slope: f64,
    pub theil_sen_max_shift: f64,
    /// Total Trade2 search matches (`live.total_matches`), used to gate loose-query comp weight
    /// (`q_gate = 1 / (1 + total_matches / 150)`) so broad 5,000-match queries never degrade `v3`.
    #[serde(default)]
    pub query_total: Option<u64>,
}

impl Default for EstimatorParams {
    fn default() -> Self {
        Self {
            fixer_ratio: 0.48,
            fixer_min_age_hours: 0.75,
            mad_floor: 0.16,
            mad_z_low: 2.5,
            mad_z_high: 3.05,
            in_person_weight: 0.65,
            afk_weight: 0.25,
            instant_age_decay: 0.12,
            in_person_age_decay: 0.05,
            sim_sigma: 0.55,
            theil_sen_min_dq: 0.08,
            theil_sen_max_slope: 2.5,
            theil_sen_max_shift: 1.25,
            query_total: None,
        }
    }
}

/// Output produced by [`estimate_market_price`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EstimatorOutput {
    pub ok: bool,
    pub quick_sell_ex: f64,
    pub fair_ex: f64,
    pub patient_ex: f64,
    pub confidence: PriceConfidence,
    pub confidence_pct: u8,
    /// Effective live comparable blend weight `lam` (`0.0..=1.0`); values `< 0.15` indicate
    /// the estimate is dominated by the offline prior rather than live Trade2 comps.
    #[serde(default)]
    pub live_weight: f64,
    pub comp_count: usize,
    pub instant_count: usize,
    pub in_person_count: usize,
    pub filtered_outliers: usize,
    pub fixer_warning: Option<String>,
    pub histogram: Vec<PriceBucket>,
    pub comps: Vec<ComparableListing>,
    #[serde(default)]
    pub sellability: Option<crate::types::SellabilityInfo>,
}

struct DedupEntry<'a> {
    listing: &'a MarketListing,
    seller_count: usize,
    rejected_reason: Option<&'static str>,
}

struct WeightedInlier {
    ln_price: f64,
    price_ex: f64,
    weight: f64,
    evidence_mass: f64,
    ceiling_mass: f64,
    quality: f64,
    h_score: f64,
    sim_display: f64,
    is_instant: bool,
    is_fresh_or_instant: bool,
    is_uncraftable: bool,
}

/// Reusable scratch buffers shared across Stages 2–5 of `estimate_market_price` to eliminate
/// repeated per-stage temporary `Vec` allocations.
struct EstScratch {
    idx_a: Vec<usize>,
    idx_b: Vec<usize>,
    order: Vec<usize>,
    f_a: Vec<f64>,
    f_b: Vec<f64>,
    f_c: Vec<f64>,
    f_d: Vec<f64>,
    res: Vec<f64>,
    sort_buf: Vec<f64>,
    dev_buf: Vec<f64>,
    slopes: Vec<f64>,
    pairs: Vec<(f64, f64)>,
}

impl EstScratch {
    fn with_capacity(n: usize, is_unique: bool) -> Self {
        Self {
            idx_a: Vec::with_capacity(n),
            idx_b: Vec::with_capacity(n),
            order: if is_unique { Vec::new() } else { Vec::with_capacity(n) },
            f_a: Vec::with_capacity(n),
            f_b: if is_unique { Vec::new() } else { Vec::with_capacity(n) },
            f_c: if is_unique { Vec::new() } else { Vec::with_capacity(n) },
            f_d: if is_unique { Vec::new() } else { Vec::with_capacity(n) },
            res: Vec::with_capacity(n),
            sort_buf: Vec::with_capacity(n),
            dev_buf: Vec::with_capacity(n),
            slopes: Vec::new(),
            pairs: Vec::with_capacity(n),
        }
    }
}

// =============================================================================
// Zero-Dependency Embedded Learned-Huber-Metric k-NN + Split-CQR Model (v0.5.1)
// =============================================================================

#[derive(Debug, Deserialize)]
struct CompactCategoryPayload {
    b: f64,
    s: f64,
    d: f64,
    #[serde(default)]
    m: Option<u64>,
    #[serde(default)]
    w: Vec<(usize, f64)>,
}

#[derive(Debug, Deserialize)]
struct CompactMetricModelPayload {
    #[serde(default)]
    v: u32,
    #[serde(default)]
    split: String,
    #[serde(default = "default_ref_divine_ex")]
    ref_divine_ex: f64,
    #[serde(default)]
    age_lambda: f64,
    #[serde(default)]
    beta_age: f64,
    p: Vec<f64>,
    sd: Vec<f64>,
    g: CompactCategoryPayload,
    #[serde(default)]
    c: HashMap<String, CompactCategoryPayload>,
}

fn default_ref_divine_ex() -> f64 {
    100.0
}

#[derive(Debug, Clone)]
struct CategoryMetricModel {
    intercept: f64,
    beta_raw: [f64; N_NONLINEAR_FEATS],
    metric_raw: [f64; N_NONLINEAR_FEATS],
    metric_denom: f64,
    sigma_res: f64,
}

impl CategoryMetricModel {
    fn score(&self, x: &[f64; N_NONLINEAR_FEATS]) -> f64 {
        let mut s = self.intercept;
        for (&xk, &bk) in x.iter().zip(self.beta_raw.iter()) {
            s += xk * bk;
        }
        s
    }

    fn mahal_d2(&self, a: &[f64; N_NONLINEAR_FEATS], b: &[f64; N_NONLINEAR_FEATS]) -> f64 {
        let mut acc = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            let diff = a[k] - b[k];
            acc += diff * diff * self.metric_raw[k];
        }
        acc / self.metric_denom
    }
}

#[derive(Debug, Clone)]
struct LearnedMetricModel {
    #[allow(dead_code)]
    version: u32,
    #[allow(dead_code)]
    split: String,
    ref_divine_ex: f64,
    #[allow(dead_code)]
    age_lambda: f64,
    #[allow(dead_code)]
    beta_age: f64,
    sim_sigma: f64,
    prior_c: f64,
    ts_shrink: f64,
    iqr_blend: f64,
    cqr_margin: f64,
    kappa_shift: f64,
    global: CategoryMetricModel,
    categories: HashMap<String, CategoryMetricModel>,
}

impl LearnedMetricModel {
    fn parse_json(raw: &str) -> Option<Self> {
        let payload: CompactMetricModelPayload = serde_json::from_str(raw).ok()?;
        if payload.sd.len() != N_NONLINEAR_FEATS || payload.p.len() < 5 {
            return None;
        }
        let all_feats_mask: u64 = (1u64 << N_NONLINEAR_FEATS) - 1;
        let mut g_std = [1.0f64; N_NONLINEAR_FEATS];
        for (k, &v) in payload.sd.iter().enumerate() {
            g_std[k] = if v.is_finite() && v > 1e-6 { v } else { 1.0 };
        }

        let mut g_beta = [0.0f64; N_NONLINEAR_FEATS];
        for &(k, val) in &payload.g.w {
            if k < N_NONLINEAR_FEATS && val.is_finite() {
                g_beta[k] = val;
            }
        }
        let g_mask = payload.g.m.unwrap_or(all_feats_mask);
        let mut g_metric = [0.0f64; N_NONLINEAR_FEATS];
        let mut g_denom_calc = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            if ((g_mask >> k) & 1) != 0 {
                g_metric[k] = g_beta[k].abs() / g_std[k];
                g_denom_calc += g_beta[k].abs() * g_std[k];
            }
        }
        let g_metric_denom = if g_denom_calc.is_finite() && g_denom_calc > 1e-6 {
            g_denom_calc
        } else if payload.g.d.is_finite() && payload.g.d > 1e-6 {
            payload.g.d
        } else {
            1.0
        };
        let global = CategoryMetricModel {
            intercept: if payload.g.b.is_finite() { payload.g.b } else { 0.0 },
            beta_raw: g_beta,
            metric_raw: g_metric,
            metric_denom: g_metric_denom,
            sigma_res: if payload.g.s.is_finite() && payload.g.s > 0.15 {
                payload.g.s
            } else {
                1.0
            },
        };

        let mut categories = HashMap::with_capacity(payload.c.len());
        for (cat, cp) in payload.c {
            let mut c_beta = g_beta;
            for &(k, dv) in &cp.w {
                if k < N_NONLINEAR_FEATS && dv.is_finite() {
                    c_beta[k] += dv;
                }
            }
            let c_mask = cp.m.unwrap_or(all_feats_mask);
            let mut c_metric = [0.0f64; N_NONLINEAR_FEATS];
            let mut c_denom_calc = 0.0f64;
            for k in 0..N_NONLINEAR_FEATS {
                if ((c_mask >> k) & 1) != 0 {
                    c_metric[k] = c_beta[k].abs() / g_std[k];
                    c_denom_calc += c_beta[k].abs() * g_std[k];
                }
            }
            let (final_metric, final_denom) = if c_denom_calc.is_finite() && c_denom_calc > 1e-6 {
                (c_metric, c_denom_calc)
            } else {
                (global.metric_raw, global.metric_denom)
            };
            categories.insert(
                normalize_category_key(&cat),
                CategoryMetricModel {
                    intercept: if cp.b.is_finite() { cp.b } else { global.intercept },
                    beta_raw: c_beta,
                    metric_raw: final_metric,
                    metric_denom: final_denom,
                    sigma_res: if cp.s.is_finite() && cp.s > 0.15 {
                        cp.s
                    } else {
                        global.sigma_res
                    },
                },
            );
        }

        let ref_divine_ex = if payload.ref_divine_ex.is_finite() && payload.ref_divine_ex > 1.0 {
            payload.ref_divine_ex
        } else {
            100.0
        };
        let sim_sigma = payload.p[0].clamp(0.25, 3.0);
        let prior_c = payload.p[1].clamp(1.0, 60.0);
        let ts_shrink = payload.p[2].clamp(0.0, 0.65);
        let iqr_blend = payload.p[3].clamp(0.15, 0.85);
        let cqr_margin = payload.p[4].clamp(-0.35, 1.25);
        let kappa_shift = payload.p.get(5).copied().unwrap_or(2.8).clamp(0.0, 12.0);

        Some(Self {
            version: payload.v,
            split: payload.split,
            ref_divine_ex,
            age_lambda: payload.age_lambda,
            beta_age: payload.beta_age,
            sim_sigma,
            prior_c,
            ts_shrink,
            iqr_blend,
            cqr_margin,
            kappa_shift,
            global,
            categories,
        })
    }

    fn category_model(&self, category: &str) -> &CategoryMetricModel {
        let trimmed = category.trim();
        if trimmed.is_empty() {
            return &self.global;
        }
        // Zero-allocation lookup via stack ASCII lowercasing (all fitted category keys are ASCII <= 24 B).
        if trimmed.is_ascii() && trimmed.len() <= 64 {
            let mut buf = [0u8; 64];
            let bytes = trimmed.as_bytes();
            let len = bytes.len();
            for i in 0..len {
                buf[i] = bytes[i].to_ascii_lowercase();
            }
            let low = std::str::from_utf8(&buf[..len]).unwrap_or("");
            let key = if low == "weapon.quarterstaff" {
                "weapon.warstaff"
            } else {
                low
            };
            if let Some(m) = self.categories.get(key) {
                return m;
            }
            if key == "armour.buckler"
                && let Some(m) = self.categories.get("armour.shield")
            {
                return m;
            }
            return &self.global;
        }
        &self.global
    }
}

fn normalize_category_key(category: &str) -> String {
    let trimmed = category.trim();
    if trimmed.eq_ignore_ascii_case("weapon.quarterstaff") {
        return "weapon.warstaff".to_string();
    }
    trimmed.to_lowercase()
}

fn non_neg_finite(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

fn clean_age_hours(age_hours: f64, cap: f64) -> f64 {
    if age_hours.is_finite() {
        age_hours.clamp(0.0, cap)
    } else {
        4.0f64.min(cap)
    }
}

pub(crate) fn warm_learned_metric_model() {
    let _ = learned_metric_model();
}

fn learned_metric_model() -> Option<&'static LearnedMetricModel> {
    static MODEL: OnceLock<Option<LearnedMetricModel>> = OnceLock::new();
    MODEL
        .get_or_init(|| LearnedMetricModel::parse_json(METRIC_KNN_MODEL_JSON))
        .as_ref()
}

/// Runs the deterministic 6-stage SOTA robust market valuation pipeline (v0.5.1):
/// 1. Account deduplication (1 vote per `seller_hash`, median price, instant preserved)
/// 2. Learned-hedonic residualized binding anchor & asymmetric stale/AFK/spam fixer killer
/// 3. Skew-guarded 2-pass asymmetric Log-MAD with unbloated one-sided half-MAD protection
/// 4. Bounded-influence diagonal Mahalanobis RBF kernel × binding × survival weighting
///    with tight single-comp concentration cap
/// 5. Core-trimmed `[10%, 80%]` residual Theil-Sen + cross-league Divine-normalized
///    precision-adaptive Empirical-Bayes fusion + locally-scaled Split-CQR `[Q25, Q75]`
/// 6. 6-bucket price histogram + calibrated `N_eff` / log-IQR confidence score
pub fn estimate_market_price(
    target: &ItemFeatures,
    listings: &[MarketListing],
    rates: &CurrencyRates,
    params: &EstimatorParams,
) -> EstimatorOutput {
    // -------------------------------------------------------------------------
    // Stage 1: Deterministic Account Deduplication (1 vote per seller_hash)
    //          Zero seller-hash String clones & zero MarketListing clones!
    // -------------------------------------------------------------------------
    struct SellerGroup<'a> {
        first: &'a MarketListing,
        extra: Option<Vec<&'a MarketListing>>,
    }

    let mut groups: Vec<SellerGroup<'_>> = Vec::with_capacity(listings.len());
    let mut seller_idx: HashMap<&str, usize> = HashMap::with_capacity(listings.len());
    let mut valid_count = 0usize;

    for l in listings {
        if !(l.price_ex.is_finite() && l.price_ex > 0.0) {
            continue;
        }
        valid_count += 1;
        let seller_key = l.seller_hash.trim();
        if seller_key.is_empty() {
            groups.push(SellerGroup {
                first: l,
                extra: None,
            });
        } else if let Some(&g_idx) = seller_idx.get(seller_key) {
            groups[g_idx]
                .extra
                .get_or_insert_with(|| Vec::with_capacity(4))
                .push(l);
        } else {
            let g_idx = groups.len();
            seller_idx.insert(seller_key, g_idx);
            groups.push(SellerGroup {
                first: l,
                extra: None,
            });
        }
    }

    if valid_count == 0 {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            ..Default::default()
        };
    }

    let mut deduped_total = 0usize;
    let mut deduped_max_per_seller = 1usize;
    let mut entries: Vec<DedupEntry<'_>> = Vec::with_capacity(groups.len());
    let mut seller_scratch: Vec<&MarketListing> = Vec::new();

    for grp in groups {
        let Some(extra) = grp.extra else {
            entries.push(DedupEntry {
                listing: grp.first,
                seller_count: 1,
                rejected_reason: None,
            });
            continue;
        };
        let group_len = 1 + extra.len();
        deduped_max_per_seller = deduped_max_per_seller.max(group_len);
        deduped_total += extra.len();

        // When a seller has ANY binding Instant Buyout listings, take the median strictly among
        // their Instant Buyouts; NEVER promote a non-binding In-Person listing to `is_instant = true`!
        let has_instant = grp.first.is_instant || extra.iter().any(|l| l.is_instant);
        seller_scratch.clear();
        if has_instant {
            if grp.first.is_instant {
                seller_scratch.push(grp.first);
            }
            for &l in &extra {
                if l.is_instant {
                    seller_scratch.push(l);
                }
            }
        } else {
            seller_scratch.push(grp.first);
            seller_scratch.extend_from_slice(&extra);
        }
        seller_scratch.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
        let rep = seller_scratch[seller_scratch.len() / 2];
        entries.push(DedupEntry {
            listing: rep,
            seller_count: group_len,
            rejected_reason: None,
        });
    }

    let n_entries = entries.len();
    let mut scratch = EstScratch::with_capacity(n_entries, target.is_unique);

    // -------------------------------------------------------------------------
    // Precompute Learned Hedonic Scores, Mahalanobis d^2, Log Prices & Quality
    // -------------------------------------------------------------------------
    // Strictly restrict Rare-trained ML/Huber priors to identified Rare/Magic equipment & jewels
    // so Uniques, Unidentified items, Waystones, Tablets, Flasks, Charms, Gems, and Currency
    // NEVER leak into the global Rare equipment fallback!
    let use_rare_prior =
        !target.is_unique && !target.unidentified && is_offline_model_category(&target.category);
    let model_opt = if use_rare_prior {
        learned_metric_model()
    } else {
        None
    };
    let target_q = target.quality_score();
    let all_logs: Vec<f64> = entries.iter().map(|e| e.listing.price_ex.ln()).collect();
    let entry_quals: Vec<f64> = entries
        .iter()
        .map(|e| e.listing.features.quality_score())
        .collect();

    let v3_target_opt = if use_rare_prior {
        target.v3_pred
    } else {
        None
    };
    let (h_prior_target, h_target, entry_hs, entry_d2_mahal, prior_sigma, use_v3_hedonic) =
        if let Some(v3_t) = v3_target_opt {
            let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
                rates.divine_ex
            } else {
                v3_t.ref_divine_ex
            };
            let shift_v3 = (live_div / v3_t.ref_divine_ex).ln();
            let h_prior = v3_t.q50_ln + shift_v3;
            let h_res = v3_t.nat_q50_ln + shift_v3;
            let mut hs = Vec::with_capacity(n_entries);
            let mut d2s = Vec::with_capacity(n_entries);
            let mut x_t_cache: Option<[f64; N_NONLINEAR_FEATS]> = None;
            let mut v1_t_cache: Option<f64> = None;
            for e in &entries {
                // Gently blend structural feature distance into hedonic d^2 so corrupted,
                // Runeforged, or mismatched-variant comps lose similarity without crushing
                // valid same-tier comps under `exp(-d2 / (2 * 0.45^2))`.
                let struct_d = target.feature_distance(&e.listing.features);
                let struct_d2 = 0.12 * struct_d.min(2.5).powi(2);
                if let Some(v3_c) = e.listing.features.v3_pred {
                    let hc = v3_c.nat_q50_ln + shift_v3;
                    hs.push(hc);
                    d2s.push(((h_res - hc) / 0.85).powi(2) + struct_d2);
                } else if e.listing.features.unidentified {
                    hs.push(h_res);
                    d2s.push(1.0 + struct_d2);
                } else if let Some(model) = model_opt {
                    let cm = model.category_model(&target.category);
                    let x_t = *x_t_cache.get_or_insert_with(|| target.nonlinear_features());
                    let v1_t = *v1_t_cache.get_or_insert_with(|| cm.score(&x_t));
                    let x_c = e.listing.features.nonlinear_features();
                    hs.push(h_res + (cm.score(&x_c) - v1_t));
                    d2s.push(cm.mahal_d2(&x_t, &x_c));
                } else {
                    hs.push(h_res);
                    d2s.push(1.0 + struct_d2);
                }
            }
            let cqr_sig = ((v3_t.q75_ln - v3_t.q25_ln) / 1.349).max(0.0);
            let eff_prior_sigma = v3_t
                .cat_sigma
                .max(cqr_sig)
                .hypot(v3_t.family_sigma)
                .max(0.25);
            (h_prior, h_res, hs, d2s, eff_prior_sigma, true)
        } else if let Some(model) = model_opt {
            let cm = model.category_model(&target.category);
            let live_div = if rates.divine_ex.is_finite() && rates.divine_ex > 1.0 {
                rates.divine_ex
            } else {
                model.ref_divine_ex
            };
            let shift = (live_div / model.ref_divine_ex).ln();
            let x_t = target.nonlinear_features();
            let ht = cm.score(&x_t) + shift;
            let mut hs = Vec::with_capacity(n_entries);
            let mut d2s = Vec::with_capacity(n_entries);
            for e in &entries {
                let x_c = e.listing.features.nonlinear_features();
                hs.push(cm.score(&x_c) + shift);
                d2s.push(cm.mahal_d2(&x_t, &x_c));
            }
            (ht, ht, hs, d2s, cm.sigma_res, false)
        } else {
            (0.0, 0.0, Vec::new(), Vec::new(), 1.0, false)
        };
    let max_slope_cap = params.theil_sen_max_slope.max(0.0);

    // -------------------------------------------------------------------------
    // Stage 2: Hedonic-Residualized Binding Anchor & Asymmetric Stale/AFK Fixer Killer
    // -------------------------------------------------------------------------
    let mut filtered_fixers = 0usize;
    if n_entries >= 3 {
        scratch.idx_a.clear();
        scratch.idx_b.clear();
        for (i, e) in entries.iter().enumerate() {
            if e.listing.is_instant {
                scratch.idx_a.push(i);
            }
            if e.listing.is_online
                && !e.listing.is_afk
                && clean_age_hours(e.listing.age_hours, 96.0) < 2.0
            {
                scratch.idx_b.push(i);
            }
        }

        let use_inst_bind = scratch.idx_a.len() >= 3;
        let use_fresh_bind = !use_inst_bind && scratch.idx_b.len() >= 3;

        // Pick tighter residualizer on the fixer-immune binding subset (Instant Buyouts / fresh online)
        scratch.res.clear();
        let anchor_r = if use_inst_bind || use_fresh_bind {
            let b_idxs: &[usize] = if use_inst_bind {
                &scratch.idx_a
            } else {
                &scratch.idx_b
            };
            if target.is_unique {
                scratch.res.extend_from_slice(&all_logs);
            } else {
                scratch.f_a.clear();
                scratch.f_b.clear();
                for &i in b_idxs {
                    scratch.f_a.push(all_logs[i]);
                    scratch.f_b.push(entry_quals[i]);
                }
                let bq_b = two_step_core_theil_sen_slope_scratch(
                    &scratch.f_a,
                    &scratch.f_b,
                    max_slope_cap.min(2.2),
                    0.75,
                    &mut scratch.order,
                    &mut scratch.slopes,
                    &mut scratch.pairs,
                );

                let use_q_s2 = if model_opt.is_some() && b_idxs.len() >= 4 {
                    scratch.f_c.clear();
                    scratch.f_d.clear();
                    for &i in b_idxs {
                        scratch.f_c.push(all_logs[i] - (entry_hs[i] - h_target));
                        scratch
                            .f_d
                            .push(all_logs[i] - bq_b * (entry_quals[i] - target_q).clamp(-1.25, 1.25));
                    }
                    let (_, _, sl_hb, _) = robust_half_mads_scratch(
                        &scratch.f_c,
                        0.14,
                        &mut scratch.sort_buf,
                        &mut scratch.dev_buf,
                    );
                    let (_, _, sl_qb, _) = robust_half_mads_scratch(
                        &scratch.f_d,
                        0.14,
                        &mut scratch.sort_buf,
                        &mut scratch.dev_buf,
                    );
                    // Require sl_qb to genuinely beat sl_hb so narrow live Trade2 queries stay
                    // on Learned-Huber-Metric-kNN instead of falling back blindly.
                    bq_b > 0.20
                        && sl_qb < 0.72 * sl_hb
                        && sl_qb < (0.45 * prior_sigma).min(0.88)
                } else {
                    model_opt.is_none()
                };

                if use_q_s2 {
                    for i in 0..n_entries {
                        scratch
                            .res
                            .push(all_logs[i] - bq_b * (entry_quals[i] - target_q).clamp(-1.25, 1.25));
                    }
                } else {
                    for i in 0..n_entries {
                        scratch.res.push(all_logs[i] - (entry_hs[i] - h_target));
                    }
                }
            }

            if use_inst_bind {
                let decay = params.instant_age_decay.clamp(0.04, 0.18);
                scratch.pairs.clear();
                for &i in &scratch.idx_a {
                    let w = (-decay * clean_age_hours(entries[i].listing.age_hours, 72.0)).exp();
                    scratch.pairs.push((scratch.res[i], w));
                }
                scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
                weighted_quantile(&scratch.pairs, 0.50)
            } else {
                scratch.sort_buf.clear();
                for &i in &scratch.idx_b {
                    scratch.sort_buf.push(scratch.res[i]);
                }
                median_f64_in_place(&mut scratch.sort_buf)
            }
        } else {
            if model_opt.is_some() {
                for i in 0..n_entries {
                    scratch.res.push(all_logs[i] - (entry_hs[i] - h_target));
                }
            } else {
                scratch.res.extend_from_slice(&all_logs);
            }
            scratch.pairs.clear();
            for &r in &scratch.res {
                scratch.pairs.push((r, 1.0));
            }
            scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            weighted_quantile(&scratch.pairs, 0.60)
        };

        // Raw (unadjusted) market price anchor computed on the EXACT same subset/quantile as
        // `anchor_r` (`idx_a` if `use_inst_bind`, `idx_b` if `use_fresh_bind`, else Q60 of
        // `all_logs`), so >50% stale/AFK cartels can NEVER capture `raw_anchor_ln` to bypass
        // Stage 2, while tight/flat 1-Ex commodity pools stay immune to false fixer stripping.
        let (raw_anchor_ln, is_flat_s2) = if use_inst_bind {
            scratch.sort_buf.clear();
            for &i in &scratch.idx_a {
                scratch.sort_buf.push(all_logs[i]);
            }
            scratch.sort_buf.sort_by(f64::total_cmp);
            let anchor = median_sorted(&scratch.sort_buf);
            let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
                - quantile_sorted(&scratch.sort_buf, 0.25))
            .max(0.0);
            (anchor, iqr <= 0.35)
        } else if use_fresh_bind {
            scratch.sort_buf.clear();
            for &i in &scratch.idx_b {
                scratch.sort_buf.push(all_logs[i]);
            }
            scratch.sort_buf.sort_by(f64::total_cmp);
            let anchor = median_sorted(&scratch.sort_buf);
            let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
                - quantile_sorted(&scratch.sort_buf, 0.25))
            .max(0.0);
            (anchor, iqr <= 0.35)
        } else {
            scratch.sort_buf.clear();
            scratch.sort_buf.extend_from_slice(&all_logs);
            scratch.sort_buf.sort_by(f64::total_cmp);
            let iqr = (quantile_sorted(&scratch.sort_buf, 0.75)
                - quantile_sorted(&scratch.sort_buf, 0.25))
            .max(0.0);
            scratch.pairs.clear();
            for &y in &scratch.sort_buf {
                scratch.pairs.push((y, 1.0));
            }
            let anchor = weighted_quantile(&scratch.pairs, 0.60);
            (anchor, iqr <= 0.35)
        };

        let stale_log_thresh = params.fixer_ratio.clamp(0.10, 0.90).ln();
        let res_all = &scratch.res;
        let is_fixer = |idx: usize, e: &DedupEntry<'_>| {
            if is_flat_s2 && all_logs[idx] >= raw_anchor_ln - 0.25 {
                return false;
            }
            let l = e.listing;
            let delta = res_all[idx] - anchor_r;
            let spam_lowball = e.seller_count >= 3 && delta < -0.60;
            let stale_or_afk_lowball = !l.is_instant
                && (clean_age_hours(l.age_hours, 96.0) >= params.fixer_min_age_hours
                    || l.is_afk
                    || !l.is_online)
                && delta < stale_log_thresh;
            let extreme_ip_bait = !l.is_instant && delta < -1.05;
            stale_or_afk_lowball || spam_lowball || extreme_ip_bait
        };
        let would_survive = entries
            .iter()
            .enumerate()
            .filter(|(idx, e)| !is_fixer(*idx, e))
            .count();

        if would_survive >= 1 {
            for (idx, e) in entries.iter_mut().enumerate() {
                if is_fixer(idx, e) {
                    e.rejected_reason = Some("Likely price-fixer (stale/AFK lowball)");
                    filtered_fixers += 1;
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Post-Stage-2 Dimensionless Regime Elasticity Check (Attack-D Immune!)
    // -------------------------------------------------------------------------
    // Compares Attack-D-immune left half-MAD of learned h(x) residuals vs domain quality_score
    // residuals. Stays on Learned-Huber-Metric k-NN across real PoE 2 leagues (including tight
    // filtered Trade2 searches), and adapts seamlessly if a shifted meta or synthetic economy
    // follows drastically tighter local quality elasticities (`sl_q < 0.72 * sl_h && sl_q < 0.45 * sigma_res`).
    let use_domain_q = if model_opt.is_some() {
        scratch.idx_a.clear();
        for (i, e) in entries.iter().enumerate() {
            if e.rejected_reason.is_none() {
                scratch.idx_a.push(i);
            }
        }
        if scratch.idx_a.len() >= 5 {
            scratch.f_a.clear();
            scratch.f_b.clear();
            scratch.f_c.clear();
            for &i in &scratch.idx_a {
                let y = all_logs[i];
                scratch.f_a.push(y);
                scratch.f_b.push(entry_quals[i]);
                scratch.f_c.push(y - (entry_hs[i] - h_target));
            }
            let bq2 = two_step_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                max_slope_cap.max(2.5),
                0.75,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            );
            scratch.f_d.clear();
            for (&y, &q) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
                scratch
                    .f_d
                    .push(y - bq2 * (q - target_q).clamp(-1.25, 1.25));
            }
            let (_, _, sl_h, _) = robust_half_mads_scratch(
                &scratch.f_c,
                0.14,
                &mut scratch.sort_buf,
                &mut scratch.dev_buf,
            );
            let (_, _, sl_q, _) = robust_half_mads_scratch(
                &scratch.f_d,
                0.14,
                &mut scratch.sort_buf,
                &mut scratch.dev_buf,
            );
            // Require solid sample support (>= 7 surviving comps), meaningful quality-price
            // slope (bq2 > 0.20), AND `sl_q` decisively beating `sl_h` so tiny 5–6 comp pools
            // never abandon ML shrinkage on noise while shifted-economy regimes adapt cleanly.
            scratch.idx_a.len() >= 7
                && bq2 > 0.20
                && sl_q < 0.72 * sl_h
                && sl_q < (0.45 * prior_sigma).min(0.88)
        } else {
            false
        }
    } else {
        true
    };

    // -------------------------------------------------------------------------
    // Stage 3: Skew-Guarded 2-Pass Asymmetric Log-MAD with Unbloated Half-MAD
    // -------------------------------------------------------------------------
    let mut filtered_low_outliers = 0usize;
    let mut filtered_high_outliers = 0usize;
    let mad_floor = params.mad_floor.max(0.16);
    let ts_shrink_model = model_opt.map_or(0.30, |m| m.ts_shrink);

    for pass_no in 0..2usize {
        let min_surv = if pass_no == 0 { 3 } else { 5 };
        scratch.idx_a.clear();
        for (i, e) in entries.iter().enumerate() {
            if e.rejected_reason.is_none() {
                scratch.idx_a.push(i);
            }
        }
        if scratch.idx_a.len() < min_surv {
            break;
        }
        scratch.f_a.clear();
        for &i in &scratch.idx_a {
            scratch.f_a.push(all_logs[i]);
        }

        scratch.res.clear();
        let (prior_cap, z_lo_base, z_hi_base) = if !use_domain_q {
            scratch.f_b.clear();
            for &i in &scratch.idx_a {
                scratch.f_b.push(entry_hs[i]);
            }
            let raw_b = residual_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                0.10,
                0.75,
                &mut scratch.order,
                &mut scratch.pairs,
            );
            let beta_mad = match raw_b {
                Some(rb) => ((1.0 - ts_shrink_model) * 1.0 + ts_shrink_model * rb).clamp(0.40, 1.45),
                None => 1.0,
            };
            for (&y, &h) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
                scratch.res.push(y - beta_mad * (h - h_target) - h_target);
            }
            (1.25 * prior_sigma.max(0.25), 2.20, 2.35)
        } else if target.is_unique {
            let z_lo = params.mad_z_low.clamp(1.8, 2.8);
            let z_hi = params.mad_z_high.max(2.65).min(z_lo + 0.65);
            scratch.res.extend_from_slice(&scratch.f_a);
            (9.0, z_lo, z_hi)
        } else {
            scratch.f_b.clear();
            for &i in &scratch.idx_a {
                scratch.f_b.push(entry_quals[i]);
            }
            let beta_mad = two_step_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                max_slope_cap.max(2.5),
                0.75,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            );
            for (&y, &q) in scratch.f_a.iter().zip(scratch.f_b.iter()) {
                scratch.res.push(y - beta_mad * (q - target_q));
            }
            let z_lo = params.mad_z_low.clamp(1.8, 2.8);
            let z_hi = params.mad_z_high.max(2.65).min(z_lo + 0.65);
            (9.0, z_lo, z_hi)
        };

        // Unbloated one-sided half-MAD protection: 25% Attack D upper trolls cannot inflate
        // sig_hi, and 25% lower fixers cannot inflate sig_lo!
        let (med_r, sig_all, sig_left, sig_right) = robust_half_mads_scratch(
            &scratch.res,
            mad_floor,
            &mut scratch.sort_buf,
            &mut scratch.dev_buf,
        );
        let sig_hi = sig_all
            .min(1.05 * sig_left)
            .min(prior_cap)
            .max(mad_floor);
        let sig_lo = sig_all
            .min(1.05 * sig_right)
            .min(prior_cap)
            .max(mad_floor);

        let z_low = z_lo_base + if pass_no == 1 { 0.15 } else { 0.0 };
        let z_high = z_hi_base + if pass_no == 1 { 0.15 } else { 0.0 };

        // Skew guard on Pass 1: if a large one-sided attack skews the median, sweep ONLY
        // the contaminated tail in Pass 1 so clean items on the opposite side are never lost.
        let upper_attack_skew = pass_no == 0 && sig_right > 1.65 * sig_left;
        let lower_attack_skew = pass_no == 0 && sig_left > 1.65 * sig_right;

        // Raw price median & IQR across currently surviving comps: in tight/flat commodity pools
        // (e.g. all comps at 0.92-1.0 Ex), guard BOTH tails symmetrically so stronger-roll 1-Ex
        // comps are never stripped as lowballs and weaker-roll 1-Ex comps are never stripped as
        // extreme high listings; in wide pools, full hedonic residual screening stays active.
        scratch.sort_buf.clear();
        for &idx in &scratch.idx_a {
            scratch.sort_buf.push(all_logs[idx]);
        }
        scratch.sort_buf.sort_by(f64::total_cmp);
        let raw_med_s3 = median_sorted(&scratch.sort_buf);
        let raw_iqr_s3 = (quantile_sorted(&scratch.sort_buf, 0.75)
            - quantile_sorted(&scratch.sort_buf, 0.25))
        .max(0.0);
        let is_flat_s3 = raw_iqr_s3 <= 0.35;

        let mut remaining = 0usize;
        for (&idx, &r) in scratch.idx_a.iter().zip(scratch.res.iter()) {
            let low_raw_ok = !is_flat_s3 || all_logs[idx] < raw_med_s3 - 0.25;
            let high_raw_ok = !is_flat_s3 || all_logs[idx] > raw_med_s3 + 0.25;
            let is_low = r < med_r
                && low_raw_ok
                && !upper_attack_skew
                && (r - med_r) / sig_lo < -z_low;
            let is_high = r >= med_r
                && high_raw_ok
                && !lower_attack_skew
                && (r - med_r) / sig_hi > z_high;
            if !is_low && !is_high {
                remaining += 1;
            }
        }

        let mut dropped = 0usize;
        if remaining >= 1 {
            for (&idx, &r) in scratch.idx_a.iter().zip(scratch.res.iter()) {
                if r < med_r {
                    let low_raw_ok = !is_flat_s3 || all_logs[idx] < raw_med_s3 - 0.25;
                    if low_raw_ok
                        && !upper_attack_skew
                        && (r - med_r) / sig_lo < -z_low
                    {
                        entries[idx].rejected_reason = Some("Outlier (lowball tail)");
                        dropped += 1;
                        filtered_low_outliers += 1;
                    }
                } else {
                    let high_raw_ok = !is_flat_s3 || all_logs[idx] > raw_med_s3 + 0.25;
                    if high_raw_ok && !lower_attack_skew && (r - med_r) / sig_hi > z_high {
                        entries[idx].rejected_reason = Some("Outlier (extreme high listing)");
                        dropped += 1;
                        filtered_high_outliers += 1;
                    }
                }
            }
        }
        if dropped == 0 {
            break;
        }
    }

    let filtered_outliers = filtered_fixers + filtered_low_outliers + filtered_high_outliers;
    let fixer_warning = if filtered_fixers > 0 && filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) and {filtered_low_outliers} lowball outlier(s)"
        ))
    } else if filtered_fixers > 0 {
        Some(format!(
            "Filtered {filtered_fixers} likely price-fixer(s) (stale/AFK lowballs)"
        ))
    } else if filtered_low_outliers > 0 {
        Some(format!(
            "Filtered {filtered_low_outliers} suspiciously low outlier listing(s)"
        ))
    } else if deduped_max_per_seller >= 4 {
        Some(format!(
            "Collapsed {deduped_total} multi-listing duplicate(s) from same seller account"
        ))
    } else {
        None
    };

    // -------------------------------------------------------------------------
    // Stage 4: Bounded-Influence Mahalanobis RBF Kernel × Binding × Survival Weights
    // -------------------------------------------------------------------------
    let sim_sigma_mahal = model_opt.map_or(0.85, |m| m.sim_sigma).max(0.25);
    let two_sm_sq = 2.0 * sim_sigma_mahal * sim_sigma_mahal;
    let sigma_arch = params.sim_sigma.max(0.15);
    let two_sa_sq = 2.0 * sigma_arch * sigma_arch;

    let mut inliers: Vec<WeightedInlier> = Vec::with_capacity(n_entries);
    let mut comps_inlier: Vec<ComparableListing> = Vec::with_capacity(n_entries);
    let mut comps_rejected: Vec<ComparableListing> = Vec::with_capacity(filtered_outliers);
    let mut instant_count = 0usize;
    let mut in_person_count = 0usize;

    for (idx, e) in entries.iter().enumerate() {
        let (sim_weight, sim_display) = if !use_domain_q {
            let d2 = entry_d2_mahal[idx];
            let rbf = (-(d2 + 0.04) / two_sm_sq).exp();
            // Bounded-influence kernel: 0.25 + 0.75 * exp(-(d_M^2 + 0.04) / (2 * sigma^2))
            // prevents cloned-feature fresh snipes (Attack C) from hijacking weight!
            (0.25 + 0.75 * rbf, (-d2 / two_sm_sq).exp())
        } else {
            let d = target.feature_distance(&e.listing.features);
            let rbf = (-d * d / two_sa_sq).exp();
            // Hardened fallback bounded RBF floor (0.25) so cloned-feature snipes cannot hijack weight
            (0.25 + 0.75 * rbf, rbf)
        };
        let similarity_pct = (sim_display * 100.0).round().clamp(1.0, 100.0) as u8;

        let l = e.listing;
        let safe_age_raw = if l.age_hours.is_finite() {
            l.age_hours.max(0.0)
        } else {
            0.0
        };
        let price_display = if l.price_display.trim().is_empty() {
            format_price_ex(l.price_ex, rates.divine_ex)
        } else {
            l.price_display.clone()
        };
        let summary = if l.summary.trim().is_empty() {
            l.features.summarize()
        } else {
            l.summary.clone()
        };
        let age_label = if l.age_label.trim().is_empty() {
            format_age_hours(safe_age_raw)
        } else {
            l.age_label.clone()
        };

        let comp = ComparableListing {
            price_ex: l.price_ex,
            price_display,
            similarity_pct,
            is_instant: l.is_instant,
            is_afk: l.is_afk,
            age_label,
            age_hours: safe_age_raw,
            seller_hash: l.seller_hash.clone(),
            base_type: l.features.base_type.clone(),
            summary,
            rejected_reason: e.rejected_reason.map(str::to_string),
            listing_url: l.listing_url.clone(),
        };

        if e.rejected_reason.is_some() {
            comps_rejected.push(comp);
            continue;
        }

        if l.is_instant {
            instant_count += 1;
        } else {
            in_person_count += 1;
        }

        let ip_w = if !use_domain_q {
            params.in_person_weight.min(0.40)
        } else {
            params.in_person_weight
        };
        let w_bind = if l.is_instant {
            1.0
        } else if l.is_afk {
            params.afk_weight.min(0.45 * ip_w)
        } else if l.is_online {
            ip_w
        } else {
            params.afk_weight.min(0.25 * ip_w)
        };

        let age = clean_age_hours(l.age_hours, 96.0);
        let w_survival = if l.is_instant {
            let decay = if !use_domain_q {
                0.08
            } else {
                params.instant_age_decay
            };
            (-decay * age.min(72.0)).exp().max(0.06)
        } else {
            let decay = if !use_domain_q {
                0.04
            } else {
                params.in_person_age_decay
            };
            (-decay * age).exp().max(0.08)
        };

        let weight = (w_bind * w_survival * sim_weight).max(1e-9);
        // No-arbitrage asymmetric evidence mass (separate from sharp relative ranking `weight`):
        // - `evidence_mass` (for upward pulls above prior): fresh Instant Buyout listings (<= 72h)
        //   carry full evidence (`1.0`), decaying exponentially once stale (> 3d: `0.51` at 4d,
        //   `0.26` at 5d, `0.009` at 10d) because an Instant Buyout sitting unsold for 10+ days
        //   at an inflated ask is strong proof that nobody is paying that price.
        // - `ceiling_mass` (for downward ceilings below prior): a binding Instant Buyout sitting
        //   unsold at a *lower* price is buyable right now — age does not erase an available
        //   substitute ceiling! (Offline/AFK listings still carry tiny ceiling mass.)
        let bind_age_evidence = if l.is_instant {
            (-((age - 72.0).max(0.0) / 36.0)).exp()
        } else if l.is_online && !l.is_afk {
            0.75 * (-(age / 48.0)).exp()
        } else {
            0.12 / (1.0 + (age / 24.0).powi(2))
        };
        let bind_ceiling_evidence = if l.is_instant {
            1.0
        } else if l.is_online && !l.is_afk {
            0.65 / (1.0 + (age / 72.0).powi(2))
        } else {
            0.10 / (1.0 + (age / 24.0).powi(2))
        };
        let evidence_mass = bind_age_evidence.max(1e-9);
        let ceiling_mass = bind_ceiling_evidence.max(1e-9);
        // Only treat fresh/recent binding listings (Instant <= 144h or fresh online non-AFK <= 24h)
        // as active upward consensus so 10–15d stale dump-tab listings cannot override priors upward.
        let is_fresh_or_instant =
            (l.is_instant && age <= 144.0) || (l.is_online && !l.is_afk && age <= 24.0);

        inliers.push(WeightedInlier {
            ln_price: all_logs[idx],
            price_ex: l.price_ex,
            weight,
            evidence_mass,
            ceiling_mass,
            quality: entry_quals[idx],
            h_score: if entry_hs.is_empty() { 0.0 } else { entry_hs[idx] },
            sim_display,
            is_instant: l.is_instant,
            is_fresh_or_instant,
            is_uncraftable: l.features.is_uncraftable(),
        });
        comps_inlier.push(comp);
    }

    if inliers.is_empty() {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    // Pigeonhole-safe single-comp concentration cap: guarantees `cap_frac > 1.0 / n_surv`
    // for all `n_surv >= 4` so weights are never flattened for n = 4..7 while crushing Attack C!
    let n_surv = inliers.len();
    if n_surv >= 4 {
        let cap_frac = if !use_domain_q {
            (1.6 / (n_surv as f64)).min(0.45)
        } else {
            (1.8 / (n_surv as f64)).min(0.45)
        };
        for _ in 0..4 {
            let tot_w: f64 = inliers.iter().map(|x| x.weight).sum();
            let cap = cap_frac * tot_w;
            let max_w = inliers.iter().map(|x| x.weight).fold(0.0f64, f64::max);
            if max_w <= cap * 1.001 {
                break;
            }
            for x in &mut inliers {
                if x.weight > cap {
                    x.weight = cap;
                }
            }
        }
    }

    // Compute raw (unadjusted) inlier price median & IQR so flat commodity floors (e.g. 15 comps
    // all at 0.99-1.00 Ex) don't fabricate fake hedonic spread or get discarded by loose-query
    // gating, while high round-price non-floor pools keep full hedonic adjustment.
    scratch.pairs.clear();
    for x in &inliers {
        scratch.pairs.push((x.ln_price, x.weight));
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let raw_price_q25_ln = weighted_quantile(&scratch.pairs, 0.25);
    let raw_price_q50_ln = weighted_quantile(&scratch.pairs, 0.50);
    let raw_price_q75_ln = weighted_quantile(&scratch.pairs, 0.75);
    let raw_price_iqr = (raw_price_q75_ln - raw_price_q25_ln).max(0.0);

    // -------------------------------------------------------------------------
    // Stage 5: Core-Trimmed [10%, 80%] Residual Theil-Sen + Precision-Adaptive
    //          Empirical-Bayes Fusion + Locally-Scaled Split-CQR [Q25, Q75]
    // -------------------------------------------------------------------------
    if !use_domain_q {
        let mut beta_use = if ts_shrink_model > 1e-9 && n_surv >= 5 {
            scratch.f_a.clear();
            scratch.f_b.clear();
            for x in &inliers {
                scratch.f_a.push(x.ln_price);
                scratch.f_b.push(x.h_score);
            }
            match residual_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                0.08,
                0.80,
                &mut scratch.order,
                &mut scratch.pairs,
            ) {
                Some(raw_ts) => {
                    ((1.0 - ts_shrink_model) * 1.0 + ts_shrink_model * raw_ts).clamp(0.35, 1.45)
                }
                None => 1.0,
            }
        } else {
            1.0
        };
        let low_ilvl_ood_floor = target.ilvl > 0
            && target.ilvl < 55
            && !target.is_unique
            && target.plus_skills < 3.0
            && target.move_speed < 30.0
            && raw_price_iqr <= 0.75
            && raw_price_q50_ln <= 5.0_f64.ln();
        let floor_prior_ok =
            (h_prior_target <= 25.0_f64.ln() && h_target <= 25.0_f64.ln()) || low_ilvl_ood_floor;
        let target_uncraftable = target.is_uncraftable();
        if n_surv >= 4
            && raw_price_iqr < 0.35
            && raw_price_q50_ln <= 2.5_f64.ln()
            && raw_price_q50_ln <= h_prior_target + 0.25
        {
            // Only damp hedonic extrapolation on a genuine low-price flat floor:
            // - Always allow when ML itself confirms equal-or-better comps (`>= h_target - 0.65`)
            //   sit at the `<= 2.5 Ex` floor, OR
            // - When `floor_prior_ok` (`<= 25 Ex` or low-iLv < 55 leveling gear with OOD ML prior),
            //   also allow domain-verified equal-or-better comps.
            // Never damp on round-price non-floor pools (e.g. 5 comps at 1 Div) or on high-value
            // items facing weak junk comps!
            scratch.pairs.clear();
            let mut n_ml_floor = 0usize;
            let mut n_ml_inst_floor = 0usize;
            let mut n_dom_floor = 0usize;
            let mut n_dom_inst_floor = 0usize;
            for x in &inliers {
                scratch.pairs.push((x.h_score, x.weight));
                if x.ln_price <= raw_price_q50_ln + 0.35 {
                    let dom_eq_better = floor_prior_ok
                        && target_q >= 0.25
                        && (!x.is_uncraftable || target_uncraftable)
                        && x.quality >= target_q - 0.05
                        && (low_ilvl_ood_floor || x.h_score >= h_target - 1.50);
                    if x.h_score >= h_target - 0.65 {
                        n_ml_floor += 1;
                    }
                    if x.h_score >= h_target - 0.65 || dom_eq_better {
                        n_dom_floor += 1;
                    }
                    if x.is_instant && x.h_score >= h_target - 0.85 {
                        n_ml_inst_floor += 1;
                    }
                    if x.is_instant && (x.h_score >= h_target - 0.85 || dom_eq_better) {
                        n_dom_inst_floor += 1;
                    }
                }
            }
            scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let h_iqr =
                (weighted_quantile(&scratch.pairs, 0.75) - weighted_quantile(&scratch.pairs, 0.25))
                    .max(0.0);
            let ml_confirmed_floor = n_ml_floor >= 3 || n_ml_inst_floor >= 2;
            let dom_confirmed_floor =
                floor_prior_ok && (n_dom_floor >= 3 || n_dom_inst_floor >= 2);
            let is_tight_1ex_floor = raw_price_q50_ln <= 1.5_f64.ln()
                && raw_price_iqr <= 0.10
                && (ml_confirmed_floor || dom_confirmed_floor);
            if ((floor_prior_ok || ml_confirmed_floor) && h_iqr >= 0.40) || is_tight_1ex_floor {
                beta_use *= (raw_price_iqr / 0.35).clamp(0.0, 1.0);
            }
        }
        scratch.pairs.clear();
        let hedonic_clamp = if use_v3_hedonic { 4.0 } else { 2.5 };
        for x in &inliers {
            let adj = x.ln_price
                + beta_use * (h_target - x.h_score).clamp(-hedonic_clamp, hedonic_clamp);
            scratch.pairs.push((adj, x.weight));
        }
    } else if !use_rare_prior {
        // Uniques, Unidentified items, and non-equipment (Waystones, Tablets, Flasks, Gems)
        // must not run Rare equipment quality extrapolation.
        scratch.pairs.clear();
        for x in &inliers {
            scratch.pairs.push((x.ln_price, x.weight));
        }
    } else {
        let beta = if n_surv >= 5 && max_slope_cap > 0.0 {
            scratch.f_a.clear();
            scratch.f_b.clear();
            scratch.f_c.clear();
            for x in &inliers {
                scratch.f_a.push(x.ln_price);
                scratch.f_b.push(x.quality);
                scratch.f_c.push(x.weight);
            }
            weighted_core_theil_sen_slope_scratch(
                &scratch.f_a,
                &scratch.f_b,
                &scratch.f_c,
                params.theil_sen_min_dq.max(0.01),
                max_slope_cap,
                0.80,
                &mut scratch.order,
                &mut scratch.slopes,
                &mut scratch.pairs,
            )
        } else {
            0.0
        };
        let dq_clamp = params.theil_sen_max_shift.abs().max(0.45);
        scratch.pairs.clear();
        for x in &inliers {
            let adj = if beta > 1e-9 {
                x.ln_price + beta * (target_q - x.quality).clamp(-dq_clamp, dq_clamp)
            } else {
                x.ln_price
            };
            scratch.pairs.push((adj, x.weight));
        }
    }
    scratch.pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

    let raw_q25_ln = weighted_quantile(&scratch.pairs, 0.25);
    let q50_live_ln = weighted_quantile(&scratch.pairs, 0.50);
    let raw_q75_ln = weighted_quantile(&scratch.pairs, 0.75);

    let sum_w: f64 = inliers.iter().map(|x| x.weight).sum();
    let sum_w2: f64 = inliers.iter().map(|x| x.weight * x.weight).sum();
    let sum_evidence: f64 = inliers.iter().map(|x| x.evidence_mass).sum();
    let sum_ceiling: f64 = inliers.iter().map(|x| x.ceiling_mass).sum();
    let sum_evidence_fresh: f64 = inliers
        .iter()
        .filter(|x| x.is_fresh_or_instant)
        .map(|x| x.evidence_mass)
        .sum();
    let n_eff_kish = if sum_w2 > 0.0 {
        (sum_w * sum_w) / sum_w2
    } else {
        0.0
    };
    // Ground-up effective evidence mass with no-arbitrage asymmetry:
    // - Upward pulls above the prior use `n_mass_aged` (stale unsold asks decay sharply!).
    // - Downward ceilings below the prior use `n_mass_ceiling` (binding unsold Instant Buyouts
    //   at a lower price prove a real available substitute regardless of listing age!).
    let n_mass_aged = n_eff_kish.min(sum_evidence);
    let n_mass_ceiling = n_eff_kish.min(sum_ceiling);
    let n_fresh_mass = n_eff_kish.min(sum_evidence_fresh);
    let infl = (1.0 + 1.0 / n_eff_kish.max(2.0)).sqrt();

    let (q25_ln, q50_ln, q75_ln, effective_live_lam, n_eff) = if let (false, Some(model)) = (use_domain_q, model_opt) {
        // Two-sided comparability + one-sided ceiling dominance in `q_gate`:
        // Overpriced endgame listings (`h_score >> h_target` AND `ln_price >> h_prior_target`)
        // must NEVER unlock `q_gate = 1.0` on a low-value target, whereas equal-or-better listings
        // priced at or below the prior DO prove a real competitive substitution ceiling.
        let sum_w_safe = sum_w.max(1e-9);
        let low_ilvl_ood_floor = target.ilvl > 0
            && target.ilvl < 55
            && !target.is_unique
            && target.plus_skills < 3.0
            && target.move_speed < 30.0
            && raw_price_iqr <= 0.75
            && raw_price_q50_ln <= 5.0_f64.ln();
        let floor_prior_ok =
            (h_prior_target <= 25.0_f64.ln() && h_target <= 25.0_f64.ln()) || low_ilvl_ood_floor;
        let target_uncraftable = target.is_uncraftable();
        let mut n_comp_or_better = 0usize;
        let mut w_comp_or_better = 0.0f64;
        let mut n_ml_at_floor = 0usize;
        let mut n_comp_at_floor = 0usize;
        let mut n_inst_comp = 0usize;
        let mut w_inst_comp = 0.0f64;
        let mut n_ml_inst_at_floor = 0usize;
        let mut n_inst_comp_at_floor = 0usize;
        let mut w_dom_substitutes = 0.0f64;
        for x in &inliers {
            let at_floor = x.ln_price <= raw_price_q50_ln + 0.35;
            let dom_equal_or_better = floor_prior_ok
                && target_q >= 0.25
                && (!x.is_uncraftable || target_uncraftable)
                && x.quality >= target_q - 0.05
                && (low_ilvl_ood_floor || x.h_score >= h_target - 1.50);
            let two_sided_match = (x.h_score - h_target).abs() <= 1.25 || x.sim_display >= 0.45;
            let ceiling_substitute =
                x.h_score >= h_target - 0.65 && x.ln_price <= h_prior_target + 0.35;
            if two_sided_match || ceiling_substitute {
                n_comp_or_better += 1;
                w_comp_or_better += x.weight;
            }
            if at_floor && x.h_score >= h_target - 0.65 {
                n_ml_at_floor += 1;
            }
            if at_floor && (x.h_score >= h_target - 0.65 || dom_equal_or_better) {
                n_comp_at_floor += 1;
                w_dom_substitutes += x.weight;
            }
            let two_sided_inst = (x.h_score - h_target).abs() <= 1.40 || x.sim_display >= 0.35;
            let ceiling_inst = x.h_score >= h_target - 0.85 && x.ln_price <= h_prior_target + 0.35;
            if x.is_instant && (two_sided_inst || ceiling_inst) {
                n_inst_comp += 1;
                w_inst_comp += x.weight;
            }
            if x.is_instant && at_floor && x.h_score >= h_target - 0.85 {
                n_ml_inst_at_floor += 1;
            }
            if x.is_instant && at_floor && (x.h_score >= h_target - 0.85 || dom_equal_or_better) {
                n_inst_comp_at_floor += 1;
            }
        }
        let comp_weight_share = (w_comp_or_better / sum_w_safe).clamp(0.0, 1.0);
        let inst_comp_weight_share = (w_inst_comp / sum_w_safe).clamp(0.0, 1.0);
        let is_commodity_floor = n_surv >= 5
            && raw_price_iqr <= 0.35
            && raw_price_q50_ln <= 2.5_f64.ln()
            && raw_price_q50_ln <= h_prior_target + 0.25
            && ((n_ml_at_floor >= 3 || n_ml_inst_at_floor >= 2)
                || (floor_prior_ok && (n_comp_at_floor >= 3 || n_inst_comp_at_floor >= 2)));
        let q_gate = if is_commodity_floor
            || (n_comp_or_better >= 4 && comp_weight_share >= 0.50)
            || (n_inst_comp >= 2 && inst_comp_weight_share >= 0.50)
        {
            1.0
        } else {
            let base_q = params
                .query_total
                .map_or(1.0, |qt| 1.0 / (1.0 + (qt as f64) / 150.0));
            let share_boost = comp_weight_share
                .max(inst_comp_weight_share)
                .min((n_comp_or_better.max(n_inst_comp) as f64 / 4.0).clamp(0.0, 1.0));
            base_q.max(share_boost)
        };

        // No-arbitrage asymmetric evidence mass:
        // - Flooded commodity floor below prior: `n_eff_kish`.
        // - Any live market priced BELOW the ML prior (`q50_live_ln <= h_prior_target + 0.25`):
        //   binding unsold Instant Buyouts at a cheaper price are buyable right now, so use
        //   `n_mass_ceiling` (not age-decayed!).
        // - Upward pulls ABOVE the ML prior: strictly use `n_mass_aged` / `n_fresh_mass` so
        //   1–2 stale 10–15d dump-tab asks retain near-zero hijack power!
        let live_below_prior = q50_live_ln <= h_prior_target + 0.25;
        let n_evidence = if is_commodity_floor && live_below_prior {
            n_eff_kish
        } else if live_below_prior {
            n_mass_ceiling
        } else {
            n_mass_aged
        };
        let n_gate_mass = if is_commodity_floor && live_below_prior {
            n_eff_kish
        } else if live_below_prior {
            n_mass_ceiling
        } else {
            n_fresh_mass
        };

        // Empirical-Bayes variance shrinkage on `comp_sig`: decays smoothly as `0.40 / n_evidence`
        // so 1–2 stale/identical dump-tab listings (`n_evidence <= 1`) cannot claim near-zero
        // variance and explode the Student-t ramp, while genuine `n_evidence >= 5` markets retain
        // tight IQR precision.
        let comp_sig_emp = if n_surv >= 2 {
            ((raw_q75_ln - raw_q25_ln) / 1.349).max(0.18)
        } else {
            prior_sigma.max(0.25)
        };
        let nu0 = (0.40 / n_evidence.max(0.20)).min(2.0);
        let comp_sig = ((n_evidence * comp_sig_emp * comp_sig_emp
            + nu0 * prior_sigma * prior_sigma)
            / (n_evidence + nu0))
            .sqrt()
            .max(0.18);

        // Unified continuous conjugate-Bayes shrinkage across ALL n >= 1:
        // - Stale 10–15d dump tabs (`n_fresh_mass = 0`, `n_mass_aged <= 0.12`) get `gate = 0`,
        //   `lam <= 0.007` (zero hijack!).
        // - A single fresh, binding, high-similarity twin (`n_surv == 1`, `n_fresh_mass ~ 0.9`,
        //   `is_instant && is_fresh_or_instant`) smoothly blends by its actual fresh weight
        //   `0.45 * n_fresh_mass` (continuous into n=2 instead of a hard `0.60` jump for stale
        //   dissimilar listings!).
        let lam_raw = if target.is_unique {
            1.0
        } else if n_evidence <= 1e-6 {
            0.0
        } else if n_surv == 1 {
            let s1 = inliers[0].sim_display.clamp(0.05, 1.0);
            if inliers[0].is_instant && inliers[0].is_fresh_or_instant {
                (0.45 * n_fresh_mass * s1).clamp(0.0, 0.48)
            } else {
                (0.15 * n_fresh_mass * s1).clamp(0.0, 0.15)
            }
        } else {
            let se_live = comp_sig / n_evidence.max(0.5).sqrt();
            let z_shift = (q50_live_ln - h_prior_target).abs()
                / (prior_sigma * prior_sigma + se_live * se_live).sqrt();
            let gate = ((n_gate_mass - 1.5) / 2.5).clamp(0.0, 1.0) * q_gate;
            let tightness = 1.0 / (1.0 + (comp_sig / 0.70).powi(2));
            let tau_eff = prior_sigma
                * (1.0 + gate * tightness * model.kappa_shift * z_shift * z_shift).sqrt();
            n_evidence / (n_evidence + model.prior_c * (comp_sig / tau_eff.max(0.20)).powi(2))
        };
        let lam = if target.is_unique {
            1.0
        } else {
            (lam_raw * q_gate).clamp(0.0, 1.0)
        };

        let mut y50 = (1.0 - lam) * h_prior_target + lam * q50_live_ln;
        // Economic no-arbitrage substitution ceiling: when verified equal-or-better substitutes
        // (`n_comp_at_floor >= 3`) sit actively available below our hedonic blend, smoothly pull
        // `y50` toward the competitive substitute median so OOD ML priors cannot float far above
        // strictly better available listings.
        let eff_sub_mass = if is_commodity_floor {
            n_comp_at_floor as f64
        } else {
            w_dom_substitutes
        };
        if !target.is_unique
            && n_comp_at_floor >= 3
            && eff_sub_mass >= 2.5
            && raw_price_q50_ln < y50 - 0.15
        {
            let ceil_ln = raw_price_q50_ln + 0.15;
            let pull = ((eff_sub_mass - 2.0) / 4.0).clamp(0.0, 0.85);
            y50 = y50 * (1.0 - pull) + ceil_ln * pull;
        }

        // Locally-scaled Split-CQR predictive interval: uses v3's real asymmetric CQR half-widths
        // when `v3_pred` is present, falling back to `learned_metric_model` otherwise!
        let half_lo_live = (q50_live_ln - raw_q25_ln).max(0.05) * infl;
        let half_hi_live = (raw_q75_ln - q50_live_ln).max(0.05) * infl;
        let (half_prior_lo, half_prior_hi, cqr_extra) = if let Some(v3_t) = v3_target_opt {
            (
                (v3_t.q50_ln - v3_t.q25_ln).max(0.10),
                (v3_t.q75_ln - v3_t.q50_ln).max(0.10),
                0.0,
            )
        } else {
            let hp = 0.6745 * prior_sigma;
            let scale_cqr = (comp_sig / prior_sigma.max(0.25)).clamp(0.15, 1.0);
            (hp, hp, model.cqr_margin * scale_cqr)
        };
        let iqr_w = if use_v3_hedonic {
            lam * lam
        } else {
            model.iqr_blend.max(lam * lam)
        };
        let s_lo = (iqr_w * half_lo_live + (1.0 - iqr_w) * half_prior_lo + cqr_extra).max(0.04);
        let s_hi = (iqr_w * half_hi_live + (1.0 - iqr_w) * half_prior_hi + cqr_extra).max(0.04);
        (y50 - s_lo, y50, y50 + s_hi, lam, n_evidence)
    } else {
        // Prevent single-listing Unique/non-equipment comps from fabricating 0% IQR spread.
        let min_half = if n_surv <= 1 { 0.22 } else { 0.0 };
        let q25 = q50_live_ln - (infl * (q50_live_ln - raw_q25_ln)).max(min_half);
        let q75 = q50_live_ln + (infl * (raw_q75_ln - q50_live_ln)).max(min_half);
        (q25, q50_live_ln, q75, 1.0, n_eff_kish)
    };

    if !q25_ln.is_finite() || !q50_ln.is_finite() || !q75_ln.is_finite() {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    let q50_ln = q50_ln.clamp(-10.0, 20.0);
    let q25_ln = q25_ln.min(q50_ln).clamp(-10.0, 20.0);
    let q75_ln = q75_ln.max(q50_ln).clamp(-10.0, 20.0);

    let quick_sell_ex = q25_ln.exp();
    let fair_ex = q50_ln.exp();
    let patient_ex = q75_ln.exp();
    if !fair_ex.is_finite()
        || fair_ex <= 0.0
        || !quick_sell_ex.is_finite()
        || !patient_ex.is_finite()
    {
        return EstimatorOutput {
            ok: false,
            confidence: PriceConfidence::Low,
            confidence_pct: 0,
            filtered_outliers,
            fixer_warning,
            comps: comps_rejected,
            ..Default::default()
        };
    }

    // -------------------------------------------------------------------------
    // Stage 6: 6-Bucket Price Histogram + Calibrated Confidence
    // -------------------------------------------------------------------------
    let histogram = build_price_histogram_inliers(&inliers, rates.divine_ex);

    let log_iqr = (q75_ln - q25_ln).max(0.0);

    let s_n = 1.0 - (-n_eff / 6.0).exp();
    let s_spread = (-0.85 * log_iqr).exp();
    let s_inst = if instant_count >= 3 {
        1.0
    } else if instant_count >= 1 {
        0.85
    } else {
        0.72
    };

    let mut conf_raw = (0.55 * s_n + 0.35 * s_spread + 0.10 * s_inst) * 100.0;
    if effective_live_lam < 0.50 {
        // When live comps were heavily downweighted in favor of the offline prior, cap (never
        // inflate!) confidence instead of claiming MED/HIGH live certainty.
        let w = (effective_live_lam / 0.50).clamp(0.0, 1.0);
        conf_raw = conf_raw.min(w * conf_raw + (1.0 - w) * 35.0);
    }
    if inliers.len() == 1 {
        conf_raw = conf_raw.min(40.0);
    } else if inliers.len() == 2 {
        conf_raw = conf_raw.min(58.0);
    }
    let confidence_pct = conf_raw.round().clamp(5.0, 98.0) as u8;
    let confidence = if confidence_pct >= 72 {
        PriceConfidence::High
    } else if confidence_pct >= 45 {
        PriceConfidence::Medium
    } else {
        PriceConfidence::Low
    };

    // Compute first-principles Renewal Theory + McFadden discrete-choice sellability metrics
    // while `inliers` and `comps_inlier` are still 1-to-1 aligned (before sorting by price).
    // Skip when the estimate is dominated by the offline prior (`live_weight < 0.15`) so comp
    // ages from a different price tier are never misattributed to the prior estimate.
    let sellability = if effective_live_lam >= 0.15 {
        compute_sellability_metrics(
            &inliers,
            &comps_inlier,
            target,
            h_target,
            target_q,
            use_domain_q,
            fair_ex,
            patient_ex,
            params.query_total.unwrap_or(inliers.len() as u64),
        )
    } else {
        None
    };

    // Sort comps: legitimate inliers by ascending price first, then rejected listings at bottom.
    comps_inlier.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    comps_rejected.sort_by(|a, b| a.price_ex.total_cmp(&b.price_ex));
    let mut comps = comps_inlier;
    comps.extend(comps_rejected);

    EstimatorOutput {
        ok: true,
        quick_sell_ex,
        fair_ex,
        patient_ex,
        confidence,
        confidence_pct,
        live_weight: effective_live_lam,
        comp_count: inliers.len(),
        instant_count,
        in_person_count,
        filtered_outliers,
        fixer_warning,
        histogram,
        comps,
        sellability,
    }
}

/// First-principles Renewal Theory + McFadden Discrete Choice + Posted-Price Elasticity
/// sellability model.
///
/// Estimates:
/// 1. Baseline clearing hazard `lambda_front = ln(2) / t_floor` from the uncapped median survival
///    age of active-front listings (preferring binding Instant Buyouts when >= 3 exist).
/// 2. Buyer selection share `choice_weight = 1 / mean(exp(beta * adv_i))` measuring how strongly
///    surviving floor comps dominate (or trail) the target item at the same or lower price.
/// 3. Logarithmic queue congestion `1 + dom_share * ln(N / k)` when stronger unsold listings fill
///    deep competing supply (`total_matches`).
/// 4. Continuous implied fast-clear ("steal") price via posted-price hazard elasticity (`eta = 4.5`)
///    to reach ~12h expected clear time (`P_24 ~ 86%`), naturally revealing when clearing value
///    drops below PoE 2's ~1 Ex gear trade-friction floor without artificial price clamps.
#[allow(clippy::too_many_arguments)]
fn compute_sellability_metrics(
    inliers: &[WeightedInlier],
    comps_inlier: &[ComparableListing],
    target: &ItemFeatures,
    h_target: f64,
    target_q: f64,
    use_domain_q: bool,
    fair_ex: f64,
    patient_ex: f64,
    total_matches: u64,
) -> Option<crate::types::SellabilityInfo> {
    if inliers.is_empty()
        || inliers.len() != comps_inlier.len()
        || !fair_ex.is_finite()
        || fair_ex <= 0.0
    {
        return None;
    }

    let front_cap = patient_ex.max(fair_ex) * 1.05;
    let mut front_idx: Vec<usize> = inliers
        .iter()
        .enumerate()
        .filter(|(i, x)| {
            x.price_ex <= front_cap
                && comps_inlier[*i].age_hours.is_finite()
                && comps_inlier[*i].age_hours >= 0.0
        })
        .map(|(i, _)| i)
        .collect();
    if front_idx.len() < 3 {
        front_idx = (0..inliers.len())
            .filter(|&i| comps_inlier[i].age_hours.is_finite() && comps_inlier[i].age_hours >= 0.0)
            .collect();
    }
    if front_idx.is_empty() {
        return None;
    }

    // Prefer binding Instant Buyout listings on the active front when >= 3 exist
    let mut inst_ages: Vec<f64> = front_idx
        .iter()
        .filter(|&&i| inliers[i].is_instant)
        .map(|&i| comps_inlier[i].age_hours)
        .collect();
    let mut age_sample = if inst_ages.len() >= 3 {
        std::mem::take(&mut inst_ages)
    } else {
        front_idx
            .iter()
            .map(|&i| comps_inlier[i].age_hours)
            .collect()
    };
    age_sample.sort_by(f64::total_cmp);
    let front_median_age_hours = median_sorted(&age_sample);

    // McFadden discrete-choice buyer preference across surviving active-front listings,
    // including explicit price utility `-PRICE_LOGIT_ETA * ln(price_i / fair_ex)` so overpriced
    // stronger listings do not falsely crush buyer choice while cheaper undercuts do.
    let mut dominating_front_count = 0usize;
    let mut competing_front_count = 0usize;
    let mut exp_adv_sum = 0.0f64;
    let dom_price_cap = fair_ex * 1.15;
    const LOGIT_BETA: f64 = 1.5;
    const PRICE_LOGIT_ETA: f64 = 1.2;

    for &i in &front_idx {
        let x = &inliers[i];
        let adv = if target.is_unique {
            0.0
        } else {
            let q_log = 1.4 * (x.quality - target_q);
            if !use_domain_q {
                let h_diff = x.h_score - h_target;
                if q_log > 0.0 || h_diff > 0.0 {
                    q_log.max(h_diff)
                } else {
                    0.5 * (q_log + h_diff)
                }
            } else {
                q_log
            }
        };
        if x.price_ex <= dom_price_cap {
            if adv > 0.15 {
                dominating_front_count += 1;
            }
            if adv >= -0.15 {
                competing_front_count += 1;
            }
        }
        let price_term = if x.price_ex > 0.0 {
            (x.price_ex / fair_ex).ln().clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let utility = (LOGIT_BETA * adv.clamp(-1.2, 2.0) - PRICE_LOGIT_ETA * price_term)
            .clamp(-1.8, 3.0);
        exp_adv_sum += utility.exp();
    }

    let front_count = front_idx.len();
    let dominating_share = (dominating_front_count as f64 / front_count as f64).clamp(0.0, 1.0);
    let competing_share = (competing_front_count as f64 / front_count as f64).clamp(0.0, 1.0);
    let mean_exp_adv = (exp_adv_sum / front_count as f64).max(1e-6);
    let choice_weight = (1.0 / mean_exp_adv).clamp(0.05, 2.5);

    // Logarithmic queue congestion across competing equal-or-better listings in deep supply
    // (weighted stronger for strictly dominating listings, plus moderate congestion when
    // thousands of identical stale commodities sit unsold at the exact same floor).
    let n_total = total_matches.max(front_count as u64) as f64;
    let queue_ratio = (n_total / front_count as f64).max(1.0);
    let stale_equal_weight = ((front_median_age_hours - 18.0) / 54.0).clamp(0.0, 0.55);
    let eff_cong_share = dominating_share.max(competing_share * stale_equal_weight);
    let congestion = 1.0 + eff_cong_share * queue_ratio.ln();

    // Gamma-Poisson conjugate shrinkage on baseline survival age when `front_count < 4`, so a
    // single 10-minute-old listing cannot claim 100% 24h sell probability.
    let prior_age_h = 24.0_f64;
    let prior_pseudo = if front_count < 4 { 2.0 } else { 0.0 };
    let eff_median_age_hours = (front_count as f64 * front_median_age_hours.max(0.5)
        + prior_pseudo * prior_age_h)
        / (front_count as f64 + prior_pseudo);
    let lambda_front = std::f64::consts::LN_2 / eff_median_age_hours.max(0.5);
    let lambda_eff = (lambda_front * choice_weight / congestion).max(1e-6);
    let expected_sell_hours = 1.0 / lambda_eff;
    let sell_prob_24h = (1.0 - (-24.0 * lambda_eff).exp()).clamp(0.0, 1.0);

    const TAU_CLEAR_HOURS: f64 = 12.0;
    const PRICE_ELASTICITY: f64 = 4.5;
    let clear_price_ex = if expected_sell_hours <= TAU_CLEAR_HOURS {
        fair_ex
    } else {
        fair_ex * (TAU_CLEAR_HOURS / expected_sell_hours).powf(1.0 / PRICE_ELASTICITY)
    };

    // Real PoE 2 rare/gear trade friction (~1 Ex minimum practical clearing unit)
    let below_trade_friction = clear_price_ex < 0.95 && sell_prob_24h < 0.15;

    Some(crate::types::SellabilityInfo {
        front_median_age_hours,
        front_count,
        dominating_front_count,
        dominating_share,
        choice_weight,
        expected_sell_hours,
        sell_prob_24h,
        clear_price_ex,
        below_trade_friction,
    })
}

fn format_bucket_label(min_ex: f64, max_ex: f64, div_rate: f64) -> String {
    let lo = format_price_ex(min_ex, div_rate);
    if (max_ex - min_ex).abs() <= 1e-6 * max_ex.max(1.0) {
        return lo;
    }
    let hi = format_price_ex(max_ex, div_rate);
    if lo == hi {
        return lo;
    }
    if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Ex"), hi.strip_suffix(" Ex")) {
        format!("{lo_num}–{hi}")
    } else if let (Some(lo_num), Some(_)) = (lo.strip_suffix(" Div"), hi.strip_suffix(" Div")) {
        format!("{lo_num}–{hi}")
    } else {
        format!("{lo}–{hi}")
    }
}

fn build_price_histogram_inliers(inliers: &[WeightedInlier], div_rate: f64) -> Vec<PriceBucket> {
    if inliers.is_empty() {
        return Vec::new();
    }

    // 1. Sort positive finite inlier prices and merge identical / near-identical prices
    // (same formatted display label or within 3% relative width) into discrete price clusters.
    let mut sorted: Vec<(f64, bool)> = inliers
        .iter()
        .filter(|x| x.price_ex.is_finite() && x.price_ex > 0.0)
        .map(|x| (x.price_ex, x.is_instant))
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    struct PriceCluster {
        min_ex: f64,
        max_ex: f64,
        count: usize,
        instant_count: usize,
        anchor_label: String,
    }

    let mut clusters: Vec<PriceCluster> = Vec::new();
    for &(price, is_instant) in &sorted {
        let lbl = format_price_ex(price, div_rate);
        if let Some(last) = clusters.last_mut() {
            let same_label = last.anchor_label == lbl;
            let within_tol = (price - last.min_ex) <= last.min_ex * 0.03;
            if same_label || within_tol {
                last.max_ex = price;
                last.count += 1;
                if is_instant {
                    last.instant_count += 1;
                }
                continue;
            }
        }
        clusters.push(PriceCluster {
            min_ex: price,
            max_ex: price,
            count: 1,
            instant_count: usize::from(is_instant),
            anchor_label: lbl,
        });
    }

    // 2. Collapsed / discrete markets (1, 2, or 3 distinct price points):
    // emit those exact 1–3 populated bars instead of slicing empty dead rows between them.
    if clusters.len() <= 3 {
        return clusters
            .into_iter()
            .map(|c| PriceBucket {
                label: format_bucket_label(c.min_ex, c.max_ex, div_rate),
                min_ex: c.min_ex,
                max_ex: c.max_ex,
                count: c.count,
                instant_count: c.instant_count,
            })
            .collect();
    }

    // 3. Continuous multi-price distribution: try uniform / log-spaced binning across [min, max].
    let min_p = sorted.first().expect("non-empty").0;
    let max_p = sorted.last().expect("non-empty").0;
    let num_buckets = clusters.len().min(6);
    let use_log = min_p > 0.0 && (max_p / min_p) > 2.5;
    let lo_coord = if use_log { min_p.ln() } else { min_p };
    let hi_coord = if use_log { max_p.ln() } else { max_p };
    let span = (hi_coord - lo_coord).max(1e-9);

    let mut buckets: Vec<PriceBucket> = Vec::with_capacity(num_buckets);
    for i in 0..num_buckets {
        let c0 = lo_coord + span * (i as f64) / (num_buckets as f64);
        let c1 = lo_coord + span * ((i + 1) as f64) / (num_buckets as f64);
        let b_min = if use_log { c0.exp() } else { c0 };
        let b_max = if use_log { c1.exp() } else { c1 };
        buckets.push(PriceBucket {
            label: format_bucket_label(b_min, b_max, div_rate),
            min_ex: b_min,
            max_ex: b_max,
            count: 0,
            instant_count: 0,
        });
    }

    for &(price, is_instant) in &sorted {
        let c = if use_log { price.ln() } else { price };
        let frac = ((c - lo_coord) / span).clamp(0.0, 1.0);
        let idx = ((frac * (num_buckets as f64)).floor() as usize).min(num_buckets - 1);
        buckets[idx].count += 1;
        if is_instant {
            buckets[idx].instant_count += 1;
        }
    }

    // At most 1 empty bin preserves genuine bimodal valleys and continuous 6-bin distributions.
    let empty_count = buckets.iter().filter(|b| b.count == 0).count();
    if empty_count <= 1 {
        return buckets;
    }

    // 4. Heavily gapped / outlier-stretched market (2+ dead empty bins):
    // partition the sorted clusters at the largest log-price gaps into up to 6 populated groups
    // so the real market body expands cleanly instead of getting squished behind walls of 0s.
    let target_k = clusters.len().min(6);
    if clusters.len() == target_k {
        return clusters
            .into_iter()
            .map(|c| PriceBucket {
                label: format_bucket_label(c.min_ex, c.max_ex, div_rate),
                min_ex: c.min_ex,
                max_ex: c.max_ex,
                count: c.count,
                instant_count: c.instant_count,
            })
            .collect();
    }

    let mut gaps: Vec<(usize, f64)> = (0..clusters.len() - 1)
        .map(|i| {
            let gap = (clusters[i + 1].min_ex / clusters[i].max_ex.max(1e-9))
                .ln()
                .max(0.0);
            (i + 1, gap)
        })
        .collect();
    gaps.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut splits: Vec<usize> = gaps
        .into_iter()
        .take(target_k - 1)
        .map(|(idx, _)| idx)
        .collect();
    splits.sort_unstable();

    let mut adaptive = Vec::with_capacity(target_k);
    let mut start = 0usize;
    for end in splits.into_iter().chain(std::iter::once(clusters.len())) {
        let slice = &clusters[start..end];
        let b_min = slice.first().expect("non-empty slice").min_ex;
        let b_max = slice.last().expect("non-empty slice").max_ex;
        let count: usize = slice.iter().map(|c| c.count).sum();
        let instant_count: usize = slice.iter().map(|c| c.instant_count).sum();
        adaptive.push(PriceBucket {
            label: format_bucket_label(b_min, b_max, div_rate),
            min_ex: b_min,
            max_ex: b_max,
            count,
            instant_count,
        });
        start = end;
    }
    adaptive
}

pub(crate) fn format_age_hours(age_hours: f64) -> String {
    if !age_hours.is_finite() || age_hours < 0.0 {
        return "now".to_string();
    }
    let mins = age_hours * 60.0;
    if mins < 1.0 {
        "<1m".to_string()
    } else if mins < 60.0 {
        format!("{}m", mins.round() as u64)
    } else if age_hours < 24.0 {
        format!("{}h", age_hours.round() as u64)
    } else {
        format!("{}d", (age_hours / 24.0).round() as u64)
    }
}

/// Outlier-immune Theil-Sen slope on the `[10%, trim_hi]` residual core of `logs - scores`.
/// Trimming top 20–25% of residuals guarantees immunity to Attack D (25% upper trolls).
fn residual_core_theil_sen_slope_scratch(
    logs: &[f64],
    scores: &[f64],
    min_dx: f64,
    trim_hi: f64,
    order: &mut Vec<usize>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> Option<f64> {
    let n = logs.len();
    if n < 5 {
        return None;
    }
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - scores[a]).total_cmp(&(logs[b] - scores[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let ha = scores[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dh = scores[ib] - ha;
            if dh.abs() >= min_dx {
                pair_sw.push(((logs[ib] - ya) / dh, dh.abs()));
            }
        }
    }
    if pair_sw.is_empty() {
        return None;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    Some(weighted_quantile(pair_sw, 0.50))
}

/// Weighted core-trimmed `[10%, trim_hi]` residual Theil-Sen slope for the hardened fallback path.
#[allow(clippy::too_many_arguments)]
fn weighted_core_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    weights: &[f64],
    min_dq: f64,
    max_slope: f64,
    trim_hi: f64,
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - b0 * quals[a]).total_cmp(&(logs[b] - b0 * quals[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        let wa = weights[ia].max(1e-9);
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= min_dq {
                let s = (logs[ib] - ya) / dq;
                let w = (wa * weights[ib].max(1e-9)).sqrt() * dq.abs();
                if s.is_finite() && w.is_finite() && w > 0.0 {
                    pair_sw.push((s, w));
                }
            }
        }
    }
    if pair_sw.is_empty() {
        return b0;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    weighted_quantile(pair_sw, 0.50).clamp(0.0, max_slope)
}

/// Unattenuated AND Attack-D-immune 2-step residual-core Theil-Sen slope for domain quality scores.
fn two_step_core_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    max_slope: f64,
    trim_hi: f64,
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
    pair_sw: &mut Vec<(f64, f64)>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    let b0 = core_trimmed_theil_sen_slope_scratch(logs, quals, max_slope, order, slopes);
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| (logs[a] - b0 * quals[a]).total_cmp(&(logs[b] - b0 * quals[b])));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((trim_hi * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    pair_sw.clear();
    pair_sw.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= 0.10 {
                pair_sw.push(((logs[ib] - ya) / dq, dq.abs()));
            }
        }
    }
    if pair_sw.is_empty() {
        return b0;
    }
    pair_sw.sort_by(|a, b| a.0.total_cmp(&b.0));
    weighted_quantile(pair_sw, 0.50).clamp(0.0, max_slope)
}

#[cfg(test)]
fn two_step_core_theil_sen_slope(logs: &[f64], quals: &[f64], max_slope: f64, trim_hi: f64) -> f64 {
    let mut order = Vec::with_capacity(logs.len());
    let mut slopes = Vec::new();
    let mut pair_sw = Vec::new();
    two_step_core_theil_sen_slope_scratch(
        logs,
        quals,
        max_slope,
        trim_hi,
        &mut order,
        &mut slopes,
        &mut pair_sw,
    )
}

/// Returns `(median, sig_all, sig_left, sig_right)` using unbloated one-sided half-MAD scales,
/// reusing scratch buffers and computing one-sided medians in O(log N) directly from sorted values.
fn robust_half_mads_scratch(
    res: &[f64],
    floor: f64,
    sort_buf: &mut Vec<f64>,
    dev_buf: &mut Vec<f64>,
) -> (f64, f64, f64, f64) {
    sort_buf.clear();
    sort_buf.extend_from_slice(res);
    sort_buf.sort_by(f64::total_cmp);
    let med = median_sorted(sort_buf);

    dev_buf.clear();
    for &r in sort_buf.iter() {
        dev_buf.push((r - med).abs());
    }
    dev_buf.sort_by(f64::total_cmp);
    let sig_all = (1.4826 * median_sorted(dev_buf)).max(floor);

    // For sorted ascending values `s[i] <= med`, `med - s[i]` is descending, so its ascending
    // order is exact reverse of `sort_buf[0..left_len]`.
    let left_len = sort_buf.partition_point(|&r| r <= med);
    let sig_left = if left_len >= 3 {
        let mid = left_len / 2;
        let med_l = if !left_len.is_multiple_of(2) {
            med - sort_buf[mid]
        } else {
            0.5 * ((med - sort_buf[mid]) + (med - sort_buf[mid - 1]))
        };
        (1.4826 * med_l).max(floor)
    } else {
        sig_all
    };

    // For sorted ascending values `s[i] >= med`, `s[i] - med` is already ascending!
    let right_start = sort_buf.partition_point(|&r| r < med);
    let right_len = sort_buf.len() - right_start;
    let sig_right = if right_len >= 3 {
        let mid = right_len / 2;
        let med_r = if !right_len.is_multiple_of(2) {
            sort_buf[right_start + mid] - med
        } else {
            0.5 * ((sort_buf[right_start + mid - 1] - med) + (sort_buf[right_start + mid] - med))
        };
        (1.4826 * med_r).max(floor)
    } else {
        sig_all
    };

    (med, sig_all, sig_left, sig_right)
}

#[cfg(test)]
fn robust_half_mads(res: &[f64], floor: f64) -> (f64, f64, f64, f64) {
    let mut sort_buf = Vec::with_capacity(res.len());
    let mut dev_buf = Vec::with_capacity(res.len());
    robust_half_mads_scratch(res, floor, &mut sort_buf, &mut dev_buf)
}

/// Outlier-immune preliminary Theil-Sen slope estimated on the `[10%, 75%]` price core.
/// Excluding the bottom 10% (lowball snipes) and top 25% (upper-tail troll dump tabs)
/// prevents large coordinated attacks from contaminating hedonic residual MAD estimation.
fn core_trimmed_theil_sen_slope_scratch(
    logs: &[f64],
    quals: &[f64],
    max_slope: f64,
    order: &mut Vec<usize>,
    slopes: &mut Vec<f64>,
) -> f64 {
    let n = logs.len();
    if n < 5 || max_slope <= 0.0 {
        return 0.0;
    }
    order.clear();
    order.extend(0..n);
    order.sort_by(|&a, &b| logs[a].total_cmp(&logs[b]));
    let lo = (0.10 * (n as f64)) as usize;
    let hi = ((0.75 * (n as f64)) as usize).max(lo + 4).min(n);
    let core_raw = &order[lo..hi];
    let step = (core_raw.len() / 64).max(1);
    let k = core_raw.len().div_ceil(step);
    slopes.clear();
    slopes.reserve((k * k.saturating_sub(1)) / 2);
    for (a, &ia) in core_raw.iter().step_by(step).enumerate() {
        let qa = quals[ia];
        let ya = logs[ia];
        for &ib in core_raw.iter().step_by(step).skip(a + 1) {
            let dq = quals[ib] - qa;
            if dq.abs() >= 0.12 {
                slopes.push((logs[ib] - ya) / dq);
            }
        }
    }
    if slopes.is_empty() {
        return 0.0;
    }
    median_f64_in_place(slopes).clamp(0.0, max_slope)
}

#[inline]
fn median_sorted(sorted: &[f64]) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let mid = sorted.len() / 2;
    if !sorted.len().is_multiple_of(2) {
        sorted[mid]
    } else {
        0.5 * (sorted[mid - 1] + sorted[mid])
    }
}

#[inline]
fn quantile_sorted(sorted: &[f64], q: f64) -> f64 {
    let n = sorted.len();
    if n == 0 {
        return 0.0;
    }
    if n == 1 {
        return sorted[0];
    }
    let pos = q.clamp(0.0, 1.0) * ((n - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(n - 1);
    let frac = pos - (lo as f64);
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

#[inline]
fn median_f64_in_place(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    median_sorted(values)
}

fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    median_f64_in_place(&mut sorted)
}

/// Symmetric midpoint-interpolated weighted quantile over ascending `(value, weight)` pairs.
fn weighted_quantile(sorted: &[(f64, f64)], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return if sorted[0].0.is_finite() { sorted[0].0 } else { 0.0 };
    }
    let q = if q.is_finite() { q.clamp(0.0, 1.0) } else { 0.5 };
    let total_w: f64 = sorted
        .iter()
        .map(|(_, w)| if w.is_finite() && *w > 0.0 { *w } else { 0.0 })
        .sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        let vals: Vec<f64> = sorted
            .iter()
            .map(|(x, _)| *x)
            .filter(|x| x.is_finite())
            .collect();
        return median_f64(&vals);
    }

    let mut cum = 0.0f64;
    let mut prev_c = 0.0f64;
    let mut prev_x = sorted[0].0;

    for (idx, &(x, raw_w)) in sorted.iter().enumerate() {
        let w = if raw_w.is_finite() && raw_w > 0.0 {
            raw_w
        } else {
            0.0
        };
        let c = (cum + 0.5 * w) / total_w;
        if idx == 0 {
            if q <= c {
                return x;
            }
        } else if q <= c {
            let denom = (c - prev_c).max(1e-12);
            let t = ((q - prev_c) / denom).clamp(0.0, 1.0);
            return prev_x + t * (x - prev_x);
        }
        cum += w;
        prev_c = c;
        prev_x = x;
    }
    sorted.last().map_or(0.0, |(x, _)| *x)
}

fn affix_cap_for(rarity: &str, category: &str, base_type: &str, raw_text: &str) -> usize {
    if !rarity.eq_ignore_ascii_case("rare") && !rarity.eq_ignore_ascii_case("magic") {
        return 0;
    }
    let base_hint = if !base_type.is_empty() {
        base_type
    } else if category.starts_with("jewel") {
        "Jewel"
    } else {
        ""
    };
    let (max_p, max_s) = max_affix_caps_from_raw(raw_text, base_hint);
    usize::from(max_p) + usize::from(max_s)
}

fn extract_trade_json_category(item: &Value, fallback_category: &str) -> String {
    let mut item_cat_fallback: Option<String> = None;
    if let Some(cat_val) = item.get("category") {
        if let Some(cat_str) = cat_val.as_str()
            && !cat_str.trim().is_empty()
        {
            let norm = normalize_category_key(cat_str);
            if norm.contains('.') {
                return norm;
            }
            item_cat_fallback = Some(norm);
        } else if let Some(cat_obj) = cat_val.as_object()
            && let Some((k, v)) = cat_obj.iter().next()
            && !k.trim().is_empty()
        {
            let k_norm = crate::price::model_v3::normalize_trade_cat_root(k);
            let sub = v
                .as_array()
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .or_else(|| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(s) = sub {
                return normalize_category_key(&format!("{k_norm}.{s}"));
            }
            item_cat_fallback = Some(normalize_category_key(k_norm));
        }
    }
    if let Some(ext) = item.get("extended")
        && let Some(ext_cat) = ext.get("category").and_then(Value::as_str)
        && !ext_cat.is_empty()
    {
        if let Some(sub) = ext
            .get("subcategories")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_str)
            && !sub.is_empty()
        {
            let ec = ext_cat.trim();
            let sc = sub.trim();
            if ec.eq_ignore_ascii_case("weapon") && sc.eq_ignore_ascii_case("quarterstaff") {
                return "weapon.warstaff".to_string();
            }
            let mut out = String::with_capacity(ec.len() + 1 + sc.len());
            if ec.is_ascii() && sc.is_ascii() {
                out.push_str(ec);
                out.push('.');
                out.push_str(sc);
                out.make_ascii_lowercase();
                return out;
            }
            for ch in ec.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            out.push('.');
            for ch in sc.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            return out;
        }
        return normalize_category_key(ext_cat);
    }
    let fb = normalize_category_key(fallback_category);
    if let Some(cat_only) = item_cat_fallback {
        if fb.starts_with(&cat_only) && fb.as_bytes().get(cat_only.len()) == Some(&b'.') {
            return fb;
        }
        return cat_only;
    }
    fb
}

pub(crate) fn parse_inline_req_level(rest: &str) -> Option<i64> {
    for part in rest.split(',') {
        let p = part.trim();
        let mut saw_level = false;
        for tok in p.split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | ')')) {
            if tok.is_empty() {
                continue;
            }
            if tok.eq_ignore_ascii_case("level") {
                saw_level = true;
                continue;
            }
            if saw_level
                && let Some(v) = parse_leading_number(tok)
            {
                return Some(v.round() as i64);
            }
        }
    }
    None
}

fn parse_leading_number(s: &str) -> Option<f64> {
    let t = s.trim_start().trim_start_matches('+');
    let mut end = 0;
    let bytes = t.as_bytes();
    if bytes.first() == Some(&b'-') {
        end = 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while end < bytes.len() {
        let b = bytes[end];
        if b.is_ascii_digit() {
            seen_digit = true;
            end += 1;
        } else if b == b'.' && !seen_dot && end + 1 < bytes.len() && bytes[end + 1].is_ascii_digit()
        {
            seen_dot = true;
            end += 1;
        } else {
            break;
        }
    }
    if !seen_digit {
        return None;
    }
    t[..end].parse::<f64>().ok()
}

fn parse_damage_ranges_avg(s: &str) -> f64 {
    let mut total = 0.0;
    for part in s.split(',') {
        let cleaned = part
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_ascii_digit() && c != '-' && c != '.');
        if let Some((lo_s, hi_s)) = cleaned.split_once('-')
            && let (Ok(lo), Ok(hi)) = (lo_s.parse::<f64>(), hi_s.parse::<f64>())
        {
            total += 0.5 * (lo + hi);
        } else if let Some(v) = parse_leading_number(cleaned) {
            total += v;
        }
    }
    total
}

#[allow(dead_code)]
fn is_jewel_socket_json(sock: &Value) -> bool {
    let is_jewel_type = sock
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("jewel"));
    let is_jewel_attr = sock
        .get("attr")
        .and_then(Value::as_str)
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("J"));
    let is_jewel_colour = sock
        .get("sColour")
        .and_then(Value::as_str)
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("J"));
    is_jewel_type || is_jewel_attr || is_jewel_colour
}

fn is_jewel_socket_dto(sock: &crate::price::model_v3::TradeFetchSocketDto) -> bool {
    let is_jewel_type = sock
        .sock_type
        .as_deref()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("jewel") || t.trim().eq_ignore_ascii_case("j"));
    let is_jewel_attr = sock
        .attr
        .as_deref()
        .is_some_and(|a| a.trim().eq_ignore_ascii_case("J"));
    let is_jewel_colour = sock
        .s_colour
        .as_deref()
        .is_some_and(|c| c.trim().eq_ignore_ascii_case("J"));
    is_jewel_type || is_jewel_attr || is_jewel_colour
}

fn extract_trade_dto_category(
    item: &crate::price::model_v3::TradeFetchItemDto,
    fallback_category: &str,
) -> String {
    let mut item_cat_fallback: Option<String> = None;
    if let Some(ref cat_str) = item.category
        && !cat_str.trim().is_empty()
    {
        let norm = normalize_category_key(cat_str);
        if norm.contains('.') {
            return norm;
        }
        item_cat_fallback = Some(norm);
    }
    if let Some(ref ext) = item.extended
        && let Some(ref ext_cat) = ext.category
        && !ext_cat.is_empty()
    {
        if let Some(sub) = ext.subcategories.first()
            && !sub.is_empty()
        {
            let ec = ext_cat.trim();
            let sc = sub.trim();
            if ec.eq_ignore_ascii_case("weapon") && sc.eq_ignore_ascii_case("quarterstaff") {
                return "weapon.warstaff".to_string();
            }
            let mut out = String::with_capacity(ec.len() + 1 + sc.len());
            if ec.is_ascii() && sc.is_ascii() {
                out.push_str(ec);
                out.push('.');
                out.push_str(sc);
                out.make_ascii_lowercase();
                return out;
            }
            for ch in ec.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            out.push('.');
            for ch in sc.chars() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            return out;
        }
        return normalize_category_key(ext_cat);
    }
    let fb = normalize_category_key(fallback_category);
    if let Some(cat_only) = item_cat_fallback {
        if fb.starts_with(&cat_only) && fb.as_bytes().get(cat_only.len()) == Some(&b'.') {
            return fb;
        }
        return cat_only;
    }
    fb
}

#[inline]
fn is_ignored_clean_mod(cleaned: &str) -> bool {
    starts_with_ascii_ci(cleaned, "bonded:") || starts_with_ascii_ci(cleaned, "grants skill:")
}

/// Returns `true` for PoE 2 `Bonded:` and `Grants Skill:` mod lines (case-insensitive after
/// stripping Trade2 bracket markup and trailing tags).
#[allow(dead_code)]
pub(crate) fn is_ignored_special_mod(raw_line: &str) -> bool {
    let trimmed = raw_line.trim();
    if !trimmed.contains('[') && !trimmed.contains('(') {
        return is_ignored_clean_mod(trimmed);
    }
    let mut b_stack = [0u8; 256];
    let mut c_stack = [0u8; 256];
    let mut b_buf = String::new();
    let mut c_buf = String::new();
    let cleaned = clean_mod_line_fast(trimmed, &mut b_stack, &mut c_stack, &mut b_buf, &mut c_buf);
    is_ignored_clean_mod(cleaned)
}

#[inline]
fn is_non_player_target_mod(low: &str) -> bool {
    low.contains("minion")
        || low.contains("allies")
        || low.contains("ally")
        || low.contains("totem")
        || low.contains("enemy")
        || low.contains("enemies")
}

/// Extracts and accumulates normalized PoE 2 modifier contributions into `feat` from an
/// already-cleaned mod line with zero heap allocations for ASCII lines <= 256 bytes.
fn accumulate_mod_line_clean(
    feat: &mut ItemFeatures,
    cleaned: &str,
    mod_spirit: &mut f64,
    mod_es: &mut f64,
    low_buf: &mut String,
) {
    if cleaned.is_empty() || is_ignored_clean_mod(cleaned) {
        return;
    }
    let Some(val) = first_signed_number(cleaned) else {
        return;
    };

    let mut stack_low = [0u8; 256];
    let low: &str = if cleaned.is_ascii() && cleaned.len() <= stack_low.len() {
        let bytes = cleaned.as_bytes();
        let len = bytes.len();
        for i in 0..len {
            stack_low[i] = bytes[i].to_ascii_lowercase();
        }
        std::str::from_utf8(&stack_low[..len]).unwrap_or("")
    } else {
        low_buf.clear();
        for ch in cleaned.chars() {
            if ch.is_ascii() {
                low_buf.push(ch.to_ascii_lowercase());
            } else {
                for lc in ch.to_lowercase() {
                    low_buf.push(lc);
                }
            }
        }
        low_buf.as_str()
    };

    let downside = is_downside_mod(low);
    let signed = if downside { -val.abs() } else { val };

    // Movement speed
    if low.contains("movement speed")
        && !low.contains("penalty")
        && !is_non_player_target_mod(low)
    {
        feat.move_speed += signed;
        return;
    }

    // +Level of all ... Skills / Gems (includes Minion Skills!)
    if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
        if !downside {
            feat.plus_skills += val;
        }
        return;
    }

    // Maximum Life / Mana / flat & % Energy Shield (Amulets, Rings, Jewels)
    if low.contains("maximum ") {
        if (low.contains("to maximum life") || low.contains("increased maximum life"))
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
            && !low.contains("recovered")
            && !low.contains("regenerat")
        {
            feat.life += signed;
            return;
        }
        if low.contains("to maximum mana")
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
        {
            feat.mana += signed;
            return;
        }
        if (low.contains("to maximum energy shield")
            || low.contains("increased maximum energy shield"))
            && !is_non_player_target_mod(low)
            && !low.contains("leech")
            && !low.contains("recharge")
            && !low.contains("recovered")
        {
            *mod_es += signed;
            return;
        }
    }

    // Spirit
    if low.contains("to spirit")
        && !is_non_player_target_mod(low)
        && !low.contains("reservation")
        && !low.contains("efficiency")
    {
        *mod_spirit += signed;
        return;
    }

    // Resistances (supports dual Fire+Chaos / Cold+Chaos / Lightning+Chaos without early return)
    if low.contains("resistance")
        && !low.contains("maximum")
        && !low.contains("penetrates")
        && !is_non_player_target_mod(low)
    {
        let mut matched_res = false;
        if low.contains("all elemental resistances") {
            feat.total_ele_res += signed * 3.0;
            matched_res = true;
        } else {
            let has_fire = low.contains("fire");
            let has_cold = low.contains("cold");
            let has_light = low.contains("lightning");
            let ele_hits =
                usize::from(has_fire) + usize::from(has_cold) + usize::from(has_light);
            if ele_hits > 0 {
                feat.total_ele_res += signed * (ele_hits as f64);
                matched_res = true;
            }
        }
        if low.contains("chaos") {
            feat.chaos_res += signed;
            matched_res = true;
        }
        if matched_res {
            return;
        }
    }

    // Attack / Cast / Skill speed — guarded by single `" speed"` check.
    if low.contains(" speed")
        && (low.contains("attack speed")
            || low.contains("cast speed")
            || low.contains("skill speed"))
        && !is_non_player_target_mod(low)
    {
        feat.attack_cast_speed += signed;
        return;
    }

    // Critical hit / strike / spell chance & damage bonus — guarded by single `"critical "` check.
    if low.contains("critical ")
        && (low.contains("critical hit chance")
            || low.contains("critical strike chance")
            || low.contains("critical spell chance")
            || low.contains("critical damage bonus")
            || low.contains("critical spell damage bonus")
            || low.contains("critical strike multiplier"))
        && !low.contains("taken")
        && !low.contains("against you")
        && !is_non_player_target_mod(low)
    {
        if !downside {
            if low.contains("to critical hit chance")
                || low.contains("to critical strike chance")
                || low.contains("to critical spell chance")
            {
                feat.crit += val * 12.0;
            } else {
                feat.crit += val;
            }
        }
        return;
    }

    // Attributes — all attribute mods contain `"to "`, avoiding 8 scans on non-attribute lines.
    if low.contains("to ") && !low.contains("requirement") && !is_non_player_target_mod(low) {
        if low.contains("to all attributes") {
            feat.total_attrs += signed * 3.0;
            return;
        }
        let has_str = low.contains("to strength") || low.contains("strength and ");
        let has_dex = low.contains("to dexterity")
            || low.contains("dexterity and ")
            || low.contains("and dexterity");
        let has_int = low.contains("to intelligence") || low.contains("and intelligence");
        let attr_hits = usize::from(has_str) + usize::from(has_dex) + usize::from(has_int);
        if attr_hits > 0 {
            feat.total_attrs += signed * (attr_hits as f64);
            return;
        }
    }

    // Flat added attack damage on non-weapons (rings, gloves, quivers)
    if !feat.category.starts_with("weapon")
        && low.starts_with("adds ")
        && low.contains("damage")
        && !low.contains("spell")
        && let Some((left, right)) = low.split_once(" to ")
        && let (Some(a), Some(b)) = (first_signed_number(left), first_signed_number(right))
        && !downside
    {
        let avg = 0.5 * (a + b);
        if low.contains("physical") {
            feat.pdps += avg;
            return;
        }
        if low.contains("fire") || low.contains("cold") || low.contains("lightning") {
            feat.edps += avg;
            return;
        }
    }

    // Rarity
    if low.contains("rarity of items found") && !downside {
        feat.rarity_pct += val;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_boots(ms: f64, life: f64, res: f64, es: f64) -> ItemFeatures {
        ItemFeatures {
            category: "armour.boots".to_string(),
            base_type: "Expert Silk Slippers".to_string(),
            ilvl: 82,
            move_speed: ms,
            life,
            total_ele_res: res,
            es,
            ..Default::default()
        }
    }

    fn mk_listing(
        price_ex: f64,
        seller: &str,
        is_instant: bool,
        is_afk: bool,
        age_hours: f64,
        features: ItemFeatures,
    ) -> MarketListing {
        MarketListing {
            price_ex,
            price_display: format_price_ex(price_ex, 100.0),
            seller_hash: seller.to_string(),
            is_instant,
            is_online: true,
            is_afk,
            age_hours,
            age_label: format_age_hours(age_hours),
            summary: features.summarize(),
            features,
            listing_url: None,
        }
    }

    #[test]
    fn bot_swarm_dedup_and_outlier_keeps_price_in_real_band() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let mut listings = Vec::new();
        // 1 bot account spamming 10 listings at 1 Ex
        for _ in 0..10 {
            listings.push(mk_listing(1.0, "bot_account_1", false, false, 0.2, target.clone()));
        }
        // 8 real players listing at 40-60 Ex
        for (i, &p) in [40.0, 44.0, 47.0, 50.0, 52.0, 55.0, 57.0, 60.0]
            .iter()
            .enumerate()
        {
            listings.push(mk_listing(
                p,
                &format!("real_player_{i}"),
                true,
                false,
                2.0,
                target.clone(),
            ));
        }

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert!(
            (40.0..=60.0).contains(&out.fair_ex),
            "fair_ex={} escaped 40..=60",
            out.fair_ex
        );
        assert!(out.quick_sell_ex <= out.fair_ex && out.fair_ex <= out.patient_ex);
        assert_eq!(out.comp_count, 8);
        assert!(out.filtered_outliers >= 1);
        assert!(out.fixer_warning.is_some());
    }

    #[test]
    fn stale_afk_lowball_cartel_is_flagged_and_filtered() {
        let target = sample_boots(30.0, 95.0, 80.0, 140.0);
        let mut listings = Vec::new();
        // 3 distinct cartel accounts (25% of 12) posting stale/AFK lowballs at 15-20 Ex
        listings.push(mk_listing(15.0, "fixer_1", false, true, 0.5, target.clone()));
        listings.push(mk_listing(18.0, "fixer_2", false, false, 4.0, target.clone()));
        listings.push(mk_listing(20.0, "fixer_3", false, true, 6.0, target.clone()));
        // 9 legitimate listings at 80-110 Ex (mix of instant & online in-person)
        for (i, &p) in [80.0, 85.0, 90.0, 92.0, 95.0, 98.0, 102.0, 105.0, 110.0]
            .iter()
            .enumerate()
        {
            listings.push(mk_listing(
                p,
                &format!("seller_{i}"),
                i.is_multiple_of(2),
                false,
                1.5,
                target.clone(),
            ));
        }

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert_eq!(out.comp_count, 9);
        assert_eq!(out.filtered_outliers, 3);
        assert!(out.fixer_warning.as_deref().unwrap_or("").contains("price-fixer"));
        assert!((85.0..=105.0).contains(&out.fair_ex), "fair_ex={}", out.fair_ex);
        let rejected_fixers = out
            .comps
            .iter()
            .filter(|c| {
                c.rejected_reason
                    .as_deref()
                    .is_some_and(|r| r.contains("price-fixer"))
            })
            .count();
        assert_eq!(rejected_fixers, 3);
    }

    #[test]
    fn troll_upper_outlier_is_rejected() {
        let target = sample_boots(30.0, 85.0, 70.0, 100.0);
        let mut listings = Vec::new();
        for (i, &p) in [45.0, 48.0, 50.0, 52.0, 55.0, 58.0, 60.0].iter().enumerate() {
            listings.push(mk_listing(p, &format!("p_{i}"), true, false, 1.0, target.clone()));
        }
        // Troll listing at 999 Divines (99,900 Ex)
        listings.push(mk_listing(99_900.0, "troll_1", true, false, 1.0, target.clone()));

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        assert_eq!(out.comp_count, 7);
        assert_eq!(out.filtered_outliers, 1);
        assert!(out.fair_ex < 65.0 && out.patient_ex < 70.0, "fair={}", out.fair_ex);
    }

    #[test]
    fn theil_sen_adjustment_is_monotonic_with_item_quality() {
        // Pool of 8 boots spanning low -> high quality and 30 -> 200 Ex
        let pool_specs = [
            (20.0, 40.0, 30.0, 50.0, 30.0),
            (20.0, 60.0, 45.0, 70.0, 42.0),
            (25.0, 70.0, 55.0, 90.0, 60.0),
            (25.0, 85.0, 70.0, 110.0, 80.0),
            (30.0, 95.0, 80.0, 130.0, 110.0),
            (30.0, 110.0, 95.0, 150.0, 140.0),
            (35.0, 115.0, 105.0, 175.0, 175.0),
            (35.0, 125.0, 120.0, 200.0, 220.0),
        ];
        let listings: Vec<MarketListing> = pool_specs
            .iter()
            .enumerate()
            .map(|(i, &(ms, life, res, es, price))| {
                mk_listing(
                    price,
                    &format!("s_{i}"),
                    true,
                    false,
                    1.0,
                    sample_boots(ms, life, res, es),
                )
            })
            .collect();

        let low_target = sample_boots(20.0, 45.0, 35.0, 60.0);
        let high_target = sample_boots(35.0, 120.0, 115.0, 190.0);
        assert!(high_target.quality_score() > low_target.quality_score() + 0.5);

        let est_low = estimate_market_price(
            &low_target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        let est_high = estimate_market_price(
            &high_target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(est_low.ok && est_high.ok);
        assert!(
            est_high.fair_ex > est_low.fair_ex * 1.4,
            "expected high target ({}) >> low target ({})",
            est_high.fair_ex,
            est_low.fair_ex
        );
    }

    #[test]
    fn histogram_bucket_counts_sum_to_inlier_count() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let prices = [25.0, 32.0, 40.0, 45.0, 50.0, 58.0, 72.0, 95.0, 130.0, 180.0];
        let listings: Vec<MarketListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                mk_listing(
                    p,
                    &format!("s_{i}"),
                    !i.is_multiple_of(3),
                    false,
                    1.0,
                    target.clone(),
                )
            })
            .collect();

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        let total_hist: usize = out.histogram.iter().map(|b| b.count).sum();
        let inst_hist: usize = out.histogram.iter().map(|b| b.instant_count).sum();
        assert_eq!(total_hist, out.comp_count);
        assert_eq!(inst_hist, out.instant_count);
        assert_eq!(out.histogram.len(), 6);
    }

    #[test]
    fn histogram_collapses_discrete_two_and_three_price_markets_without_empty_rows() {
        let make_inlier = |price_ex: f64, is_instant: bool| WeightedInlier {
            ln_price: price_ex.ln(),
            price_ex,
            weight: 1.0,
            evidence_mass: 1.0,
            ceiling_mass: 1.0,
            quality: 1.0,
            h_score: 0.0,
            sim_display: 0.9,
            is_instant,
            is_fresh_or_instant: is_instant,
            is_uncraftable: false,
        };

        // 2 collapsed price points: 1x 0.28 Ex + 19x 1.0 Ex -> 2 clean rows, 0 empty bars
        let mut two_price = vec![make_inlier(0.28, true)];
        for i in 0..19 {
            two_price.push(make_inlier(1.0, i < 18));
        }
        let h2 = build_price_histogram_inliers(&two_price, 345.0);
        assert_eq!(h2.len(), 2, "expected 2 discrete bars, got {:?}", h2);
        assert_eq!(h2[0].count, 1);
        assert_eq!(h2[0].instant_count, 1);
        assert_eq!(h2[1].count, 19);
        assert_eq!(h2[1].instant_count, 18);
        assert!(h2.iter().all(|b| b.count > 0));

        // 3 collapsed price points: 1 Ex, 2 Ex, 5 Ex -> 3 clean rows
        let three_price = vec![
            make_inlier(1.0, true),
            make_inlier(2.0, true),
            make_inlier(2.0, false),
            make_inlier(5.0, true),
        ];
        let h3 = build_price_histogram_inliers(&three_price, 345.0);
        assert_eq!(h3.len(), 3, "expected 3 discrete bars, got {:?}", h3);
        assert_eq!(h3.iter().map(|b| b.count).sum::<usize>(), 4);
        assert!(h3.iter().all(|b| b.count > 0));

        // Outlier-gapped spread: 1x 0.3 Ex + spread across 10..25 Ex -> zero dead empty wall
        let gapped: Vec<WeightedInlier> = [0.3, 10.0, 12.0, 15.0, 18.0, 20.0, 22.0, 25.0]
            .into_iter()
            .map(|p| make_inlier(p, true))
            .collect();
        let hg = build_price_histogram_inliers(&gapped, 345.0);
        assert_eq!(hg.iter().map(|b| b.count).sum::<usize>(), gapped.len());
        assert!(
            hg.iter().all(|b| b.count > 0),
            "gapped histogram should not show walls of 0 rows: {:?}",
            hg
        );
        assert!(hg.len() >= 4 && hg.len() <= 6, "got {:?}", hg);
    }

    #[test]
    fn sellability_model_distinguishes_liquid_1ex_from_stale_dominated_floor_and_stale_high_tier() {
        let mk_inlier = |price_ex: f64, quality: f64, h_score: f64| WeightedInlier {
            ln_price: price_ex.ln(),
            price_ex,
            weight: 1.0,
            evidence_mass: 1.0,
            ceiling_mass: 1.0,
            quality,
            h_score,
            sim_display: 0.9,
            is_instant: true,
            is_fresh_or_instant: true,
            is_uncraftable: false,
        };
        let mk_comp = |price_ex: f64, age_hours: f64| ComparableListing {
            price_ex,
            is_instant: true,
            age_hours,
            similarity_pct: 95,
            ..Default::default()
        };
        let target_boots = sample_boots(0.0, 17.0, 15.0, 0.0);

        // 1. Fresh, competitive 1 Ex boots (not dominated, 2h old) -> liquid, WILL sell!
        let in_fresh: Vec<_> = (0..10).map(|_| mk_inlier(1.0, 0.45, 0.0)).collect();
        let co_fresh: Vec<_> = (0..10).map(|_| mk_comp(1.0, 2.0)).collect();
        let s_fresh = compute_sellability_metrics(
            &in_fresh,
            &co_fresh,
            &target_boots,
            0.0,
            0.45,
            false,
            1.0,
            1.1,
            80,
        )
        .expect("fresh sellability");
        assert!(s_fresh.sell_prob_24h > 0.90, "fresh 1Ex should sell fast: {:?}", s_fresh);
        assert!(!s_fresh.below_trade_friction);
        assert!((s_fresh.clear_price_ex - 1.0).abs() < 0.05);

        // 2. Saturated stale 1 Ex dump floor (Hale Studded Boots: 8d-12d unsold, 80% stronger
        //    comps at 1 Ex, 10,000 total matches) -> naturally unsellable below 1 Ex trade friction!
        let in_dead: Vec<_> = (0..20)
            .map(|i| mk_inlier(1.0, if i < 16 { 0.85 } else { 0.15 }, if i < 16 { 0.5 } else { 0.0 }))
            .collect();
        let co_dead: Vec<_> = (0..20).map(|i| mk_comp(1.0, if i < 5 { 48.0 } else { 240.0 })).collect();
        let s_dead = compute_sellability_metrics(
            &in_dead,
            &co_dead,
            &target_boots,
            0.0,
            0.15,
            false,
            1.0,
            1.1,
            10_000,
        )
        .expect("dead floor sellability");
        assert!(s_dead.sell_prob_24h < 0.05, "dominated 10d floor should have tiny 24h odds: {:?}", s_dead);
        assert!(s_dead.dominating_share >= 0.75);
        assert!(s_dead.clear_price_ex < 0.60, "clearing price should fall well below 1 Ex: {:?}", s_dead);
        assert!(s_dead.below_trade_friction);

        // 3. Stale 20 Ex mid-tier item (7d unsold) -> actionable fast-clear steal price, NOT vendor!
        let in_mid: Vec<_> = (0..12).map(|_| mk_inlier(20.0, 1.1, 3.0)).collect();
        let co_mid: Vec<_> = (0..12).map(|_| mk_comp(20.0, 168.0)).collect();
        let s_mid = compute_sellability_metrics(
            &in_mid,
            &co_mid,
            &target_boots,
            3.0,
            1.1,
            false,
            20.0,
            24.0,
            120,
        )
        .expect("stale mid sellability");
        assert!(s_mid.sell_prob_24h < 0.15, "7d stale 20Ex should be slow: {:?}", s_mid);
        assert!(
            s_mid.clear_price_ex > 6.0 && s_mid.clear_price_ex < 15.0,
            "stale 20Ex should have a real steal price: {:?}",
            s_mid
        );
        assert!(!s_mid.below_trade_friction);

        // 4. Scale invariance at 10 Div (3450 Ex) with stronger 8d unsold comps -> discounts cleanly
        let in_hi: Vec<_> = (0..12).map(|_| mk_inlier(3450.0, 2.2, 8.6)).collect();
        let co_hi: Vec<_> = (0..12).map(|_| mk_comp(3450.0, 192.0)).collect();
        let s_hi = compute_sellability_metrics(
            &in_hi,
            &co_hi,
            &target_boots,
            8.0,
            1.5,
            false,
            3450.0,
            4000.0,
            120,
        )
        .expect("dominated 10div sellability");
        assert!(s_hi.sell_prob_24h < 0.05);
        assert!(s_hi.clear_price_ex < 2200.0 && s_hi.clear_price_ex > 500.0);
        assert!(!s_hi.below_trade_friction);
    }

    #[test]
    fn feature_distance_ignores_irrelevant_category_stats() {
        let mut b1 = sample_boots(30.0, 90.0, 70.0, 120.0);
        let mut b2 = b1.clone();
        b1.pdps = 0.0;
        b2.pdps = 999.0; // irrelevant on boots!
        assert!(b1.feature_distance(&b2) < 1e-9);

        let r1 = ItemFeatures {
            category: "accessory.ring".to_string(),
            life: 90.0,
            total_ele_res: 80.0,
            armour: 0.0,
            ..Default::default()
        };
        let mut r2 = r1.clone();
        r2.armour = 1500.0; // irrelevant on rings!
        assert!(r1.feature_distance(&r2) < 1e-9);
    }

    #[test]
    fn clipboard_and_trade_json_extract_matching_features() {
        let clip = "\
Item Class: Boots
Rarity: Rare
Storm Tread
Expert Silk Slippers
--------
Energy Shield: 145 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+19% to Chaos Resistance
";
        let trade_item = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "extended": { "category": "armour", "subcategories": ["boots"], "es": 145.0 },
            "properties": [
                { "name": "Energy Shield", "values": [["145", 1]] }
            ],
            "explicitMods": [
                "30% increased Movement Speed",
                "+92 to maximum Life",
                "+35% to Fire Resistance",
                "+40% to Cold Resistance",
                "+19% to Chaos Resistance"
            ]
        });

        let f_clip = ItemFeatures::from_clipboard(clip);
        let f_json = ItemFeatures::from_trade_json(&trade_item, "armour.boots");
        assert_eq!(f_clip.category, "armour.boots");
        assert_eq!(f_json.category, "armour.boots");
        assert!((f_clip.move_speed - 30.0).abs() < 1e-6);
        assert!((f_json.move_speed - 30.0).abs() < 1e-6);
        assert!((f_clip.life - 92.0).abs() < 1e-6);
        assert!((f_json.life - 92.0).abs() < 1e-6);
        assert!((f_clip.total_ele_res - 75.0).abs() < 1e-6);
        assert!((f_json.total_ele_res - 75.0).abs() < 1e-6);
        assert!((f_clip.chaos_res - 19.0).abs() < 1e-6);
        assert!((f_json.chaos_res - 19.0).abs() < 1e-6);
        assert!(f_clip.feature_distance(&f_json) < 1e-9);
    }

    #[test]
    fn metric_knn_v051_json_parses_cleanly_and_is_compact() {
        assert!(
            METRIC_KNN_MODEL_JSON.len() < 65_536,
            "Embedded model JSON ({} bytes) exceeded 64 KB ceiling",
            METRIC_KNN_MODEL_JSON.len()
        );
        let model = learned_metric_model().expect("metric_knn_v051.json must parse cleanly");
        assert!(model.ref_divine_ex > 10.0 && model.ref_divine_ex.is_finite());
        assert!(
            model.categories.len() >= 25,
            "Expected >=25 fitted categories, got {}",
            model.categories.len()
        );
        assert!(model.global.metric_denom > 0.0 && model.global.sigma_res > 0.15);
        for (cat, cm) in &model.categories {
            assert!(
                cm.intercept.is_finite() && cm.sigma_res > 0.15 && cm.metric_denom > 0.0,
                "Invalid category model for {cat}"
            );
            assert!(cm.beta_raw.iter().all(|v| v.is_finite()));
            assert!(cm.metric_raw.iter().all(|v| v.is_finite() && *v >= 0.0));
        }
        // Verify quarterstaff normalizes cleanly to weapon.warstaff
        let qstaff = model.category_model("weapon.quarterstaff");
        let wstaff = model.category_model("weapon.warstaff");
        assert!((qstaff.intercept - wstaff.intercept).abs() < 1e-12);
    }

    #[test]
    fn nonlinear_feature_vector_matches_python_parity() {
        let sample = ItemFeatures {
            category: "armour.boots".to_string(),
            base_type: "Expert Silk Slippers".to_string(),
            ilvl: 82,
            corrupted: false,
            sockets: 2,
            armour: 0.0,
            evasion: 180.0,
            es: 145.0,
            life: 92.0,
            mana: 45.0,
            total_ele_res: 85.0,
            chaos_res: 22.0,
            move_speed: 30.0,
            total_attrs: 34.0,
            rarity_pct: 18.0,
            open_affixes: 1.0,
            ..Default::default()
        };
        let got = sample.nonlinear_features();
        // Exact 46-dim reference vector produced by `tests/train_pricing_model.py --print-parity-sample`
        let expected: [f64; N_NONLINEAR_FEATS] = [
            0.85,
            1.0,
            2.0,
            1.0,
            0.0,
            0.0,
            0.0,
            5.198497031266,
            4.983606621708,
            0.0,
            0.0,
            0.92,
            3.828641396489,
            0.944444444444,
            0.733333333333,
            1.0,
            0.0,
            0.0,
            0.0,
            0.68,
            0.6,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.225,
            0.483333333333,
            1.082352941176,
            0.944444444444,
            0.968421052632,
            0.88,
            0.968421052632,
            0.793725490196,
            0.536842105263,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.84484329806,
            2.0,
            2.170403880071,
        ];
        for k in 0..N_NONLINEAR_FEATS {
            assert!(
                (got[k] - expected[k]).abs() < 1e-10,
                "Feature mismatch at index {k}: rust={} vs python={}",
                got[k],
                expected[k]
            );
        }
    }

    #[test]
    fn adversarial_attacks_a_b_c_d_are_crushed() {
        let model = learned_metric_model().expect("learned model must be embedded");
        let cm = model.category_model("armour.boots");
        let target = sample_boots(30.0, 92.0, 80.0, 140.0);
        let rates = CurrencyRates {
            divine_ex: model.ref_divine_ex,
            chaos_ex: 10.8,
        };
        let params = EstimatorParams::default();

        // Build 16 legitimate real-market-style comps anchored around the learned Huber curve
        // so `sl_h <= sl_q`, verifying the Learned-Huber-Metric-kNN path itself is exercised!
        let h_target = cm.score(&target.nonlinear_features());
        let specs = [
            (25.0, 70.0, 60.0, 90.0, -0.22),
            (25.0, 85.0, 75.0, 110.0, -0.14),
            (30.0, 75.0, 65.0, 100.0, -0.09),
            (30.0, 80.0, 70.0, 115.0, -0.05),
            (30.0, 88.0, 76.0, 125.0, -0.02),
            (30.0, 90.0, 78.0, 130.0, 0.01),
            (30.0, 92.0, 80.0, 140.0, 0.04),
            (30.0, 95.0, 82.0, 145.0, 0.06),
            (30.0, 98.0, 86.0, 150.0, -0.03),
            (30.0, 102.0, 90.0, 155.0, 0.08),
            (30.0, 105.0, 92.0, 165.0, 0.11),
            (35.0, 82.0, 72.0, 120.0, -0.06),
            (35.0, 92.0, 84.0, 140.0, 0.05),
            (35.0, 100.0, 95.0, 160.0, 0.12),
            (35.0, 110.0, 100.0, 175.0, 0.15),
            (35.0, 115.0, 105.0, 185.0, 0.18),
        ];
        let clean: Vec<MarketListing> = specs
            .iter()
            .enumerate()
            .map(|(i, &(ms, life, res, es, eps))| {
                let f = sample_boots(ms, life, res, es);
                let h_c = cm.score(&f.nonlinear_features());
                let p = (h_c + eps).clamp(0.5, 10.0).exp().max(20.0);
                mk_listing(p, &format!("clean_{i}"), i % 3 != 0, false, 1.0 + (i as f64) * 0.2, f)
            })
            .collect();
        // Verify clean pool's learned residual spread beats quality-score spread (stays in learned kNN!)
        let logs: Vec<f64> = clean.iter().map(|c| c.price_ex.ln()).collect();
        let rh: Vec<f64> = clean
            .iter()
            .map(|c| c.price_ex.ln() - (cm.score(&c.features.nonlinear_features()) - h_target))
            .collect();
        let qs: Vec<f64> = clean.iter().map(|c| c.features.quality_score()).collect();
        let bq = two_step_core_theil_sen_slope(&logs, &qs, 2.5, 0.75);
        let rq: Vec<f64> = logs
            .iter()
            .zip(qs.iter())
            .map(|(&y, &q)| y - bq * (q - target.quality_score()).clamp(-1.25, 1.25))
            .collect();
        let (_, _, sl_h, _) = robust_half_mads(&rh, 0.14);
        let (_, _, sl_q, _) = robust_half_mads(&rq, 0.14);
        assert!(
            !(bq > 0.20 && sl_q < 0.72 * sl_h && sl_q < (0.45 * cm.sigma_res).min(0.88)),
            "test must stay on Learned-Huber-Metric-kNN path (sl_h={sl_h:.3}, sl_q={sl_q:.3})"
        );

        let base_est = estimate_market_price(&target, &clean, &rates, &params);
        assert!(base_est.ok);

        // Attack A: Bot Swarm (1 bot spamming 10 In-Person listings @ 0.10x)
        let mut atk_a = clean.clone();
        for _ in 0..10 {
            atk_a.push(mk_listing(
                (base_est.fair_ex * 0.10).max(0.5),
                "bot_swarm",
                false,
                false,
                3.0,
                target.clone(),
            ));
        }
        let est_a = estimate_market_price(&target, &atk_a, &rates, &params);
        let shift_a = (est_a.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
        assert!(shift_a < 2.0, "Attack A shift too high: {shift_a:.2}%");

        // Attack B: Coordinated 25% AFK/stale cartel (5 accounts @ 0.25x)
        let mut atk_b = clean.clone();
        for k in 0..5 {
            atk_b.push(mk_listing(
                (base_est.fair_ex * 0.25).max(0.5),
                &format!("cartel_{k}"),
                false,
                k % 2 == 0,
                4.0,
                target.clone(),
            ));
        }
        let est_b = estimate_market_price(&target, &atk_b, &rates, &params);
        let shift_b = (est_b.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
        assert!(shift_b < 2.0, "Attack B shift too high: {shift_b:.2}%");

        // Attack C: Fresh cloned-feature Instant snipe @ 0.30x
        let mut atk_c = clean.clone();
        atk_c.push(mk_listing(
            (base_est.fair_ex * 0.30).max(0.5),
            "fresh_snipe",
            true,
            false,
            0.05,
            target.clone(),
        ));
        let est_c = estimate_market_price(&target, &atk_c, &rates, &params);
        let shift_c = (est_c.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
        assert!(shift_c < 8.0, "Attack C shift too high: {shift_c:.2}%");

        // Attack D: 25% Upper Troll Dump Tab (5 accounts @ 20x–45x)
        let mut atk_d = clean.clone();
        for (k, mult) in [20.0, 25.0, 30.0, 40.0, 45.0].iter().enumerate() {
            atk_d.push(mk_listing(
                base_est.fair_ex * mult,
                &format!("troll_{k}"),
                k % 2 == 0,
                false,
                5.0,
                target.clone(),
            ));
        }
        let est_d = estimate_market_price(&target, &atk_d, &rates, &params);
        let shift_d = (est_d.fair_ex - base_est.fair_ex).abs() / base_est.fair_ex * 100.0;
        assert!(shift_d < 3.0, "Attack D shift too high: {shift_d:.2}%");
    }

    #[test]
    fn uniform_2x_live_market_inflation_tracks_at_least_70_percent() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let rates = CurrencyRates {
            divine_ex: 297.1,
            chaos_ex: 10.8,
        };
        let params = EstimatorParams::default();

        // Moderate-spread real-regime live pool (240..490 Ex) uniformly doubled to 480..980 Ex
        let prices = [240.0, 270.0, 300.0, 330.0, 360.0, 395.0, 435.0, 490.0];
        let pool_1x: Vec<MarketListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| mk_listing(p, &format!("s_{i}"), true, false, 1.0, target.clone()))
            .collect();
        let pool_2x: Vec<MarketListing> = prices
            .iter()
            .enumerate()
            .map(|(i, &p)| mk_listing(p * 2.0, &format!("s_{i}"), true, false, 1.0, target.clone()))
            .collect();

        let est_1x = estimate_market_price(&target, &pool_1x, &rates, &params);
        let est_2x = estimate_market_price(&target, &pool_2x, &rates, &params);
        assert!(est_1x.ok && est_2x.ok);

        let log_track = (est_2x.fair_ex.ln() - est_1x.fair_ex.ln()) / 2.0f64.ln();
        assert!(
            log_track >= 0.70,
            "Uniform 2x live inflation tracking ({:.1}%) fell below 70%: 1x={:.1}ex -> 2x={:.1}ex",
            log_track * 100.0,
            est_1x.fair_ex,
            est_2x.fair_ex
        );

        // Cross-league Divine-rate normalization check:
        // 1) Stale AFK non-instant single comp (lam=0.0) scales cleanly 4x with divine_ex
        let single_stale = vec![mk_listing(100.0, "only_stale", false, true, 12.0, target.clone())];
        let rates_early = CurrencyRates {
            divine_ex: 75.0,
            chaos_ex: 3.0,
        };
        let rates_late = CurrencyRates {
            divine_ex: 300.0,
            chaos_ex: 12.0,
        };
        let est_early_stale = estimate_market_price(&target, &single_stale, &rates_early, &params);
        let est_late_stale = estimate_market_price(&target, &single_stale, &rates_late, &params);
        assert!(
            est_late_stale.fair_ex > est_early_stale.fair_ex * 3.5,
            "Cross-league Divine normalization failed: early={:.1}ex vs late={:.1}ex",
            est_early_stale.fair_ex,
            est_late_stale.fair_ex
        );

        // 2) Fresh Instant single comp blends lam=0.60 toward the live listing (doesn't discard it!)
        let single_fresh_hi = vec![mk_listing(500.0, "only_inst", true, false, 0.5, target.clone())];
        let est_fresh = estimate_market_price(&target, &single_fresh_hi, &rates_early, &params);
        assert!(
            est_fresh.fair_ex > est_early_stale.fair_ex * 1.5,
            "1-comp fresh instant should blend toward 500ex (got {:.1} vs prior {:.1})",
            est_fresh.fair_ex,
            est_early_stale.fair_ex
        );
    }

    #[test]
    fn stage1_in_person_bait_is_never_promoted_to_instant() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let mut listings = Vec::new();
        // Manipulator posts 9 fake In-Person bait listings at 5 Ex + 1 real Instant Buyout at 100 Ex.
        // Stage 1 MUST pick the 100 Ex Instant Buyout as their representative, NEVER 5 Ex marked instant!
        for _ in 0..9 {
            listings.push(mk_listing(5.0, "hybrid_fixer", false, false, 3.0, target.clone()));
        }
        listings.push(mk_listing(100.0, "hybrid_fixer", true, false, 1.0, target.clone()));
        for i in 0..6 {
            listings.push(mk_listing(
                95.0 + (i as f64) * 3.0,
                &format!("honest_{i}"),
                true,
                false,
                1.0,
                target.clone(),
            ));
        }

        let out = estimate_market_price(
            &target,
            &listings,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok);
        let rep = out
            .comps
            .iter()
            .find(|c| c.seller_hash == "hybrid_fixer")
            .expect("hybrid_fixer rep");
        assert!(rep.is_instant);
        assert!(
            (rep.price_ex - 100.0).abs() < 1e-6,
            "bait price {} must never be promoted to instant",
            rep.price_ex
        );
        assert!((85.0..=115.0).contains(&out.fair_ex), "fair={}", out.fair_ex);
    }

    #[test]
    fn stage4_pigeonhole_cap_preserves_weights_for_n_4_to_7() {
        let target = sample_boots(30.0, 90.0, 75.0, 120.0);
        let rates = CurrencyRates::default();
        let params = EstimatorParams::default();
        for n in 4..=7usize {
            let mut listings = Vec::with_capacity(n);
            // 1 fresh Instant Buyout at 175 Ex (comfortably inside Stage 3 Half-MAD inlier band)
            // + (n-1) stale AFK In-Person listings at 222..232 Ex
            listings.push(mk_listing(175.0, "inst_0", true, false, 0.2, target.clone()));
            for i in 1..n {
                listings.push(mk_listing(
                    220.0 + (i as f64) * 2.0,
                    &format!("afk_{i}"),
                    false,
                    true,
                    48.0,
                    target.clone(),
                ));
            }
            let out = estimate_market_price(&target, &listings, &rates, &params);
            assert!(out.ok && out.fair_ex.is_finite());
            assert_eq!(out.comp_count, n, "n={n}: all comps must survive Stage 3");
            // Under the old pigeonhole bug (cap_frac < 1/n), all weights collapsed to uniform
            // 1/n so Q25 on n=5..7 stayed stuck at >= 222 Ex. With pigeonhole-safe cap
            // (1.6/n <= 0.45), the fresh Instant comp retains higher weight, pulling quick_sell down.
            assert!(
                out.quick_sell_ex < 215.0,
                "n={n}: quick_sell={} failed to reflect fresh instant weight",
                out.quick_sell_ex
            );
        }
    }

    #[test]
    fn unique_item_bypasses_rare_prior_shrinkage() {
        let clip = "\
Item Class: Belts
Rarity: Unique
Headhunter
Heavy Belt
--------
Item Level: 82
--------
+45 to Strength
+55 to Dexterity
+60 to maximum Life
";
        let target = ItemFeatures::from_clipboard(clip);
        assert!(target.is_unique);
        assert_eq!(target.category, "accessory.belt");

        let trade_unique = json!({
            "baseType": "Heavy Belt",
            "rarity": "Unique",
            "frameType": 3,
            "ilvl": 82,
            "extended": { "category": "accessory", "subcategories": ["belt"] },
            "explicitMods": ["+45 to Strength", "+60 to maximum Life"]
        });
        assert!(ItemFeatures::from_trade_json(&trade_unique, "accessory.belt").is_unique);

        // Even with 1–3 live comps at 12,000 Ex, Unique MUST NOT be pulled toward Rare belt prior (~5 Ex)!
        let one_comp = vec![mk_listing(12_000.0, "u1", true, false, 0.5, target.clone())];
        let est1 = estimate_market_price(
            &target,
            &one_comp,
            &CurrencyRates { divine_ex: 297.1, chaos_ex: 10.8 },
            &EstimatorParams::default(),
        );
        assert!(est1.ok);
        assert!(
            (11_500.0..=12_500.0).contains(&est1.fair_ex),
            "Unique 1-comp was pulled by Rare prior: fair={}",
            est1.fair_ex
        );

        let three_comps = vec![
            mk_listing(11_000.0, "u1", true, false, 0.5, target.clone()),
            mk_listing(12_000.0, "u2", true, false, 0.5, target.clone()),
            mk_listing(13_000.0, "u3", true, false, 0.5, target.clone()),
        ];
        let est3 = estimate_market_price(
            &target,
            &three_comps,
            &CurrencyRates { divine_ex: 297.1, chaos_ex: 10.8 },
            &EstimatorParams::default(),
        );
        assert!(est3.ok);
        assert!(
            (11_000.0..=13_000.0).contains(&est3.fair_ex),
            "Unique 3-comp was pulled by Rare prior: fair={}",
            est3.fair_ex
        );
    }

    #[test]
    fn clean_mod_line_and_feature_parser_handle_fixed_annotations_dual_res_and_exclusions() {
        assert_eq!(
            clean_mod_line("+3(3) to Level of all Spell Skills"),
            "+3 to Level of all Spell Skills"
        );
        assert_eq!(
            clean_mod_line("35(35)% increased Movement Speed (implicit)"),
            "35% increased Movement Speed"
        );

        let amulet_clip = "\
Item Class: Amulets
Rarity: Rare
Arcane Talisman
Solar Amulet
--------
Item Level: 82
--------
+3(3) to Level of all Spell Skills
+42 to maximum Energy Shield
12% increased Skill Speed
45% increased Critical Spell Chance
+18% to Fire and Chaos Resistances
Minions have 20% increased Movement Speed
Allies in your Presence have +30% to Fire Resistance
-10 to maximum Life
";
        let f = ItemFeatures::from_clipboard(amulet_clip);
        assert!(!f.is_unique);
        assert!((f.plus_skills - 3.0).abs() < 1e-6);
        assert!((f.es - 42.0).abs() < 1e-6, "amulet flat es={}", f.es);
        assert!((f.attack_cast_speed - 12.0).abs() < 1e-6);
        assert!((f.crit - 45.0).abs() < 1e-6);
        assert!((f.total_ele_res - 18.0).abs() < 1e-6, "ele_res={}", f.total_ele_res);
        assert!((f.chaos_res - 18.0).abs() < 1e-6, "chaos_res={}", f.chaos_res);
        assert!((f.move_speed - 0.0).abs() < 1e-6, "minion MS must be ignored");
        assert!((f.life - 0.0).abs() < 1e-6, "downside life clamped to 0");

        // NaN age_hours must never poison estimate_market_price
        let nan_listing = vec![
            mk_listing(50.0, "s1", true, false, f64::NAN, f.clone()),
            mk_listing(60.0, "s2", true, false, f64::INFINITY, f.clone()),
        ];
        let out = estimate_market_price(
            &f,
            &nan_listing,
            &CurrencyRates::default(),
            &EstimatorParams::default(),
        );
        assert!(out.ok && out.fair_ex.is_finite() && out.fair_ex > 0.0);
    }

    #[test]
    fn poe2_bracket_markup_in_trade_json_extracts_all_stats() {
        let trade_item = json!({
            "baseType": "Expert Brigand Mace",
            "ilvl": 82,
            "frameType": 2,
            "extended": { "category": "weapon", "subcategories": ["onemace"] },
            "properties": [
                { "name": "[Physical] Damage", "values": [["120-200", 1]] },
                { "name": "[ElementalDamage|Elemental] Damage", "values": [["40-80", 4]] },
                { "name": "Attacks per Second", "values": [["1.50", 1]] }
            ],
            "explicitMods": [
                { "description": "+3 to Level of all [Melee|Melee] Skills" },
                { "description": "+36% to [Resistances|Fire Resistance]" },
                { "description": "+28 to [Intelligence|Intelligence]" },
                { "description": "18% increased [ItemRarity|Rarity of Items] found" }
            ]
        });
        let f = ItemFeatures::from_trade_json(&trade_item, "weapon.onemace");
        assert!((f.pdps - 240.0).abs() < 1e-6, "pdps={}", f.pdps);
        assert!((f.edps - 90.0).abs() < 1e-6, "edps={}", f.edps);
        assert!((f.plus_skills - 3.0).abs() < 1e-6, "skills={}", f.plus_skills);
        assert!((f.total_ele_res - 36.0).abs() < 1e-6, "res={}", f.total_ele_res);
        assert!((f.total_attrs - 28.0).abs() < 1e-6, "attrs={}", f.total_attrs);
        assert!((f.rarity_pct - 18.0).abs() < 1e-6, "rarity={}", f.rarity_pct);
    }

    #[test]
    fn format_price_ex_switches_at_exact_div_rate_and_clipboard_parses_sockets_mirrored_sanctified() {
        assert_eq!(format_price_ex(96.0, 100.0), "96 Ex");
        assert_eq!(format_price_ex(99.0, 100.0), "99 Ex");
        assert_eq!(format_price_ex(100.0, 100.0), "1 Div");

        let clip_sa_j = "\
Item Class: Body Armours
Rarity: Rare
Mirror Plate
Expert Vaal Cuirass
--------
Armour: 620
--------
Sockets: S A J
--------
Item Level: 82
--------
+100 to maximum Life
--------
Mirrored
";
        let f1 = ItemFeatures::from_clipboard(clip_sa_j);
        assert_eq!(f1.sockets, 2, "must count S and A tokens while ignoring J");
        assert!(!f1.corrupted, "Mirrored must NOT set corrupted=true");
        assert!(f1.mirrored, "Mirrored must set mirrored=true");
        assert!(!f1.sanctified);
        assert!(f1.is_uncraftable(), "Mirrored must be uncraftable");
        assert!((f1.nonlinear_features()[23] - 1.0).abs() < 1e-12);

        let clip_jewels_only = "\
Item Class: Belts
Rarity: Unique
Darkness Enthroned
Fine Belt
--------
Sockets: J J
--------
Item Level: 80
--------
50% increased effect of Socketed Items
--------
Sanctified
";
        let f2 = ItemFeatures::from_clipboard(clip_jewels_only);
        assert_eq!(f2.sockets, 0, "jewel-only J sockets must not be counted");
        assert!(!f2.corrupted, "Sanctified must NOT set corrupted=true");
        assert!(f2.sanctified, "Sanctified must set sanctified=true");
        assert!(!f2.mirrored);
        assert!(f2.is_uncraftable(), "Sanctified must be uncraftable");
        assert!((f2.nonlinear_features()[23] - 1.0).abs() < 1e-12);
    }

    #[test]
    fn trade_json_and_clipboard_parity_for_uncraftable_jewel_sockets_and_bonded_mods() {
        // 1. Bonded: and Grants Skill: lines must never inflate life or reduce open_affixes
        let bonded_clip = "\
Item Class: Body Armours
Rarity: Rare
Bonded Vest
Expert Hexer's Robe
--------
Energy Shield: 200
--------
Item Level: 82
--------
Bonded: +40 to maximum Life
[Grants|Grants] Skill: Level 12 Blink
+90 to maximum Life
--------
Twice Corrupted
";
        let f_clip = ItemFeatures::from_clipboard(bonded_clip);
        assert!((f_clip.life - 90.0).abs() < 1e-6, "Bonded life must be skipped, got {}", f_clip.life);
        assert_eq!(f_clip.open_affixes, 5.0, "Bonded & Grants Skill must not consume explicit affix count");
        assert!(f_clip.corrupted);
        assert!(!f_clip.mirrored && !f_clip.sanctified);
        assert!(f_clip.is_uncraftable());

        // 2. Trade2 JSON doubleCorrupted + Bonded/Grants Skill + jewel socket exclusion
        let trade_double_corr = json!({
            "baseType": "Expert Hexer's Robe",
            "ilvl": 82,
            "frameType": 2,
            "doubleCorrupted": true,
            "sockets": [
                { "group": 0, "type": "rune", "attr": "S" },
                { "group": 1, "type": "jewel", "attr": "J", "sColour": "J" },
                { "group": 2, "attr": "J" },
                { "group": 3, "sColour": "J" },
                { "group": 4, "attr": "A", "sColour": "A" }
            ],
            "extended": { "category": "armour", "subcategories": ["chest"], "es": 200.0 },
            "explicitMods": [
                "Bonded: +40 to maximum Life",
                "Grants Skill: Level 12 Blink",
                "+90 to maximum Life"
            ]
        });
        let f_json = ItemFeatures::from_trade_json(&trade_double_corr, "armour.chest");
        assert!(f_json.corrupted, "doubleCorrupted must set corrupted=true");
        assert!(f_json.is_uncraftable());
        assert_eq!(f_json.sockets, 2, "jewel sockets (type/attr/sColour) must be excluded");
        assert!((f_json.life - 90.0).abs() < 1e-6, "Bonded life must be skipped in trade JSON");
        assert_eq!(f_json.open_affixes, 5.0);

        // 3. Trade2 JSON duplicated/mirrored and sanctified parity with clipboard
        let trade_mirrored = json!({
            "baseType": "Expert Vaal Cuirass",
            "ilvl": 82,
            "frameType": 2,
            "duplicated": true,
            "extended": { "category": "armour", "subcategories": ["chest"], "ar": 620.0 },
            "sockets": [{ "type": "rune" }, { "attr": "A" }, { "type": "jewel" }],
            "explicitMods": ["+100 to maximum Life"]
        });
        let f_tm = ItemFeatures::from_trade_json(&trade_mirrored, "armour.chest");
        assert!(!f_tm.corrupted && f_tm.mirrored && f_tm.is_uncraftable());
        assert_eq!(f_tm.sockets, 2);
        assert!((f_tm.nonlinear_features()[23] - 1.0).abs() < 1e-12);

        let trade_sanctified = json!({
            "baseType": "Expert Vaal Cuirass",
            "ilvl": 82,
            "frameType": 2,
            "sanctified": true,
            "extended": { "category": "armour", "subcategories": ["chest"], "ar": 620.0 },
            "sockets": [{ "type": "rune" }, { "attr": "A" }],
            "explicitMods": ["+100 to maximum Life"]
        });
        let f_ts = ItemFeatures::from_trade_json(&trade_sanctified, "armour.chest");
        assert!(!f_ts.corrupted && f_ts.sanctified && f_ts.is_uncraftable());
        assert!((f_ts.nonlinear_features()[23] - 1.0).abs() < 1e-12);

        // Distance between mirrored and sanctified (both uncraftable) vs craftable
        let mut f_craftable = f_tm.clone();
        f_craftable.mirrored = false;
        assert!(f_tm.feature_distance(&f_ts) < 1e-9);
        assert!(f_tm.feature_distance(&f_craftable) > 0.1);
    }

    #[test]
    fn item_features_parity_block_evasion_ci_foil_unique_sockets_open_affixes_and_unscalable() {
        // 1. Case-insensitive "Block Chance" / "Chance to Block" and "Evasion" / "Evasion Rating"
        let shield_clip = "\
Item Class: Shields
Rarity: Rare
Aegis Wall
Expert Tower Shield
--------
Block Chance: 27%
Evasion: 310 (augmented)
--------
Item Level: 81
--------
+80 to maximum Life
";
        let f_shield_clip = ItemFeatures::from_clipboard(shield_clip);
        assert!((f_shield_clip.block - 27.0).abs() < 1e-6, "block={}", f_shield_clip.block);
        assert!((f_shield_clip.evasion - 310.0).abs() < 1e-6, "ev={}", f_shield_clip.evasion);

        let shield_json = json!({
            "baseType": "Expert Tower Shield",
            "ilvl": 81,
            "frameType": 2,
            "extended": { "category": "armour", "subcategories": ["shield"] },
            "properties": [
                { "name": "Block Chance", "values": [["27%", 0]] },
                { "name": "Evasion", "values": [["310", 1]] }
            ],
            "explicitMods": ["+80 to maximum Life"]
        });
        let f_shield_json = ItemFeatures::from_trade_json(&shield_json, "armour.shield");
        assert!((f_shield_json.block - 27.0).abs() < 1e-6, "json block={}", f_shield_json.block);
        assert!((f_shield_json.evasion - 310.0).abs() < 1e-6, "json ev={}", f_shield_json.evasion);

        // 2. Foil/Relic Unique (`frameType == 9`) maps to `is_unique = true`, `open_affixes = 0.0`
        let foil_unique = json!({
            "baseType": "Heavy Belt",
            "ilvl": 82,
            "frameType": 9,
            "extended": { "category": "accessory", "subcategories": ["belt"] },
            "explicitMods": ["+50 to Strength"]
        });
        let f_foil = ItemFeatures::from_trade_json(&foil_unique, "accessory.belt");
        assert!(f_foil.is_unique, "frameType=9 Foil/Relic Unique must set is_unique=true");
        assert_eq!(f_foil.open_affixes, 0.0);

        // 3. Unique clipboard `Sockets: S S` section (zero digits!) must NOT be skipped as flavor text
        let unique_sockets_clip = "\
Item Class: Body Armours
Rarity: Unique
Temporalis
Silk Robe
--------
Energy Shield: 350
--------
Sockets: S S
--------
Item Level: 82
--------
+40% to all Elemental Resistances
--------
Time bends to those who dare command it.
";
        let f_uniq = ItemFeatures::from_clipboard(unique_sockets_clip);
        assert!(f_uniq.is_unique);
        assert_eq!(
            f_uniq.sockets, 2,
            "Unique Sockets: S S section must not be skipped by flavor-text filter"
        );

        // 4. `from_trade_json` `open_affixes` parity:
        //    a) `identified: false` -> 0.0
        let unid_rare_json = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": false,
            "extended": { "category": "armour", "subcategories": ["boots"] }
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&unid_rare_json, "armour.boots").open_affixes,
            0.0
        );

        //    b) `explicit_count == 0` -> 0.0
        let zero_mods_json = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "extended": { "category": "armour", "subcategories": ["boots"] },
            "explicitMods": []
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&zero_mods_json, "armour.boots").open_affixes,
            0.0
        );

        //    c) Prefer `extended.prefixes + extended.suffixes` when both present (even with hybrid lines)
        let hybrid_rare_json = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "extended": {
                "category": "armour",
                "subcategories": ["boots"],
                "prefixes": 3,
                "suffixes": 3
            },
            "explicitMods": [
                "30% increased Movement Speed",
                "+90 to maximum Life",
                "+35% to Fire Resistance",
                "+35% to Cold Resistance",
                "+20% to Chaos Resistance"
            ]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&hybrid_rare_json, "armour.boots").open_affixes,
            0.0,
            "must prefer extended.prefixes + extended.suffixes (3+3=6 -> 0 open) over 5 lines"
        );

        let partial_rare_json = json!({
            "baseType": "Expert Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "extended": {
                "category": "armour",
                "subcategories": ["boots"],
                "prefixes": 2,
                "suffixes": 1
            },
            "explicitMods": [
                "30% increased Movement Speed",
                "+90 to maximum Life",
                "+35% to Fire Resistance",
                "+15 to maximum Mana"
            ]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&partial_rare_json, "armour.boots").open_affixes,
            3.0,
            "must compute 6 - (2+1) = 3 open affixes from extended.prefixes + suffixes"
        );

        // 5. `clean_mod_line` strips `(unscalable)` so Alt+Ctrl+C mods resolve cleanly
        assert_eq!(
            clean_mod_line("+3(3) to Level of all Minion Skills (unscalable)"),
            "+3 to Level of all Minion Skills"
        );
        assert_eq!(
            clean_mod_line("+2 to Level of all Projectile Skills (Unscalable) (fractured)"),
            "+2 to Level of all Projectile Skills"
        );
    }

    #[test]
    fn clean_mod_line_handles_multibyte_utf8_without_panicking() {
        // Multi-byte UTF-8 where `s.len() - tag.len()` lands mid-character (e.g. inside `ü` for `(rune)`).
        assert_eq!(clean_mod_line("Erhöhte Rüstung"), "Erhöhte Rüstung");
        assert_eq!(clean_mod_line("Erhöhte Rüstung (implicit)"), "Erhöhte Rüstung");
        assert_eq!(clean_mod_line("Erhöhte Rüstung (RUNE)"), "Erhöhte Rüstung");
        assert_eq!(clean_mod_line("Übungss"), "Übungss");
        assert_eq!(
            clean_mod_line("15% erhöhte Bewegungsgeschwindigkeit (10-15) (fractured)"),
            "15% erhöhte Bewegungsgeschwindigkeit"
        );
        assert_eq!(
            clean_mod_line("日本語のモッド (unscalable) (enchant)"),
            "日本語のモッド"
        );

        let german_clip = "\
Item Class: Body Armours
Rarity: Rare
Sturmrüstung
Expert Hexer's Robe
--------
Armour: 420
--------
Item Level: 80
--------
Erhöhte Rüstung
+85 to maximum Life
";
        let feat = ItemFeatures::from_clipboard(german_clip);
        assert_eq!(feat.armour, 420.0);
        assert_eq!(feat.life, 85.0);
    }

    #[test]
    fn estimate_offline_price_orders_bands_preserves_divine_equivariance_and_guards_categories() {
        let boots_good = ItemFeatures::from_clipboard(
            "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 210 (augmented)
--------
Item Level: 82
--------
35% increased Movement Speed
+110 to maximum Life
+42% to Fire Resistance
+38% to Cold Resistance
+25% to Chaos Resistance
",
        );
        let boots_weak = ItemFeatures::from_clipboard(
            "\
Item Class: Boots
Rarity: Rare
Mud Treads
Straw Sandals
--------
Energy Shield: 12
--------
Item Level: 12
--------
+12 to maximum Life
",
        );

        let r100 = CurrencyRates {
            divine_ex: 100.0,
            chaos_ex: 3.0,
        };
        let r250 = CurrencyRates {
            divine_ex: 250.0,
            chaos_ex: 7.5,
        };

        let est_good = estimate_offline_price(&boots_good, &r100)
            .expect("rare boots must produce an offline estimate");
        let est_weak = estimate_offline_price(&boots_weak, &r100)
            .expect("weak rare boots must produce an offline estimate");
        assert!(est_good.quick_sell_ex > 0.0);
        assert!(est_good.quick_sell_ex <= est_good.fair_ex);
        assert!(est_good.fair_ex <= est_good.patient_ex);
        assert_eq!(est_good.confidence, PriceConfidence::Low);
        assert!((20..=42).contains(&est_good.confidence_pct));
        assert!(
            est_good.fair_ex > est_weak.fair_ex * 2.0,
            "endgame boots ({}) should outprice low campaign boots ({})",
            est_good.fair_ex,
            est_weak.fair_ex
        );

        // Exact Divine equivariance: scaling divine_ex by 2.5x scales all bands by 2.5x
        let est_250 = estimate_offline_price(&boots_good, &r250).unwrap();
        assert!(((est_250.fair_ex / est_good.fair_ex) - 2.5).abs() < 1e-6);
        assert!(((est_250.quick_sell_ex / est_good.quick_sell_ex) - 2.5).abs() < 1e-6);
        assert!(((est_250.patient_ex / est_good.patient_ex) - 2.5).abs() < 1e-6);

        // Strict guards: never fabricate offline Rare prices for Uniques, Flasks, or non-gear
        let mut uniq = boots_good.clone();
        uniq.is_unique = true;
        assert!(estimate_offline_price(&uniq, &r100).is_none());

        let flask = ItemFeatures {
            category: "flask".to_string(),
            ..Default::default()
        };
        assert!(estimate_offline_price(&flask, &r100).is_none());

        let empty = ItemFeatures::default();
        assert!(estimate_offline_price(&empty, &r100).is_none());
    }

    #[test]
    fn estimator_affix_cap_delegates_to_non_3_3_caps_and_rune_deltas() {
        // Absent Amulet (2P/2S = 4 cap) with 2 explicits -> 2 open affixes (NOT 4!)
        let absent_clip = "\
Item Class: Amulets
Rarity: Rare
Void Chain
Absent Amulet
--------
Item Level: 82
--------
-1 Prefix Modifier allowed (implicit)
-1 Suffix Modifier allowed (implicit)
--------
+80 to maximum Life
+42% to Fire Resistance
";
        let f_absent = ItemFeatures::from_clipboard(absent_clip);
        assert_eq!(f_absent.open_affixes, 2.0);

        // Serle's Triumph (+1 Suffix Modifier allowed (rune)) on Rare Body Armour -> 7 cap!
        let serle_clip = "\
Item Class: Body Armours
Rarity: Rare
Iron Shell
Adorned Coat
--------
Item Level: 82
--------
+1 Suffix Modifier allowed (rune)
--------
+230 to maximum Life
+42% to Fire Resistance
";
        let f_serle = ItemFeatures::from_clipboard(serle_clip);
        assert_eq!(f_serle.open_affixes, 5.0);

        // Unrevealed Desecrated Prefix counts as an explicit mod (6 - 3 = 3 open)
        let desec_clip = "\
Item Class: Rings
Rarity: Rare
Doom Band
Ruby Ring
--------
Item Level: 82
--------
+90 to maximum Life
+42% to Fire Resistance
Desecrated Prefix
";
        let f_desec = ItemFeatures::from_clipboard(desec_clip);
        assert_eq!(f_desec.open_affixes, 3.0);

        // Trade2 JSON Absent Amulet with 2 mods -> 4 - 2 = 2 open
        let absent_json = json!({
            "baseType": "Absent Amulet",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "extended": { "category": "accessory", "subcategories": ["amulet"] },
            "implicitMods": ["-1 Prefix Modifier allowed", "-1 Suffix Modifier allowed"],
            "explicitMods": ["+80 to maximum Life", "+42% to Fire Resistance"]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&absent_json, "accessory.amulet").open_affixes,
            2.0
        );
    }

    #[test]
    fn post_note_properties_ignored_and_advanced_unrevealed_desecrated_counted() {
        // 1. Post-Note: lines must NEVER set corrupted or overwrite Armour/Evasion/Life!
        let note_clip = "\
Item Class: Body Armours
Rarity: Rare
Iron Plate
Steel Plate
--------
Armour: 420
--------
Item Level: 80
--------
+90 to maximum Life
--------
Note: ~price 2 exalted
Corrupted
Armour: 9999
";
        let f_note = ItemFeatures::from_clipboard(note_clip);
        assert!(
            !f_note.corrupted,
            "Corrupted after Note: must be ignored"
        );
        assert!(
            (f_note.armour - 420.0).abs() < 1e-6,
            "Armour after Note: must not overwrite real Armour: {}",
            f_note.armour
        );

        // 2. Alt+Ctrl+C Rare with revealed `{ Prefix/Suffix Modifier ... }` blocks PLUS
        //    unrevealed `Desecrated Prefix` and `{ Desecrated Suffix }` header must count all 4 used!
        let adv_desec = "\
Item Class: Rings
Rarity: Rare
Grim Band
Ruby Ring
--------
Item Level: 82
--------
{ Prefix Modifier \"Vigorous\" (Tier: 1) }
+95(90-109) to maximum Life
{ Suffix Modifier \"of Tzteosh\" (Tier: 1) }
+44(41-45)% to Fire Resistance
Desecrated Prefix
{ Desecrated Suffix }
";
        let f_adv = ItemFeatures::from_clipboard(adv_desec);
        assert_eq!(
            f_adv.open_affixes, 2.0,
            "2 revealed + 2 unrevealed desecrated on 6-cap ring must leave 2 open affixes"
        );

        // 3. Zero-alloc from_trade_json affix-cap fast path handles normal Rare, Magic, Jewel,
        //    uncorrupted Absent Amulet (4 cap), and Corrupted Absent Amulet (6 cap) accurately.
        let rare_ring = json!({
            "baseType": "Ruby Ring",
            "ilvl": 80,
            "frameType": 2,
            "identified": true,
            "extended": { "category": "accessory", "subcategories": ["ring"] },
            "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&rare_ring, "accessory.ring").open_affixes,
            4.0
        );

        let absent_uncorrupted = json!({
            "baseType": "Absent Amulet",
            "ilvl": 80,
            "frameType": 2,
            "identified": true,
            "extended": { "category": "accessory", "subcategories": ["amulet"] },
            "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&absent_uncorrupted, "accessory.amulet").open_affixes,
            2.0
        );

        let absent_corrupted = json!({
            "baseType": "Absent Amulet",
            "ilvl": 80,
            "frameType": 2,
            "identified": true,
            "corrupted": true,
            "extended": { "category": "accessory", "subcategories": ["amulet"] },
            "explicitMods": ["+90 to maximum Life", "+40% to Fire Resistance"]
        });
        assert_eq!(
            ItemFeatures::from_trade_json(&absent_corrupted, "accessory.amulet").open_affixes,
            4.0
        );
    }

    #[test]
    fn offline_v3_wired_and_divine_equivariant() {
        let clip = "\
Item Class: Boots
Rarity: Rare
Dusk Stride
Silk Slippers
--------
Energy Shield: 145
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+42% to Fire Resistance
+40% to Cold Resistance
+24% to Chaos Resistance";
        let f = ItemFeatures::from_clipboard(clip);
        assert!(f.v3_pred.is_some(), "v3_pred must populate on valid PoE 2 clipboard");
        let r1 = CurrencyRates {
            divine_ex: 200.0,
            chaos_ex: 10.0,
        };
        let r2 = CurrencyRates {
            divine_ex: 400.0,
            chaos_ex: 20.0,
        };
        let e1 = estimate_offline_price(&f, &r1).expect("offline v3 estimate at 200 Ex/Div");
        let e2 = estimate_offline_price(&f, &r2).expect("offline v3 estimate at 400 Ex/Div");
        assert!(e1.quick_sell_ex <= e1.fair_ex && e1.fair_ex <= e1.patient_ex);
        // Exact Divine equivariance: doubling divine_ex must exactly double Exalt estimates
        let ratio = e2.fair_ex / e1.fair_ex;
        assert!(
            (ratio - 2.0).abs() < 1e-4,
            "v3 offline estimate must be strictly Divine-equivariant, got ratio={ratio}"
        );
    }

    #[test]
    fn live_comp_query_total_gating_protects_v3_prior_from_loose_queries() {
        let clip = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
Gain 28% of Damage as Extra Lightning Damage
+140 to maximum Mana";
        let target = ItemFeatures::from_clipboard(clip);
        let rates = CurrencyRates {
            divine_ex: 315.0,
            chaos_ex: 12.0,
        };
        let off = estimate_offline_price(&target, &rates).unwrap();
        // Realistic loose-query scenario: 8 inferior junk wands at 5 Ex pulled by an over-broad
        // 10,000-match query must NOT drag down a high-end +4 Lightning Wand's v3 prior!
        let junk_clip = "\
Item Class: Wands
Rarity: Rare
Cracked Twig
Attuned Wand
--------
Item Level: 45
--------
+24 to maximum Mana
11% increased Spell Damage";
        let junk_feat = ItemFeatures::from_clipboard(junk_clip);
        let junk_comps: Vec<MarketListing> = (0..8)
            .map(|i| mk_listing(5.0, &format!("seller_{i}"), true, false, 1.0, junk_feat.clone()))
            .collect();
        let tight = estimate_market_price(
            &target,
            &junk_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(12),
                ..Default::default()
            },
        );
        let loose = estimate_market_price(
            &target,
            &junk_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(10_000),
                ..Default::default()
            },
        );
        assert!(tight.ok && loose.ok);
        assert!(
            (loose.fair_ex.ln() - off.fair_ex.ln()).abs()
                < (tight.fair_ex.ln() - off.fair_ex.ln()).abs() * 0.50,
            "loose 10,000-match query with inferior junk comps must preserve v3 prior (off={:.1} loose={:.1} tight={:.1})",
            off.fair_ex,
            loose.fair_ex,
            tight.fair_ex
        );
    }

    #[test]
    fn flooded_1ex_commodity_floor_is_never_overpriced_or_false_fixer_stripped() {
        let rates = CurrencyRates {
            divine_ex: 342.3,
            chaos_ex: 13.4,
        };
        // Exact real-world item #1: iLv 11 Rope Cuffs (+1 Melee Skills, +23 Life) with 16 comps
        // ALL at 1.0 Ex (including strictly better +44..+140 Life +1 Melee gloves!) in 10,000 matches.
        let gloves_clip = "\
Item Class: Gloves
Rarity: Rare
Phoenix Grasp
Rope Cuffs
--------
Armour: 14 (augmented)
Energy Shield: 7 (augmented)
--------
Requires: Level 8
--------
Item Level: 11
--------
9% increased Armour and Energy Shield
Adds 2 to 3 Fire damage to Attacks
+23 to maximum Life
+1 to Level of all Melee Skills
+12 to Dexterity";
        let target = ItemFeatures::from_clipboard(gloves_clip);
        let comp_life_vals = [26, 28, 30, 33, 34, 37, 38, 44, 53, 76, 102, 125, 140, 29, 25, 30];
        let comps: Vec<MarketListing> = comp_life_vals
            .iter()
            .enumerate()
            .map(|(i, &life)| {
                let c_clip = format!(
                    "Item Class: Gloves\nRarity: Rare\nComp {i}\nLinen Wraps\n--------\nItem Level: 35\n--------\n+{life} to maximum Life\n+1 to Level of all Melee Skills\n"
                );
                let f = ItemFeatures::from_clipboard(&c_clip);
                mk_listing(1.0, &format!("seller_{i}"), i == 7, i == 2, 120.0, f)
            })
            .collect();

        let out = estimate_market_price(
            &target,
            &comps,
            &rates,
            &EstimatorParams {
                query_total: Some(10_000),
                ..Default::default()
            },
        );
        assert!(out.ok);
        assert_eq!(
            out.filtered_outliers, 0,
            "All-1-Ex commodity pool must strip ZERO false fixers/lowballs: {:?}",
            out.fixer_warning
        );
        assert!(
            out.fair_ex <= 2.0 && out.patient_ex <= 3.0,
            "Flooded 1 Ex market with equal-or-better comps must price near 1 Ex, got fair={:.2} patient={:.2} live_w={:.3} target_v3={:?} comp0_v3={:?} comp12_v3={:?}",
            out.fair_ex,
            out.patient_ex,
            out.live_weight,
            target.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
            comps[0].features.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
            comps[12].features.v3_pred.map(|p| (p.q50_ln, p.nat_q50_ln)),
        );

        // Exact real-world item #2: iLv 32 Body Armour with 14 Instant Buyouts all at 0.99-1.00 Ex.
        let chest_clip = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Armour: 111
Evasion Rating: 95
--------
Item Level: 32
--------
+85 to maximum Life
+31% to Fire Resistance";
        let chest_target = ItemFeatures::from_clipboard(chest_clip);
        let chest_comps: Vec<MarketListing> = (0..15)
            .map(|i| {
                let c_clip = format!(
                    "Item Class: Body Armours\nRarity: Rare\nChest {i}\nVagabond Armour\n--------\nItem Level: {}\n--------\n+{} to maximum Life\n+{}% to Fire Resistance\n",
                    35 + i * 2,
                    70 + i * 5,
                    25 + i * 2
                );
                let f = ItemFeatures::from_clipboard(&c_clip);
                let px = if i == 0 { 0.92 } else { 1.0 };
                mk_listing(px, &format!("chest_seller_{i}"), i < 14, false, 18.0, f)
            })
            .collect();
        let out2 = estimate_market_price(
            &chest_target,
            &chest_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(10_000),
                ..Default::default()
            },
        );
        assert!(out2.ok);
        assert_eq!(out2.filtered_outliers, 0);
        assert!(
            out2.fair_ex <= 1.8 && out2.patient_ex <= 2.5,
            "14 Instant Buyouts at 1 Ex must price near 1 Ex, got fair={:.2} patient={:.2}",
            out2.fair_ex,
            out2.patient_ex
        );
    }

    #[test]
    fn r05_02_round_price_non_floor_and_weighted_share_q_gate() {
        let rates = CurrencyRates {
            divine_ex: 300.0,
            chaos_ex: 12.0,
        };
        // Part A: 5 strictly better boots all listed at flat 1 Div (300 Ex -> raw_price_iqr == 0)
        // for a modest ~10 Ex target must NOT damp hedonic beta_use to 0 and overprice at 300 Ex!
        let modest_boots = "\
Item Class: Boots
Rarity: Rare
Plain Tread
Wrapped Sandals
--------
Energy Shield: 35
--------
Item Level: 60
--------
15% increased Movement Speed
+40 to maximum Life
+18% to Fire Resistance";
        let target = ItemFeatures::from_clipboard(modest_boots);
        let better_comps: Vec<MarketListing> = (0..5)
            .map(|i| {
                let c_clip = format!(
                    "Item Class: Boots\nRarity: Rare\nGodstep {i}\nSilk Slippers\n--------\nEnergy Shield: {}\n--------\nItem Level: 82\n--------\n35% increased Movement Speed\n+{} to maximum Life\n+42% to Fire Resistance\n+40% to Cold Resistance\n+25% to Chaos Resistance\n",
                    140 + i * 25,
                    85 + i * 10
                );
                mk_listing(
                    300.0,
                    &format!("div_seller_{i}"),
                    true,
                    false,
                    2.0,
                    ItemFeatures::from_clipboard(&c_clip),
                )
            })
            .collect();
        let out_round = estimate_market_price(
            &target,
            &better_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(25),
                ..Default::default()
            },
        );
        assert!(out_round.ok);
        assert!(
            out_round.fair_ex < 150.0,
            "5 flat 1-Div (300 Ex) better comps must still hedonic-adjust down a modest target, got fair={:.1}",
            out_round.fair_ex
        );

        // Part B: 2 matching Instant comps + 10 junk comps at 5 Ex under query_total=10_000 must NOT
        // unlock q_gate = 1.0 (weighted share < 50% and not a genuine commodity floor).
        let wand_clip = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
Gain 28% of Damage as Extra Lightning Damage
+140 to maximum Mana";
        let wand_target = ItemFeatures::from_clipboard(wand_clip);
        let wand_off = estimate_offline_price(&wand_target, &rates).unwrap();
        let junk_clip = "\
Item Class: Wands
Rarity: Rare
Twig
Attuned Wand
--------
Item Level: 45
--------
+24 to maximum Mana
11% increased Spell Damage";
        let junk_feat = ItemFeatures::from_clipboard(junk_clip);
        let mut mixed_comps: Vec<MarketListing> = (0..10)
            .map(|i| mk_listing(5.0, &format!("junk_{i}"), false, false, 4.0, junk_feat.clone()))
            .collect();
        for i in 0..2 {
            mixed_comps.push(mk_listing(
                wand_off.fair_ex * 0.9,
                &format!("match_{i}"),
                true,
                false,
                1.0,
                wand_target.clone(),
            ));
        }
        let out_mixed = estimate_market_price(
            &wand_target,
            &mixed_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(10_000),
                ..Default::default()
            },
        );
        assert!(out_mixed.ok);
        assert!(
            out_mixed.live_weight < 0.70,
            "2 matching comps + 10 junk comps under 10k matches must NOT unlock full q_gate=1.0 (live_weight={:.3})",
            out_mixed.live_weight
        );
    }

    #[test]
    fn r05_03_majority_stale_afk_cartel_and_flat_weaker_comp_protection() {
        let rates = CurrencyRates {
            divine_ex: 300.0,
            chaos_ex: 12.0,
        };
        let ring_clip = "\
Item Class: Rings
Rarity: Rare
Storm Loop
Amethyst Ring
--------
Item Level: 81
--------
+80 to maximum Life
+40% to Fire Resistance
+38% to Cold Resistance
+22% to Chaos Resistance";
        let ring = ItemFeatures::from_clipboard(ring_clip);

        // >50% stale/AFK cartel: 7 AFK stale fixers at 15 Ex + 3 fresh online real sellers at 120 Ex
        // (NO instant buyouts). Stage 2 must anchor on fresh subset `idx_b` (~120 Ex), NOT median of all (15 Ex)!
        let mut cartel: Vec<MarketListing> = (0..7)
            .map(|i| mk_listing(15.0, &format!("afk_fixer_{i}"), false, true, 48.0, ring.clone()))
            .collect();
        for i in 0..3 {
            cartel.push(mk_listing(
                115.0 + (i as f64) * 10.0,
                &format!("real_seller_{i}"),
                false,
                false,
                0.5,
                ring.clone(),
            ));
        }
        let out = estimate_market_price(&ring, &cartel, &rates, &EstimatorParams::default());
        assert!(out.ok);
        assert!(
            out.filtered_outliers >= 7,
            "all 7 stale AFK cartel listings must be stripped, got filtered_outliers={}",
            out.filtered_outliers
        );
        assert!(
            out.fair_ex >= 85.0,
            "fresh online sellers (~125 Ex) must anchor price above AFK cartel, got fair={:.1}",
            out.fair_ex
        );

        // Flat 1 Ex pool with a weaker-roll comp also at 1 Ex + one 999-Div troll:
        // weaker 1 Ex comp must NOT be stripped as extreme high listing, while 999-Div troll IS stripped.
        let weaker_clip = "\
Item Class: Gloves
Rarity: Rare
Weak Mitt
Rope Cuffs
--------
Item Level: 10
--------
+10 to maximum Life";
        let target_clip = "\
Item Class: Gloves
Rarity: Rare
Mid Mitt
Rope Cuffs
--------
Item Level: 30
--------
+60 to maximum Life
+1 to Level of all Melee Skills";
        let t_gloves = ItemFeatures::from_clipboard(target_clip);
        let w_gloves = ItemFeatures::from_clipboard(weaker_clip);
        let mut flat_pool: Vec<MarketListing> = (0..8)
            .map(|i| mk_listing(1.0, &format!("flat_{i}"), true, false, 6.0, t_gloves.clone()))
            .collect();
        flat_pool.push(mk_listing(1.0, "weak_1ex", true, false, 6.0, w_gloves));
        flat_pool.push(mk_listing(999.0 * 300.0, "troll_999div", false, false, 6.0, t_gloves.clone()));
        let out_flat = estimate_market_price(&t_gloves, &flat_pool, &rates, &EstimatorParams::default());
        assert!(out_flat.ok);
        assert_eq!(
            out_flat.filtered_outliers, 1,
            "only the 999-Div troll should be stripped, NOT the weaker 1-Ex comp"
        );
    }

    #[test]
    fn r05_05_06_09_p04_01_live_weight_mixed_v3_bom_and_light() {
        // R05-09: UTF-8 BOM stripped in parse_item_header_slices
        let bom_clip = "\u{feff}Item Class: Rings\nRarity: Rare\nBom Band\nGold Ring\n--------\nItem Level: 80\n--------\n+70 to maximum Life";
        let (cls, rar, name, base) = parse_item_header_slices(bom_clip);
        assert_eq!(cls, "Rings");
        assert_eq!(rar, "Rare");
        assert_eq!(name, "Bom Band");
        assert_eq!(base, "Gold Ring");

        // P04-01: from_clipboard_light skips v3_pred while matching all scalar features
        let full = ItemFeatures::from_clipboard(bom_clip);
        let light = ItemFeatures::from_clipboard_light(bom_clip);
        assert!(full.v3_pred.is_some());
        assert!(light.v3_pred.is_none());
        assert_eq!(full.category, light.category);
        assert_eq!(full.ilvl, light.ilvl);
        assert_eq!(full.life, light.life);

        // R05-05 & R05-06: low-lam confidence cap never inflates, and mixed unidentified/no-v3 comps
        // under a v3 target anchor cleanly without v1-vs-v3 scale subtraction.
        let rates = CurrencyRates {
            divine_ex: 300.0,
            chaos_ex: 12.0,
        };
        let mut unid_comp = light;
        unid_comp.unidentified = true;
        let comps: Vec<MarketListing> = (0..4)
            .map(|i| mk_listing(10.0, &format!("u_{i}"), false, false, 12.0, unid_comp.clone()))
            .collect();
        let out = estimate_market_price(
            &full,
            &comps,
            &rates,
            &EstimatorParams {
                query_total: Some(10_000),
                ..Default::default()
            },
        );
        assert!(out.ok);
        assert!(out.fair_ex.is_finite() && out.fair_ex > 0.0);
        assert!(out.live_weight >= 0.0 && out.live_weight <= 1.0);
        if out.live_weight < 0.50 {
            assert!(
                out.confidence_pct <= 70,
                "low live_weight confidence must remain bounded: {}",
                out.confidence_pct
            );
        }
    }

    #[test]
    fn p05_04_high_round_price_1div_retains_hedonic_while_1ex_floor_stays_damped() {
        let rates = CurrencyRates {
            divine_ex: 300.0,
            chaos_ex: 12.0,
        };

        // Part A: High-value (~3+ Div) target with 5 weaker comps ALL listed at flat 1 Div (300 Ex ->
        // raw_price_iqr == 0, raw_price_q50_ln == ln(300) <= h_prior_target + 0.25) and wide hedonic
        // spread (h_iqr >= 0.40) must NOT damp `beta_use` to 0!
        let god_wand_clip = "\
Item Class: Wands
Rarity: Rare
Apocalypse Spire
Siphoning Wand
--------
Item Level: 82
--------
+5 to Level of all Lightning Spell Skills
110% increased Spell Damage
72% increased Lightning Damage
32% increased Cast Speed
Gain 30% of Damage as Extra Lightning Damage
+155 to maximum Mana";
        let god_target = ItemFeatures::from_clipboard(god_wand_clip);
        let god_off = estimate_offline_price(&god_target, &rates).expect("offline wand prior");
        assert!(
            god_off.fair_ex >= 600.0,
            "test target should be multi-Divine, got offline fair={:.1}",
            god_off.fair_ex
        );

        let weaker_clips = [
            "Item Class: Wands\nRarity: Rare\nWeak 1\nAttuned Wand\n--------\nItem Level: 75\n--------\n+2 to Level of all Lightning Spell Skills\n40% increased Spell Damage\n+70 to maximum Mana",
            "Item Class: Wands\nRarity: Rare\nWeak 2\nAttuned Wand\n--------\nItem Level: 77\n--------\n+2 to Level of all Lightning Spell Skills\n55% increased Spell Damage\n14% increased Cast Speed\n+85 to maximum Mana",
            "Item Class: Wands\nRarity: Rare\nWeak 3\nAttuned Wand\n--------\nItem Level: 79\n--------\n+3 to Level of all Lightning Spell Skills\n65% increased Spell Damage\n18% increased Cast Speed\n+100 to maximum Mana",
            "Item Class: Wands\nRarity: Rare\nWeak 4\nAttuned Wand\n--------\nItem Level: 80\n--------\n+3 to Level of all Lightning Spell Skills\n85% increased Spell Damage\n22% increased Cast Speed\nGain 18% of Damage as Extra Lightning Damage\n+115 to maximum Mana",
            "Item Class: Wands\nRarity: Rare\nWeak 5\nAttuned Wand\n--------\nItem Level: 81\n--------\n+4 to Level of all Lightning Spell Skills\n90% increased Spell Damage\n24% increased Cast Speed\nGain 22% of Damage as Extra Lightning Damage\n+125 to maximum Mana",
        ];
        let div_comps: Vec<MarketListing> = weaker_clips
            .iter()
            .enumerate()
            .map(|(i, clip)| {
                mk_listing(
                    300.0,
                    &format!("flat_1div_{i}"),
                    true,
                    false,
                    1.0,
                    ItemFeatures::from_clipboard(clip),
                )
            })
            .collect();

        // Confirm comps truly have hedonic IQR >= 0.40 so the damping branch would have zeroed
        // `beta_use` without the `raw_price_q50_ln <= 2.5_f64.ln()` guard!
        let mut h_scores: Vec<f64> = div_comps
            .iter()
            .map(|c| c.features.v3_pred.as_ref().unwrap().nat_q50_ln)
            .collect();
        h_scores.sort_by(f64::total_cmp);
        assert!(
            h_scores[3] - h_scores[1] >= 0.40,
            "fixture comps must span h_iqr >= 0.40, got {:.3}",
            h_scores[3] - h_scores[1]
        );

        let out_high = estimate_market_price(
            &god_target,
            &div_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(15),
                ..Default::default()
            },
        );
        assert!(out_high.ok);
        assert!(
            out_high.fair_ex > 450.0,
            "3+ Div target with 5 weaker round-price 1-Div comps must retain upward hedonic adjustment, got fair={:.1}",
            out_high.fair_ex
        );

        // Part B: Genuine 1 Ex flat commodity floor stays damped near 1 Ex!
        let floor_target = ItemFeatures::from_clipboard(
            "Item Class: Boots\nRarity: Rare\nFloor Step\nWrapped Sandals\n--------\nEnergy Shield: 35\n--------\nItem Level: 68\n--------\n20% increased Movement Speed\n+55 to maximum Life\n+25% to Fire Resistance",
        );
        let floor_clips = [
            "Item Class: Boots\nRarity: Rare\nF0\nWrapped Sandals\n--------\nItem Level: 40\n--------\n+20 to maximum Life",
            "Item Class: Boots\nRarity: Rare\nF1\nWrapped Sandals\n--------\nItem Level: 45\n--------\n10% increased Movement Speed\n+25 to maximum Life",
            "Item Class: Boots\nRarity: Rare\nF2\nWrapped Sandals\n--------\nItem Level: 55\n--------\n15% increased Movement Speed\n+40 to maximum Life\n+15% to Fire Resistance",
            "Item Class: Boots\nRarity: Rare\nF3\nWrapped Sandals\n--------\nItem Level: 65\n--------\n20% increased Movement Speed\n+55 to maximum Life\n+25% to Fire Resistance",
            "Item Class: Boots\nRarity: Rare\nF4\nWrapped Sandals\n--------\nItem Level: 70\n--------\n25% increased Movement Speed\n+65 to maximum Life\n+30% to Fire Resistance",
            "Item Class: Boots\nRarity: Rare\nF5\nWrapped Sandals\n--------\nItem Level: 72\n--------\n25% increased Movement Speed\n+70 to maximum Life\n+32% to Fire Resistance\n+25% to Cold Resistance",
        ];
        let floor_comps: Vec<MarketListing> = floor_clips
            .iter()
            .enumerate()
            .map(|(i, clip)| {
                mk_listing(
                    1.0,
                    &format!("floor_1ex_{i}"),
                    true,
                    false,
                    1.0,
                    ItemFeatures::from_clipboard(clip),
                )
            })
            .collect();
        let out_floor = estimate_market_price(
            &floor_target,
            &floor_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(500),
                ..Default::default()
            },
        );
        assert!(out_floor.ok);
        assert!(
            out_floor.fair_ex <= 2.5,
            "1 Ex flat commodity floor must stay damped near 1 Ex, got fair={:.2}",
            out_floor.fair_ex
        );
    }

    #[test]
    fn high_value_zero_domain_item_never_crushed_by_1ex_junk() {
        let rates = CurrencyRates {
            divine_ex: 300.0,
            ..Default::default()
        };
        // A high-value Time-Lost / endgame jewel with 0 domain quality_score() coverage,
        // priced >80 Ex by the offline prior, facing 6 junk corrupted 1-Ex comps in a broad query.
        let mut jewel_target = ItemFeatures::from_clipboard(
            "Item Class: Jewels\nRarity: Rare\nMiracle Shard\nTime-Lost Sapphire\n--------\nRadius: Large\n--------\nItem Level: 82\n--------\nSmall Passive Skills in Radius also grant 12% increased Spell Damage\nNotable Passive Skills in Radius also grant 15% increased Elemental Damage\nUpgraded Radius: Medium",
        );
        // Force a realistic high-value prior (~120 Ex) with zero domain quality coverage.
        assert!(
            jewel_target.quality_score() < 0.25,
            "test target must exercise low domain coverage, got q={}",
            jewel_target.quality_score()
        );
        if let Some(ref mut p) = jewel_target.v3_pred {
            p.q50_ln = 120.0_f64.ln();
            p.nat_q50_ln = 120.0_f64.ln();
            p.q25_ln = 70.0_f64.ln();
            p.q75_ln = 200.0_f64.ln();
            p.ref_divine_ex = 300.0;
        }

        let junk_comps: Vec<MarketListing> = (0..6)
            .map(|i| {
                let mut f = ItemFeatures::from_clipboard(
                    "Item Class: Jewels\nRarity: Rare\nTrash\nSapphire\n--------\nItem Level: 60\n--------\n6% increased Light Radius\nCorrupted",
                );
                if let Some(ref mut p) = f.v3_pred {
                    // Within 1.75 log (~5.75x worse) — previously triggered `dom_equal_or_better`!
                    p.q50_ln = 25.0_f64.ln();
                    p.nat_q50_ln = 25.0_f64.ln();
                    p.ref_divine_ex = 300.0;
                }
                mk_listing(1.0, &format!("junk_1ex_{i}"), true, false, 1.0, f)
            })
            .collect();

        let out = estimate_market_price(
            &jewel_target,
            &junk_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(2000),
                ..Default::default()
            },
        );
        assert!(out.ok);
        assert!(
            out.fair_ex >= 50.0,
            "High-value zero-domain item must NEVER be crushed by 1-Ex junk comps! got fair={:.2}",
            out.fair_ex
        );

        // Tight homogeneous 1-Ex floor (`h_iqr < 0.40`) must stay damped <= 2.0 Ex (not extrapolated to ~5.75 Ex).
        let mut low_target = ItemFeatures::from_clipboard(
            "Item Class: Boots\nRarity: Rare\nPlain Step\nWrapped Sandals\n--------\nItem Level: 62\n--------\n15% increased Movement Speed\n+45 to maximum Life\n+22% to Fire Resistance",
        );
        if let Some(ref mut p) = low_target.v3_pred {
            p.q50_ln = 6.0_f64.ln();
            p.nat_q50_ln = 6.0_f64.ln();
            p.ref_divine_ex = 300.0;
        }
        let tight_comps: Vec<MarketListing> = (0..6)
            .map(|i| {
                let mut f = ItemFeatures::from_clipboard(
                    "Item Class: Boots\nRarity: Rare\nFloor Step\nWrapped Sandals\n--------\nItem Level: 62\n--------\n15% increased Movement Speed\n+45 to maximum Life\n+22% to Fire Resistance",
                );
                if let Some(ref mut p) = f.v3_pred {
                    // Homogeneous h_score (h_iqr == 0.0 < 0.40) slightly below target's h_score
                    p.q50_ln = 2.0_f64.ln();
                    p.nat_q50_ln = 2.0_f64.ln();
                    p.ref_divine_ex = 300.0;
                }
                mk_listing(1.0, &format!("tight_1ex_{i}"), true, false, 1.0, f)
            })
            .collect();
        let out_tight = estimate_market_price(
            &low_target,
            &tight_comps,
            &rates,
            &EstimatorParams {
                query_total: Some(500),
                ..Default::default()
            },
        );
        assert!(out_tight.ok);
        assert!(
            out_tight.fair_ex <= 2.0,
            "Homogeneous 1-Ex floor with h_iqr < 0.40 must damp beta_use near 1 Ex, got fair={:.2}",
            out_tight.fair_ex
        );
    }

    #[test]
    fn stale_dump_tab_monopolies_and_non_equipment_never_hijack_estimate() {
        let rates = CurrencyRates {
            divine_ex: 350.0,
            chaos_ex: 15.0,
        };
        let mut low_target = ItemFeatures::from_clipboard(
            "Item Class: Body Armours\nRarity: Rare\nCampaign Coat\nVagabond Armour\n--------\nItem Level: 32\n--------\n+75 to maximum Life\n+12% to Fire Resistance",
        );
        if let Some(ref mut p) = low_target.v3_pred {
            p.q50_ln = 2.0_f64.ln();
            p.q25_ln = 1.0_f64.ln();
            p.q75_ln = 4.0_f64.ln();
            p.nat_q50_ln = 2.0_f64.ln();
            p.ref_divine_ex = 350.0;
        }

        // Attack 1: 2 identical 14-day-old AFK 1-Div (350 Ex) dump-tab listings
        let afk_dump = vec![
            mk_listing(350.0, "afk1", false, true, 336.0, low_target.clone()),
            mk_listing(350.0, "afk2", false, true, 336.0, low_target.clone()),
        ];
        let est_afk = estimate_market_price(&low_target, &afk_dump, &rates, &EstimatorParams::default());
        assert!(
            est_afk.fair_ex < 8.0,
            "2 stale 14d AFK 1-Div listings must not hijack 2 Ex prior, got {:.2} Ex",
            est_afk.fair_ex
        );

        // Attack 2: 2 identical 10-day-old Instant 50-Ex dump-tab listings
        let inst_dump = vec![
            mk_listing(50.0, "inst1", true, false, 240.0, low_target.clone()),
            mk_listing(50.0, "inst2", true, false, 240.0, low_target.clone()),
        ];
        let est_inst = estimate_market_price(&low_target, &inst_dump, &rates, &EstimatorParams::default());
        assert!(
            est_inst.fair_ex < 8.0,
            "2 stale 10d Instant 50-Ex listings must not hijack 2 Ex prior, got {:.2} Ex",
            est_inst.fair_ex
        );

        // Attack 3: 1 stale 15-day Instant 2-Div (700 Ex) twink monopoly
        let mono_dump = vec![mk_listing(700.0, "twink1", true, false, 360.0, low_target.clone())];
        let est_mono = estimate_market_price(&low_target, &mono_dump, &rates, &EstimatorParams::default());
        assert!(
            est_mono.fair_ex < 8.0,
            "1 stale 15d 2-Div twink monopoly must not hijack 2 Ex prior, got {:.2} Ex",
            est_mono.fair_ex
        );

        // Non-equipment category (map.waystone) must NOT leak into global Rare-equipment prior (~0.5 Ex)
        let ws_target = ItemFeatures {
            category: "map.waystone".to_string(),
            ilvl: 80,
            ..Default::default()
        };
        let ws_comps: Vec<MarketListing> = (0..4)
            .map(|i| mk_listing(15.0 + i as f64, &format!("ws_{i}"), true, false, 1.0, ws_target.clone()))
            .collect();
        let est_ws = estimate_market_price(&ws_target, &ws_comps, &rates, &EstimatorParams::default());
        assert!(
            est_ws.fair_ex >= 14.0 && est_ws.fair_ex <= 19.0,
            "Waystone comps at 15-18 Ex must not shrink toward Rare global prior, got {:.2} Ex",
            est_ws.fair_ex
        );
    }
}
