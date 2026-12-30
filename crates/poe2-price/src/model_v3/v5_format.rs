//! Zero-copy `POE2M5` binary section & model payload parser (PLE, DeepSets, TabM-V5, Ord-CatBoost).

use std::sync::OnceLock;

use super::format::{
    BoosterKind, OrdCbSub, align4_checked, parse_be_layer_off, parse_tabm_trunk_off, read_f32,
    read_u16, read_u32, validate_and_classify_standard_trees, validate_oblivious_splits,
};
use super::v5_blocks::{
    DeepSetsOff, MAX_DS_EMB, MAX_DS_H, MAX_DS_OUT, MAX_PLE_BINS, MAX_PLE_DOUT, MAX_PLE_FEATS,
    MAX_PLE_OUT, PleBlockOff, TabMV5AutoMoE, TabMV5HlCoral, V5Backend, V5CqrConfig, V5ModelKind,
};
use super::{
    KIND_ORD_CATBOOST, KIND_TABM_V5_AUTOMOE, KIND_TABM_V5_HL_CORAL, MAX_V4_BINS, MAX_V4_EXP,
    MAX_V4_GRID, MAX_V4_H, MAX_V4_THRESH, N_GBDT_V5,
};

/// Parses a StandardTree (`kind == 0`) or Oblivious (`kind == 1`) GBDT booster starting at `*off`
/// (pointing at the 24-byte booster header) and validates all split feature indices `< n_feats`.
pub(super) fn parse_gbdt_booster_at(
    blob: &[u8],
    off: &mut usize,
    end: usize,
    n_feats: usize,
    validate_always: bool,
) -> Option<BoosterKind> {
    if *off + 24 > end {
        return None;
    }
    let kind = blob[*off];
    let f_hdr = read_f32(blob, *off + 4);
    let a0 = read_u32(blob, *off + 8) as usize;
    let a1 = read_u32(blob, *off + 12) as usize;
    let a2 = read_u32(blob, *off + 16);
    let a3 = read_u32(blob, *off + 20) as usize;
    *off += 24;
    match kind {
        0 => {
            let (n_trees, n_splits, n_leaves, n_bitmasks) = (a0, a1, a2 as usize, a3);
            if !f_hdr.is_finite() {
                return None;
            }
            let meta_off = *off;
            *off = off.checked_add(n_trees.checked_mul(12)?)?;
            let splits_off = *off;
            *off = off.checked_add(n_splits.checked_mul(16)?)?;
            let leaves_off = *off;
            *off = off.checked_add(n_leaves.checked_mul(4)?)?;
            let bitmasks_off = *off;
            *off = off.checked_add(n_bitmasks.checked_mul(4)?)?;
            if *off > end {
                return None;
            }
            if validate_always || cfg!(any(debug_assertions, test)) {
                validate_and_classify_standard_trees(
                    blob, n_trees, n_splits, n_leaves, n_bitmasks, meta_off, splits_off, n_feats,
                )?;
            }
            Some(BoosterKind::Standard {
                init_score: f_hdr,
                n_trees,
                meta_off,
                splits_off,
                leaves_off,
                bitmasks_off,
            })
        }
        1 => {
            let (n_trees, depth, scale, total_leaves) = (a0, a1, f32::from_bits(a2), a3);
            if !f_hdr.is_finite()
                || !scale.is_finite()
                || depth > 16
                || total_leaves != n_trees.checked_mul(1usize << depth)?
            {
                return None;
            }
            let splits_off = *off;
            *off = off.checked_add(n_trees.checked_mul(depth)?.checked_mul(8)?)?;
            let leaves_off = *off;
            *off = off.checked_add(total_leaves.checked_mul(4)?)?;
            if *off > end {
                return None;
            }
            if validate_always || cfg!(any(debug_assertions, test)) {
                validate_oblivious_splits(blob, n_trees, depth, splits_off, n_feats)?;
            }
            Some(BoosterKind::Oblivious {
                bias: f_hdr,
                scale,
                n_trees,
                depth,
                splits_off,
                leaves_off,
            })
        }
        _ => None,
    }
}

pub(super) fn parse_ord_catboost_inner(
    blob: &[u8],
    start: usize,
    end_off: usize,
    n_feats: usize,
) -> Option<(usize, usize, Vec<OrdCbSub>, OnceLock<bool>)> {
    let mut off = start;
    if off + 4 > end_off {
        return None;
    }
    let n_th = read_u16(blob, off) as usize;
    let depth = read_u16(blob, off + 2) as usize;
    off += 4;
    if n_th == 0 || n_th > MAX_V4_THRESH || depth == 0 || depth > 12 {
        return None;
    }
    let thresh_off = off;
    off = off.checked_add(n_th.checked_mul(4)?)?;
    if off > end_off {
        return None;
    }
    for j in 0..n_th {
        if !read_f32(blob, thresh_off + j * 4).is_finite() {
            return None;
        }
    }
    let mut subs = Vec::with_capacity(n_th);
    let leaf_stride = 1usize << depth;
    for _ in 0..n_th {
        if off + 12 > end_off {
            return None;
        }
        let bias = read_f32(blob, off);
        let scale = read_f32(blob, off + 4);
        let n_trees = read_u32(blob, off + 8) as usize;
        off += 12;
        if !bias.is_finite() || !scale.is_finite() {
            return None;
        }
        let splits_off = off;
        off = off.checked_add(n_trees.checked_mul(depth)?.checked_mul(8)?)?;
        let leaves_off = off;
        off = align4_checked(off.checked_add(n_trees.checked_mul(leaf_stride)?.checked_mul(2)?)?)?;
        if off > end_off {
            return None;
        }
        #[cfg(any(debug_assertions, test))]
        validate_oblivious_splits(blob, n_trees, depth, splits_off, n_feats)?;
        #[cfg(not(any(debug_assertions, test)))]
        let _ = n_feats;
        subs.push(OrdCbSub {
            bias,
            scale,
            n_trees,
            splits_off,
            leaves_off,
        });
    }
    off = align4_checked(off)?;
    if off != end_off {
        return None;
    }
    let splits_ok = OnceLock::new();
    #[cfg(any(debug_assertions, test))]
    let _ = splits_ok.set(true);
    Some((depth, thresh_off, subs, splits_ok))
}

pub(super) fn parse_ple_block(
    blob: &[u8],
    off: &mut usize,
    end_off: usize,
    d_num: usize,
) -> Option<(PleBlockOff, usize)> {
    if *off + 8 > end_off {
        return None;
    }
    let n_f = read_u16(blob, *off) as usize;
    let n_bins = read_u16(blob, *off + 2) as usize;
    let d_out = read_u16(blob, *off + 4) as usize;
    *off += 8;
    if n_f == 0
        || n_f > MAX_PLE_FEATS
        || n_bins == 0
        || n_bins > MAX_PLE_BINS
        || d_out == 0
        || d_out > MAX_PLE_DOUT
        || n_f.checked_mul(d_out)? > MAX_PLE_OUT
    {
        return None;
    }
    let cols_off = *off;
    let cols_end = off.checked_add(n_f.checked_mul(2)?)?;
    if cols_end > end_off {
        return None;
    }
    for j in 0..n_f {
        if (read_u16(blob, cols_off + j * 2) as usize) >= d_num {
            return None;
        }
    }
    *off = align4_checked(cols_end)?;
    let knots_off = *off;
    *off = off.checked_add(n_f.checked_mul(n_bins + 1)?.checked_mul(4)?)?;
    let w_off = *off;
    *off = off.checked_add(
        n_f.checked_mul(d_out)?
            .checked_mul(n_bins)?
            .checked_mul(4)?,
    )?;
    let b_off = *off;
    *off = off.checked_add(n_f.checked_mul(d_out)?.checked_mul(4)?)?;
    if *off > end_off {
        return None;
    }
    Some((
        PleBlockOff {
            n_f,
            n_bins,
            d_out,
            cols_off,
            knots_off,
            w_off,
            b_off,
        },
        n_f * d_out,
    ))
}

fn parse_deepsets_block(
    blob: &[u8],
    off: &mut usize,
    end_off: usize,
) -> Option<(DeepSetsOff, usize)> {
    if *off + 12 > end_off {
        return None;
    }
    let vocab_sz = read_u16(blob, *off) as usize;
    let emb_dim = read_u16(blob, *off + 2) as usize;
    let f_dim = read_u16(blob, *off + 4) as usize;
    let h_dim = read_u16(blob, *off + 6) as usize;
    let out_dim = read_u16(blob, *off + 8) as usize;
    *off += 12;
    let out_total = out_dim.checked_mul(3)?;
    if vocab_sz == 0
        || emb_dim == 0
        || emb_dim > MAX_DS_EMB
        || f_dim != 6
        || h_dim == 0
        || h_dim > MAX_DS_H
        || out_dim == 0
        || out_total > MAX_DS_OUT
    {
        return None;
    }
    let emb_off = *off;
    *off = align4_checked(off.checked_add(vocab_sz.checked_mul(emb_dim)?.checked_mul(2)?)?)?;
    let fc1_w_off = *off;
    *off = off.checked_add(h_dim.checked_mul(emb_dim + f_dim)?.checked_mul(4)?)?;
    let fc1_b_off = *off;
    *off = off.checked_add(h_dim.checked_mul(4)?)?;
    let fc2_w_off = *off;
    *off = off.checked_add(out_dim.checked_mul(h_dim)?.checked_mul(4)?)?;
    let fc2_b_off = *off;
    *off = off.checked_add(out_dim.checked_mul(4)?)?;
    let ln_w_off = *off;
    *off = off.checked_add(out_total.checked_mul(4)?)?;
    let ln_b_off = *off;
    *off = off.checked_add(out_total.checked_mul(4)?)?;
    if *off > end_off {
        return None;
    }
    Some((
        DeepSetsOff {
            vocab_sz,
            emb_dim,
            f_dim,
            h_dim,
            out_dim,
            emb_off,
            fc1_w_off,
            fc1_b_off,
            fc2_w_off,
            fc2_b_off,
            ln_w_off,
            ln_b_off,
        },
        out_total,
    ))
}

fn parse_optional_v5_blocks(
    blob: &[u8],
    off: &mut usize,
    end_off: usize,
    d_num: usize,
    flags: u16,
) -> Option<(Option<PleBlockOff>, Option<DeepSetsOff>, usize)> {
    let mut extra_d = 0usize;
    let ple = if (flags & 1) != 0 {
        let (blk, d) = parse_ple_block(blob, off, end_off, d_num)?;
        extra_d += d;
        Some(blk)
    } else {
        None
    };
    let deepsets = if (flags & 2) != 0 {
        let (blk, d) = parse_deepsets_block(blob, off, end_off)?;
        extra_d += d;
        Some(blk)
    } else {
        None
    };
    Some((ple, deepsets, extra_d))
}

pub(super) fn parse_v5_tabm_hl_coral(
    blob: &[u8],
    start: usize,
    end_off: usize,
) -> Option<V5ModelKind> {
    let mut off = start;
    if off + 24 > end_off {
        return None;
    }
    let d_num = read_u16(blob, off) as usize;
    let k_ens = read_u16(blob, off + 2) as usize;
    let n_cats = read_u16(blob, off + 4) as usize;
    let cat_dim = read_u16(blob, off + 6) as usize;
    let h1 = read_u16(blob, off + 8) as usize;
    let h2 = read_u16(blob, off + 10) as usize;
    let hl_weight = read_f32(blob, off + 12);
    let n_hl = read_u16(blob, off + 16) as usize;
    let n_coral = read_u16(blob, off + 18) as usize;
    let flags = read_u16(blob, off + 20);
    off += 24;
    if d_num != N_GBDT_V5 - 1
        || k_ens == 0
        || k_ens > 8
        || n_cats == 0
        || h1 == 0
        || h1 > MAX_V4_H
        || h2 == 0
        || h2 > MAX_V4_H
        || n_hl == 0
        || n_hl > MAX_V4_BINS
        || n_coral == 0
        || n_coral > MAX_V4_THRESH
        || !hl_weight.is_finite()
        || !(0.0..=1.0).contains(&hl_weight)
    {
        return None;
    }
    let mu_off = off;
    off = off.checked_add(d_num.checked_mul(4)?)?;
    let inv_sd_off = off;
    off = off.checked_add(d_num.checked_mul(4)?)?;
    let edges_off = off;
    off = off.checked_add((n_hl + 1).checked_mul(4)?)?;
    let coral_thresh_off = off;
    off = off.checked_add(n_coral.checked_mul(4)?)?;
    if off > end_off {
        return None;
    }
    let mut prev_e = f32::NEG_INFINITY;
    for j in 0..=n_hl {
        let e = read_f32(blob, edges_off + j * 4);
        if !e.is_finite() || e < prev_e {
            return None;
        }
        prev_e = e;
    }
    for c in 0..n_coral {
        if !read_f32(blob, coral_thresh_off + c * 4).is_finite() {
            return None;
        }
    }
    let (ple, deepsets, extra_d) = parse_optional_v5_blocks(blob, &mut off, end_off, d_num, flags)?;
    if d_num.checked_add(cat_dim)?.checked_add(extra_d)? > MAX_V4_H {
        return None;
    }
    let trunk = parse_tabm_trunk_off(
        &mut off,
        end_off,
        d_num + extra_d,
        k_ens,
        n_cats,
        cat_dim,
        h1,
        h2,
    )?;
    let hl_head = parse_be_layer_off(&mut off, end_off, h2, n_hl, k_ens, false)?;
    let coral_w = parse_be_layer_off(&mut off, end_off, h2, 1, k_ens, false)?;
    let coral_b_off = off;
    off = align4_checked(off.checked_add(k_ens.checked_mul(n_coral)?.checked_mul(4)?)?)?;
    if off != end_off {
        return None;
    }
    Some(V5ModelKind::TabMHlCoral(TabMV5HlCoral {
        d_num,
        k_ens,
        n_hl,
        n_coral,
        hl_weight,
        mu_off,
        inv_sd_off,
        edges_off,
        coral_thresh_off,
        ple,
        deepsets,
        trunk,
        hl_head,
        coral_w,
        coral_b_off,
    }))
}

pub(super) fn parse_v5_tabm_automoe(
    blob: &[u8],
    start: usize,
    end_off: usize,
) -> Option<V5ModelKind> {
    let mut off = start;
    if off + 24 > end_off {
        return None;
    }
    let d_num = read_u16(blob, off) as usize;
    let k_ens = read_u16(blob, off + 2) as usize;
    let n_cats = read_u16(blob, off + 4) as usize;
    let cat_dim = read_u16(blob, off + 6) as usize;
    let h1 = read_u16(blob, off + 8) as usize;
    let h2 = read_u16(blob, off + 10) as usize;
    let n_exp = read_u16(blob, off + 12) as usize;
    let flags = read_u16(blob, off + 14);
    let min_scale_floor = read_f32(blob, off + 16);
    let min_scale_other = read_f32(blob, off + 20);
    off += 24;
    if d_num != N_GBDT_V5 - 1
        || k_ens == 0
        || k_ens > 8
        || n_cats == 0
        || h1 == 0
        || h1 > MAX_V4_H
        || h2 == 0
        || h2 > MAX_V4_H
        || n_exp == 0
        || n_exp > MAX_V4_EXP
        || !min_scale_floor.is_finite()
        || min_scale_floor <= 0.0
        || !min_scale_other.is_finite()
        || min_scale_other <= 0.0
    {
        return None;
    }
    let mu_off = off;
    off = off.checked_add(d_num.checked_mul(4)?)?;
    let inv_sd_off = off;
    off = off.checked_add(d_num.checked_mul(4)?)?;
    let (ple, deepsets, extra_d) = parse_optional_v5_blocks(blob, &mut off, end_off, d_num, flags)?;
    if d_num.checked_add(cat_dim)?.checked_add(extra_d)? > MAX_V4_H {
        return None;
    }
    let trunk = parse_tabm_trunk_off(
        &mut off,
        end_off,
        d_num + extra_d,
        k_ens,
        n_cats,
        cat_dim,
        h1,
        h2,
    )?;
    let gate = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, false)?;
    let anchors_off = off;
    off = off.checked_add(k_ens.checked_mul(n_exp)?.checked_mul(4)?)?;
    let exp_mu = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, false)?;
    let exp_b = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, false)?;
    let exp_b_bias_off = off;
    off = align4_checked(off.checked_add(k_ens.checked_mul(n_exp)?.checked_mul(4)?)?)?;
    if off != end_off {
        return None;
    }
    Some(V5ModelKind::TabMAutoMoE(TabMV5AutoMoE {
        d_num,
        k_ens,
        n_exp,
        min_scale_floor,
        min_scale_other,
        mu_off,
        inv_sd_off,
        ple,
        deepsets,
        trunk,
        gate,
        anchors_off,
        exp_mu,
        exp_b,
        exp_b_bias_off,
    }))
}

pub(super) fn parse_v5_cqr_and_vocab(
    blob: &[u8],
    off: &mut usize,
    total_bytes: usize,
    g50: f32,
    g80: f32,
) -> Option<(V5CqrConfig, usize, usize)> {
    if *off + 40 > total_bytes {
        return None;
    }
    let mode = blob[*off];
    *off += 4;
    if mode > 2 {
        return None;
    }
    let mut r50 = [0.0f32; 4];
    let mut r80 = [0.0f32; 4];
    for slot in &mut r50 {
        *slot = read_f32(blob, *off);
        *off += 4;
    }
    for slot in &mut r80 {
        *slot = read_f32(blob, *off);
        *off += 4;
    }
    if !r50.iter().all(|v| v.is_finite()) || !r80.iter().all(|v| v.is_finite()) {
        return None;
    }
    let mod_vocab_count = read_u32(blob, *off) as usize;
    *off += 4;
    let mod_vocab_off = *off;
    *off = off.checked_add(mod_vocab_count.checked_mul(8)?)?;
    if *off > total_bytes {
        return None;
    }
    Some((
        V5CqrConfig {
            mode,
            g50,
            g80,
            r50,
            r80,
        },
        mod_vocab_off,
        mod_vocab_count,
    ))
}

fn parse_v5_models_list(
    blob: &[u8],
    off: &mut usize,
    total_bytes: usize,
    n_models: usize,
) -> Option<Vec<V5ModelKind>> {
    let mut models = Vec::with_capacity(n_models);
    for _ in 0..n_models {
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
            KIND_TABM_V5_HL_CORAL => parse_v5_tabm_hl_coral(blob, *off, end_off)?,
            KIND_TABM_V5_AUTOMOE => parse_v5_tabm_automoe(blob, *off, end_off)?,
            KIND_ORD_CATBOOST => {
                let (depth, thresh_off, subs, splits_ok) =
                    parse_ord_catboost_inner(blob, *off, end_off, N_GBDT_V5)?;
                V5ModelKind::OrdCatBoost {
                    depth,
                    thresh_off,
                    subs,
                    splits_ok,
                }
            }
            _ => return None,
        };
        *off = end_off;
        models.push(model);
    }
    Some(models)
}

pub(super) fn parse_v5_backend(
    blob: &[u8],
    start: usize,
    total_bytes: usize,
    n_models: usize,
    g50: f32,
    g80: f32,
) -> Option<V5Backend> {
    let mut off = start;
    if off + 12 > total_bytes {
        return None;
    }
    let n_grid = read_u16(blob, off) as usize;
    let m_hdr = read_u16(blob, off + 2) as usize;
    let grid_lo = read_f32(blob, off + 4);
    let grid_hi = read_f32(blob, off + 8);
    off += 12;
    if m_hdr != n_models
        || !(2..=MAX_V4_GRID).contains(&n_grid)
        || !grid_lo.is_finite()
        || !grid_hi.is_finite()
        || grid_hi <= grid_lo
        || off.checked_add(n_models.checked_mul(16)?)? > total_bytes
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
    let raw_w = read_vec(n_models);
    let raw_temp = read_vec(n_models);
    let nat_w = read_vec(n_models);
    let nat_temp = read_vec(n_models);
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
    let models = parse_v5_models_list(blob, &mut off, total_bytes, n_models)?;
    if off != total_bytes {
        return None;
    }
    Some(V5Backend {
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
        models,
    })
}
