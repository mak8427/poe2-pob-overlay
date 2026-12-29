//! Base over-ratios, Pass 2 `RollCalibratorV3`, sparse tokens/pairs, target-encoding hashes,
//! and `evaluate_v3_raw_mode` / `evaluate_v3_input_mode`.

use super::features_pass1::{
    Pass1State, V3Input, canonical_cat_id, extract_pass1, ilvl_bin, normal_socket_cap_for_cat,
};
use super::format::{fmt_i64_stack, fnv1a_32_continue, fnv1a_32_parts};
use super::{
    N_DENSE_V2, N_ROLL_V3, N_STATIC_V3, Poe2M3Model, V3EvalMode, V3Prediction, V3RawExtract,
    model_v3,
};

pub fn evaluate_v3_raw_mode(raw: &V3RawExtract, mode: V3EvalMode) -> Option<V3Prediction> {
    let input = V3Input::from_raw(raw);
    evaluate_v3_input_mode(&input, mode)
}

const TOK_STACK_CAP: usize = 224;
const EXP_STACK_CAP: usize = 16;

struct TokenBuf {
    stack: [(u32, f32); TOK_STACK_CAP],
    len: usize,
    heap: Vec<(u32, f32)>,
}

impl TokenBuf {
    #[inline]
    fn new() -> Self {
        Self {
            stack: [(0u32, 0.0f32); TOK_STACK_CAP],
            len: 0,
            heap: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, h: u32, v: f32) {
        if self.heap.is_empty() && self.len < TOK_STACK_CAP {
            self.stack[self.len] = (h, v);
            self.len += 1;
        } else {
            if self.heap.is_empty() {
                self.heap.reserve(TOK_STACK_CAP + 64);
                self.heap.extend_from_slice(&self.stack[..self.len]);
            }
            self.heap.push((h, v));
        }
    }

    #[inline]
    fn as_slice(&self) -> &[(u32, f32)] {
        if !self.heap.is_empty() {
            &self.heap
        } else {
            &self.stack[..self.len]
        }
    }
}

struct BaseRatios {
    b_dlvl: f64,
    b_ar: f64,
    b_ev: f64,
    b_es: f64,
    b_blk: f64,
    b_pdps: f64,
    b_aps: f64,
    b_crit: f64,
    b_spi: f64,
    b_rank: f64,
    norm_sock_cap: i64,
    ar_ratio: f64,
    ev_ratio: f64,
    es_ratio: f64,
    pdps_ratio: f64,
    aps_ratio: f64,
    crit_ratio: f64,
    spi_ratio: f64,
    def_ratio_max: f64,
    b_ar_share: f64,
    b_ev_share: f64,
    b_es_share: f64,
}

struct ArchetypeSummary {
    best_arch: f64,
    second_arch: f64,
    lse_arch: f64,
    max_cluster_hits: f64,
    cluster_coherence: f64,
    clean_ratio: f64,
}

#[derive(Clone, Copy)]
struct Pass2Keys {
    ib: u8,
    state_code: u8,
    oa: usize,
    sk: i64,
}

struct RollAccum {
    exp_pcts_stack: [f64; EXP_STACK_CAP],
    exp_pcts_len: usize,
    exp_pcts_heap: Vec<f64>,
    exp_z_sum: f64,
    exp_z_max: f64,
    exp_z_min: f64,
    exp_pob_sum: f64,
    exp_pob_max: f64,
    frac_pct: f64,
    desec_pct: f64,
    imp_pct: f64,
    n_t1: usize,
    n_t2: usize,
    n_mid: usize,
    n_brick: usize,
    n_pob_t1: usize,
    n_down: usize,
}

impl RollAccum {
    #[inline]
    fn new() -> Self {
        Self {
            exp_pcts_stack: [0.0; EXP_STACK_CAP],
            exp_pcts_len: 0,
            exp_pcts_heap: Vec::new(),
            exp_z_sum: 0.0,
            exp_z_max: f64::NEG_INFINITY,
            exp_z_min: f64::INFINITY,
            exp_pob_sum: 0.0,
            exp_pob_max: f64::NEG_INFINITY,
            frac_pct: 0.0,
            desec_pct: 0.0,
            imp_pct: 0.0,
            n_t1: 0,
            n_t2: 0,
            n_mid: 0,
            n_brick: 0,
            n_pob_t1: 0,
            n_down: 0,
        }
    }

    #[inline]
    fn push_exp_pct(&mut self, pct: f64) {
        if self.exp_pcts_heap.is_empty() && self.exp_pcts_len < EXP_STACK_CAP {
            self.exp_pcts_stack[self.exp_pcts_len] = pct;
            self.exp_pcts_len += 1;
        } else {
            if self.exp_pcts_heap.is_empty() {
                self.exp_pcts_heap.reserve(EXP_STACK_CAP + 8);
                self.exp_pcts_heap
                    .extend_from_slice(&self.exp_pcts_stack[..self.exp_pcts_len]);
            }
            self.exp_pcts_heap.push(pct);
        }
    }

    #[inline]
    fn exp_pcts_mut(&mut self) -> &mut [f64] {
        if !self.exp_pcts_heap.is_empty() {
            &mut self.exp_pcts_heap
        } else {
            &mut self.exp_pcts_stack[..self.exp_pcts_len]
        }
    }
}

fn compute_base_ratios(p1: &Pass1State, cat: &'static str) -> BaseRatios {
    let binfo = p1.binfo;
    let b_ar = binfo.map_or(0.0, |b| b.base_ar as f64);
    let b_ev = binfo.map_or(0.0, |b| b.base_ev as f64);
    let b_es = binfo.map_or(0.0, |b| b.base_es as f64);
    let b_blk = binfo.map_or(0.0, |b| b.base_block as f64);
    let b_pdps = binfo.map_or(0.0, |b| b.base_pdps as f64);
    let b_aps = binfo.map_or(0.0, |b| b.base_aps as f64);
    let b_crit = binfo.map_or(0.0, |b| b.base_crit as f64);
    let b_spi = binfo.map_or(0.0, |b| b.base_spirit as f64);
    let b_dlvl = binfo.map_or(p1.req_lv as f64, |b| b.req_level as f64);
    let b_rank = binfo.map_or(0.5, |b| b.base_rank as f64);
    let norm_sock_cap = normal_socket_cap_for_cat(cat);

    let d = &p1.d119;
    let ar = d[70] as f64;
    let ev = d[72] as f64;
    let es_f = d[74] as f64;
    let pdps_f = d[40] as f64;
    let aps_f = d[47] as f64;
    let crit_bf = d[48] as f64;
    let spi_f = d[77] as f64;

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

    BaseRatios {
        b_dlvl,
        b_ar,
        b_ev,
        b_es,
        b_blk,
        b_pdps,
        b_aps,
        b_crit,
        b_spi,
        b_rank,
        norm_sock_cap,
        ar_ratio,
        ev_ratio,
        es_ratio,
        pdps_ratio,
        aps_ratio,
        crit_ratio,
        spi_ratio,
        def_ratio_max,
        b_ar_share,
        b_ev_share,
        b_es_share,
    }
}

fn estimate_affix_slot_headroom(p1: &Pass1State, cat: &'static str) -> (usize, usize, f64, f64) {
    let max_side: usize = if cat == "jewel" && p1.rarity_code == 2 {
        2
    } else if p1.rarity_code == 1 {
        1
    } else if p1.rarity_code == 2 {
        3
    } else {
        0
    };
    let rem_p = max_side.saturating_sub(p1.n_pref);
    let rem_s = max_side.saturating_sub(p1.n_suff);
    let add_p = rem_p.min(p1.n_ambig / 2 + if rem_p >= rem_s { p1.n_ambig % 2 } else { 0 });
    let add_s = rem_s.min(p1.n_ambig - add_p);
    let n_pref_est = max_side.min(p1.n_pref + add_p);
    let n_suff_est = max_side.min(p1.n_suff + add_s);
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
    (n_pref_est, n_suff_est, open_pref, open_suff)
}

fn compute_archetype_scores<S: AsRef<str>>(
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    cat: &'static str,
    br: &BaseRatios,
    max_cluster_hits: f64,
) -> [f64; 12] {
    let d = &p1.d119;
    let ar = d[70] as f64;
    let ev = d[72] as f64;
    let es_f = d[74] as f64;
    let pdps_f = d[40] as f64;
    let edps_f = d[42] as f64;
    let tdps_f = d[45] as f64;
    let spi_f = d[77] as f64;
    let life_f = d[80] as f64;
    let eres_f = d[90] as f64;
    let cres_f = d[92] as f64;
    let ms_f = d[96] as f64;
    let rar_f = d[97] as f64;
    let attrs_f = d[102] as f64;
    let p_spl = d[65] as f64;
    let p_min = d[66] as f64;
    let p_mel = d[67] as f64;
    let p_prj = d[68] as f64;
    let p_ele = d[69] as f64;
    let as_v = d[50] as f64;
    let cs_v = d[51] as f64;
    let crit_tot_f = d[53] as f64;
    let spell_d = d[56] as f64;
    let ele_d = d[57] as f64;
    let min_d = d[59] as f64;
    let extra_d = d[60] as f64;
    let defl_f = d[95] as f64;
    let blk_f = d[76] as f64;
    let is_uncraft = d[5] as f64;

    [
        (pdps_f / 450.0)
            + 0.7 * (as_v / 20.0)
            + 0.6 * (crit_tot_f / 40.0)
            + 0.6 * ((p_mel + p1.plus_attack_skills) / 4.0)
            + 0.4 * p1.has_flat_phys
            + 0.4 * p1.has_pct_phys,
        (edps_f / 400.0)
            + 0.7 * (as_v / 20.0)
            + 0.5 * (ele_d / 60.0)
            + 0.5 * (crit_tot_f / 40.0)
            + 0.4 * p1.has_flat_ele,
        (tdps_f / 450.0)
            + 0.9 * (p_prj / 2.0)
            + 0.8 * (d[62] as f64)
            + 0.6 * (as_v / 18.0)
            + 0.6 * (crit_tot_f / 40.0),
        1.1 * ((p_spl + p_ele + (d[64] as f64) + p1.plus_curse_skills) / 3.0)
            + 0.8 * (cs_v / 22.0)
            + 0.7 * (spell_d / 80.0)
            + 0.7 * (extra_d / 25.0)
            + 0.5 * (crit_tot_f / 50.0),
        1.2 * (p_min / 3.0)
            + 1.0 * (spi_f / 50.0)
            + 0.7 * (min_d / 60.0)
            + 0.35 * p1.allies_mods
            + 0.4 * p1.companion_mod_count
            + 0.25 * (p1.granted_lvl / 20.0),
        1.2 * (es_f / 400.0)
            + 0.8 * (p1.inc_max_es_pct / 20.0)
            + 0.6 * br.es_ratio
            + 0.7 * (eres_f / 90.0)
            + 0.6 * (cres_f / 30.0)
            + 0.5 * (ms_f / 30.0)
            + 0.4 * p1.has_es_pct,
        1.0 * (life_f / 120.0)
            + 0.9 * (ar / 800.0)
            + 0.8 * (blk_f / 30.0)
            + 0.8 * (eres_f / 90.0)
            + 0.5 * (cres_f / 30.0)
            + 0.5 * ((d[94] as f64) / 30.0),
        0.9 * (ev / 700.0)
            + 0.9 * (defl_f / 20.0)
            + 0.8 * (life_f / 110.0)
            + 0.8 * (eres_f / 90.0)
            + 0.6 * (ms_f / 30.0)
            + 0.5 * br.ev_ratio,
        1.3 * (rar_f / 35.0)
            + 0.8 * (eres_f / 90.0)
            + 0.7 * (life_f / 110.0)
            + 0.5 * (ms_f / 30.0)
            + 0.5 * (cres_f / 25.0),
        1.3 * (attrs_f / 80.0)
            + 0.9 * ((d[101] as f64) / 25.0)
            + 0.7 * (p1.inc_attr_pct / 10.0)
            + 0.6 * (life_f / 110.0)
            + 0.6 * (eres_f / 90.0),
        (1.0 - is_uncraft)
            * (0.8 * (p1.open_aff / 3.0)
                + 0.9 * (d[8] as f64)
                + 0.7 * (d[10] as f64)
                + 0.9 * (d[27] as f64)
                + 0.6 * br.b_rank),
        (if cat == "jewel" { 1.0 } else { 0.0 })
            * (max_cluster_hits * 0.7
                + (p1.jewel_ps_eff / 15.0)
                + (crit_tot_f / 25.0)
                + (p1.inc_max_es_pct / 15.0)
                + 0.5 * raw.jewel_radius),
    ]
}

fn compute_archetype_summary<S: AsRef<str>>(
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    cat: &'static str,
    br: &BaseRatios,
) -> ArchetypeSummary {
    let max_cluster_hits = *p1.cluster_hits.iter().max().unwrap_or(&0) as f64;
    let arch_scores = compute_archetype_scores(raw, p1, cat, br, max_cluster_hits);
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
    let cluster_coherence = max_cluster_hits / (p1.exp_cnt.max(1) as f64);
    let clean_ratio =
        (p1.exp_cnt.saturating_sub(p1.n_dead_mods) as f64) / (p1.exp_cnt.max(1) as f64);

    ArchetypeSummary {
        best_arch,
        second_arch,
        lse_arch,
        max_cluster_hits,
        cluster_coherence,
        clean_ratio,
    }
}

fn fill_extra_static_base_and_craft<S: AsRef<str>>(
    dst: &mut [f32],
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    br: &BaseRatios,
) {
    let base_and_craft: [f32; 35] = [
        // Base stats & ratios (22)
        br.b_dlvl as f32,
        br.b_ar as f32,
        br.b_ev as f32,
        br.b_es as f32,
        br.b_blk as f32,
        br.b_pdps as f32,
        br.b_aps as f32,
        br.b_crit as f32,
        br.b_spi as f32,
        br.norm_sock_cap as f32,
        br.b_rank as f32,
        br.ar_ratio as f32,
        br.ev_ratio as f32,
        br.es_ratio as f32,
        br.pdps_ratio as f32,
        br.aps_ratio as f32,
        br.crit_ratio as f32,
        br.spi_ratio as f32,
        br.def_ratio_max as f32,
        br.b_ar_share as f32,
        br.b_ev_share as f32,
        br.b_es_share as f32,
        // Crafting headroom, exceptional sockets, quality, catalyst, granted_lvl, reload (13)
        (raw.ilvl - p1.req_lv) as f32,
        if br.b_rank >= 0.85 { 1.0 } else { 0.0 },
        if br.norm_sock_cap > 0 && raw.sockets > br.norm_sock_cap {
            1.0
        } else {
            0.0
        },
        if br.norm_sock_cap > 0 {
            (raw.sockets - br.norm_sock_cap).max(0) as f32
        } else {
            0.0
        },
        if p1.quality > 20.5 { 1.0 } else { 0.0 },
        if p1.quality >= 19.5 { 1.0 } else { 0.0 },
        raw.catalyst_qual as f32,
        if raw.catalyst_qual > 0.0 { 1.0 } else { 0.0 },
        p1.granted_lvl as f32,
        if p1.granted_lvl >= 18.0 { 1.0 } else { 0.0 },
        if p1.granted_lvl >= 20.0 { 1.0 } else { 0.0 },
        p1.granted_skill_names.len() as f32,
        raw.reload_time as f32,
    ];
    dst.copy_from_slice(&base_and_craft);
}

fn fill_extra_static_p1_mechanics<S: AsRef<str>>(
    dst: &mut [f32],
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    cat: &'static str,
) {
    let ev = p1.d119[72] as f64;
    let defl_f = p1.d119[95] as f64;
    let is_jewel = cat == "jewel";
    let mechanics: [f32; 30] = [
        p1.belt_charms as f32,
        if p1.belt_charms >= 2.0 { 1.0 } else { 0.0 },
        if p1.belt_charms >= 3.0 { 1.0 } else { 0.0 },
        p1.exp_mod_mag as f32,
        p1.socketed_eff as f32,
        p1.jewel_ps_eff as f32,
        raw.jewel_radius as f32,
        if raw.jewel_radius >= 2.0 { 1.0 } else { 0.0 },
        if raw.jewel_radius >= 3.0 { 1.0 } else { 0.0 },
        if is_jewel && p1.base_low.contains("ruby") {
            1.0
        } else {
            0.0
        },
        if is_jewel && p1.base_low.contains("sapphire") {
            1.0
        } else {
            0.0
        },
        if is_jewel && p1.base_low.contains("emerald") {
            1.0
        } else {
            0.0
        },
        if is_jewel && p1.base_low.contains("time-lost") {
            1.0
        } else {
            0.0
        },
        if is_jewel && p1.base_low.contains("diamond") {
            1.0
        } else {
            0.0
        },
        p1.bonded_rune_count as f32,
        if p1.bonded_rune_count > 0.0 { 1.0 } else { 0.0 },
        p1.inc_max_es_pct as f32,
        p1.inc_spirit_pct as f32,
        p1.inc_mana_pct as f32,
        p1.inc_attr_pct as f32,
        p1.plus_attack_skills as f32,
        p1.plus_curse_skills as f32,
        p1.trigger_skill_flag as f32,
        p1.companion_mod_count as f32,
        p1.magnitude_effect_sum as f32,
        p1.dual_chaos_res_flag as f32,
        raw.runic_ward as f32,
        p1.extra_affix_cap_mod as f32,
        p1.allocates_flag as f32,
        ((ev / 400.0) * (defl_f / 15.0)) as f32,
    ];
    dst.copy_from_slice(&mechanics);
}

fn fill_extra_static_slots_and_arch(
    dst: &mut [f32],
    p1: &Pass1State,
    slots: (usize, usize, f64, f64),
    arch: &ArchetypeSummary,
) {
    let (n_pref_est, n_suff_est, open_pref, open_suff) = slots;
    let d = &p1.d119;
    let is_uncraft = d[5] as f64;
    let p_spl = d[65] as f64;
    let p_min = d[66] as f64;
    let p_ele = d[69] as f64;
    let cs_v = d[51] as f64;
    let spell_d = d[56] as f64;
    let extra_d = d[60] as f64;
    let spi_f = d[77] as f64;

    let slots_and_arch: [f32; 26] = [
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
        p1.n_dead_mods as f32,
        arch.clean_ratio as f32,
        p1.thorns_flag as f32,
        p1.reduced_req_flag as f32,
        (p1.has_flat_phys * p1.has_pct_phys) as f32,
        (p1.has_flat_phys * p1.has_pct_phys * p1.has_local_as) as f32,
        (p1.has_flat_ele * p1.has_local_as * p1.has_local_crit) as f32,
        ((if (p_spl + p_ele + (d[64] as f64)) >= 2.0 {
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
        (p1.has_es_pct + p1.has_ar_pct + p1.has_ev_pct + p1.has_block_mod) as f32,
        // Archetype coherence summary + Forgemarked/Multi-Fractured (10)
        arch.best_arch as f32,
        arch.second_arch as f32,
        arch.lse_arch as f32,
        arch.max_cluster_hits as f32,
        arch.cluster_coherence as f32,
        (arch.best_arch * arch.clean_ratio) as f32,
        if p1.is_forgemarked { 1.0 } else { 0.0 },
        p1.n_forgemarked as f32,
        p1.has_multi_frac as f32,
        p1.true_orb_frac as f32,
    ];
    dst.copy_from_slice(&slots_and_arch);
}

fn build_dense_static<S: AsRef<str>>(
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    cat: &'static str,
) -> [f32; N_STATIC_V3] {
    let br = compute_base_ratios(p1, cat);
    let slots = estimate_affix_slot_headroom(p1, cat);
    let arch = compute_archetype_summary(raw, p1, cat, &br);

    let mut dense_static = [0.0f32; N_STATIC_V3];
    dense_static[..N_DENSE_V2].copy_from_slice(&p1.d119);
    fill_extra_static_base_and_craft(&mut dense_static[N_DENSE_V2..N_DENSE_V2 + 35], raw, p1, &br);
    fill_extra_static_p1_mechanics(
        &mut dense_static[N_DENSE_V2 + 35..N_DENSE_V2 + 65],
        raw,
        p1,
        cat,
    );
    fill_extra_static_slots_and_arch(&mut dense_static[N_DENSE_V2 + 65..], p1, slots, &arch);
    dense_static
}

fn build_pass2_keys<S: AsRef<str>>(raw: &V3Input<'_, S>, p1: &Pass1State) -> Pass2Keys {
    let d = &p1.d119;
    let state_code: u8 = (if d[23] > 0.5 { 1 } else { 0 })
        | (if d[24] > 0.5 { 2 } else { 0 })
        | (if d[25] > 0.5 { 4 } else { 0 })
        | (if d[27] > 0.5 { 8 } else { 0 })
        | (if d[28] > 0.5 { 16 } else { 0 })
        | (if d[26] > 0.5 { 32 } else { 0 })
        | (if p1.is_forgemarked { 64 } else { 0 });
    Pass2Keys {
        ib: ilvl_bin(raw.ilvl),
        state_code,
        oa: (p1.open_aff as usize).min(6),
        sk: raw.sockets.clamp(0, 4),
    }
}

fn emit_item_header_tokens<S: AsRef<str>>(
    raw: &V3Input<'_, S>,
    p1: &Pass1State,
    cat: &'static str,
    keys: Pass2Keys,
    seed: u32,
    toks: &mut TokenBuf,
) {
    let mut b_rar = [0u8; 24];
    let mut b_ib = [0u8; 24];
    let mut b_st = [0u8; 24];
    let mut b_oa = [0u8; 24];
    let mut b_sk = [0u8; 24];
    let mut b_jr = [0u8; 24];
    let rar_b = fmt_i64_stack(p1.rarity_code as i64, &mut b_rar);
    let ib_b = fmt_i64_stack(keys.ib as i64, &mut b_ib);
    let st_b = fmt_i64_stack(keys.state_code as i64, &mut b_st);
    let oa_b = fmt_i64_stack(keys.oa as i64, &mut b_oa);
    let sk_b = fmt_i64_stack(keys.sk, &mut b_sk);
    let cat_b = cat.as_bytes();
    let base_b = p1.base_low.as_bytes();

    if !p1.base_low.is_empty() {
        toks.push(fnv1a_32_parts(&[b"base::", base_b], seed), 1.0);
        toks.push(fnv1a_32_parts(&[b"cb::", cat_b, b"::", base_b], seed), 1.0);
    }
    toks.push(fnv1a_32_parts(&[b"cat::", cat_b], seed), 1.0);
    toks.push(
        fnv1a_32_parts(&[b"cri::", cat_b, b"::", rar_b, b"::", ib_b], seed),
        1.0,
    );
    toks.push(fnv1a_32_parts(&[b"cs::", cat_b, b"::", st_b], seed), 1.0);
    toks.push(
        fnv1a_32_parts(&[b"co::", cat_b, b"::", rar_b, b"::", oa_b], seed),
        1.0,
    );
    toks.push(fnv1a_32_parts(&[b"csock::", cat_b, b"::", sk_b], seed), 1.0);
    if !raw.catalyst_type.is_empty() {
        let ct_b = raw.catalyst_type.as_bytes();
        toks.push(fnv1a_32_parts(&[b"catq::", ct_b], seed), 1.0);
        toks.push(fnv1a_32_parts(&[b"catqc::", cat_b, b"::", ct_b], seed), 1.0);
    }
    if raw.jewel_radius > 0.0 {
        let jr_b = fmt_i64_stack(raw.jewel_radius as i32 as i64, &mut b_jr);
        toks.push(fnv1a_32_parts(&[b"jrad::", jr_b], seed), 1.0);
    }
    for gs in &p1.granted_skill_names {
        let gs_b = gs.as_bytes();
        toks.push(fnv1a_32_parts(&[b"gs::", gs_b], seed), 1.0);
        toks.push(fnv1a_32_parts(&[b"cgs::", cat_b, b"::", gs_b], seed), 1.0);
    }
}

#[inline]
fn emit_pair_synergy_tokens(pair_skels: &[&str], h_pr: u32, h_cp_cat: u32, toks: &mut TokenBuf) {
    if pair_skels.len() < 2 {
        return;
    }
    for (a_i, &sa) in pair_skels.iter().enumerate() {
        let sa_b = sa.as_bytes();
        let h_pr_a = fnv1a_32_continue(fnv1a_32_continue(h_pr, sa_b), b"|");
        let h_cp_a = fnv1a_32_continue(fnv1a_32_continue(h_cp_cat, sa_b), b"|");
        for &sb in &pair_skels[a_i + 1..] {
            let sb_b = sb.as_bytes();
            toks.push(fnv1a_32_continue(h_pr_a, sb_b), 1.0);
            toks.push(fnv1a_32_continue(h_cp_a, sb_b), 1.0);
        }
    }
}

#[inline]
fn record_mod_roll_stats(acc: &mut RollAccum, gid: usize, pct: f64, z: f64, pob_ratio: f64) {
    if gid <= 2 {
        acc.push_exp_pct(pct);
        acc.exp_z_sum += z;
        acc.exp_z_max = acc.exp_z_max.max(z);
        acc.exp_z_min = acc.exp_z_min.min(z);
        acc.exp_pob_sum += pob_ratio;
        acc.exp_pob_max = acc.exp_pob_max.max(pob_ratio);
        if pct >= 0.88 {
            acc.n_t1 += 1;
        } else if pct >= 0.70 {
            acc.n_t2 += 1;
        } else if pct >= 0.30 {
            acc.n_mid += 1;
        } else {
            acc.n_brick += 1;
        }
        if pob_ratio >= 0.85 {
            acc.n_pob_t1 += 1;
        }
        if gid == 1 {
            acc.frac_pct = acc.frac_pct.max(pct);
        }
        if gid == 2 {
            acc.desec_pct = acc.desec_pct.max(pct);
        }
    } else if gid == 3 {
        acc.imp_pct = acc.imp_pct.max(pct);
    }
}

fn emit_mod_and_pair_tokens(
    model: &Poe2M3Model,
    p1: &Pass1State,
    cat: &'static str,
    seed: u32,
    toks: &mut TokenBuf,
) -> RollAccum {
    const G_NAMES: [&[u8]; 6] = [b"exp", b"frac", b"desec", b"imp", b"ench", b"rune"];
    const TBIN_TAGS: [&[u8]; 4] = [b"::b0", b"::b1", b"::b2", b"::b3"];

    let cat_b = cat.as_bytes();
    // Pre-hash invariant prefixes for incremental FNV-1a continuation.
    let h_mp = fnv1a_32_parts(&[b"mp::"], seed);
    let h_mt = fnv1a_32_parts(&[b"mt::"], seed);
    let h_mv = fnv1a_32_parts(&[b"mv::"], seed);
    let h_cm_cat = fnv1a_32_parts(&[b"cm::", cat_b, b"::"], seed);
    let h_ct_t1_cat = fnv1a_32_parts(&[b"ct::", cat_b, b"::t1::"], seed);
    let h_ct_lo_cat = fnv1a_32_parts(&[b"ct::", cat_b, b"::lo::"], seed);
    let h_pr = fnv1a_32_parts(&[b"pr::"], seed);
    let h_cp_cat = fnv1a_32_parts(&[b"cp::", cat_b, b"::"], seed);

    let imp_pair_cat = matches!(
        cat,
        "accessory.belt" | "jewel" | "weapon.wand" | "weapon.sceptre"
    );
    // Maintain the 12 lexicographically smallest unique skeletons in sorted order on the stack.
    let mut pair_skels = [""; 12];
    let mut ps_len = 0usize;
    let mut acc = RollAccum::new();

    for m in &p1.parsed_mods {
        let (mut pct, z) = model.roll_pct_and_z(cat, &m.skel, m.num_v);
        if m.downside {
            pct = 1.0 - pct;
            acc.n_down += 1;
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
            toks.push(fnv1a_32_parts(&[b"sp::", gname, b"::", skel_b], seed), 1.0);
            if (m.gid == 1 || m.gid == 2) && tbin >= 2 {
                toks.push(
                    fnv1a_32_parts(&[b"sp::", gname, b"::hi::", skel_b], seed),
                    1.0,
                );
            }
        }
        toks.push(fnv1a_32_continue(h_mp, skel_b), 1.0);
        toks.push(
            fnv1a_32_continue(fnv1a_32_continue(h_mt, skel_b), TBIN_TAGS[tbin as usize]),
            1.0,
        );
        if m.num_v > 0.0 {
            toks.push(fnv1a_32_continue(h_mv, skel_b), pct as f32);
        }
        toks.push(fnv1a_32_continue(h_cm_cat, skel_b), 1.0);
        if tbin == 3 {
            toks.push(fnv1a_32_continue(h_ct_t1_cat, skel_b), 1.0);
        } else if tbin == 0 {
            toks.push(fnv1a_32_continue(h_ct_lo_cat, skel_b), 1.0);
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
        record_mod_roll_stats(&mut acc, m.gid, pct, z, m.pob_ratio);
    }

    emit_pair_synergy_tokens(&pair_skels[..ps_len], h_pr, h_cp_cat, toks);
    acc
}

#[derive(Default)]
struct ExpRollSummary {
    mean_p: f64,
    std_p: f64,
    max_p: f64,
    min_p: f64,
    top2_p: f64,
    top3_p: f64,
    top4_p: f64,
    mean_z: f64,
    max_z: f64,
    min_z: f64,
    pob_mean: f64,
    pob_max: f64,
    t1_ratio: f64,
    hi_ratio: f64,
    brick_ratio: f64,
    prod_top3: f64,
}

fn summarize_explicit_roll_pcts(acc: &mut RollAccum) -> ExpRollSummary {
    let n_t1 = acc.n_t1;
    let n_t2 = acc.n_t2;
    let n_brick = acc.n_brick;
    let exp_z_sum = acc.exp_z_sum;
    let exp_z_max = acc.exp_z_max;
    let exp_z_min = acc.exp_z_min;
    let exp_pob_sum = acc.exp_pob_sum;
    let exp_pob_max = acc.exp_pob_max;
    let exp_pcts = acc.exp_pcts_mut();
    if exp_pcts.is_empty() {
        return ExpRollSummary::default();
    }
    exp_pcts.sort_unstable_by(|a, b| b.total_cmp(a));
    let n_exp = exp_pcts.len() as f64;
    let mean_p = exp_pcts.iter().sum::<f64>() / n_exp;
    let var_p = exp_pcts
        .iter()
        .map(|&v| (v - mean_p) * (v - mean_p))
        .sum::<f64>()
        / n_exp;
    let k2 = exp_pcts.len().min(2);
    let k3 = exp_pcts.len().min(3);
    let k4 = exp_pcts.len().min(4);
    let prod_top3 = exp_pcts[0]
        * (if exp_pcts.len() >= 2 {
            exp_pcts[1]
        } else {
            0.5
        })
        * (if exp_pcts.len() >= 3 {
            exp_pcts[2]
        } else {
            0.5
        });

    ExpRollSummary {
        mean_p,
        std_p: var_p.sqrt(),
        max_p: exp_pcts[0],
        min_p: exp_pcts[exp_pcts.len() - 1],
        top2_p: exp_pcts[..k2].iter().sum::<f64>() / (k2 as f64),
        top3_p: exp_pcts[..k3].iter().sum::<f64>() / (k3 as f64),
        top4_p: exp_pcts[..k4].iter().sum::<f64>() / (k4 as f64),
        mean_z: exp_z_sum / n_exp,
        max_z: exp_z_max,
        min_z: exp_z_min,
        pob_mean: exp_pob_sum / n_exp,
        pob_max: exp_pob_max,
        t1_ratio: (n_t1 as f64) / n_exp,
        hi_ratio: ((n_t1 + n_t2) as f64) / n_exp,
        brick_ratio: (n_brick as f64) / n_exp,
        prod_top3,
    }
}

fn build_roll_dense(
    acc: &mut RollAccum,
    p1: &Pass1State,
    dense_static: &[f32; N_STATIC_V3],
    cat: &'static str,
    seed: u32,
    toks: &mut TokenBuf,
) -> [f32; N_ROLL_V3] {
    let s = summarize_explicit_roll_pcts(acc);
    let mut b_rar = [0u8; 24];
    let mut b_t1 = [0u8; 24];
    let rar_b = fmt_i64_stack(p1.rarity_code as i64, &mut b_rar);
    let t1_b = fmt_i64_stack(acc.n_t1.min(4) as i64, &mut b_t1);
    toks.push(
        fnv1a_32_parts(&[b"ct1::", cat.as_bytes(), b"::", rar_b, b"::", t1_b], seed),
        1.0,
    );

    let is_uncraft = p1.d119[5] as f64;
    let cluster_coh = dense_static[204] as f64;
    [
        acc.n_t1 as f32,
        acc.n_t2 as f32,
        acc.n_mid as f32,
        acc.n_brick as f32,
        acc.n_pob_t1 as f32,
        acc.n_down as f32,
        s.mean_p as f32,
        s.std_p as f32,
        s.max_p as f32,
        s.min_p as f32,
        s.top2_p as f32,
        s.top3_p as f32,
        s.top4_p as f32,
        s.mean_z as f32,
        s.max_z as f32,
        s.min_z as f32,
        s.pob_mean as f32,
        s.pob_max as f32,
        s.t1_ratio as f32,
        s.hi_ratio as f32,
        s.brick_ratio as f32,
        s.prod_top3 as f32,
        acc.frac_pct as f32,
        acc.desec_pct as f32,
        acc.imp_pct as f32,
        (p1.open_aff * (acc.n_t1 as f64) * (1.0 - is_uncraft)) as f32,
        (p1.open_aff * s.top2_p * p1.ilvl_ge81 * (1.0 - is_uncraft)) as f32,
        ((if acc.frac_pct >= 0.85 { 1.0 } else { 0.0 }) * p1.ilvl_ge81) as f32,
        (acc.frac_pct * (1.0 - is_uncraft) * p1.ilvl_ge81) as f32,
        if acc.n_t1 >= 2 && acc.n_brick == 0 {
            1.0
        } else {
            0.0
        },
        if acc.n_t1 >= 3 { 1.0 } else { 0.0 },
        (((acc.n_t1 + acc.n_t2) as f64) * cluster_coh) as f32,
    ]
}

fn build_te_hashes(
    cat: &'static str,
    p1: &Pass1State,
    keys: Pass2Keys,
    n_t1: usize,
    seed: u32,
) -> [Option<u32>; 7] {
    let mut b_rar = [0u8; 24];
    let mut b_ib = [0u8; 24];
    let mut b_st = [0u8; 24];
    let mut b_oa = [0u8; 24];
    let mut b_t1b = [0u8; 24];
    let rar_b = fmt_i64_stack(p1.rarity_code as i64, &mut b_rar);
    let ib_b = fmt_i64_stack(keys.ib as i64, &mut b_ib);
    let st_b = fmt_i64_stack(keys.state_code as i64, &mut b_st);
    let oa_b = fmt_i64_stack(keys.oa as i64, &mut b_oa);
    let t1b_b = fmt_i64_stack(n_t1.min(3) as i64, &mut b_t1b);
    let cat_b = cat.as_bytes();
    let base_b = p1.base_low.as_bytes();

    [
        Some(fnv1a_32_parts(&[b"te_cat::", cat_b], seed)),
        if p1.base_low.is_empty() {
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
        if p1.base_low.is_empty() {
            None
        } else {
            Some(fnv1a_32_parts(&[b"te_bi::", base_b, b"::", ib_b], seed))
        },
    ]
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
    let p1 = extract_pass1(model, raw, cat_id, cat);
    let dense_static = build_dense_static(raw, &p1, cat);
    let keys = build_pass2_keys(raw, &p1);

    let mut toks = TokenBuf::new();
    emit_item_header_tokens(raw, &p1, cat, keys, seed, &mut toks);
    let mut roll_acc = emit_mod_and_pair_tokens(model, &p1, cat, seed, &mut toks);
    let roll_dense = build_roll_dense(&mut roll_acc, &p1, &dense_static, cat, seed, &mut toks);
    let te_hashes = build_te_hashes(cat, &p1, keys, roll_acc.n_t1, seed);

    Some(model.predict(
        &dense_static,
        &roll_dense,
        toks.as_slice(),
        &te_hashes,
        mode,
    ))
}
