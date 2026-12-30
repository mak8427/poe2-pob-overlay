//! Zero-copy 100% safe Rust `POE2M6` binary section parser (`ModSetTransformer`, Stage-1
//! `POE2M5`-compatible models, Stage-2 Direct/Residual GBDTs, and 6-regime gate combiner).

use std::sync::OnceLock;

use super::format::{BoosterKind, OrdCbSub, align4_checked, read_f32, read_u16, read_u32};
use super::v5_blocks::{TabMV5AutoMoE, TabMV5HlCoral, V5CqrConfig, V5ModelKind};
use super::v5_format::{
    parse_gbdt_booster_at, parse_ord_catboost_inner, parse_ple_block, parse_v5_cqr_and_vocab,
    parse_v5_tabm_automoe, parse_v5_tabm_hl_coral,
};
use super::v6_transformer::{
    MAX_TR_CAT_DIM, MAX_TR_D_FF, MAX_TR_D_MODEL, MAX_TR_D_TAB, MAX_TR_FUSE_IN, MAX_TR_HEADS,
    MAX_TR_LAYERS, MAX_TR_MOD_EMB, MAX_TR_MOD_IN, ModSetTransformerOff, TransformerBlockOff,
    V6_N_REGIMES, V6_N_TAILS,
};
use super::{
    KIND_MOD_TRANSFORMER_V6, KIND_ORD_CATBOOST, KIND_TABM_V5_AUTOMOE, KIND_TABM_V5_HL_CORAL,
    MAX_V4_BINS, MAX_V4_GRID, N_GBDT_V5, N_GBDT_V6,
};

pub(super) const MAX_V6_S2: usize = 32;
pub(super) const MAX_V6_CAND: usize = 4 + MAX_V6_S2;

#[derive(Debug)]
pub(super) enum V6S1Model {
    TabMHlCoral(TabMV5HlCoral),
    TabMAutoMoE(TabMV5AutoMoE),
    OrdCatBoost {
        depth: usize,
        thresh_off: usize,
        subs: Vec<OrdCbSub>,
        splits_ok: OnceLock<bool>,
    },
    ModTransformer(ModSetTransformerOff),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct V6S2Model {
    pub(super) flags: u8,
    pub(super) booster: BoosterKind,
}

pub(super) struct V6Backend {
    pub(super) grid_lo: f32,
    pub(super) grid_hi: f32,
    pub(super) grid: Vec<f32>,
    pub(super) raw_w: Vec<f32>,
    pub(super) raw_temp: Vec<f32>,
    pub(super) nat_w: Vec<f32>,
    pub(super) nat_temp: Vec<f32>,
    pub(super) cqr: V5CqrConfig,
    pub(super) mod_vocab_off: usize,
    pub(super) mod_vocab_count: usize,
    pub(super) s1_models: Vec<V6S1Model>,
    pub(super) tr_a: usize,
    pub(super) tr_b: Option<usize>,
    pub(super) tabm_moe_idx: usize,
    pub(super) tabm_hl_idx: usize,
    pub(super) n_reg: usize,
    pub(super) n_cand: usize,
    pub(super) gate_w: Vec<f32>,
    pub(super) gate_b: Vec<f32>,
    pub(super) s2_models: Vec<V6S2Model>,
}

#[inline]
fn take_f16_mat(off: &mut usize, end: usize, rows: usize, cols: usize) -> Option<usize> {
    let start = *off;
    let bytes = rows.checked_mul(cols)?.checked_mul(2)?;
    *off = align4_checked(off.checked_add(bytes)?)?;
    (*off <= end).then_some(start)
}

#[inline]
fn take_f32_arr(off: &mut usize, end: usize, count: usize) -> Option<usize> {
    let start = *off;
    let bytes = count.checked_mul(4)?;
    *off = off.checked_add(bytes)?;
    (*off <= end).then_some(start)
}

fn parse_transformer_blocks(
    off: &mut usize,
    end: usize,
    n_layers: usize,
    d_model: usize,
    d_ff: usize,
) -> Option<Vec<TransformerBlockOff>> {
    let mut blocks = Vec::with_capacity(n_layers);
    for _ in 0..n_layers {
        let ln1_w = take_f32_arr(off, end, d_model)?;
        let ln1_b = take_f32_arr(off, end, d_model)?;
        let qkv_w = take_f16_mat(off, end, 3 * d_model, d_model)?;
        let qkv_b = take_f32_arr(off, end, 3 * d_model)?;
        let proj_w = take_f16_mat(off, end, d_model, d_model)?;
        let proj_b = take_f32_arr(off, end, d_model)?;
        let ln2_w = take_f32_arr(off, end, d_model)?;
        let ln2_b = take_f32_arr(off, end, d_model)?;
        let ff1_w = take_f16_mat(off, end, d_ff, d_model)?;
        let ff1_b = take_f32_arr(off, end, d_ff)?;
        let ff2_w = take_f16_mat(off, end, d_model, d_ff)?;
        let ff2_b = take_f32_arr(off, end, d_model)?;
        blocks.push(TransformerBlockOff {
            ln1_w,
            ln1_b,
            qkv_w,
            qkv_b,
            proj_w,
            proj_b,
            ln2_w,
            ln2_b,
            ff1_w,
            ff1_b,
            ff2_w,
            ff2_b,
        });
    }
    Some(blocks)
}

struct ModTrHeader {
    d_num: usize,
    n_cats: usize,
    cat_dim: usize,
    mod_vocab: usize,
    mod_emb_dim: usize,
    d_model: usize,
    n_heads: usize,
    n_layers: usize,
    d_ff: usize,
    n_hl: usize,
}

fn parse_mod_tr_header(blob: &[u8], off: &mut usize, end: usize) -> Option<ModTrHeader> {
    if *off + 24 > end {
        return None;
    }
    let d_num = read_u16(blob, *off) as usize;
    let n_cats = read_u16(blob, *off + 2) as usize;
    let cat_dim = read_u16(blob, *off + 4) as usize;
    let mod_vocab = read_u16(blob, *off + 6) as usize;
    let mod_emb_dim = read_u16(blob, *off + 8) as usize;
    let d_model = read_u16(blob, *off + 10) as usize;
    let n_heads = read_u16(blob, *off + 12) as usize;
    let n_layers = read_u16(blob, *off + 14) as usize;
    let d_ff = read_u16(blob, *off + 16) as usize;
    let n_hl = read_u16(blob, *off + 18) as usize;
    let n_regimes = read_u16(blob, *off + 20) as usize;
    let n_tails = read_u16(blob, *off + 22) as usize;
    *off += 24;
    if d_num != N_GBDT_V5 - 1
        || n_cats == 0
        || cat_dim == 0
        || cat_dim > MAX_TR_CAT_DIM
        || mod_vocab == 0
        || mod_emb_dim == 0
        || mod_emb_dim > MAX_TR_MOD_EMB
        || d_model == 0
        || d_model > MAX_TR_D_MODEL
        || n_heads == 0
        || n_heads > MAX_TR_HEADS
        || !d_model.is_multiple_of(n_heads)
        || n_layers == 0
        || n_layers > MAX_TR_LAYERS
        || d_ff == 0
        || d_ff > MAX_TR_D_FF
        || n_hl == 0
        || n_hl > MAX_V4_BINS
        || n_regimes != V6_N_REGIMES
        || n_tails != V6_N_TAILS
        || mod_emb_dim + 6 + cat_dim > MAX_TR_MOD_IN
        || 256 + 3 * d_model > MAX_TR_FUSE_IN
    {
        return None;
    }
    Some(ModTrHeader {
        d_num,
        n_cats,
        cat_dim,
        mod_vocab,
        mod_emb_dim,
        d_model,
        n_heads,
        n_layers,
        d_ff,
        n_hl,
    })
}

fn parse_mod_transformer_v6(blob: &[u8], start: usize, end: usize) -> Option<ModSetTransformerOff> {
    let mut off = start;
    let h = parse_mod_tr_header(blob, &mut off, end)?;
    let mu_off = take_f32_arr(&mut off, end, h.d_num)?;
    let inv_sd_off = take_f32_arr(&mut off, end, h.d_num)?;
    let edges_off = take_f32_arr(&mut off, end, h.n_hl + 1)?;
    let mut prev_e = f32::NEG_INFINITY;
    for j in 0..=h.n_hl {
        let e = read_f32(blob, edges_off + j * 4);
        if !e.is_finite() || e < prev_e {
            return None;
        }
        prev_e = e;
    }
    let (ple, ple_out) = parse_ple_block(blob, &mut off, end, h.d_num)?;
    let d_tab = h.d_num + h.cat_dim + ple_out;
    if d_tab > MAX_TR_D_TAB {
        return None;
    }
    let cat_emb_off = take_f16_mat(&mut off, end, h.n_cats, h.cat_dim)?;
    let te0_w = take_f16_mat(&mut off, end, 256, d_tab)?;
    let te0_b = take_f32_arr(&mut off, end, 256)?;
    let te1_w = take_f32_arr(&mut off, end, 256)?;
    let te1_b = take_f32_arr(&mut off, end, 256)?;
    let te4_w = take_f16_mat(&mut off, end, 256, 256)?;
    let te4_b = take_f32_arr(&mut off, end, 256)?;
    let te5_w = take_f32_arr(&mut off, end, 256)?;
    let te5_b = take_f32_arr(&mut off, end, 256)?;
    let cls_w = take_f16_mat(&mut off, end, h.d_model, 256)?;
    let cls_b = take_f32_arr(&mut off, end, h.d_model)?;
    let mod_emb_off = take_f16_mat(&mut off, end, h.mod_vocab, h.mod_emb_dim)?;
    let d_mod_in = h.mod_emb_dim + 6 + h.cat_dim;
    let mp0_w = take_f16_mat(&mut off, end, h.d_model, d_mod_in)?;
    let mp0_b = take_f32_arr(&mut off, end, h.d_model)?;
    let mp1_w = take_f32_arr(&mut off, end, h.d_model)?;
    let mp1_b = take_f32_arr(&mut off, end, h.d_model)?;
    let blocks = parse_transformer_blocks(&mut off, end, h.n_layers, h.d_model, h.d_ff)?;
    let tr_ln_w = take_f32_arr(&mut off, end, h.d_model)?;
    let tr_ln_b = take_f32_arr(&mut off, end, h.d_model)?;
    let d_fuse = 256 + 3 * h.d_model;
    let fu0_w = take_f16_mat(&mut off, end, 256, d_fuse)?;
    let fu0_b = take_f32_arr(&mut off, end, 256)?;
    let fu1_w = take_f32_arr(&mut off, end, 256)?;
    let fu1_b = take_f32_arr(&mut off, end, 256)?;
    let fu4_w = take_f16_mat(&mut off, end, 192, 256)?;
    let fu4_b = take_f32_arr(&mut off, end, 192)?;
    let fu5_w = take_f32_arr(&mut off, end, 192)?;
    let fu5_b = take_f32_arr(&mut off, end, 192)?;
    let hl_w = take_f32_arr(&mut off, end, h.n_hl * 192)?;
    let hl_b = take_f32_arr(&mut off, end, h.n_hl)?;
    let l1_w = take_f32_arr(&mut off, end, 192)?;
    let l1_b = take_f32_arr(&mut off, end, 1)?;
    let reg_w = take_f32_arr(&mut off, end, V6_N_REGIMES * 192)?;
    let reg_b = take_f32_arr(&mut off, end, V6_N_REGIMES)?;
    let tail_w = take_f32_arr(&mut off, end, V6_N_TAILS * 192)?;
    let tail_b = take_f32_arr(&mut off, end, V6_N_TAILS)?;
    off = align4_checked(off)?;
    if off != end {
        return None;
    }
    Some(ModSetTransformerOff {
        d_num: h.d_num,
        n_cats: h.n_cats,
        cat_dim: h.cat_dim,
        mod_vocab: h.mod_vocab,
        mod_emb_dim: h.mod_emb_dim,
        d_model: h.d_model,
        n_heads: h.n_heads,
        d_ff: h.d_ff,
        n_hl: h.n_hl,
        d_tab,
        mu_off,
        inv_sd_off,
        edges_off,
        ple,
        cat_emb_off,
        te0_w,
        te0_b,
        te1_w,
        te1_b,
        te4_w,
        te4_b,
        te5_w,
        te5_b,
        cls_w,
        cls_b,
        mod_emb_off,
        mp0_w,
        mp0_b,
        mp1_w,
        mp1_b,
        blocks,
        tr_ln_w,
        tr_ln_b,
        fu0_w,
        fu0_b,
        fu1_w,
        fu1_b,
        fu4_w,
        fu4_b,
        fu5_w,
        fu5_b,
        hl_w,
        hl_b,
        l1_w,
        l1_b,
        reg_w,
        reg_b,
        tail_w,
        tail_b,
    })
}

fn parse_v6_s1_models(
    blob: &[u8],
    off: &mut usize,
    total_bytes: usize,
    n_s1: usize,
) -> Option<Vec<V6S1Model>> {
    let mut models = Vec::with_capacity(n_s1);
    for _ in 0..n_s1 {
        if *off + 8 > total_bytes {
            return None;
        }
        let kind = blob[*off];
        let blen = read_u32(blob, *off + 4) as usize;
        *off += 8;
        let end_off = off.checked_add(blen)?;
        if end_off > total_bytes {
            return None;
        }
        let model = match kind {
            KIND_TABM_V5_HL_CORAL => match parse_v5_tabm_hl_coral(blob, *off, end_off)? {
                V5ModelKind::TabMHlCoral(m) => V6S1Model::TabMHlCoral(m),
                _ => return None,
            },
            KIND_TABM_V5_AUTOMOE => match parse_v5_tabm_automoe(blob, *off, end_off)? {
                V5ModelKind::TabMAutoMoE(m) => V6S1Model::TabMAutoMoE(m),
                _ => return None,
            },
            KIND_ORD_CATBOOST => {
                let (depth, thresh_off, subs, splits_ok) =
                    parse_ord_catboost_inner(blob, *off, end_off, N_GBDT_V5)?;
                V6S1Model::OrdCatBoost {
                    depth,
                    thresh_off,
                    subs,
                    splits_ok,
                }
            }
            KIND_MOD_TRANSFORMER_V6 => {
                V6S1Model::ModTransformer(parse_mod_transformer_v6(blob, *off, end_off)?)
            }
            _ => return None,
        };
        *off = end_off;
        models.push(model);
    }
    *off = align4_checked(*off)?;
    (*off <= total_bytes).then_some(models)
}

fn parse_v6_s2_booster(blob: &[u8], start: usize, end: usize) -> Option<BoosterKind> {
    let mut off = start;
    let booster = parse_gbdt_booster_at(blob, &mut off, end, N_GBDT_V6, true)?;
    (off == end).then_some(booster)
}

struct V6Stage2Suffix {
    tr_a: usize,
    tr_b: Option<usize>,
    tabm_moe_idx: usize,
    tabm_hl_idx: usize,
    n_reg: usize,
    n_cand: usize,
    gate_w: Vec<f32>,
    gate_b: Vec<f32>,
    s2_models: Vec<V6S2Model>,
}

fn parse_v6_stage2_suffix(
    blob: &[u8],
    off: &mut usize,
    total_bytes: usize,
    s1_models: &[V6S1Model],
) -> Option<V6Stage2Suffix> {
    if *off + 12 > total_bytes {
        return None;
    }
    let tr_a = read_u16(blob, *off) as usize;
    let tr_b_raw = read_u16(blob, *off + 2);
    let tabm_moe_idx = read_u16(blob, *off + 4) as usize;
    let tabm_hl_idx = read_u16(blob, *off + 6) as usize;
    let n_reg = read_u16(blob, *off + 8) as usize;
    let n_cand = read_u16(blob, *off + 10) as usize;
    *off += 12;

    let n_s1 = s1_models.len();
    let tr_b = if tr_b_raw == 0xFFFF {
        None
    } else {
        Some(tr_b_raw as usize)
    };
    if tr_a >= n_s1
        || !matches!(s1_models[tr_a], V6S1Model::ModTransformer(_))
        || tr_b.is_some_and(|b| b >= n_s1 || !matches!(s1_models[b], V6S1Model::ModTransformer(_)))
        || tabm_moe_idx >= n_s1
        || tabm_hl_idx >= n_s1
        || n_reg != V6_N_REGIMES
        || !(4..=MAX_V6_CAND).contains(&n_cand)
    {
        return None;
    }
    let gw_cnt = n_reg.checked_mul(n_cand)?;
    if off
        .checked_add(gw_cnt.checked_mul(4)?)?
        .checked_add(n_reg * 4)?
        .checked_add(8)?
        > total_bytes
    {
        return None;
    }
    let mut gate_w = Vec::with_capacity(gw_cnt);
    for _ in 0..gw_cnt {
        let v = read_f32(blob, *off);
        if !v.is_finite() {
            return None;
        }
        gate_w.push(v);
        *off += 4;
    }
    let mut gate_b = Vec::with_capacity(n_reg);
    for _ in 0..n_reg {
        let v = read_f32(blob, *off);
        if !v.is_finite() {
            return None;
        }
        gate_b.push(v);
        *off += 4;
    }
    let n_s2 = read_u16(blob, *off) as usize;
    let n_s2_feats = read_u16(blob, *off + 2) as usize;
    *off += 8;
    if n_s2 > MAX_V6_S2 || n_s2_feats != N_GBDT_V6 || n_cand != 4 + n_s2 {
        return None;
    }
    let mut s2_models = Vec::with_capacity(n_s2);
    for _ in 0..n_s2 {
        if *off + 8 > total_bytes {
            return None;
        }
        let flags = blob[*off];
        let plen = read_u32(blob, *off + 4) as usize;
        *off += 8;
        let b_end = off.checked_add(plen)?;
        if b_end > total_bytes {
            return None;
        }
        let booster = parse_v6_s2_booster(blob, *off, b_end)?;
        *off = align4_checked(b_end)?;
        s2_models.push(V6S2Model { flags, booster });
    }
    if *off != total_bytes {
        return None;
    }
    Some(V6Stage2Suffix {
        tr_a,
        tr_b,
        tabm_moe_idx,
        tabm_hl_idx,
        n_reg,
        n_cand,
        gate_w,
        gate_b,
        s2_models,
    })
}

pub(super) fn parse_v6_backend(
    blob: &[u8],
    start: usize,
    total_bytes: usize,
    n_s1: usize,
    g50: f32,
    g80: f32,
) -> Option<V6Backend> {
    let mut off = start;
    if off + 12 > total_bytes {
        return None;
    }
    let n_grid = read_u16(blob, off) as usize;
    let m_hdr = read_u16(blob, off + 2) as usize;
    let grid_lo = read_f32(blob, off + 4);
    let grid_hi = read_f32(blob, off + 8);
    off += 12;
    if m_hdr != n_s1
        || !(2..=MAX_V4_GRID).contains(&n_grid)
        || !grid_lo.is_finite()
        || !grid_hi.is_finite()
        || grid_hi <= grid_lo
        || off.checked_add(n_s1.checked_mul(16)?)? > total_bytes
    {
        return None;
    }
    let mut read_vec = |n: usize| -> Vec<f32> {
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(read_f32(blob, off));
            off += 4;
        }
        v
    };
    let raw_w = read_vec(n_s1);
    let raw_temp = read_vec(n_s1);
    let nat_w = read_vec(n_s1);
    let nat_temp = read_vec(n_s1);
    let w_ok = |ws: &[f32]| {
        ws.iter().all(|&w| w.is_finite() && w >= 0.0) && ws.iter().copied().sum::<f32>() > 1e-6
    };
    let t_ok = |ts: &[f32]| ts.iter().all(|&t| t.is_finite() && t > 0.0);
    if !w_ok(&raw_w) || !w_ok(&nat_w) || !t_ok(&raw_temp) || !t_ok(&nat_temp) {
        return None;
    }
    let (cqr, mod_vocab_off, mod_vocab_count) =
        parse_v5_cqr_and_vocab(blob, &mut off, total_bytes, g50, g80)?;
    let mut grid = Vec::with_capacity(n_grid);
    let span = (grid_hi as f64) - (grid_lo as f64);
    let denom = (n_grid - 1) as f64;
    for i in 0..n_grid {
        grid.push(((grid_lo as f64) + span * (i as f64) / denom) as f32);
    }
    let s1_models = parse_v6_s1_models(blob, &mut off, total_bytes, n_s1)?;
    let s2 = parse_v6_stage2_suffix(blob, &mut off, total_bytes, &s1_models)?;
    Some(V6Backend {
        grid_lo,
        grid_hi,
        grid,
        raw_w,
        raw_temp,
        nat_w,
        nat_temp,
        cqr,
        mod_vocab_off,
        mod_vocab_count,
        s1_models,
        tr_a: s2.tr_a,
        tr_b: s2.tr_b,
        tabm_moe_idx: s2.tabm_moe_idx,
        tabm_hl_idx: s2.tabm_hl_idx,
        n_reg: s2.n_reg,
        n_cand: s2.n_cand,
        gate_w: s2.gate_w,
        gate_b: s2.gate_b,
        s2_models: s2.s2_models,
    })
}
