//! Category/slot helpers and Pass 1 `d119` stat aggregation + P1 domain signal extraction
//! (mirrors `train_pricing_v3.py` & `tv2.extract_item_v2`).

use poe2_core::item_text::{
    clean_mod_multiline, collapse_ws, first_signed_num, normalize_mod_skeleton, parse_range_avg,
    strip_bracket_markup as strip_poe2_brackets,
};

use super::format::BaseInfo;
use super::{
    BENEFICIAL_REDUCED_SUBSTRS, CANONICAL_CATS, DEAD_MOD_SUBSTRS, JEWEL_CLUSTER_KWDS, N_DENSE_V2,
    NON_PLAYER_PHRASES, Poe2M3Model, V2_DOWNSIDE_PHRASES, V3RawExtract,
};

// ---------------------------------------------------------------------------
// Exact Clipboard & Trade2-JSON Feature Extraction (mirrors train_pricing_v3.py!)
// ---------------------------------------------------------------------------

pub(super) struct V3Input<'a, S: AsRef<str>> {
    pub(super) category: &'a str,
    pub(super) base_type: &'a str,
    pub(super) rarity: &'a str,
    pub(super) is_unique: bool,
    pub(super) ilvl: i64,
    pub(super) req_level: i64,
    pub(super) req_str: i64,
    pub(super) req_dex: i64,
    pub(super) req_int: i64,
    pub(super) quality: f64,
    pub(super) catalyst_qual: f64,
    pub(super) catalyst_type: &'a str,
    pub(super) jewel_radius: f64,
    pub(super) runic_ward: f64,
    pub(super) reload_time: f64,
    pub(super) sockets: i64,
    pub(super) jewel_sockets: i64,
    pub(super) corrupted: bool,
    pub(super) double_corrupted: bool,
    pub(super) sanctified: bool,
    pub(super) mirrored: bool,
    pub(super) fractured: bool,
    pub(super) desecrated: bool,
    pub(super) is_forgemarked: bool,
    pub(super) n_forgemarked: usize,
    pub(super) has_granted_skill: bool,
    pub(super) armour: f64,
    pub(super) evasion: f64,
    pub(super) prop_es: f64,
    pub(super) block: f64,
    pub(super) prop_spirit: f64,
    pub(super) phys_avg: f64,
    pub(super) ele_avg: f64,
    pub(super) chaos_avg: f64,
    pub(super) aps: f64,
    pub(super) crit_base: f64,
    pub(super) pure_exp_mods: &'a [S],
    pub(super) frac_mods: &'a [S],
    pub(super) desec_mods: &'a [S],
    pub(super) imp_mods: &'a [S],
    pub(super) ench_mods: &'a [S],
    pub(super) rune_mods: &'a [S],
    pub(super) granted_skills: &'a [S],
}

impl<'a> V3Input<'a, String> {
    pub(super) fn from_raw(raw: &'a V3RawExtract) -> Self {
        Self {
            category: &raw.category,
            base_type: &raw.base_type,
            rarity: &raw.rarity,
            is_unique: raw.is_unique,
            ilvl: raw.ilvl,
            req_level: raw.req_level,
            req_str: raw.req_str,
            req_dex: raw.req_dex,
            req_int: raw.req_int,
            quality: raw.quality,
            catalyst_qual: raw.catalyst_qual,
            catalyst_type: &raw.catalyst_type,
            jewel_radius: raw.jewel_radius,
            runic_ward: raw.runic_ward,
            reload_time: raw.reload_time,
            sockets: raw.sockets,
            jewel_sockets: raw.jewel_sockets,
            corrupted: raw.corrupted,
            double_corrupted: raw.double_corrupted,
            sanctified: raw.sanctified,
            mirrored: raw.mirrored,
            fractured: raw.fractured,
            desecrated: raw.desecrated,
            is_forgemarked: raw.is_forgemarked,
            n_forgemarked: raw.n_forgemarked,
            has_granted_skill: raw.has_granted_skill,
            armour: raw.armour,
            evasion: raw.evasion,
            prop_es: raw.prop_es,
            block: raw.block,
            prop_spirit: raw.prop_spirit,
            phys_avg: raw.phys_avg,
            ele_avg: raw.ele_avg,
            chaos_avg: raw.chaos_avg,
            aps: raw.aps,
            crit_base: raw.crit_base,
            pure_exp_mods: &raw.pure_exp_mods,
            frac_mods: &raw.frac_mods,
            desec_mods: &raw.desec_mods,
            imp_mods: &raw.imp_mods,
            ench_mods: &raw.ench_mods,
            rune_mods: &raw.rune_mods,
            granted_skills: &raw.granted_skills,
        }
    }
}

pub(super) fn canonical_cat_id(cat: &str) -> (i32, &'static str) {
    let c = cat.trim();
    // Exact lowercase fast path (covers >99% of calls without scanning).
    match c {
        "accessory.amulet" => return (0, "accessory.amulet"),
        "accessory.belt" => return (1, "accessory.belt"),
        "accessory.ring" => return (2, "accessory.ring"),
        "armour.boots" => return (3, "armour.boots"),
        "armour.buckler" => return (4, "armour.buckler"),
        "armour.chest" => return (5, "armour.chest"),
        "armour.focus" => return (6, "armour.focus"),
        "armour.gloves" => return (7, "armour.gloves"),
        "armour.helmet" => return (8, "armour.helmet"),
        "armour.quiver" => return (9, "armour.quiver"),
        "armour.shield" => return (10, "armour.shield"),
        "jewel" => return (11, "jewel"),
        "weapon.bow" => return (12, "weapon.bow"),
        "weapon.crossbow" => return (13, "weapon.crossbow"),
        "weapon.dagger" => return (14, "weapon.dagger"),
        "weapon.onemace" => return (15, "weapon.onemace"),
        "weapon.onesword" => return (16, "weapon.onesword"),
        "weapon.sceptre" => return (17, "weapon.sceptre"),
        "weapon.spear" => return (18, "weapon.spear"),
        "weapon.staff" => return (19, "weapon.staff"),
        "weapon.talisman" => return (20, "weapon.talisman"),
        "weapon.twomace" => return (21, "weapon.twomace"),
        "weapon.twosword" => return (22, "weapon.twosword"),
        "weapon.wand" => return (23, "weapon.wand"),
        "weapon.warstaff" | "weapon.quarterstaff" => return (24, "weapon.warstaff"),
        _ => {}
    }
    if c.eq_ignore_ascii_case("weapon.quarterstaff") {
        return (24, "weapon.warstaff");
    }
    for (i, &name) in CANONICAL_CATS.iter().enumerate() {
        if c.eq_ignore_ascii_case(name) {
            return (i as i32, name);
        }
    }
    (-1, "")
}

pub(super) fn cat_to_slot_group(cat: &str) -> &'static str {
    if cat == "jewel" {
        "jewel"
    } else if cat.starts_with("armour.") {
        "armour"
    } else if cat.starts_with("weapon.") {
        "weapon"
    } else {
        "accessory"
    }
}

pub(super) fn normal_socket_cap_for_cat(cat: &str) -> i64 {
    match cat {
        "armour.chest" | "weapon.bow" | "weapon.crossbow" | "weapon.staff" | "weapon.warstaff"
        | "weapon.twomace" | "weapon.twosword" | "weapon.talisman" => 2,
        "armour.helmet" | "armour.gloves" | "armour.boots" | "armour.shield" | "armour.buckler"
        | "armour.focus" | "weapon.wand" | "weapon.sceptre" | "weapon.dagger"
        | "weapon.onemace" | "weapon.onesword" | "weapon.spear" => 1,
        _ => 0,
    }
}

fn rarity_code_from_str(r: &str) -> u8 {
    let t = r.trim();
    if t.eq_ignore_ascii_case("normal") {
        0
    } else if t.eq_ignore_ascii_case("magic") {
        1
    } else {
        2
    }
}

pub(super) fn ilvl_bin(ilvl: i64) -> u8 {
    if ilvl <= 0 {
        0
    } else if ilvl < 55 {
        1
    } else if ilvl < 70 {
        2
    } else if ilvl < 78 {
        3
    } else if ilvl < 81 {
        4
    } else if ilvl < 84 {
        5
    } else {
        6
    }
}

fn max_affix_cap(rarity_code: u8, cat: &str, base_low: &str) -> usize {
    if rarity_code == 0 {
        return 0;
    }
    if cat == "jewel" {
        return if rarity_code == 1 { 2 } else { 4 };
    }
    if rarity_code == 1 {
        return 2;
    }
    if base_low.contains("absent") {
        return 0;
    }
    6
}

fn normalize_granted_skill_name(raw: &str) -> String {
    let mut s = strip_poe2_brackets(raw).trim().to_lowercase();
    while let Some(rest) = s.strip_prefix("grants skill:") {
        s = rest.trim().to_string();
    }
    if let Some(after_lvl) = s.strip_prefix("level ") {
        let trimmed = after_lvl.trim_start();
        let dig_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if dig_end > 0 {
            s = trimmed[dig_end..].trim().to_string();
        }
    }
    collapse_ws(&s)
}

fn extract_granted_level(low: &str) -> Option<f64> {
    let idx = low.find("level ")?;
    let rest = low[idx + 6..].trim_start();
    let dig_end = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if dig_end == 0 {
        return None;
    }
    rest[..dig_end].parse::<f64>().ok()
}

pub(super) fn parse_catalyst_key(prop_name: &str) -> Option<String> {
    let trimmed = prop_name.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() < 10
        || !bytes[..7].eq_ignore_ascii_case(b"quality")
        || bytes[bytes.len() - 1] != b')'
    {
        return None;
    }
    let rest = trimmed[7..].trim_start();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.is_empty() {
        return None;
    }
    Some(collapse_ws(&inner.to_ascii_lowercase()).replace(' ', "_"))
}

fn is_ignored_mod_low(low: &str) -> bool {
    if low.is_empty() || low.starts_with("allocates ") {
        return false;
    }
    low.starts_with("requires ")
        || low.starts_with("item level:")
        || low.starts_with("note:")
        || low == "corrupted"
        || low == "twice corrupted"
        || low == "mirrored"
        || low == "sanctified"
        || low == "unidentified"
        || low == "forgemarked"
}

fn is_true_downside_mod(low: &str, val: Option<f64>) -> bool {
    if let Some(v) = val
        && v < 0.0
    {
        if low.contains("mana cost") || low.contains("cost of skills") || low.contains("enemies") {
            return false;
        }
        return true;
    }
    let has_trigger = [
        "reduced ",
        "less ",
        "slower ",
        "cannot ",
        "deal no ",
        "take increased ",
    ]
    .iter()
    .any(|p| low.contains(p));
    if !has_trigger {
        return false;
    }
    !BENEFICIAL_REDUCED_SUBSTRS.iter().any(|ex| low.contains(ex))
}

pub(super) struct ParsedMod {
    pub(super) skel: String,
    pub(super) gid: usize,
    pub(super) num_v: f64,
    pub(super) downside: bool,
    pub(super) pob_ratio: f64,
}

pub(super) struct Pass1State {
    pub(super) d119: [f32; N_DENSE_V2],
    pub(super) base_low: String,
    pub(super) binfo: Option<BaseInfo>,
    pub(super) rarity_code: u8,
    pub(super) req_lv: i64,
    pub(super) quality: f64,
    pub(super) is_forgemarked: bool,
    pub(super) n_forgemarked: usize,
    pub(super) has_multi_frac: f64,
    pub(super) true_orb_frac: f64,
    pub(super) granted_lvl: f64,
    pub(super) granted_skill_names: Vec<String>,
    pub(super) parsed_mods: Vec<ParsedMod>,
    pub(super) exp_cnt: usize,
    pub(super) n_pref: usize,
    pub(super) n_suff: usize,
    pub(super) n_ambig: usize,
    pub(super) open_aff: f64,
    pub(super) ilvl_ge81: f64,
    pub(super) belt_charms: f64,
    pub(super) exp_mod_mag: f64,
    pub(super) socketed_eff: f64,
    pub(super) jewel_ps_eff: f64,
    pub(super) n_dead_mods: usize,
    pub(super) has_flat_phys: f64,
    pub(super) has_pct_phys: f64,
    pub(super) has_flat_ele: f64,
    pub(super) has_local_as: f64,
    pub(super) has_local_crit: f64,
    pub(super) has_es_pct: f64,
    pub(super) has_ar_pct: f64,
    pub(super) has_ev_pct: f64,
    pub(super) has_block_mod: f64,
    pub(super) allies_mods: f64,
    pub(super) thorns_flag: f64,
    pub(super) reduced_req_flag: f64,
    pub(super) bonded_rune_count: f64,
    pub(super) inc_max_es_pct: f64,
    pub(super) inc_spirit_pct: f64,
    pub(super) inc_mana_pct: f64,
    pub(super) inc_attr_pct: f64,
    pub(super) plus_attack_skills: f64,
    pub(super) plus_curse_skills: f64,
    pub(super) trigger_skill_flag: f64,
    pub(super) companion_mod_count: f64,
    pub(super) magnitude_effect_sum: f64,
    pub(super) dual_chaos_res_flag: f64,
    pub(super) extra_affix_cap_mod: usize,
    pub(super) allocates_flag: f64,
    pub(super) cluster_hits: [usize; 10],
}

pub(super) fn extract_pass1<S: AsRef<str>>(
    model: &Poe2M3Model,
    raw: &V3Input<'_, S>,
    cat_id: i32,
    cat: &'static str,
) -> Pass1State {
    let slot_g = cat_to_slot_group(cat);
    let (base_low, binfo) = model.resolve_base_name_and_info(raw.base_type);

    let rarity_code = rarity_code_from_str(raw.rarity);
    let corrupted = raw.corrupted || raw.double_corrupted;
    let is_uncraftable = corrupted || raw.mirrored || raw.sanctified;
    let desecrated = raw.desecrated || !raw.desec_mods.is_empty();

    // Base requirement imputation matching `tv2.extract_item_v2`
    let (req_lv, req_str, req_dex, req_int) = if cat != "jewel"
        && raw.req_level == 0
        && raw.req_str == 0
        && raw.req_dex == 0
        && raw.req_int == 0
    {
        if let Some(bi) = binfo {
            (
                bi.req_level.round() as i64,
                bi.req_str.round() as i64,
                bi.req_dex.round() as i64,
                bi.req_int.round() as i64,
            )
        } else {
            (0, 0, 0, 0)
        }
    } else {
        (raw.req_level, raw.req_str, raw.req_dex, raw.req_int)
    };

    let quality = raw.quality.max(raw.catalyst_qual);
    let n_frac_total = raw.frac_mods.len();
    let fractured = raw.fractured || n_frac_total > 0;
    let is_forgemarked = raw.is_forgemarked;
    let n_forgemarked = if is_forgemarked && raw.n_forgemarked == 0 {
        n_frac_total.max(1)
    } else {
        raw.n_forgemarked
    };
    let has_multi_frac = if n_frac_total >= 2 { 1.0f64 } else { 0.0f64 };
    let true_orb_frac = if n_frac_total == 1 && !is_forgemarked {
        1.0f64
    } else {
        0.0f64
    };

    // Normalized granted skills & max level (mirrors Python `extract_item_v3_full`)
    let mut granted_lvl = 0.0f64;
    let mut granted_skill_names: Vec<String> = Vec::new();
    for g in raw.granted_skills {
        let gs = strip_poe2_brackets(g.as_ref());
        let gsl = gs.to_lowercase();
        if let Some(lv) = extract_granted_level(&gsl) {
            granted_lvl = granted_lvl.max(lv);
        }
        let gn = normalize_granted_skill_name(&gs);
        if !gn.is_empty() && !granted_skill_names.contains(&gn) {
            granted_skill_names.push(gn);
        }
    }
    let mut has_granted_skill = if raw.has_granted_skill || !granted_skill_names.is_empty() {
        1.0f64
    } else {
        0.0f64
    };

    // --- Pass 1: exact `d119` stat aggregation + v3 P1 domain signals + `parsed_mods` ---
    let mut mod_spirit = 0.0f64;
    let mut mod_es = 0.0f64;
    let mut life = 0.0f64;
    let mut life_pct = 0.0f64;
    let mut mana = 0.0f64;
    let mut mana_regen_pct = 0.0f64;
    let mut life_regen = 0.0f64;
    let mut leech_total = 0.0f64;
    let mut fire_res = 0.0f64;
    let mut cold_res = 0.0f64;
    let mut light_res = 0.0f64;
    let mut chaos_res = 0.0f64;
    let mut max_res_bonus = 0.0f64;
    let mut armour_to_ele_pct = 0.0f64;
    let mut deflection = 0.0f64;
    let mut move_speed = 0.0f64;
    let mut rarity_pct = 0.0f64;
    let mut str_stat = 0.0f64;
    let mut dex_stat = 0.0f64;
    let mut int_stat = 0.0f64;
    let mut all_attrs_stat = 0.0f64;
    let mut attack_speed = 0.0f64;
    let mut cast_speed = 0.0f64;
    let mut attack_cast_speed = 0.0f64;
    let mut crit_total = 0.0f64;
    let mut crit_dmg_bonus = 0.0f64;
    let mut added_flat_dmg = 0.0f64;
    let mut spell_dmg_pct = 0.0f64;
    let mut ele_dmg_pct = 0.0f64;
    let mut phys_dmg_pct = 0.0f64;
    let mut minion_dmg_pct = 0.0f64;
    let mut gain_extra_dmg_pct = 0.0f64;
    let mut accuracy = 0.0f64;
    let mut additional_arrow = 0.0f64;
    let mut plus_skills = 0.0f64;
    let mut plus_all_skills = 0.0f64;
    let mut plus_spell_skills = 0.0f64;
    let mut plus_minion_skills = 0.0f64;
    let mut plus_melee_skills = 0.0f64;
    let mut plus_proj_skills = 0.0f64;
    let mut plus_ele_skills = 0.0f64;
    let mut stun_ailment_thresh = 0.0f64;
    let mut charm_slots = 0.0f64;
    let mut aoe_cd_dur = 0.0f64;
    let mut extra_mod_pdps = 0.0f64;
    let mut extra_mod_edps = 0.0f64;

    // P1 v3 domain signals
    let mut belt_charms = 0.0f64;
    let mut exp_mod_mag = 0.0f64;
    let mut socketed_eff = 0.0f64;
    let mut jewel_ps_eff = 0.0f64;
    let mut n_dead_mods = 0usize;
    let mut has_flat_phys = 0.0f64;
    let mut has_pct_phys = 0.0f64;
    let mut has_flat_ele = 0.0f64;
    let mut has_local_as = 0.0f64;
    let mut has_local_crit = 0.0f64;
    let mut has_es_pct = 0.0f64;
    let mut has_ar_pct = 0.0f64;
    let mut has_ev_pct = 0.0f64;
    let mut has_block_mod = 0.0f64;
    let mut allies_mods = 0.0f64;
    let mut thorns_flag = 0.0f64;
    let mut reduced_req_flag = 0.0f64;
    let mut bonded_rune_count = 0.0f64;
    let mut inc_max_es_pct = 0.0f64;
    let mut inc_spirit_pct = 0.0f64;
    let mut inc_mana_pct = 0.0f64;
    let mut inc_attr_pct = 0.0f64;
    let mut plus_attack_skills = 0.0f64;
    let mut plus_curse_skills = 0.0f64;
    let mut trigger_skill_flag = 0.0f64;
    let mut companion_mod_count = 0.0f64;
    let mut magnitude_effect_sum = 0.0f64;
    let mut dual_chaos_res_flag = 0.0f64;
    let mut extra_affix_cap_mod = 0usize;
    let mut allocates_flag = 0.0f64;
    let mut cluster_hits = [0usize; 10];

    let mut parsed_mods: Vec<ParsedMod> = Vec::with_capacity(12);
    let mut total_mod_lines = 0usize;
    let mut exp_cnt = 0usize;
    let mut n_pref = 0usize;
    let mut n_suff = 0usize;
    let mut n_ambig = 0usize;

    let mod_groups: [(&[S], usize); 6] = [
        (raw.pure_exp_mods, 0),
        (raw.frac_mods, 1),
        (raw.desec_mods, 2),
        (raw.imp_mods, 3),
        (raw.ench_mods, 4),
        (raw.rune_mods, 5),
    ];

    for (mlist, gid) in mod_groups {
        for raw_m in mlist {
            let cleaned = clean_mod_multiline(raw_m.as_ref());
            if cleaned.is_empty() {
                continue;
            }
            let low = cleaned.to_lowercase();
            if is_ignored_mod_low(&low) {
                continue;
            }
            total_mod_lines += 1;
            if low == "desecrated prefix"
                || low == "desecrated suffix"
                || low == "unrevealed desecrated prefix"
                || low == "unrevealed desecrated suffix"
            {
                continue;
            }
            if low.starts_with("grants skill:") {
                has_granted_skill = 1.0;
                if let Some(lv) = extract_granted_level(&low) {
                    granted_lvl = granted_lvl.max(lv);
                }
                let gn = normalize_granted_skill_name(&cleaned);
                if !gn.is_empty() && !granted_skill_names.contains(&gn) {
                    granted_skill_names.push(gn);
                }
                continue;
            }

            let starts_adds = low.starts_with("adds ");
            let has_inc = low.contains("increased");
            let has_dmg = low.contains("damage");
            let has_effect = low.contains("effect of");
            let has_speed = low.contains(" speed");

            let val_opt = first_signed_num(&cleaned);
            let num_v = if starts_adds && low.contains(" to ") {
                parse_range_avg(&cleaned)
            } else {
                val_opt.map_or(0.0, f64::abs)
            };
            let downside_v3 = if gid == 5 {
                false
            } else {
                is_true_downside_mod(&low, val_opt)
            };
            let skel = normalize_mod_skeleton(&cleaned);
            if !skel.is_empty() {
                let (is_p, is_s, pob_max) =
                    model.lookup_mod_meta(slot_g, &skel).unwrap_or((0, 0, 0.0));
                let pob_ratio = if pob_max > 0.0 {
                    (num_v / (pob_max as f64)).min(2.0)
                } else {
                    0.0
                };
                if gid <= 2 {
                    exp_cnt += 1;
                    if is_p == 1 && is_s == 0 {
                        n_pref += 1;
                    } else if is_s == 1 && is_p == 0 {
                        n_suff += 1;
                    } else if is_p == is_s {
                        n_ambig += 1;
                    }
                }
                parsed_mods.push(ParsedMod {
                    skel,
                    gid,
                    num_v,
                    downside: downside_v3,
                    pob_ratio,
                });

                // P1 Domain Signals (exact mirror of train_pricing_v3.py!)
                if low.contains("bonded:") || (gid == 5 && low.contains("bonded")) {
                    bonded_rune_count += 1.0;
                }
                if has_inc {
                    if low.contains("increased maximum energy shield") && !low.contains("minion") {
                        inc_max_es_pct += num_v;
                    }
                    if low.contains("increased spirit") {
                        inc_spirit_pct += num_v;
                    }
                    if low.contains("increased maximum mana") {
                        inc_mana_pct += num_v;
                    }
                    if low.contains("increased attributes")
                        || low.contains("increased strength")
                        || low.contains("increased dexterity")
                        || low.contains("increased intelligence")
                    {
                        inc_attr_pct += num_v;
                    }
                    if has_dmg && low.contains("increased physical damage") {
                        has_pct_phys = 1.0;
                    }
                    if has_speed
                        && low.contains("increased attack speed")
                        && !low.contains("minion")
                        && !low.contains("allies")
                    {
                        has_local_as = 1.0;
                    }
                    if low.contains("increased energy shield")
                        || low.contains("increased maximum energy shield")
                    {
                        has_es_pct = 1.0;
                    }
                    if low.contains("increased armour") {
                        has_ar_pct = 1.0;
                    }
                    if low.contains("increased evasion") {
                        has_ev_pct = 1.0;
                    }
                }
                if low.contains("to level of all") && (low.contains("skill") || low.contains("gem"))
                {
                    if low.contains("attack") {
                        plus_attack_skills += num_v;
                    }
                    if low.contains("curse") {
                        plus_curse_skills += num_v;
                    }
                }
                if low.starts_with("trigger ") || low.contains("triggers ") {
                    trigger_skill_flag = 1.0;
                }
                if low.contains("companion") {
                    companion_mod_count += 1.0;
                }
                if ((has_effect && low.contains("increased effect of"))
                    || low.contains("magnitude of"))
                    && !low.contains("explicit")
                {
                    magnitude_effect_sum += num_v;
                }
                if low.contains("and chaos resistance") {
                    dual_chaos_res_flag = 1.0;
                }
                if low.contains("additional prefix")
                    || low.contains("additional suffix")
                    || low.contains("prefix modifier allowed")
                    || low.contains("suffix modifier allowed")
                {
                    extra_affix_cap_mod += 1;
                }
                if low.starts_with("allocates ") {
                    allocates_flag = 1.0;
                }
                if low.contains("charm slot") {
                    belt_charms += val_opt.map_or(1.0, f64::abs);
                }
                if low.contains("explicit")
                    && low.contains("modifier magnitudes")
                    && let Some(v) = val_opt
                {
                    exp_mod_mag += v.abs();
                }
                if has_effect {
                    if low.contains("effect of socketed")
                        && let Some(v) = val_opt
                    {
                        socketed_eff += v.abs();
                    }
                    if (low.contains("effect of prefixes")
                        || low.contains("effect of suffixes")
                        || low.contains("effect of small passive"))
                        && let Some(v) = val_opt
                    {
                        jewel_ps_eff += v.abs();
                    }
                }
                if DEAD_MOD_SUBSTRS.iter().any(|dp| low.contains(dp)) {
                    if gid <= 2 {
                        n_dead_mods += 1;
                    }
                    if low.contains("thorns") {
                        thorns_flag = 1.0;
                    }
                    if low.contains("reduced attribute requirements") {
                        reduced_req_flag = 1.0;
                    }
                }
                if starts_adds {
                    if low.contains("physical") {
                        has_flat_phys = 1.0;
                    }
                    if low.contains("fire") || low.contains("cold") || low.contains("lightning") {
                        has_flat_ele = 1.0;
                    }
                }
                if low.contains("critical")
                    && (low.contains("chance") || low.contains("bonus"))
                    && !low.contains("taken")
                {
                    has_local_crit = 1.0;
                }
                if low.contains("block chance") || low.contains("chance to block") {
                    has_block_mod = 1.0;
                }
                if low.contains("allies in your presence") {
                    allies_mods += 1.0;
                }
                if gid <= 2 {
                    for (ci, kwds) in JEWEL_CLUSTER_KWDS.iter().enumerate() {
                        if kwds.iter().any(|k| low.contains(k)) {
                            cluster_hits[ci] += 1;
                        }
                    }
                }
            }

            // Exact d119 stat aggregation (mirrors `tv2.extract_item_v2`!)
            let Some(val) = val_opt else {
                continue;
            };
            let downside_v2 = V2_DOWNSIDE_PHRASES.iter().any(|p| low.contains(p)) || val < 0.0;
            let signed = if downside_v2 { -val.abs() } else { val.abs() };
            let non_player = NON_PLAYER_PHRASES.iter().any(|p| low.contains(p));

            if has_speed
                && low.contains("movement speed")
                && !low.contains("penalty")
                && !non_player
            {
                move_speed += signed;
                continue;
            }
            if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
                if !downside_v2 {
                    let v = val.abs();
                    plus_skills += v;
                    if low.contains("minion") {
                        plus_minion_skills += v;
                    } else if low.contains("spell") {
                        plus_spell_skills += v;
                    } else if low.contains("melee") {
                        plus_melee_skills += v;
                    } else if low.contains("projectile") {
                        plus_proj_skills += v;
                    } else if low.contains("fire")
                        || low.contains("cold")
                        || low.contains("lightning")
                        || low.contains("chaos")
                        || low.contains("physical")
                    {
                        plus_ele_skills += v;
                    } else {
                        plus_all_skills += v;
                    }
                }
                continue;
            }
            if low.contains("to maximum ") && !non_player && !low.contains("leech") {
                if low.contains("to maximum life") {
                    life += signed;
                    continue;
                }
                if low.contains("to maximum mana") {
                    mana += signed;
                    continue;
                }
                if low.contains("to maximum energy shield") {
                    mod_es += signed;
                    continue;
                }
                if low.contains("resistance") {
                    if low.contains("all elemental") {
                        max_res_bonus += signed * 3.0;
                    } else {
                        max_res_bonus += signed;
                    }
                    continue;
                }
            }
            if has_inc && low.contains("increased maximum life") && !non_player {
                life_pct += signed;
                continue;
            }
            if low.contains("to spirit")
                && !non_player
                && !low.contains("reservation")
                && !low.contains("efficiency")
            {
                mod_spirit += signed;
                continue;
            }
            if has_dmg && low.contains("of armour also applies to elemental damage") {
                armour_to_ele_pct += val.abs();
                continue;
            }
            if low.contains("deflection") {
                deflection += val.abs();
                continue;
            }
            if low.contains("resistance")
                && !low.contains("maximum")
                && !low.contains("penetrates")
                && !non_player
            {
                let mut matched = false;
                if low.contains("all elemental resistances") {
                    fire_res += signed;
                    cold_res += signed;
                    light_res += signed;
                    matched = true;
                } else {
                    if low.contains("fire") {
                        fire_res += signed;
                        matched = true;
                    }
                    if low.contains("cold") {
                        cold_res += signed;
                        matched = true;
                    }
                    if low.contains("lightning") {
                        light_res += signed;
                        matched = true;
                    }
                }
                if low.contains("chaos") {
                    chaos_res += signed;
                    matched = true;
                }
                if matched {
                    continue;
                }
            }
            if has_speed && !non_player {
                if low.contains("attack speed") {
                    attack_speed += signed;
                    attack_cast_speed += signed;
                    continue;
                }
                if low.contains("cast speed") {
                    cast_speed += signed;
                    attack_cast_speed += signed;
                    continue;
                }
                if low.contains("skill speed") {
                    attack_speed += signed;
                    cast_speed += signed;
                    attack_cast_speed += signed;
                    continue;
                }
            }
            if low.contains("critical ")
                && !low.contains("taken")
                && !low.contains("against you")
                && !non_player
            {
                if !downside_v2 {
                    if low.contains("to critical hit chance")
                        || low.contains("to critical strike chance")
                        || low.contains("to critical spell chance")
                    {
                        crit_total += val.abs() * 12.0;
                    } else if low.contains("damage bonus") || low.contains("multiplier") {
                        crit_total += val.abs();
                        crit_dmg_bonus += val.abs();
                    } else if low.contains("chance") {
                        crit_total += val.abs();
                    }
                }
                continue;
            }
            if low.contains("rarity of items found") {
                rarity_pct += signed;
                continue;
            }
            if low.contains("to all attributes") {
                all_attrs_stat += signed;
                str_stat += signed;
                dex_stat += signed;
                int_stat += signed;
                continue;
            }
            if low.contains("to strength")
                || low.contains("to dexterity")
                || low.contains("to intelligence")
            {
                if low.contains("strength") {
                    str_stat += signed;
                }
                if low.contains("dexterity") {
                    dex_stat += signed;
                }
                if low.contains("intelligence") {
                    int_stat += signed;
                }
                continue;
            }
            if has_dmg {
                if low.contains("as extra ") && !non_player {
                    gain_extra_dmg_pct += val.abs();
                    continue;
                }
                if low.contains("minion") {
                    minion_dmg_pct += signed;
                    continue;
                }
                if has_inc && !non_player {
                    if low.contains("spell damage") {
                        spell_dmg_pct += signed;
                        continue;
                    }
                    if low.contains("elemental damage") {
                        ele_dmg_pct += signed;
                        continue;
                    }
                    if low.contains("physical damage") {
                        phys_dmg_pct += signed;
                        continue;
                    }
                }
                if starts_adds {
                    let ravg = parse_range_avg(&cleaned);
                    added_flat_dmg += ravg;
                    if low.contains("physical") {
                        extra_mod_pdps += ravg;
                    } else if low.contains("fire")
                        || low.contains("cold")
                        || low.contains("lightning")
                    {
                        extra_mod_edps += ravg;
                    }
                    continue;
                }
            }
            if low.contains("additional arrow") || low.contains("additional projectile") {
                additional_arrow += val.abs();
                continue;
            }
            if low.contains("accuracy rating") && !non_player {
                accuracy += signed;
                continue;
            }
            if low.contains("mana regeneration") && !non_player {
                mana_regen_pct += signed;
                continue;
            }
            if low.contains("life regeneration")
                || (low.contains("regenerate ") && low.contains("life"))
            {
                life_regen += signed;
                continue;
            }
            if low.contains("leech") && !non_player {
                leech_total += val.abs();
                continue;
            }
            if low.contains("stun threshold") || low.contains("ailment threshold") {
                stun_ailment_thresh += val.abs();
                continue;
            }
            if low.contains("charm slot") {
                charm_slots += val.abs();
                continue;
            }
            if low.contains("area of effect")
                || low.contains("cooldown recovery")
                || low.contains("skill effect duration")
            {
                aoe_cd_dur += signed;
                continue;
            }
        }
    }

    if !granted_skill_names.is_empty() {
        has_granted_skill = 1.0;
    }

    let max_aff_v2 = max_affix_cap(rarity_code, cat, &base_low);
    let max_aff = max_aff_v2 + extra_affix_cap_mod;
    let open_aff = if max_aff > 0 {
        max_aff.saturating_sub(exp_cnt) as f64
    } else {
        0.0
    };
    let is_full_aff = if max_aff > 0 && open_aff <= 0.5 {
        1.0f64
    } else {
        0.0f64
    };
    // Note: in Python `d119[117]` used v2's `open_affixes` before override!
    let open_aff_v2 = if max_aff_v2 > 0 {
        max_aff_v2
            .saturating_sub(raw.pure_exp_mods.len() + raw.frac_mods.len() + raw.desec_mods.len())
            as f64
    } else {
        0.0
    };

    let eff_aps = if raw.aps > 0.0 { raw.aps } else { 1.0 };
    let pdps = if raw.phys_avg > 0.0 {
        raw.phys_avg * eff_aps
    } else {
        extra_mod_pdps
    };
    let edps = if raw.ele_avg > 0.0 {
        raw.ele_avg * eff_aps
    } else {
        extra_mod_edps
    };
    let chaos_dps = if raw.chaos_avg > 0.0 {
        raw.chaos_avg * eff_aps
    } else {
        0.0
    };
    let total_dps = pdps + edps + chaos_dps;
    let phys_share = if total_dps > 0.0 {
        pdps / total_dps.max(1.0)
    } else {
        0.0
    };

    let es = if raw.prop_es > 0.0 {
        raw.prop_es
    } else {
        mod_es
    };
    let spirit = if raw.prop_spirit > 0.0 {
        raw.prop_spirit
    } else {
        mod_spirit
    };
    let total_def = raw.armour + raw.evasion + 2.5 * es;
    let total_ele_res = fire_res.max(0.0) + cold_res.max(0.0) + light_res.max(0.0);
    let ele_res_count = (if fire_res >= 8.0 { 1.0 } else { 0.0 })
        + (if cold_res >= 8.0 { 1.0 } else { 0.0 })
        + (if light_res >= 8.0 { 1.0 } else { 0.0 });
    let total_attrs = str_stat.max(0.0) + dex_stat.max(0.0) + int_stat.max(0.0);

    let req_attr_sum = (req_str + req_dex + req_int) as f64;
    let req_attr_max = req_str.max(req_dex).max(req_int) as f64;
    let req_attr_count = (if req_str > 0 { 1.0 } else { 0.0 })
        + (if req_dex > 0 { 1.0 } else { 0.0 })
        + (if req_int > 0 { 1.0 } else { 0.0 });

    let qual_score = ((total_dps / 450.0).min(3.0) * 1.5
        + (total_def / 1000.0).min(3.0) * 1.0
        + (life.max(0.0) / 120.0).min(3.0) * 1.2
        + (total_ele_res / 90.0).min(3.0) * 1.2
        + (chaos_res.max(0.0) / 30.0).min(3.0) * 0.8
        + (move_speed.max(0.0) / 35.0).min(3.0) * 1.2
        + (plus_skills / 3.0).min(3.0) * 1.8
        + (spirit.max(0.0) / 50.0).min(3.0) * 1.0
        + (crit_total.max(0.0) / 40.0).min(3.0) * 0.8
        + (attack_cast_speed.max(0.0) / 20.0).min(3.0) * 0.8)
        / 4.5;

    let ilvl_ge75 = if raw.ilvl >= 75 { 1.0 } else { 0.0 };
    let ilvl_ge81 = if raw.ilvl >= 81 { 1.0 } else { 0.0 };
    let ilvl_ge82 = if raw.ilvl >= 82 { 1.0 } else { 0.0 };
    let ilvl_ge84 = if raw.ilvl >= 84 { 1.0 } else { 0.0 };
    let blk_19 = (raw.block - 19.0).max(0.0);

    let d119: [f32; N_DENSE_V2] = [
        cat_id as f32,
        rarity_code as f32,
        if rarity_code == 0 { 1.0 } else { 0.0 },
        if rarity_code == 1 { 1.0 } else { 0.0 },
        if rarity_code == 2 { 1.0 } else { 0.0 },
        if is_uncraftable { 1.0 } else { 0.0 },
        raw.ilvl as f32,
        ilvl_ge75 as f32,
        ilvl_ge81 as f32,
        ilvl_ge82 as f32,
        ilvl_ge84 as f32,
        req_lv as f32,
        req_str as f32,
        req_dex as f32,
        req_int as f32,
        req_attr_sum as f32,
        req_attr_max as f32,
        req_attr_count as f32,
        quality as f32,
        raw.sockets as f32,
        if raw.sockets >= 2 { 1.0 } else { 0.0 },
        if raw.sockets >= 3 { 1.0 } else { 0.0 },
        raw.jewel_sockets as f32,
        if corrupted { 1.0 } else { 0.0 },
        if raw.double_corrupted { 1.0 } else { 0.0 },
        if raw.sanctified { 1.0 } else { 0.0 },
        if raw.mirrored { 1.0 } else { 0.0 },
        if fractured { 1.0 } else { 0.0 },
        if desecrated { 1.0 } else { 0.0 },
        has_granted_skill as f32,
        exp_cnt as f32,
        raw.imp_mods.len() as f32,
        n_frac_total as f32,
        raw.desec_mods.len() as f32,
        raw.ench_mods.len() as f32,
        raw.rune_mods.len() as f32,
        open_aff as f32,
        max_aff as f32,
        is_full_aff as f32,
        total_mod_lines as f32,
        pdps as f32,
        pdps.max(0.0).ln_1p() as f32,
        edps as f32,
        edps.max(0.0).ln_1p() as f32,
        chaos_dps as f32,
        total_dps as f32,
        total_dps.max(0.0).ln_1p() as f32,
        raw.aps as f32,
        raw.crit_base as f32,
        phys_share as f32,
        attack_speed.max(0.0) as f32,
        cast_speed.max(0.0) as f32,
        attack_cast_speed.max(0.0) as f32,
        crit_total.max(0.0) as f32,
        crit_dmg_bonus.max(0.0) as f32,
        added_flat_dmg as f32,
        spell_dmg_pct.max(0.0) as f32,
        ele_dmg_pct.max(0.0) as f32,
        phys_dmg_pct.max(0.0) as f32,
        minion_dmg_pct.max(0.0) as f32,
        gain_extra_dmg_pct as f32,
        accuracy.max(0.0) as f32,
        additional_arrow as f32,
        plus_skills as f32,
        plus_all_skills as f32,
        plus_spell_skills as f32,
        plus_minion_skills as f32,
        plus_melee_skills as f32,
        plus_proj_skills as f32,
        plus_ele_skills as f32,
        raw.armour as f32,
        raw.armour.max(0.0).ln_1p() as f32,
        raw.evasion as f32,
        raw.evasion.max(0.0).ln_1p() as f32,
        es as f32,
        es.max(0.0).ln_1p() as f32,
        raw.block as f32,
        spirit.max(0.0) as f32,
        total_def as f32,
        total_def.max(0.0).ln_1p() as f32,
        life.max(0.0) as f32,
        life_pct.max(0.0) as f32,
        mana.max(0.0) as f32,
        mana.max(0.0).ln_1p() as f32,
        mana_regen_pct.max(0.0) as f32,
        life_regen.max(0.0) as f32,
        leech_total as f32,
        fire_res.max(0.0) as f32,
        cold_res.max(0.0) as f32,
        light_res.max(0.0) as f32,
        total_ele_res as f32,
        ele_res_count as f32,
        chaos_res.max(0.0) as f32,
        max_res_bonus.max(0.0) as f32,
        armour_to_ele_pct as f32,
        deflection as f32,
        move_speed.max(0.0) as f32,
        rarity_pct.max(0.0) as f32,
        str_stat.max(0.0) as f32,
        dex_stat.max(0.0) as f32,
        int_stat.max(0.0) as f32,
        all_attrs_stat.max(0.0) as f32,
        total_attrs as f32,
        stun_ailment_thresh as f32,
        charm_slots as f32,
        aoe_cd_dur as f32,
        qual_score as f32,
        ((move_speed.max(0.0) / 30.0) * (life.max(0.0) / 85.0)) as f32,
        ((move_speed.max(0.0) / 30.0) * (total_ele_res / 90.0)) as f32,
        ((move_speed.max(0.0) / 30.0) * (life.max(0.0) / 85.0) * (total_ele_res / 95.0)) as f32,
        ((life.max(0.0) / 85.0) * (total_ele_res / 95.0)) as f32,
        ((life.max(0.0) / 85.0) * (chaos_res.max(0.0) / 30.0)) as f32,
        ((total_dps / 350.0) * (1.0 + 0.5 * plus_skills)) as f32,
        ((total_dps / 350.0) * (crit_total.max(0.0) / 40.0)) as f32,
        ((raw.armour / 550.0) * (blk_19 / 15.0) * (life.max(0.0) / 100.0)) as f32,
        ((spirit.max(0.0) / 45.0) * plus_skills) as f32,
        ((spirit.max(0.0) / 45.0) * (es / 500.0 + life.max(0.0) / 130.0)) as f32,
        (open_aff_v2 * ilvl_ge81) as f32,
        ((if fractured { 1.0 } else { 0.0 }) * ilvl_ge81) as f32,
    ];

    Pass1State {
        d119,
        base_low,
        binfo,
        rarity_code,
        req_lv,
        quality,
        is_forgemarked,
        n_forgemarked,
        has_multi_frac,
        true_orb_frac,
        granted_lvl,
        granted_skill_names,
        parsed_mods,
        exp_cnt,
        n_pref,
        n_suff,
        n_ambig,
        open_aff,
        ilvl_ge81,
        belt_charms,
        exp_mod_mag,
        socketed_eff,
        jewel_ps_eff,
        n_dead_mods,
        has_flat_phys,
        has_pct_phys,
        has_flat_ele,
        has_local_as,
        has_local_crit,
        has_es_pct,
        has_ar_pct,
        has_ev_pct,
        has_block_mod,
        allies_mods,
        thorns_flag,
        reduced_req_flag,
        bonded_rune_count,
        inc_max_es_pct,
        inc_spirit_pct,
        inc_mana_pct,
        inc_attr_pct,
        plus_attack_skills,
        plus_curse_skills,
        trigger_skill_flag,
        companion_mod_count,
        magnitude_effect_sum,
        dual_chaos_res_flag,
        extra_affix_cap_mod,
        allocates_flag,
        cluster_hits,
    }
}
