use crate::estimator::{self, ItemFeatures};
use poe2_core::item_text::{
    parse_item_header_slices, strip_ascii_suffix_ci, strip_bracket_markup_cow,
};
use poe2_core::types::{AngeSafetyInfo, ItemRarity, PriceConfidence, PriceEstimate};

// =============================================================================
// Anti-Snipe Safe Ange Floor & Cross-Build Meta Sleeper Scanner
// =============================================================================

pub(crate) fn strip_mod_suffix_tags(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let next = strip_ascii_suffix_ci(trimmed, "(implicit)")
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(fractured)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(forgemarked)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(desecrated)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(crafted)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(rune)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(enchant)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(augmented)"))
            .or_else(|| strip_ascii_suffix_ci(trimmed, "(unscalable)"));
        match next {
            Some(rest) => s = rest,
            None => return trimmed,
        }
    }
}

fn parse_first_number_in_str(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let is_sign_before_digit =
            (b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
        if b.is_ascii_digit() || is_sign_before_digit {
            let start = i;
            if b == b'+' || b == b'-' {
                i += 1;
            }
            let mut seen_dot = false;
            while i < bytes.len() {
                let c = bytes[i];
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == b'.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            if let Ok(v) = s[start..i].parse::<f64>()
                && v.is_finite()
            {
                return Some(v);
            }
            return None;
        }
        i += 1;
    }
    None
}

fn is_two_hand_weapon_category(cat: &str) -> bool {
    matches!(
        cat,
        "weapon.twomace"
            | "weapon.twoaxe"
            | "weapon.twosword"
            | "weapon.bow"
            | "weapon.crossbow"
            | "weapon.staff"
            | "weapon.warstaff"
            | "weapon.talisman"
    )
}

fn is_sleeper_downside(low: &str) -> bool {
    low.contains("reduced ")
        || low.starts_with('-')
        || low.contains("less ")
        || low.contains("minus ")
}

fn is_non_player_mod(low: &str) -> bool {
    low.contains("minions ")
        || low.contains("totems ")
        || low.contains("allies in your presence")
        || low.contains("enemies ")
        || low.contains("against you")
        || low.contains("taken ")
}

#[inline]
fn ascii_lowercase_into_stack<'a>(
    s: &str,
    stack: &'a mut [u8; 256],
    heap: &'a mut String,
) -> &'a str {
    let bytes = s.as_bytes();
    if bytes.len() <= stack.len() {
        for (dst, &src) in stack[..bytes.len()].iter_mut().zip(bytes) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&stack[..bytes.len()]).unwrap_or("")
    } else {
        heap.clear();
        heap.reserve(s.len());
        for ch in s.chars() {
            heap.push(ch.to_ascii_lowercase());
        }
        heap.as_str()
    }
}

#[derive(Default)]
struct SleeperModTotals {
    prop_spirit: f64,
    mod_spirit: f64,
    mod_int: f64,
    crit_dmg_bonus: f64,
    inc_crit_chance: f64,
    base_crit_chance: f64,
}

fn push_unique_reason(reasons: &mut Vec<String>, msg: String) {
    if !reasons.iter().any(|r| r == &msg) {
        reasons.push(msg);
    }
}

fn try_record_plus_skills_sleeper(
    clean_trim: &str,
    low: &str,
    category: &str,
    reasons: &mut Vec<String>,
) -> bool {
    let Some(pos) = low.find("to level of ") else {
        return false;
    };
    if !(low.contains("skill") || low.contains("gem")) {
        return false;
    }
    let Some(val) = parse_first_number_in_str(clean_trim) else {
        return false;
    };
    let tail_start = pos + "to level of ".len();
    let raw_tail = clean_trim[tail_start..].trim();
    let tail_low = low[tail_start..].trim();
    let min_plus_skills = match category {
        "armour.gloves" | "armour.helmet" => 2.0,
        "accessory.amulet" => 3.0,
        "weapon.wand" => {
            let tail_norm = tail_low.strip_prefix("all ").unwrap_or(tail_low).trim();
            if matches!(
                tail_norm,
                "spell skills" | "spell skill gems" | "skills" | "skill gems"
            ) {
                3.0
            } else {
                4.0
            }
        }
        "weapon.sceptre" | "weapon.bow" | "armour.quiver" | "armour.focus" => 4.0,
        "weapon.staff" | "weapon.warstaff" | "weapon.twomace" | "weapon.twoaxe"
        | "weapon.twosword" | "weapon.crossbow" | "weapon.talisman" => 5.0,
        _ => 4.0,
    };
    if val >= min_plus_skills {
        let desc = if let Some(after_all) = raw_tail.get(4..)
            && tail_low.starts_with("all ")
            && !after_all.trim().eq_ignore_ascii_case("skill gems")
            && !after_all.trim().eq_ignore_ascii_case("skills")
        {
            after_all.trim()
        } else {
            raw_tail
        };
        if !desc.is_empty() {
            push_unique_reason(reasons, format!("+{} {desc}", val.round() as i64));
        }
    }
    true
}

fn accumulate_sleeper_mod_totals(clean_trim: &str, low: &str, totals: &mut SleeperModTotals) {
    if low.contains("to spirit")
        && !low.contains("reservation")
        && !low.contains("efficiency")
        && !is_non_player_mod(low)
        && let Some(val) = parse_first_number_in_str(clean_trim)
        && val > 0.0
    {
        totals.mod_spirit += val;
    }
    if !is_non_player_mod(low)
        && !low.contains("requirement")
        && !low.contains("per ")
        && (low.contains("to intelligence")
            || low.contains("and intelligence")
            || low.contains("to all attributes"))
        && let Some(val) = parse_first_number_in_str(clean_trim)
        && val > 0.0
    {
        totals.mod_int += val;
    }
    if low.contains("critical ") && !is_non_player_mod(low) {
        if (low.contains("critical damage bonus")
            || low.contains("critical spell damage bonus")
            || low.contains("critical strike multiplier"))
            && let Some(val) = parse_first_number_in_str(clean_trim)
            && val > 0.0
        {
            totals.crit_dmg_bonus += val;
        } else if (low.contains("critical hit chance")
            || low.contains("critical strike chance")
            || low.contains("critical spell chance"))
            && let Some(val) = parse_first_number_in_str(clean_trim)
            && val > 0.0
        {
            if low.contains("increased") {
                totals.inc_crit_chance += val;
            } else if low.starts_with('+') && low.contains("to critical") {
                totals.base_crit_chance += val;
            }
        }
    }
}

fn parse_sleeper_clipboard_mods(
    raw_text: &str,
    category: &str,
    reasons: &mut Vec<String>,
) -> SleeperModTotals {
    let mut totals = SleeperModTotals::default();
    let mut in_note = false;
    let mut low_stack = [0u8; 256];
    let mut low_heap = String::new();
    let has_dividers = raw_text.contains("--------");
    let mut sec_idx = 0usize;

    for raw_sec in raw_text.split("--------") {
        if !raw_sec.lines().any(|line| !line.trim().is_empty()) {
            continue;
        }
        let current_sec = sec_idx;
        sec_idx += 1;
        if has_dividers && current_sec == 0 {
            continue;
        }
        for raw_line in raw_sec.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if in_note {
                continue;
            }
            if (raw_line.starts_with('{') && raw_line.ends_with('}'))
                || (raw_line.starts_with('(') && raw_line.ends_with(')'))
                || raw_line.starts_with("Item Class:")
                || raw_line.starts_with("Rarity:")
            {
                continue;
            }
            if let Some((prop_key, rest)) = raw_line.split_once(':') {
                let key = prop_key.trim();
                if key.eq_ignore_ascii_case("note") {
                    in_note = true;
                } else if key.eq_ignore_ascii_case("spirit")
                    && let Some(v) = parse_first_number_in_str(rest)
                {
                    totals.prop_spirit = totals.prop_spirit.max(v);
                }
                continue;
            }
            if strip_ascii_suffix_ci(raw_line, "(rune)").is_some()
                || raw_line
                    .get(..7)
                    .is_some_and(|h| h.eq_ignore_ascii_case("bonded:"))
            {
                continue;
            }
            let clean = strip_bracket_markup_cow(strip_mod_suffix_tags(raw_line));
            let clean_trim = clean.trim();
            if clean_trim.is_empty() {
                continue;
            }
            let low = ascii_lowercase_into_stack(clean_trim, &mut low_stack, &mut low_heap);
            if is_sleeper_downside(low) {
                continue;
            }
            if try_record_plus_skills_sleeper(clean_trim, low, category, reasons) {
                continue;
            }
            accumulate_sleeper_mod_totals(clean_trim, low, &mut totals);
        }
    }
    totals
}

fn check_movement_spirit_and_defense_sleepers(
    feat: &ItemFeatures,
    totals: &SleeperModTotals,
    reasons: &mut Vec<String>,
) {
    if feat.category == "armour.boots" {
        let has_ms_support = feat.life >= 60.0
            || feat.es >= 120.0
            || feat.total_ele_res >= 40.0
            || feat.chaos_res >= 18.0
            || feat.rarity_pct >= 18.0;
        if feat.move_speed >= 35.0 || (feat.move_speed >= 30.0 && has_ms_support) {
            push_unique_reason(
                reasons,
                format!("{:.0}% Movement Speed Boots", feat.move_speed),
            );
        }
    }
    match feat.category.as_str() {
        "armour.chest" if feat.spirit >= 50.0 => {
            push_unique_reason(
                reasons,
                format!("+{:.0} Spirit on Body Armour", feat.spirit),
            );
        }
        "accessory.amulet" if feat.spirit >= 47.0 => {
            push_unique_reason(reasons, format!("+{:.0} Spirit on Amulet", feat.spirit));
        }
        "weapon.sceptre" => {
            if totals.mod_spirit >= 50.0 {
                push_unique_reason(
                    reasons,
                    format!("+{:.0} Spirit on Sceptre", totals.mod_spirit),
                );
            } else if totals.prop_spirit >= 150.0 {
                push_unique_reason(
                    reasons,
                    format!("{:.0} Total Spirit on Sceptre", totals.prop_spirit),
                );
            }
        }
        _ => {}
    }
    match feat.category.as_str() {
        "armour.chest" => {
            if feat.es >= 450.0 {
                push_unique_reason(reasons, format!("{:.0} Energy Shield Body Armour", feat.es));
            }
            if feat.armour >= 1000.0 {
                push_unique_reason(reasons, format!("{:.0} Armour Body Armour", feat.armour));
            }
            if feat.evasion >= 1200.0 {
                push_unique_reason(reasons, format!("{:.0} Evasion Body Armour", feat.evasion));
            }
        }
        "armour.helmet" if feat.es >= 250.0 => {
            push_unique_reason(reasons, format!("{:.0} Energy Shield Helmet", feat.es));
        }
        "armour.focus" if feat.es >= 250.0 => {
            push_unique_reason(reasons, format!("{:.0} Energy Shield Focus", feat.es));
        }
        "armour.shield" | "armour.buckler" => {
            if feat.armour >= 750.0 {
                push_unique_reason(reasons, format!("{:.0} Armour Shield", feat.armour));
            }
            if feat.es >= 200.0 {
                push_unique_reason(reasons, format!("{:.0} ES Shield", feat.es));
            }
        }
        _ => {}
    }
    if feat.es >= 200.0 && totals.mod_int >= 30.0 {
        push_unique_reason(
            reasons,
            format!("{:.0} ES + {:.0} Int", feat.es, totals.mod_int),
        );
    }
}

fn check_dps_crit_and_res_sleepers(
    feat: &ItemFeatures,
    totals: &SleeperModTotals,
    reasons: &mut Vec<String>,
) {
    if feat.category.starts_with("weapon.") {
        let dps_min = if is_two_hand_weapon_category(&feat.category) {
            650.0
        } else {
            400.0
        };
        if feat.pdps >= dps_min {
            push_unique_reason(reasons, format!("{:.0} pDPS Weapon", feat.pdps));
        }
        if feat.edps >= dps_min {
            push_unique_reason(reasons, format!("{:.0} eDPS Weapon", feat.edps));
        }
    }
    let has_meaningful_crit_chance =
        totals.inc_crit_chance >= 25.0 || totals.base_crit_chance >= 2.5;
    let crit_dmg_min = match feat.category.as_str() {
        "accessory.amulet" | "armour.quiver" | "armour.focus" => 25.0,
        cat if is_two_hand_weapon_category(cat) => 40.0,
        _ => 30.0,
    };
    if totals.crit_dmg_bonus >= crit_dmg_min && has_meaningful_crit_chance {
        push_unique_reason(
            reasons,
            format!(
                "+{:.0}% Crit Damage Bonus + Crit Chance",
                totals.crit_dmg_bonus
            ),
        );
    }
    let chaos_res_sleeper = (feat.chaos_res >= 25.0 && feat.total_ele_res >= 55.0)
        || (feat.chaos_res >= 35.0 && feat.total_ele_res >= 35.0)
        || feat.chaos_res >= 50.0;
    let ring_chaos_supported = feat.category != "accessory.ring"
        || feat.life >= 60.0
        || feat.es >= 30.0
        || feat.total_ele_res >= 65.0;
    if feat.total_ele_res >= 95.0 && feat.life >= 90.0 {
        push_unique_reason(
            reasons,
            format!("{:.0}% Ele Res + {:.0} Life", feat.total_ele_res, feat.life),
        );
    } else if chaos_res_sleeper && ring_chaos_supported {
        if feat.total_ele_res > 0.0 {
            push_unique_reason(
                reasons,
                format!(
                    "{:.0}% Chaos + {:.0}% Ele Res",
                    feat.chaos_res, feat.total_ele_res
                ),
            );
        } else {
            push_unique_reason(reasons, format!("{:.0}% Chaos Resistance", feat.chaos_res));
        }
    }
}

pub(crate) fn scan_meta_sleepers_with_features(raw_text: &str, feat: &ItemFeatures) -> Vec<String> {
    // Never run rare-gear stat sleeper rules on Uniques (otherwise 1-Ex Uniques like
    // Enfolding Dawn +100 Spirit or Wanderlust 30% MS fire false "★ SLEEPER: Never vendor!").
    if feat.is_unique {
        return Vec::new();
    }
    let mut reasons: Vec<String> = Vec::new();
    let totals = parse_sleeper_clipboard_mods(raw_text, &feat.category, &mut reasons);
    check_movement_spirit_and_defense_sleepers(feat, &totals, &mut reasons);
    check_dps_crit_and_res_sleepers(feat, &totals, &mut reasons);
    reasons
}

fn ange_safety_precheck(raw_text: &str, est: &PriceEstimate) -> bool {
    if !est.ok || !est.fair_ex.is_finite() || est.fair_ex <= 0.0 || est.stack_size.is_some() {
        return false;
    }

    let (item_class, rarity, _name, _base) = parse_item_header_slices(raw_text);
    if rarity.eq_ignore_ascii_case("currency")
        || rarity.eq_ignore_ascii_case("gem")
        || matches!(est.rarity, ItemRarity::Currency | ItemRarity::Gem)
    {
        return false;
    }
    let is_unique = rarity.eq_ignore_ascii_case("unique")
        || rarity.eq_ignore_ascii_case("relic")
        || est.rarity.is_unique_like();
    let cat = estimator::map_item_class_to_category(item_class);
    is_unique || estimator::is_offline_model_category(cat)
}

/// Computes Anti-Snipe Safe Ange / Merchant Tab listing floors, cross-build Meta Sleeper alerts,
/// and explicit price-fixer callouts for priced gear & Unique estimates (`est.ok && est.fair_ex > 0.0`),
/// including immediate offline-model loading estimates so rapid Dump Queue triage (`PriceCancelled`)
/// never loses safety alerts.
///
/// Returns `None` immediately for unpriced placeholders, invalid/zero estimates, currencies,
/// stackables, empty/non-equipment categories (unless Unique), waystones, tablets, flasks, and gems.
pub fn compute_ange_safety(raw_text: &str, est: &PriceEstimate) -> Option<AngeSafetyInfo> {
    if !ange_safety_precheck(raw_text, est) {
        return None;
    }
    let features = ItemFeatures::from_clipboard_light(raw_text);
    compute_ange_safety_with_features(raw_text, &features, est)
}

/// Same as [`compute_ange_safety`], reusing already-extracted [`ItemFeatures`] to avoid
/// re-parsing clipboard text on the hot `Ctrl+C` path.
pub fn compute_ange_safety_with_features(
    raw_text: &str,
    features: &ItemFeatures,
    est: &PriceEstimate,
) -> Option<AngeSafetyInfo> {
    if !ange_safety_precheck(raw_text, est) {
        return None;
    }

    let sleeper_reasons = scan_meta_sleepers_with_features(raw_text, features);
    let is_meta_sleeper = !sleeper_reasons.is_empty();

    let quick = if est.quick_sell_ex.is_finite() && est.quick_sell_ex > 0.0 {
        est.quick_sell_ex
    } else {
        est.fair_ex * 0.85
    };
    let is_low_conf = est.confidence == PriceConfidence::Low;
    let safe_floor_ex = if is_low_conf || is_meta_sleeper {
        est.fair_ex.max(quick)
    } else {
        quick.max(est.fair_ex * 0.85)
    };
    let patient_raw = if est.patient_ex.is_finite() && est.patient_ex > 0.0 {
        est.patient_ex
    } else {
        0.0
    };
    let patient_list_ex = patient_raw.max(safe_floor_ex * 1.15);

    // Derive stripped lowball/price-fixer count strictly from comps rejected as price-fixer or
    // lowball (explicitly excluding `"extreme high listing"` upper-tail trolls).
    let lowball_stripped = est
        .comps
        .iter()
        .filter(|c| {
            c.rejected_reason.as_deref().is_some_and(|r| {
                let rl = r.to_ascii_lowercase();
                !rl.contains("extreme high")
                    && (rl.contains("price-fixer") || rl.contains("lowball"))
            })
        })
        .count();

    // Only treat `fixer_warning` as below-market fixer bait when it actually describes price-fixer
    // or lowball filtering — NOT neutral multi-listing account deduplication.
    let has_below_market_fixer_warning = est.fixer_warning.as_deref().is_some_and(|w| {
        let wl = w.to_ascii_lowercase();
        !wl.contains("multi-listing duplicate")
            && (wl.contains("price-fixer")
                || wl.contains("lowball")
                || wl.contains("suspiciously low"))
    });

    let fixer_callout = if lowball_stripped > 0 || has_below_market_fixer_warning {
        let div_rate = if est.divine_ex_rate.is_finite() && est.divine_ex_rate > 1.0 {
            est.divine_ex_rate
        } else {
            100.0
        };
        let qualified_instant_floor = if est.instant_count > 0 {
            est.comps
                .iter()
                .filter(|c| {
                    c.rejected_reason.is_none()
                        && c.is_instant
                        && c.price_ex.is_finite()
                        && c.price_ex >= safe_floor_ex * 0.75
                })
                .map(|c| c.price_ex)
                .reduce(f64::min)
        } else {
            None
        };
        let (floor_ex, floor_kind) = match qualified_instant_floor {
            Some(inst_ex) => (inst_ex, "real Instant floor"),
            None => (safe_floor_ex, "est. safe floor"),
        };
        let floor_lbl = estimator::format_price_ex(floor_ex, div_rate);
        if lowball_stripped == 1 {
            Some(format!(
                "1 fake/lowball listing stripped · {floor_kind}: {floor_lbl}"
            ))
        } else if lowball_stripped > 1 {
            Some(format!(
                "{lowball_stripped} fake/lowball listings stripped · {floor_kind}: {floor_lbl}"
            ))
        } else {
            Some(format!(
                "Price-fixer bait detected below market · {floor_kind}: {floor_lbl}"
            ))
        }
    } else {
        None
    };

    Some(AngeSafetyInfo {
        safe_floor_ex,
        patient_list_ex,
        is_meta_sleeper,
        sleeper_reasons,
        fixer_callout,
    })
}
