//! Synthetic `V3RawExtract` mod apply/remove mutations and local-% stat recalculation
//! (Armour, Evasion, Energy Shield, Block, Physical DPS, Attack Speed, Crit Chance, Spirit).

use crate::data::CraftMod;
use crate::item_state::ResolvedCraftMod;
use crate::sim::interpolate_stat_line;
use poe2_core::item_text::{
    clean_mod_line, clean_mod_multiline, first_signed_num, parse_range_avg,
};
use poe2_price::model_v3::V3RawExtract;

#[derive(Clone, Copy)]
pub(super) enum LocalPctKind {
    Armour,
    Evasion,
    EnergyShield,
    Block,
    PhysDmg,
    AttackSpeed,
    CritChance,
    Spirit,
}

#[inline]
fn is_non_local_mod_line(low: &str) -> bool {
    low.contains("minion")
        || low.contains("allies")
        || low.contains("ally")
        || low.contains("presence")
        || low.contains("companion")
        || low.contains("totem")
}

pub(super) fn line_matches_local_pct(low: &str, kind: LocalPctKind) -> bool {
    if is_non_local_mod_line(low) {
        return false;
    }
    match kind {
        LocalPctKind::Armour => low.contains("increased armour"),
        LocalPctKind::Evasion => {
            low.contains("increased evasion")
                || (low.contains("increased armour") && low.contains("evasion"))
        }
        LocalPctKind::EnergyShield => {
            !low.contains("maximum energy shield")
                && !low.contains("recharge")
                && (low.contains("increased energy shield")
                    || (low.contains("increased armour") && low.contains("energy shield"))
                    || (low.contains("increased evasion") && low.contains("energy shield")))
        }
        LocalPctKind::Block => {
            low.contains("increased block chance") || low.contains("increased chance to block")
        }
        LocalPctKind::PhysDmg => low.contains("increased physical damage"),
        LocalPctKind::AttackSpeed => low.contains("increased attack speed"),
        LocalPctKind::CritChance => {
            low.contains("increased critical hit chance")
                && !low.contains("for spells")
                && !low.contains("for attacks")
                && !low.contains("against ")
                && !low.contains("with ")
        }
        LocalPctKind::Spirit => low.contains("increased spirit") && !low.contains("reservation"),
    }
}

pub(super) fn sum_existing_pct(ext: &V3RawExtract, kind: LocalPctKind) -> f64 {
    let mut sum = 0.0;
    for list in [
        &ext.pure_exp_mods,
        &ext.frac_mods,
        &ext.desec_mods,
        &ext.rune_mods,
    ] {
        for m in list {
            let cleaned = clean_mod_line(m);
            let low = cleaned.to_ascii_lowercase();
            if line_matches_local_pct(&low, kind)
                && let Some(v) = first_signed_num(&cleaned)
                && v > 0.0
            {
                sum += v;
            }
        }
    }
    sum
}

pub(super) fn apply_mod_to_v3_extract(
    base_ext: &V3RawExtract,
    new_rarity: Option<&str>,
    cm: &CraftMod,
    as_desecrated: bool,
) -> V3RawExtract {
    let mut ext = base_ext.clone();
    if let Some(r) = new_rarity {
        ext.rarity = r.to_string();
    }
    if as_desecrated {
        ext.desecrated = true;
    }
    let is_weapon = ext.category.starts_with("weapon.");
    let is_sceptre = ext.category == "weapon.sceptre";
    let is_armour = ext.category.starts_with("armour.");
    let is_shield = ext.category == "armour.shield" || ext.category == "armour.buckler";

    // Compute existing local % bonuses across ALL local mod pools (explicit, fractured,
    // desecrated, runes) before adding so header adjustments never double-count.
    let mut existing_local_phys_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::PhysDmg)
    } else {
        0.0
    };
    let mut existing_local_aps_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::AttackSpeed)
    } else {
        0.0
    };
    let mut existing_local_crit_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::CritChance)
    } else {
        0.0
    };
    let mut existing_local_spirit_pct = if is_sceptre {
        sum_existing_pct(&ext, LocalPctKind::Spirit)
    } else {
        0.0
    };
    let mut existing_local_ar_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Armour)
    } else {
        0.0
    };
    let mut existing_local_ev_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Evasion)
    } else {
        0.0
    };
    let mut existing_local_es_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::EnergyShield)
    } else {
        0.0
    };
    let mut existing_local_block_pct = if is_shield {
        sum_existing_pct(&ext, LocalPctKind::Block)
    } else {
        0.0
    };

    let qual_mult = 1.0 + (ext.quality.max(0.0) / 100.0);

    for stat in &cm.stats {
        let line = interpolate_stat_line(stat, 0.5);
        let low = line.to_ascii_lowercase();
        if !is_non_local_mod_line(&low) {
            if is_armour {
                if let Some(v) = first_signed_num(&line)
                    && v > 0.0
                {
                    if low.contains("to armour") && !low.contains("increased") {
                        ext.armour += v * (1.0 + existing_local_ar_pct / 100.0) * qual_mult;
                    } else if low.contains("to evasion") && !low.contains("increased") {
                        ext.evasion += v * (1.0 + existing_local_ev_pct / 100.0) * qual_mult;
                    } else if low.contains("to maximum energy shield") && !low.contains("increased")
                    {
                        ext.prop_es += v * (1.0 + existing_local_es_pct / 100.0) * qual_mult;
                    } else if is_shield
                        && (low.contains("to block chance") || low.contains("to chance to block"))
                        && !low.contains("increased")
                    {
                        ext.block += v * (1.0 + existing_local_block_pct / 100.0);
                    } else if is_shield && line_matches_local_pct(&low, LocalPctKind::Block) {
                        let br = (1.0 + (existing_local_block_pct + v) / 100.0)
                            / (1.0 + existing_local_block_pct / 100.0);
                        ext.block *= br;
                        existing_local_block_pct += v;
                    } else if line_matches_local_pct(&low, LocalPctKind::Armour)
                        || line_matches_local_pct(&low, LocalPctKind::Evasion)
                        || line_matches_local_pct(&low, LocalPctKind::EnergyShield)
                    {
                        if line_matches_local_pct(&low, LocalPctKind::Armour) {
                            let ratio = (1.0 + (existing_local_ar_pct + v) / 100.0)
                                / (1.0 + existing_local_ar_pct / 100.0);
                            ext.armour *= ratio;
                            existing_local_ar_pct += v;
                        }
                        if line_matches_local_pct(&low, LocalPctKind::Evasion) {
                            let er = (1.0 + (existing_local_ev_pct + v) / 100.0)
                                / (1.0 + existing_local_ev_pct / 100.0);
                            ext.evasion *= er;
                            existing_local_ev_pct += v;
                        }
                        if line_matches_local_pct(&low, LocalPctKind::EnergyShield) {
                            let sr = (1.0 + (existing_local_es_pct + v) / 100.0)
                                / (1.0 + existing_local_es_pct / 100.0);
                            ext.prop_es *= sr;
                            existing_local_es_pct += v;
                        }
                    }
                }
            } else if is_weapon {
                if low.starts_with("adds ") && low.contains("physical damage") {
                    ext.phys_avg +=
                        parse_range_avg(&line) * (1.0 + existing_local_phys_pct / 100.0) * qual_mult;
                } else if low.starts_with("adds ")
                    && (low.contains("fire damage")
                        || low.contains("cold damage")
                        || low.contains("lightning damage"))
                {
                    ext.ele_avg += parse_range_avg(&line);
                } else if low.starts_with("adds ") && low.contains("chaos damage") {
                    ext.chaos_avg += parse_range_avg(&line);
                } else if let Some(v) = first_signed_num(&line)
                    && v > 0.0
                {
                    if line_matches_local_pct(&low, LocalPctKind::PhysDmg) {
                        let ratio = (1.0 + (existing_local_phys_pct + v) / 100.0)
                            / (1.0 + existing_local_phys_pct / 100.0);
                        ext.phys_avg *= ratio;
                        existing_local_phys_pct += v;
                    } else if line_matches_local_pct(&low, LocalPctKind::AttackSpeed) {
                        let ratio = (1.0 + (existing_local_aps_pct + v) / 100.0)
                            / (1.0 + existing_local_aps_pct / 100.0);
                        ext.aps *= ratio;
                        existing_local_aps_pct += v;
                    } else if low.contains("to critical hit chance")
                        && !low.contains("increased")
                        && !low.contains("for spells")
                    {
                        // PoE 2 local `+X% to Critical Hit Chance` adds directly to base weapon crit.
                        ext.crit_base += v;
                    } else if line_matches_local_pct(&low, LocalPctKind::CritChance) {
                        let ratio = (1.0 + (existing_local_crit_pct + v) / 100.0)
                            / (1.0 + existing_local_crit_pct / 100.0);
                        ext.crit_base *= ratio;
                        existing_local_crit_pct += v;
                    } else if is_sceptre
                        && low.contains("to spirit")
                        && !low.contains("increased")
                    {
                        ext.prop_spirit += v * (1.0 + existing_local_spirit_pct / 100.0);
                    } else if is_sceptre && line_matches_local_pct(&low, LocalPctKind::Spirit) {
                        let ratio = (1.0 + (existing_local_spirit_pct + v) / 100.0)
                            / (1.0 + existing_local_spirit_pct / 100.0);
                        ext.prop_spirit *= ratio;
                        existing_local_spirit_pct += v;
                    }
                }
            }
        }
        if as_desecrated {
            ext.desec_mods.push(line);
        } else {
            merge_or_push_mod_line(&mut ext.pure_exp_mods, line);
        }
    }

    ext
}

fn mod_line_skeleton(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_num = false;
    for ch in normalize_mod_for_match(line).chars() {
        if ch.is_ascii_digit() || ch == '.' {
            if !in_num {
                out.push('#');
                in_num = true;
            }
        } else {
            in_num = false;
            out.push(ch);
        }
    }
    out
}

fn add_mod_line_values(existing: &str, added: &str, sign: f64) -> Option<String> {
    let mut nums_a = Vec::new();
    let mut nums_b = Vec::new();
    let extract_nums = |s: &str, out: &mut Vec<f64>| {
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit()
                || (bytes[i] == b'-'
                    && i + 1 < bytes.len()
                    && bytes[i + 1].is_ascii_digit()
                    && (i == 0 || !bytes[i - 1].is_ascii_digit()))
            {
                let st = i;
                if bytes[i] == b'-' {
                    i += 1;
                }
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if let Ok(v) = s[st..i].parse::<f64>() {
                    out.push(v);
                }
            } else {
                i += 1;
            }
        }
    };
    extract_nums(existing, &mut nums_a);
    extract_nums(added, &mut nums_b);
    if nums_a.is_empty() || nums_a.len() != nums_b.len() {
        return None;
    }
    let mut out = String::with_capacity(existing.len());
    let bytes = existing.as_bytes();
    let mut i = 0;
    let mut k = 0;
    let mut any_nonzero = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            || (bytes[i] == b'-'
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit()
                && (i == 0 || !bytes[i - 1].is_ascii_digit()))
        {
            let was_neg = bytes[i] == b'-';
            if was_neg {
                i += 1;
            }
            let mut has_dot = false;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                if bytes[i] == b'.' {
                    has_dot = true;
                }
                i += 1;
            }
            let raw_val = nums_a[k] + sign * nums_b[k];
            let val = if was_neg || nums_a[k] < 0.0 || nums_b[k] < 0.0 {
                raw_val
            } else {
                raw_val.max(0.0)
            };
            if val.abs() > 0.05 {
                any_nonzero = true;
            }
            if has_dot {
                out.push_str(&format!("{val:.1}"));
            } else {
                out.push_str(&format!("{}", val.round() as i64));
            }
            k += 1;
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    if sign < 0.0 && !any_nonzero {
        return Some(String::new());
    }
    Some(out)
}

fn merge_or_push_mod_line(mods: &mut Vec<String>, new_line: String) {
    let skel = mod_line_skeleton(&new_line);
    if !skel.contains('#') {
        mods.push(new_line);
        return;
    }
    if let Some(pos) = mods.iter().position(|m| mod_line_skeleton(m) == skel)
        && let Some(merged) = add_mod_line_values(&mods[pos], &new_line, 1.0)
    {
        mods[pos] = merged;
        return;
    }
    mods.push(new_line);
}

pub(super) fn normalize_mod_for_match(raw: &str) -> String {
    clean_mod_multiline(&clean_mod_line(raw)).to_ascii_lowercase()
}

pub(super) fn remove_mod_from_v3_extract(base_ext: &V3RawExtract, rem: &ResolvedCraftMod) -> V3RawExtract {
    let mut ext = base_ext.clone();
    let targets: Vec<String> = rem
        .line
        .split(" / ")
        .flat_map(str::lines)
        .map(normalize_mod_for_match)
        .filter(|s| !s.is_empty())
        .collect();
    if targets.is_empty() {
        return ext;
    }

    let is_weapon = ext.category.starts_with("weapon.");
    let is_sceptre = ext.category == "weapon.sceptre";
    let is_armour = ext.category.starts_with("armour.");
    let is_shield = ext.category == "armour.shield" || ext.category == "armour.buckler";

    // Snapshot pre-removal local % totals so header inversion uses exact pre-removal denominators.
    let mut cur_phys_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::PhysDmg)
    } else {
        0.0
    };
    let mut cur_aps_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::AttackSpeed)
    } else {
        0.0
    };
    let mut cur_crit_pct = if is_weapon {
        sum_existing_pct(&ext, LocalPctKind::CritChance)
    } else {
        0.0
    };
    let mut cur_spirit_pct = if is_sceptre {
        sum_existing_pct(&ext, LocalPctKind::Spirit)
    } else {
        0.0
    };
    let mut cur_ar_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Armour)
    } else {
        0.0
    };
    let mut cur_ev_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::Evasion)
    } else {
        0.0
    };
    let mut cur_es_pct = if is_armour {
        sum_existing_pct(&ext, LocalPctKind::EnergyShield)
    } else {
        0.0
    };
    let mut cur_block_pct = if is_shield {
        sum_existing_pct(&ext, LocalPctKind::Block)
    } else {
        0.0
    };

    let mut removed_cleaned: Vec<String> = Vec::with_capacity(targets.len());
    for t in &targets {
        let mut found_line: Option<String> = None;
        if rem.is_desecrated {
            if let Some(pos) = ext
                .desec_mods
                .iter()
                .position(|m| normalize_mod_for_match(m) == *t)
            {
                found_line = Some(ext.desec_mods.remove(pos));
            } else if let Some(pos) = ext
                .pure_exp_mods
                .iter()
                .position(|m| normalize_mod_for_match(m) == *t)
            {
                found_line = Some(ext.pure_exp_mods.remove(pos));
            }
        } else if let Some(pos) = ext
            .pure_exp_mods
            .iter()
            .position(|m| normalize_mod_for_match(m) == *t)
        {
            found_line = Some(ext.pure_exp_mods.remove(pos));
        } else if let Some(pos) = ext
            .desec_mods
            .iter()
            .position(|m| normalize_mod_for_match(m) == *t)
        {
            found_line = Some(ext.desec_mods.remove(pos));
        } else {
            // Merged same-skeleton fallback (e.g. plain Ctrl+C merged Hybrid + Standalone Life/Phys):
            // subtract the removed mod's values from the merged line instead of leaving it intact!
            let t_skel = mod_line_skeleton(t);
            if t_skel.contains('#')
                && let Some(pos) = ext
                    .pure_exp_mods
                    .iter()
                    .position(|m| mod_line_skeleton(m) == t_skel)
                && let Some(sub) = add_mod_line_values(&ext.pure_exp_mods[pos], t, -1.0)
            {
                if sub.is_empty() {
                    ext.pure_exp_mods.remove(pos);
                } else {
                    ext.pure_exp_mods[pos] = sub;
                }
                found_line = Some(t.clone());
            }
        }
        if let Some(raw_line) = found_line {
            removed_cleaned.push(clean_mod_line(&raw_line));
        }
    }

    if ext.desec_mods.is_empty() {
        ext.desecrated = false;
    }

    // Invert local % modifiers FIRST, then flat additions, so hybrid `(base + flat) * (1 + pct)`
    // headers invert algebraically cleanly!
    for line in &removed_cleaned {
        let low = line.to_ascii_lowercase();
        if is_non_local_mod_line(&low) {
            continue;
        }
        let Some(v) = first_signed_num(line).filter(|&x| x > 0.0) else {
            continue;
        };
        if is_armour {
            if is_shield && line_matches_local_pct(&low, LocalPctKind::Block) {
                let next_pct = (cur_block_pct - v).max(0.0);
                ext.block *= (1.0 + next_pct / 100.0) / (1.0 + cur_block_pct / 100.0);
                cur_block_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::Armour) {
                let next_pct = (cur_ar_pct - v).max(0.0);
                ext.armour *= (1.0 + next_pct / 100.0) / (1.0 + cur_ar_pct / 100.0);
                cur_ar_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::Evasion) {
                let next_pct = (cur_ev_pct - v).max(0.0);
                ext.evasion *= (1.0 + next_pct / 100.0) / (1.0 + cur_ev_pct / 100.0);
                cur_ev_pct = next_pct;
            }
            if line_matches_local_pct(&low, LocalPctKind::EnergyShield) {
                let next_pct = (cur_es_pct - v).max(0.0);
                ext.prop_es *= (1.0 + next_pct / 100.0) / (1.0 + cur_es_pct / 100.0);
                cur_es_pct = next_pct;
            }
        } else if is_weapon {
            if line_matches_local_pct(&low, LocalPctKind::PhysDmg) {
                let next_pct = (cur_phys_pct - v).max(0.0);
                ext.phys_avg *= (1.0 + next_pct / 100.0) / (1.0 + cur_phys_pct / 100.0);
                cur_phys_pct = next_pct;
            } else if line_matches_local_pct(&low, LocalPctKind::AttackSpeed) {
                let next_pct = (cur_aps_pct - v).max(0.0);
                ext.aps *= (1.0 + next_pct / 100.0) / (1.0 + cur_aps_pct / 100.0);
                cur_aps_pct = next_pct;
            } else if line_matches_local_pct(&low, LocalPctKind::CritChance) {
                let next_pct = (cur_crit_pct - v).max(0.0);
                ext.crit_base *= (1.0 + next_pct / 100.0) / (1.0 + cur_crit_pct / 100.0);
                cur_crit_pct = next_pct;
            } else if is_sceptre && line_matches_local_pct(&low, LocalPctKind::Spirit) {
                let next_pct = (cur_spirit_pct - v).max(0.0);
                ext.prop_spirit *= (1.0 + next_pct / 100.0) / (1.0 + cur_spirit_pct / 100.0);
                cur_spirit_pct = next_pct;
            }
        }
    }

    let qual_mult = 1.0 + (ext.quality.max(0.0) / 100.0);
    for line in &removed_cleaned {
        let low = line.to_ascii_lowercase();
        if is_non_local_mod_line(&low) {
            continue;
        }
        if is_armour {
            if let Some(v) = first_signed_num(line)
                && v > 0.0
            {
                if low.contains("to armour") && !low.contains("increased") {
                    ext.armour =
                        (ext.armour - v * (1.0 + cur_ar_pct / 100.0) * qual_mult).max(0.0);
                } else if low.contains("to evasion") && !low.contains("increased") {
                    ext.evasion =
                        (ext.evasion - v * (1.0 + cur_ev_pct / 100.0) * qual_mult).max(0.0);
                } else if low.contains("to maximum energy shield") && !low.contains("increased") {
                    ext.prop_es =
                        (ext.prop_es - v * (1.0 + cur_es_pct / 100.0) * qual_mult).max(0.0);
                } else if is_shield
                    && (low.contains("to block chance") || low.contains("to chance to block"))
                    && !low.contains("increased")
                {
                    ext.block = (ext.block - v * (1.0 + cur_block_pct / 100.0)).max(0.0);
                }
            }
        } else if is_weapon {
            if low.starts_with("adds ") && low.contains("physical damage") {
                ext.phys_avg = (ext.phys_avg
                    - parse_range_avg(line) * (1.0 + cur_phys_pct / 100.0) * qual_mult)
                .max(0.0);
            } else if low.starts_with("adds ")
                && (low.contains("fire damage")
                    || low.contains("cold damage")
                    || low.contains("lightning damage"))
            {
                ext.ele_avg = (ext.ele_avg - parse_range_avg(line)).max(0.0);
            } else if low.starts_with("adds ") && low.contains("chaos damage") {
                ext.chaos_avg = (ext.chaos_avg - parse_range_avg(line)).max(0.0);
            } else if let Some(v) = first_signed_num(line)
                && v > 0.0
            {
                if low.contains("to critical hit chance")
                    && !low.contains("increased")
                    && !low.contains("for spells")
                {
                    ext.crit_base = (ext.crit_base - v).max(0.0);
                } else if is_sceptre
                    && low.contains("to spirit")
                    && !low.contains("increased")
                {
                    ext.prop_spirit =
                        (ext.prop_spirit - v * (1.0 + cur_spirit_pct / 100.0)).max(0.0);
                }
            }
        }
    }

    ext
}

