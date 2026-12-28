//! Base over-ratios, Pass 2 `RollCalibratorV3`, sparse tokens/pairs, target-encoding hashes,
//! and `evaluate_v3_raw_mode` / `evaluate_v3_input_mode`.

use super::features_pass1::{
    Pass1State, V3Input, canonical_cat_id, extract_pass1, ilvl_bin, normal_socket_cap_for_cat,
};
use super::format::{fmt_i64_stack, fnv1a_32_continue, fnv1a_32_parts};
use super::{N_DENSE_V2, N_ROLL_V3, N_STATIC_V3, V3EvalMode, V3Prediction, V3RawExtract, model_v3};

pub fn evaluate_v3_raw_mode(raw: &V3RawExtract, mode: V3EvalMode) -> Option<V3Prediction> {
    let input = V3Input::from_raw(raw);
    evaluate_v3_input_mode(&input, mode)
}

pub(super) fn evaluate_v3_input_mode<S: AsRef<str>>(
    raw: &V3Input<'_, S>,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    if raw.is_unique {
        return None;
    }
    let model = model_v3()?;
    let (cat_id, cat) = canonical_cat_id(raw.category);
    if cat_id < 0 {
        return None;
    }
    let seed = model.hash_seed;
    let Pass1State {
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
    } = extract_pass1(model, raw, cat_id, cat);

    // --- Base stats & over-base ratios ---
    let b_ar = binfo.map_or(0.0, |b| b.base_ar as f64);
    let b_ev = binfo.map_or(0.0, |b| b.base_ev as f64);
    let b_es = binfo.map_or(0.0, |b| b.base_es as f64);
    let b_blk = binfo.map_or(0.0, |b| b.base_block as f64);
    let b_pdps = binfo.map_or(0.0, |b| b.base_pdps as f64);
    let b_aps = binfo.map_or(0.0, |b| b.base_aps as f64);
    let b_crit = binfo.map_or(0.0, |b| b.base_crit as f64);
    let b_spi = binfo.map_or(0.0, |b| b.base_spirit as f64);
    let b_dlvl = binfo.map_or(req_lv as f64, |b| b.req_level as f64);
    let b_rank = binfo.map_or(0.5, |b| b.base_rank as f64);
    let norm_sock_cap = normal_socket_cap_for_cat(cat);

    let ar = d119[70] as f64;
    let ev = d119[72] as f64;
    let es_f = d119[74] as f64;
    let pdps_f = d119[40] as f64;
    let edps_f = d119[42] as f64;
    let tdps_f = d119[45] as f64;
    let aps_f = d119[47] as f64;
    let crit_bf = d119[48] as f64;
    let spi_f = d119[77] as f64;
    let life_f = d119[80] as f64;
    let eres_f = d119[90] as f64;
    let cres_f = d119[92] as f64;
    let ms_f = d119[96] as f64;
    let rar_f = d119[97] as f64;
    let attrs_f = d119[102] as f64;
    let p_spl = d119[65] as f64;
    let p_min = d119[66] as f64;
    let p_mel = d119[67] as f64;
    let p_prj = d119[68] as f64;
    let p_ele = d119[69] as f64;
    let as_v = d119[50] as f64;
    let cs_v = d119[51] as f64;
    let crit_tot_f = d119[53] as f64;
    let spell_d = d119[56] as f64;
    let ele_d = d119[57] as f64;
    let min_d = d119[59] as f64;
    let extra_d = d119[60] as f64;
    let defl_f = d119[95] as f64;
    let blk_f = d119[76] as f64;
    let is_uncraft = d119[5] as f64;

    let ar_ratio = if b_ar > 0.0 { ar / b_ar.max(1.0) } else { 0.0 };
    let ev_ratio = if b_ev > 0.0 { ev / b_ev.max(1.0) } else { 0.0 };
    let es_ratio = if b_es > 0.0 {
        es_f / b_es.max(1.0)
    } else {
        0.0
    };
    let pdps_ratio = if b_pdps > 0.0 {
        pdps_f / b_pdps.max(1.0)
    } else {
        0.0
    };
    let aps_ratio = if b_aps > 0.0 && aps_f > 0.0 {
        aps_f / b_aps.max(0.1)
    } else {
        0.0
    };
    let crit_ratio = if b_crit > 0.0 && crit_bf > 0.0 {
        crit_bf / b_crit.max(1.0)
    } else {
        0.0
    };
    let spi_ratio = if b_spi > 0.0 && spi_f > 0.0 {
        spi_f / b_spi.max(1.0)
    } else {
        0.0
    };
    let def_ratio_max = ar_ratio.max(ev_ratio).max(es_ratio);
    let b_def_sum = b_ar + b_ev + 2.5 * b_es;
    let b_ar_share = if b_def_sum > 0.0 {
        b_ar / b_def_sum.max(1.0)
    } else {
        0.0
    };
    let b_ev_share = if b_def_sum > 0.0 {
        b_ev / b_def_sum.max(1.0)
    } else {
        0.0
    };
    let b_es_share = if b_def_sum > 0.0 {
        (2.5 * b_es) / b_def_sum.max(1.0)
    } else {
        0.0
    };

    // Prefix / Suffix slot accounting (pre-accumulated inline during Pass 1)
    let max_side: usize = if cat == "jewel" && rarity_code == 2 {
        2
    } else if rarity_code == 1 {
        1
    } else if rarity_code == 2 {
        3
    } else {
        0
    };
    let rem_p = max_side.saturating_sub(n_pref);
    let rem_s = max_side.saturating_sub(n_suff);
    let add_p = rem_p.min(n_ambig / 2 + if rem_p >= rem_s { n_ambig % 2 } else { 0 });
    let add_s = rem_s.min(n_ambig - add_p);
    let n_pref_est = max_side.min(n_pref + add_p);
    let n_suff_est = max_side.min(n_suff + add_s);
    let open_pref = if max_side > 0 {
        max_side.saturating_sub(n_pref_est) as f64
    } else {
        0.0
    };
    let open_suff = if max_side > 0 {
        max_side.saturating_sub(n_suff_est) as f64
    } else {
        0.0
    };

    // 12-Archetype PoE 2 Build Coherence
    let max_cluster_hits = *cluster_hits.iter().max().unwrap_or(&0) as f64;
    let arch_scores = [
        (pdps_f / 450.0)
            + 0.7 * (as_v / 20.0)
            + 0.6 * (crit_tot_f / 40.0)
            + 0.6 * ((p_mel + plus_attack_skills) / 4.0)
            + 0.4 * has_flat_phys
            + 0.4 * has_pct_phys,
        (edps_f / 400.0)
            + 0.7 * (as_v / 20.0)
            + 0.5 * (ele_d / 60.0)
            + 0.5 * (crit_tot_f / 40.0)
            + 0.4 * has_flat_ele,
        (tdps_f / 450.0)
            + 0.9 * (p_prj / 2.0)
            + 0.8 * (d119[62] as f64)
            + 0.6 * (as_v / 18.0)
            + 0.6 * (crit_tot_f / 40.0),
        1.1 * ((p_spl + p_ele + (d119[64] as f64) + plus_curse_skills) / 3.0)
            + 0.8 * (cs_v / 22.0)
            + 0.7 * (spell_d / 80.0)
            + 0.7 * (extra_d / 25.0)
            + 0.5 * (crit_tot_f / 50.0),
        1.2 * (p_min / 3.0)
            + 1.0 * (spi_f / 50.0)
            + 0.7 * (min_d / 60.0)
            + 0.35 * allies_mods
            + 0.4 * companion_mod_count
            + 0.25 * (granted_lvl / 20.0),
        1.2 * (es_f / 400.0)
            + 0.8 * (inc_max_es_pct / 20.0)
            + 0.6 * es_ratio
            + 0.7 * (eres_f / 90.0)
            + 0.6 * (cres_f / 30.0)
            + 0.5 * (ms_f / 30.0)
            + 0.4 * has_es_pct,
        1.0 * (life_f / 120.0)
            + 0.9 * (ar / 800.0)
            + 0.8 * (blk_f / 30.0)
            + 0.8 * (eres_f / 90.0)
            + 0.5 * (cres_f / 30.0)
            + 0.5 * ((d119[94] as f64) / 30.0),
        0.9 * (ev / 700.0)
            + 0.9 * (defl_f / 20.0)
            + 0.8 * (life_f / 110.0)
            + 0.8 * (eres_f / 90.0)
            + 0.6 * (ms_f / 30.0)
            + 0.5 * ev_ratio,
        1.3 * (rar_f / 35.0)
            + 0.8 * (eres_f / 90.0)
            + 0.7 * (life_f / 110.0)
            + 0.5 * (ms_f / 30.0)
            + 0.5 * (cres_f / 25.0),
        1.3 * (attrs_f / 80.0)
            + 0.9 * ((d119[101] as f64) / 25.0)
            + 0.7 * (inc_attr_pct / 10.0)
            + 0.6 * (life_f / 110.0)
            + 0.6 * (eres_f / 90.0),
        (1.0 - is_uncraft)
            * (0.8 * (open_aff / 3.0)
                + 0.9 * (d119[8] as f64)
                + 0.7 * (d119[10] as f64)
                + 0.9 * (d119[27] as f64)
                + 0.6 * b_rank),
        (if cat == "jewel" { 1.0 } else { 0.0 })
            * (max_cluster_hits * 0.7
                + (jewel_ps_eff / 15.0)
                + (crit_tot_f / 25.0)
                + (inc_max_es_pct / 15.0)
                + 0.5 * raw.jewel_radius),
    ];
    let mut best_arch = f64::NEG_INFINITY;
    let mut second_arch = f64::NEG_INFINITY;
    for &a in &arch_scores {
        if a > best_arch {
            second_arch = best_arch;
            best_arch = a;
        } else if a > second_arch {
            second_arch = a;
        }
    }
    let lse_arch = best_arch
        + arch_scores
            .iter()
            .map(|&a| (a - best_arch).min(20.0).exp())
            .sum::<f64>()
            .ln();
    let cluster_coherence = max_cluster_hits / (exp_cnt.max(1) as f64);
    let clean_ratio = (exp_cnt.saturating_sub(n_dead_mods) as f64) / (exp_cnt.max(1) as f64);
    let is_jewel = cat == "jewel";

    let extra_static: [f32; N_STATIC_V3 - N_DENSE_V2] = [
        // Base stats & ratios (22)
        b_dlvl as f32,
        b_ar as f32,
        b_ev as f32,
        b_es as f32,
        b_blk as f32,
        b_pdps as f32,
        b_aps as f32,
        b_crit as f32,
        b_spi as f32,
        norm_sock_cap as f32,
        b_rank as f32,
        ar_ratio as f32,
        ev_ratio as f32,
        es_ratio as f32,
        pdps_ratio as f32,
        aps_ratio as f32,
        crit_ratio as f32,
        spi_ratio as f32,
        def_ratio_max as f32,
        b_ar_share as f32,
        b_ev_share as f32,
        b_es_share as f32,
        // Crafting headroom, exceptional sockets, quality, catalyst, granted_lvl, reload (13)
        (raw.ilvl - req_lv) as f32,
        if b_rank >= 0.85 { 1.0 } else { 0.0 },
        if norm_sock_cap > 0 && raw.sockets > norm_sock_cap {
            1.0
        } else {
            0.0
        },
        if norm_sock_cap > 0 {
            (raw.sockets - norm_sock_cap).max(0) as f32
        } else {
            0.0
        },
        if quality > 20.5 { 1.0 } else { 0.0 },
        if quality >= 19.5 { 1.0 } else { 0.0 },
        raw.catalyst_qual as f32,
        if raw.catalyst_qual > 0.0 { 1.0 } else { 0.0 },
        granted_lvl as f32,
        if granted_lvl >= 18.0 { 1.0 } else { 0.0 },
        if granted_lvl >= 20.0 { 1.0 } else { 0.0 },
        granted_skill_names.len() as f32,
        raw.reload_time as f32,
        // Pocket & P1 PoE 2 mechanics (30)
        belt_charms as f32,
        if belt_charms >= 2.0 { 1.0 } else { 0.0 },
        if belt_charms >= 3.0 { 1.0 } else { 0.0 },
        exp_mod_mag as f32,
        socketed_eff as f32,
        jewel_ps_eff as f32,
        raw.jewel_radius as f32,
        if raw.jewel_radius >= 2.0 { 1.0 } else { 0.0 },
        if raw.jewel_radius >= 3.0 { 1.0 } else { 0.0 },
        if is_jewel && base_low.contains("ruby") {
            1.0
        } else {
            0.0
        },
        if is_jewel && base_low.contains("sapphire") {
            1.0
        } else {
            0.0
        },
        if is_jewel && base_low.contains("emerald") {
            1.0
        } else {
            0.0
        },
        if is_jewel && base_low.contains("time-lost") {
            1.0
        } else {
            0.0
        },
        if is_jewel && base_low.contains("diamond") {
            1.0
        } else {
            0.0
        },
        bonded_rune_count as f32,
        if bonded_rune_count > 0.0 { 1.0 } else { 0.0 },
        inc_max_es_pct as f32,
        inc_spirit_pct as f32,
        inc_mana_pct as f32,
        inc_attr_pct as f32,
        plus_attack_skills as f32,
        plus_curse_skills as f32,
        trigger_skill_flag as f32,
        companion_mod_count as f32,
        magnitude_effect_sum as f32,
        dual_chaos_res_flag as f32,
        raw.runic_ward as f32,
        extra_affix_cap_mod as f32,
        allocates_flag as f32,
        ((ev / 400.0) * (defl_f / 15.0)) as f32,
        // Prefix/Suffix/Dead-mod & Completeness (16)
        n_pref_est as f32,
        n_suff_est as f32,
        open_pref as f32,
        open_suff as f32,
        if open_pref >= 1.0 && is_uncraft < 0.5 {
            1.0
        } else {
            0.0
        },
        if open_suff >= 1.0 && is_uncraft < 0.5 {
            1.0
        } else {
            0.0
        },
        n_dead_mods as f32,
        clean_ratio as f32,
        thorns_flag as f32,
        reduced_req_flag as f32,
        (has_flat_phys * has_pct_phys) as f32,
        (has_flat_phys * has_pct_phys * has_local_as) as f32,
        (has_flat_ele * has_local_as * has_local_crit) as f32,
        ((if (p_spl + p_ele + (d119[64] as f64)) >= 2.0 {
            1.0
        } else {
            0.0
        }) * (if cs_v >= 10.0 { 1.0 } else { 0.0 })
            * (if (spell_d + extra_d) >= 20.0 {
                1.0
            } else {
                0.0
            })) as f32,
        ((if p_min >= 2.0 { 1.0 } else { 0.0 }) * (if spi_f >= 30.0 { 1.0 } else { 0.0 })) as f32,
        (has_es_pct + has_ar_pct + has_ev_pct + has_block_mod) as f32,
        // Archetype coherence summary + Forgemarked/Multi-Fractured (10)
        best_arch as f32,
        second_arch as f32,
        lse_arch as f32,
        max_cluster_hits as f32,
        cluster_coherence as f32,
        (best_arch * clean_ratio) as f32,
        if is_forgemarked { 1.0 } else { 0.0 },
        n_forgemarked as f32,
        has_multi_frac as f32,
        true_orb_frac as f32,
    ];

    let mut dense_static = [0.0f32; N_STATIC_V3];
    dense_static[..N_DENSE_V2].copy_from_slice(&d119);
    dense_static[N_DENSE_V2..].copy_from_slice(&extra_static);

    // --- Pass 2: RollCalibratorV3 extract (32 roll feats + sparse tokens + pairwise synergies!) ---
    let ib = ilvl_bin(raw.ilvl);
    let state_code: u8 = (if d119[23] > 0.5 { 1 } else { 0 })
        | (if d119[24] > 0.5 { 2 } else { 0 })
        | (if d119[25] > 0.5 { 4 } else { 0 })
        | (if d119[27] > 0.5 { 8 } else { 0 })
        | (if d119[28] > 0.5 { 16 } else { 0 })
        | (if d119[26] > 0.5 { 32 } else { 0 })
        | (if is_forgemarked { 64 } else { 0 });
    let oa = (open_aff as usize).min(6);
    let sk = raw.sockets.clamp(0, 4);

    const TOK_STACK_CAP: usize = 224;
    let mut tok_stack = [(0u32, 0.0f32); TOK_STACK_CAP];
    let mut tok_len = 0usize;
    let mut tok_heap: Vec<(u32, f32)> = Vec::new();
    let mut push_tok_h = |h: u32, v: f32| {
        if tok_heap.is_empty() && tok_len < TOK_STACK_CAP {
            tok_stack[tok_len] = (h, v);
            tok_len += 1;
        } else {
            if tok_heap.is_empty() {
                tok_heap.reserve(TOK_STACK_CAP + 64);
                tok_heap.extend_from_slice(&tok_stack[..tok_len]);
            }
            tok_heap.push((h, v));
        }
    };

    let mut b_rar = [0u8; 24];
    let mut b_ib = [0u8; 24];
    let mut b_st = [0u8; 24];
    let mut b_oa = [0u8; 24];
    let mut b_sk = [0u8; 24];
    let mut b_jr = [0u8; 24];
    let rar_b = fmt_i64_stack(rarity_code as i64, &mut b_rar);
    let ib_b = fmt_i64_stack(ib as i64, &mut b_ib);
    let st_b = fmt_i64_stack(state_code as i64, &mut b_st);
    let oa_b = fmt_i64_stack(oa as i64, &mut b_oa);
    let sk_b = fmt_i64_stack(sk, &mut b_sk);
    let cat_b = cat.as_bytes();
    let base_b = base_low.as_bytes();

    if !base_low.is_empty() {
        push_tok_h(fnv1a_32_parts(&[b"base::", base_b], seed), 1.0);
        push_tok_h(fnv1a_32_parts(&[b"cb::", cat_b, b"::", base_b], seed), 1.0);
    }
    push_tok_h(fnv1a_32_parts(&[b"cat::", cat_b], seed), 1.0);
    push_tok_h(
        fnv1a_32_parts(&[b"cri::", cat_b, b"::", rar_b, b"::", ib_b], seed),
        1.0,
    );
    push_tok_h(fnv1a_32_parts(&[b"cs::", cat_b, b"::", st_b], seed), 1.0);
    push_tok_h(
        fnv1a_32_parts(&[b"co::", cat_b, b"::", rar_b, b"::", oa_b], seed),
        1.0,
    );
    push_tok_h(fnv1a_32_parts(&[b"csock::", cat_b, b"::", sk_b], seed), 1.0);
    if !raw.catalyst_type.is_empty() {
        let ct_b = raw.catalyst_type.as_bytes();
        push_tok_h(fnv1a_32_parts(&[b"catq::", ct_b], seed), 1.0);
        push_tok_h(fnv1a_32_parts(&[b"catqc::", cat_b, b"::", ct_b], seed), 1.0);
    }
    if raw.jewel_radius > 0.0 {
        let jr_b = fmt_i64_stack(raw.jewel_radius as i32 as i64, &mut b_jr);
        push_tok_h(fnv1a_32_parts(&[b"jrad::", jr_b], seed), 1.0);
    }
    for gs in &granted_skill_names {
        let gs_b = gs.as_bytes();
        push_tok_h(fnv1a_32_parts(&[b"gs::", gs_b], seed), 1.0);
        push_tok_h(fnv1a_32_parts(&[b"cgs::", cat_b, b"::", gs_b], seed), 1.0);
    }

    const EXP_STACK_CAP: usize = 16;
    let mut exp_pcts_stack = [0.0f64; EXP_STACK_CAP];
    let mut exp_pcts_len = 0usize;
    let mut exp_pcts_heap: Vec<f64> = Vec::new();
    let mut exp_z_sum = 0.0f64;
    let mut exp_z_max = f64::NEG_INFINITY;
    let mut exp_z_min = f64::INFINITY;
    let mut exp_pob_sum = 0.0f64;
    let mut exp_pob_max = f64::NEG_INFINITY;
    let mut frac_pct = 0.0f64;
    let mut desec_pct = 0.0f64;
    let mut imp_pct = 0.0f64;
    let mut n_t1 = 0usize;
    let mut n_t2 = 0usize;
    let mut n_mid = 0usize;
    let mut n_brick = 0usize;
    let mut n_pob_t1 = 0usize;
    let mut n_down = 0usize;
    // Maintain the 12 lexicographically smallest unique skeletons in sorted order on the stack.
    let mut pair_skels = [""; 12];
    let mut ps_len = 0usize;

    // Pre-hash invariant prefixes for incremental FNV-1a continuation.
    let h_mp = fnv1a_32_parts(&[b"mp::"], seed);
    let h_mt = fnv1a_32_parts(&[b"mt::"], seed);
    let h_mv = fnv1a_32_parts(&[b"mv::"], seed);
    let h_cm_cat = fnv1a_32_parts(&[b"cm::", cat_b, b"::"], seed);
    let h_ct_t1_cat = fnv1a_32_parts(&[b"ct::", cat_b, b"::t1::"], seed);
    let h_ct_lo_cat = fnv1a_32_parts(&[b"ct::", cat_b, b"::lo::"], seed);
    let h_pr = fnv1a_32_parts(&[b"pr::"], seed);
    let h_cp_cat = fnv1a_32_parts(&[b"cp::", cat_b, b"::"], seed);

    const G_NAMES: [&[u8]; 6] = [b"exp", b"frac", b"desec", b"imp", b"ench", b"rune"];
    const TBIN_TAGS: [&[u8]; 4] = [b"::b0", b"::b1", b"::b2", b"::b3"];
    let imp_pair_cat = matches!(
        cat,
        "accessory.belt" | "jewel" | "weapon.wand" | "weapon.sceptre"
    );
    for m in &parsed_mods {
        let (mut pct, z) = model.roll_pct_and_z(cat, &m.skel, m.num_v);
        if m.downside {
            pct = 1.0 - pct;
            n_down += 1;
        }
        let tbin: u8 = if pct >= 0.88 {
            3
        } else if pct >= 0.65 {
            2
        } else if pct >= 0.35 {
            1
        } else {
            0
        };

        let skel_b = m.skel.as_bytes();
        if m.gid != 0 {
            let gname = G_NAMES[m.gid];
            push_tok_h(fnv1a_32_parts(&[b"sp::", gname, b"::", skel_b], seed), 1.0);
            if (m.gid == 1 || m.gid == 2) && tbin >= 2 {
                push_tok_h(
                    fnv1a_32_parts(&[b"sp::", gname, b"::hi::", skel_b], seed),
                    1.0,
                );
            }
        }
        push_tok_h(fnv1a_32_continue(h_mp, skel_b), 1.0);
        push_tok_h(
            fnv1a_32_continue(fnv1a_32_continue(h_mt, skel_b), TBIN_TAGS[tbin as usize]),
            1.0,
        );
        if m.num_v > 0.0 {
            push_tok_h(fnv1a_32_continue(h_mv, skel_b), pct as f32);
        }
        push_tok_h(fnv1a_32_continue(h_cm_cat, skel_b), 1.0);
        if tbin == 3 {
            push_tok_h(fnv1a_32_continue(h_ct_t1_cat, skel_b), 1.0);
        } else if tbin == 0 {
            push_tok_h(fnv1a_32_continue(h_ct_lo_cat, skel_b), 1.0);
        }

        if matches!(m.gid, 0 | 1 | 2 | 4 | 5) || (m.gid == 3 && imp_pair_cat) {
            let s = m.skel.as_str();
            if let Err(pos) = pair_skels[..ps_len].binary_search(&s) {
                if ps_len < 12 {
                    pair_skels.copy_within(pos..ps_len, pos + 1);
                    pair_skels[pos] = s;
                    ps_len += 1;
                } else if pos < 12 {
                    pair_skels.copy_within(pos..11, pos + 1);
                    pair_skels[pos] = s;
                }
            }
        }

        if m.gid <= 2 {
            if exp_pcts_heap.is_empty() && exp_pcts_len < EXP_STACK_CAP {
                exp_pcts_stack[exp_pcts_len] = pct;
                exp_pcts_len += 1;
            } else {
                if exp_pcts_heap.is_empty() {
                    exp_pcts_heap.reserve(EXP_STACK_CAP + 8);
                    exp_pcts_heap.extend_from_slice(&exp_pcts_stack[..exp_pcts_len]);
                }
                exp_pcts_heap.push(pct);
            }
            exp_z_sum += z;
            exp_z_max = exp_z_max.max(z);
            exp_z_min = exp_z_min.min(z);
            exp_pob_sum += m.pob_ratio;
            exp_pob_max = exp_pob_max.max(m.pob_ratio);
            if pct >= 0.88 {
                n_t1 += 1;
            } else if pct >= 0.70 {
                n_t2 += 1;
            } else if pct >= 0.30 {
                n_mid += 1;
            } else {
                n_brick += 1;
            }
            if m.pob_ratio >= 0.85 {
                n_pob_t1 += 1;
            }
            if m.gid == 1 {
                frac_pct = frac_pct.max(pct);
            }
            if m.gid == 2 {
                desec_pct = desec_pct.max(pct);
            }
        } else if m.gid == 3 {
            imp_pct = imp_pct.max(pct);
        }
    }

    if ps_len >= 2 {
        for a_i in 0..ps_len {
            let sa_b = pair_skels[a_i].as_bytes();
            let h_pr_a = fnv1a_32_continue(fnv1a_32_continue(h_pr, sa_b), b"|");
            let h_cp_a = fnv1a_32_continue(fnv1a_32_continue(h_cp_cat, sa_b), b"|");
            for &sb in &pair_skels[a_i + 1..ps_len] {
                let sb_b = sb.as_bytes();
                push_tok_h(fnv1a_32_continue(h_pr_a, sb_b), 1.0);
                push_tok_h(fnv1a_32_continue(h_cp_a, sb_b), 1.0);
            }
        }
    }

    let exp_pcts_slice: &mut [f64] = if !exp_pcts_heap.is_empty() {
        &mut exp_pcts_heap
    } else {
        &mut exp_pcts_stack[..exp_pcts_len]
    };

    let (
        mean_p,
        std_p,
        max_p,
        min_p,
        top2_p,
        top3_p,
        top4_p,
        mean_z,
        max_z,
        min_z,
        pob_mean,
        pob_max,
        t1_ratio,
        hi_ratio,
        brick_ratio,
        prod_top3,
    ) = if !exp_pcts_slice.is_empty() {
        exp_pcts_slice.sort_unstable_by(|a, b| b.total_cmp(a));
        let n_exp = exp_pcts_slice.len() as f64;
        let mp = exp_pcts_slice.iter().sum::<f64>() / n_exp;
        let vp = exp_pcts_slice
            .iter()
            .map(|&v| (v - mp) * (v - mp))
            .sum::<f64>()
            / n_exp;
        let sp = vp.sqrt();
        let mxp = exp_pcts_slice[0];
        let mnp = exp_pcts_slice[exp_pcts_slice.len() - 1];
        let k2 = exp_pcts_slice.len().min(2);
        let k3 = exp_pcts_slice.len().min(3);
        let k4 = exp_pcts_slice.len().min(4);
        let t2p = exp_pcts_slice[..k2].iter().sum::<f64>() / (k2 as f64);
        let t3p = exp_pcts_slice[..k3].iter().sum::<f64>() / (k3 as f64);
        let t4p = exp_pcts_slice[..k4].iter().sum::<f64>() / (k4 as f64);
        let mz = exp_z_sum / n_exp;
        let pm = exp_pob_sum / n_exp;
        let pt3 = exp_pcts_slice[0]
            * (if exp_pcts_slice.len() >= 2 {
                exp_pcts_slice[1]
            } else {
                0.5
            })
            * (if exp_pcts_slice.len() >= 3 {
                exp_pcts_slice[2]
            } else {
                0.5
            });
        (
            mp,
            sp,
            mxp,
            mnp,
            t2p,
            t3p,
            t4p,
            mz,
            exp_z_max,
            exp_z_min,
            pm,
            exp_pob_max,
            (n_t1 as f64) / n_exp,
            ((n_t1 + n_t2) as f64) / n_exp,
            (n_brick as f64) / n_exp,
            pt3,
        )
    } else {
        (
            0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        )
    };

    let mut b_t1 = [0u8; 24];
    let mut b_t1b = [0u8; 24];
    let t1_b = fmt_i64_stack(n_t1.min(4) as i64, &mut b_t1);
    push_tok_h(
        fnv1a_32_parts(&[b"ct1::", cat_b, b"::", rar_b, b"::", t1_b], seed),
        1.0,
    );
    let cluster_coh = dense_static[204] as f64;
    let roll_dense: [f32; N_ROLL_V3] = [
        n_t1 as f32,
        n_t2 as f32,
        n_mid as f32,
        n_brick as f32,
        n_pob_t1 as f32,
        n_down as f32,
        mean_p as f32,
        std_p as f32,
        max_p as f32,
        min_p as f32,
        top2_p as f32,
        top3_p as f32,
        top4_p as f32,
        mean_z as f32,
        max_z as f32,
        min_z as f32,
        pob_mean as f32,
        pob_max as f32,
        t1_ratio as f32,
        hi_ratio as f32,
        brick_ratio as f32,
        prod_top3 as f32,
        frac_pct as f32,
        desec_pct as f32,
        imp_pct as f32,
        (open_aff * (n_t1 as f64) * (1.0 - is_uncraft)) as f32,
        (open_aff * top2_p * ilvl_ge81 * (1.0 - is_uncraft)) as f32,
        ((if frac_pct >= 0.85 { 1.0 } else { 0.0 }) * ilvl_ge81) as f32,
        (frac_pct * (1.0 - is_uncraft) * ilvl_ge81) as f32,
        if n_t1 >= 2 && n_brick == 0 { 1.0 } else { 0.0 },
        if n_t1 >= 3 { 1.0 } else { 0.0 },
        (((n_t1 + n_t2) as f64) * cluster_coh) as f32,
    ];

    let t1b_b = fmt_i64_stack(n_t1.min(3) as i64, &mut b_t1b);
    let te_hashes: [Option<u32>; 7] = [
        Some(fnv1a_32_parts(&[b"te_cat::", cat_b], seed)),
        if base_low.is_empty() {
            None
        } else {
            Some(fnv1a_32_parts(&[b"te_base::", base_b], seed))
        },
        Some(fnv1a_32_parts(
            &[b"te_cri::", cat_b, b"::", rar_b, b"::", ib_b],
            seed,
        )),
        Some(fnv1a_32_parts(&[b"te_cs::", cat_b, b"::", st_b], seed)),
        Some(fnv1a_32_parts(
            &[b"te_co::", cat_b, b"::", rar_b, b"::", oa_b],
            seed,
        )),
        Some(fnv1a_32_parts(
            &[b"te_ct1::", cat_b, b"::", rar_b, b"::", t1b_b],
            seed,
        )),
        if base_low.is_empty() {
            None
        } else {
            Some(fnv1a_32_parts(&[b"te_bi::", base_b, b"::", ib_b], seed))
        },
    ];

    let tokens_slice: &[(u32, f32)] = if !tok_heap.is_empty() {
        &tok_heap
    } else {
        &tok_stack[..tok_len]
    };

    Some(model.predict(&dense_static, &roll_dense, tokens_slice, &te_hashes, mode))
}
