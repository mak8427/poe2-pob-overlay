//! Binary format descriptors, little-endian readers, structural validators, hashing helpers,
//! and zero-copy `POE2M4` / legacy `POE2M3` parser (`Poe2M3Model::parse`).

use std::sync::OnceLock;

use super::{
    KIND_ORD_CATBOOST, KIND_ORD_LGBM, KIND_TABM_AUTOMOE, KIND_TABM_HL_CORAL, MAX_V4_BINS,
    MAX_V4_EXP, MAX_V4_GRID, MAX_V4_H, MAX_V4_K, MAX_V4_THRESH, N_CATS, N_GBDT_V3, N_GBDT_V4,
    N_STATIC_V3, Poe2M3Model,
};

#[derive(Debug, Clone, Copy)]
pub(super) struct BaseInfo {
    pub(super) req_level: f32,
    pub(super) req_str: f32,
    pub(super) req_dex: f32,
    pub(super) req_int: f32,
    pub(super) base_ar: f32,
    pub(super) base_ev: f32,
    pub(super) base_es: f32,
    pub(super) base_block: f32,
    pub(super) base_pdps: f32,
    pub(super) base_aps: f32,
    pub(super) base_crit: f32,
    pub(super) base_spirit: f32,
    pub(super) base_rank: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum BoosterKind {
    Standard {
        init_score: f32,
        n_trees: usize,
        meta_off: usize,
        splits_off: usize,
        leaves_off: usize,
        bitmasks_off: usize,
    },
    Oblivious {
        bias: f32,
        scale: f32,
        n_trees: usize,
        depth: usize,
        splits_off: usize,
        leaves_off: usize,
    },
    ResMlp {
        d_in: usize,
        h1: usize,
        h2: usize,
        skip_col: usize,
        data_off: usize,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BeLayerOff {
    pub(super) d_in: usize,
    pub(super) d_out: usize,
    pub(super) k_ens: usize,
    pub(super) is_f16: bool,
    pub(super) w_off: usize,
    pub(super) r_off: usize,
    pub(super) s_off: usize,
    pub(super) b_off: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TabMTrunkOff {
    pub(super) n_cats: usize,
    pub(super) cat_dim: usize,
    pub(super) h1: usize,
    pub(super) h2: usize,
    pub(super) cat_emb_off: usize,
    pub(super) fc1: BeLayerOff,
    pub(super) ln1w_off: usize,
    pub(super) ln1b_off: usize,
    pub(super) res_fc: BeLayerOff,
    pub(super) res_lnw_off: usize,
    pub(super) res_lnb_off: usize,
    pub(super) fc2: BeLayerOff,
    pub(super) ln2w_off: usize,
    pub(super) ln2b_off: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OrdCbSub {
    pub(super) bias: f32,
    pub(super) scale: f32,
    pub(super) n_trees: usize,
    pub(super) splits_off: usize,
    pub(super) leaves_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LgbFastKind {
    NumericLt,
    NumericLeCat0,
    Generic,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct OrdLgbSub {
    pub(super) init_score: f32,
    pub(super) n_trees: usize,
    pub(super) n_splits: usize,
    pub(super) n_leaves: usize,
    pub(super) n_bitmasks: usize,
    pub(super) meta_off: usize,
    pub(super) splits_off: usize,
    pub(super) leaves_off: usize,
    pub(super) bitmasks_off: usize,
}

#[derive(Debug)]
pub(super) enum V4ModelKind {
    TabMHlCoral {
        d_num: usize,
        k_ens: usize,
        n_hl: usize,
        n_coral: usize,
        hl_weight: f32,
        mu_off: usize,
        inv_sd_off: usize,
        edges_off: usize,
        coral_thresh_off: usize,
        trunk: TabMTrunkOff,
        hl_head: BeLayerOff,
        coral_w: BeLayerOff,
        coral_b_off: usize,
    },
    TabMAutoMoE {
        d_num: usize,
        k_ens: usize,
        n_exp: usize,
        mu_off: usize,
        inv_sd_off: usize,
        trunk: TabMTrunkOff,
        gate: BeLayerOff,
        anchors_off: usize,
        exp_mu: BeLayerOff,
        exp_b: BeLayerOff,
        exp_b_bias_off: usize,
    },
    OrdCatBoost {
        depth: usize,
        thresh_off: usize,
        subs: Vec<OrdCbSub>,
        splits_ok: OnceLock<bool>,
    },
    OrdLgbm {
        thresh_off: usize,
        subs: Vec<OrdLgbSub>,
        fast_kind: OnceLock<Option<LgbFastKind>>,
    },
}

pub(super) struct V4Backend {
    pub(super) grid_lo: f32,
    pub(super) grid_hi: f32,
    pub(super) grid: Vec<f32>,
    pub(super) raw_w: Vec<f32>,
    pub(super) raw_temp: Vec<f32>,
    pub(super) nat_w: Vec<f32>,
    pub(super) nat_temp: Vec<f32>,
    pub(super) models: Vec<V4ModelKind>,
}

pub(super) enum ModelBackend {
    V3 {
        blend_w: [f32; 6],
        blend_bias: f32,
        boosters: Vec<BoosterKind>,
    },
    V4(V4Backend),
}

#[inline]
fn align4_checked(off: usize) -> Option<usize> {
    off.checked_add(3).map(|v| v & !3)
}

pub(super) fn validate_oblivious_splits(
    blob: &[u8],
    n_trees: usize,
    depth: usize,
    splits_off: usize,
    n_feats: usize,
) -> Option<()> {
    let total = n_trees.checked_mul(depth)?;
    for i in 0..total {
        let feat = read_u16(blob, splits_off + i * 8) as usize;
        if feat >= n_feats {
            return None;
        }
    }
    Some(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate_and_classify_standard_trees(
    blob: &[u8],
    n_trees: usize,
    n_splits: usize,
    n_leaves: usize,
    n_bitmasks: usize,
    meta_off: usize,
    splits_off: usize,
    n_feats: usize,
) -> Option<LgbFastKind> {
    let mut all_num_lt = true;
    let mut all_num_le_cat0 = true;
    for t in 0..n_trees {
        let m_off = meta_off + t * 12;
        let sp_base = read_u32(blob, m_off) as usize;
        let lv_base = read_u32(blob, m_off + 4) as usize;
        let n_sp = read_u16(blob, m_off + 8) as usize;
        let n_lv = read_u16(blob, m_off + 10) as usize;
        if sp_base.checked_add(n_sp)? > n_splits || lv_base.checked_add(n_lv)? > n_leaves {
            return None;
        }
        if n_sp == 0 {
            if n_lv == 0 || lv_base >= n_leaves {
                return None;
            }
            continue;
        }
        for si in 0..n_sp {
            let s_off = splits_off + (sp_base + si) * 16;
            let feat = read_u16(blob, s_off) as usize;
            if feat >= n_feats {
                return None;
            }
            let flags = blob[s_off + 2];
            let cw = blob[s_off + 3] as usize;
            let thr_u32 = read_u32(blob, s_off + 4);
            if (flags & 1) != 0 {
                if (thr_u32 as usize).checked_add(cw)? > n_bitmasks {
                    return None;
                }
                all_num_lt = false;
                if feat != 0 || cw != 1 {
                    all_num_le_cat0 = false;
                }
            } else {
                if flags != 4 {
                    all_num_lt = false;
                }
                if (flags & 4) != 0 {
                    all_num_le_cat0 = false;
                }
            }
            let lref = read_i32(blob, s_off + 8);
            let rref = read_i32(blob, s_off + 12);
            for child in [lref, rref] {
                if child >= 0 {
                    let c = child as usize;
                    // Strictly increasing pre-order index proves O(1) DAG acyclicity + bounds.
                    if c <= si || c >= n_sp {
                        return None;
                    }
                } else {
                    if child == i32::MIN {
                        return None;
                    }
                    let li = (-(child + 1)) as usize;
                    if li >= n_lv {
                        return None;
                    }
                }
            }
        }
    }
    Some(if all_num_lt {
        LgbFastKind::NumericLt
    } else if all_num_le_cat0 {
        LgbFastKind::NumericLeCat0
    } else {
        LgbFastKind::Generic
    })
}

#[cfg(any(debug_assertions, test))]
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_standard_trees(
    blob: &[u8],
    n_trees: usize,
    n_splits: usize,
    n_leaves: usize,
    n_bitmasks: usize,
    meta_off: usize,
    splits_off: usize,
    n_feats: usize,
) -> Option<()> {
    validate_and_classify_standard_trees(
        blob, n_trees, n_splits, n_leaves, n_bitmasks, meta_off, splits_off, n_feats,
    )
    .map(|_| ())
}

pub(super) fn validate_ord_lgb_subs(blob: &[u8], subs: &[OrdLgbSub]) -> Option<LgbFastKind> {
    let mut all_lt = true;
    let mut all_le_cat0 = true;
    for sub in subs {
        let kind = validate_and_classify_standard_trees(
            blob,
            sub.n_trees,
            sub.n_splits,
            sub.n_leaves,
            sub.n_bitmasks,
            sub.meta_off,
            sub.splits_off,
            N_GBDT_V4,
        )?;
        match kind {
            LgbFastKind::NumericLt => {
                all_le_cat0 = false;
            }
            LgbFastKind::NumericLeCat0 => {
                all_lt = false;
            }
            LgbFastKind::Generic => {
                all_lt = false;
                all_le_cat0 = false;
            }
        }
    }
    Some(if all_lt {
        LgbFastKind::NumericLt
    } else if all_le_cat0 {
        LgbFastKind::NumericLeCat0
    } else {
        LgbFastKind::Generic
    })
}

fn parse_be_layer_off(
    off: &mut usize,
    end: usize,
    d_in: usize,
    d_out: usize,
    k_ens: usize,
    is_f16: bool,
) -> Option<BeLayerOff> {
    let w_off = *off;
    let w_bytes = d_out
        .checked_mul(d_in)?
        .checked_mul(if is_f16 { 2 } else { 4 })?;
    *off = align4_checked(off.checked_add(w_bytes)?)?;
    let r_off = *off;
    *off = off.checked_add(k_ens.checked_mul(d_in)?.checked_mul(4)?)?;
    let s_off = *off;
    *off = off.checked_add(k_ens.checked_mul(d_out)?.checked_mul(4)?)?;
    let b_off = *off;
    *off = off.checked_add(k_ens.checked_mul(d_out)?.checked_mul(4)?)?;
    if *off > end {
        return None;
    }
    Some(BeLayerOff {
        d_in,
        d_out,
        k_ens,
        is_f16,
        w_off,
        r_off,
        s_off,
        b_off,
    })
}

#[allow(clippy::too_many_arguments)]
fn parse_tabm_trunk_off(
    off: &mut usize,
    end: usize,
    d_num: usize,
    k_ens: usize,
    n_cats: usize,
    cat_dim: usize,
    h1: usize,
    h2: usize,
) -> Option<TabMTrunkOff> {
    let cat_emb_off = *off;
    *off = align4_checked(off.checked_add(n_cats.checked_mul(cat_dim)?.checked_mul(2)?)?)?;
    let fc1 = parse_be_layer_off(off, end, d_num + cat_dim, h1, k_ens, true)?;
    let ln1w_off = *off;
    *off = off.checked_add(h1.checked_mul(4)?)?;
    let ln1b_off = *off;
    *off = off.checked_add(h1.checked_mul(4)?)?;
    let res_fc = parse_be_layer_off(off, end, h1, h1, k_ens, true)?;
    let res_lnw_off = *off;
    *off = off.checked_add(h1.checked_mul(4)?)?;
    let res_lnb_off = *off;
    *off = off.checked_add(h1.checked_mul(4)?)?;
    let fc2 = parse_be_layer_off(off, end, h1, h2, k_ens, true)?;
    let ln2w_off = *off;
    *off = off.checked_add(h2.checked_mul(4)?)?;
    let ln2b_off = *off;
    *off = off.checked_add(h2.checked_mul(4)?)?;
    if *off > end {
        return None;
    }
    Some(TabMTrunkOff {
        n_cats,
        cat_dim,
        h1,
        h2,
        cat_emb_off,
        fc1,
        ln1w_off,
        ln1b_off,
        res_fc,
        res_lnw_off,
        res_lnb_off,
        fc2,
        ln2w_off,
        ln2b_off,
    })
}

#[inline(always)]
pub(super) fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(b[off..off + 2].try_into().unwrap())
}

#[inline(always)]
pub(super) fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[inline(always)]
pub(super) fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[inline(always)]
pub(super) fn read_f32(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[cfg(any(debug_assertions, test))]
fn ieee_crc32(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let tbl = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        let mut i = 0u32;
        while i < 256 {
            let mut c = i;
            let mut k = 0;
            while k < 8 {
                c = if (c & 1) != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[i as usize] = c;
            i += 1;
        }
        t
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        let idx = ((crc ^ (byte as u32)) & 0xFF) as usize;
        crc = tbl[idx] ^ (crc >> 8);
    }
    !crc
}

#[inline]
pub fn fnv1a_32_salted(s: &str, seed: u32) -> u32 {
    fnv1a_32_parts(&[s.as_bytes()], seed)
}

#[inline(always)]
pub(super) fn fnv1a_32_continue(mut h: u32, part: &[u8]) -> u32 {
    for &b in part {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[inline]
pub(super) fn fnv1a_32_parts(parts: &[&[u8]], seed: u32) -> u32 {
    let mut h: u32 = 0x811c_9dc5 ^ seed;
    for &part in parts {
        h = fnv1a_32_continue(h, part);
    }
    h
}

/// Formats a small signed integer into a stack byte buffer without heap allocation.
#[inline]
pub(super) fn fmt_i64_stack(v: i64, buf: &mut [u8; 24]) -> &[u8] {
    if v == 0 {
        buf[23] = b'0';
        return &buf[23..];
    }
    let neg = v < 0;
    let mut n = v.unsigned_abs();
    let mut idx = buf.len();
    while n > 0 {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    if neg {
        idx -= 1;
        buf[idx] = b'-';
    }
    &buf[idx..]
}

impl Poe2M3Model {
    pub(super) fn parse(blob: &'static [u8]) -> Option<Self> {
        if blob.len() < 64 {
            return None;
        }
        let is_v4 = &blob[0..8] == b"POE2M4\0\0";
        let is_v3 = &blob[0..8] == b"POE2M3\0\0";
        if !is_v4 && !is_v3 {
            return None;
        }
        let version = read_u16(blob, 8);
        let n_static = read_u16(blob, 10) as usize;
        let n_gbdt = read_u16(blob, 12) as usize;
        let n_models = read_u16(blob, 14) as usize;
        let ref_divine_ex = read_f32(blob, 16);
        let hash_seed = read_u32(blob, 20);
        let cqr_50 = read_f32(blob, 24);
        let cqr_80 = read_f32(blob, 28);
        let total_bytes = read_u32(blob, 32) as usize;
        let expected_crc = read_u32(blob, 36);
        let sec_static_off = read_u32(blob, 40) as usize;
        let sec_lin_off = read_u32(blob, 44) as usize;
        let sec_te_off = read_u32(blob, 48) as usize;
        let sec_model_off = read_u32(blob, 52) as usize;

        let hdr_ok = if is_v4 {
            version == 4 && n_gbdt == N_GBDT_V4 && n_models >= 1
        } else {
            version == 3 && n_gbdt == N_GBDT_V3 && n_models >= 8
        };
        if !hdr_ok
            || n_static != N_STATIC_V3
            || total_bytes != blob.len()
            || sec_static_off != 64
            || sec_lin_off > sec_te_off
            || sec_te_off > sec_model_off
            || sec_model_off > total_bytes
            || !ref_divine_ex.is_finite()
            || ref_divine_ex <= 1.0
            || !cqr_50.is_finite()
            || !cqr_80.is_finite()
        {
            return None;
        }
        #[cfg(any(debug_assertions, test))]
        if ieee_crc32(&blob[40..]) != expected_crc {
            return None;
        }
        #[cfg(not(any(debug_assertions, test)))]
        let _ = expected_crc;

        // --- SEC_STATIC ---
        let mut off = sec_static_off;
        if off + 4 > sec_lin_off {
            return None;
        }
        let base_count = read_u32(blob, off) as usize;
        off += 4;
        let base_off = off;
        off = off.checked_add(base_count.checked_mul(56)?)?;
        if off + 8 > sec_lin_off {
            return None;
        }
        let _n_base_names = read_u32(blob, off) as usize;
        let bnames_len = read_u32(blob, off + 4) as usize;
        off += 8;
        if off + bnames_len > sec_lin_off {
            return None;
        }
        let base_names_blob = &blob[off..off + bnames_len];
        off += bnames_len;
        while !off.is_multiple_of(4) {
            off += 1;
        }
        if off + 4 > sec_lin_off {
            return None;
        }
        let mod_meta_count = read_u32(blob, off) as usize;
        off += 4;
        let mod_meta_off = off;
        off = off.checked_add(mod_meta_count.checked_mul(12)?)?;
        if off + 4 > sec_lin_off {
            return None;
        }
        let roll_q_count = read_u32(blob, off) as usize;
        off += 4;
        let roll_q_off = off;
        off = off.checked_add(roll_q_count.checked_mul(28)?)?;
        if off + 4 > sec_lin_off {
            return None;
        }
        let roll_ms_count = read_u32(blob, off) as usize;
        off += 4;
        let roll_ms_off = off;
        off = off.checked_add(roll_ms_count.checked_mul(12)?)?;
        if off != sec_lin_off {
            return None;
        }

        // --- SEC_LINEAR ---
        if off + 16 + 28 + (N_CATS + 1) * 4 + 4 > sec_te_off {
            return None;
        }
        let b_huber = read_f32(blob, off);
        let b_l1 = read_f32(blob, off + 4);
        let b_nat = read_f32(blob, off + 8);
        let b_ridge = read_f32(blob, off + 12);
        off += 16;
        if !b_huber.is_finite() || !b_l1.is_finite() || !b_nat.is_finite() || !b_ridge.is_finite() {
            return None;
        }

        let mut blend_w = [0.0f32; 6];
        for w in &mut blend_w {
            *w = read_f32(blob, off);
            off += 4;
        }
        let blend_bias = read_f32(blob, off);
        off += 4;

        let mut cat_sigma = [1.0f32; N_CATS + 1];
        for s in &mut cat_sigma {
            let v = read_f32(blob, off);
            *s = if v.is_finite() && v > 0.2 { v } else { 1.0 };
            off += 4;
        }
        let tok_count = read_u32(blob, off) as usize;
        off += 4;
        let tok_off = off;
        off = off.checked_add(tok_count.checked_mul(24)?)?;
        if off != sec_te_off {
            return None;
        }

        // --- SEC_TE ---
        if off + 12 > sec_model_off {
            return None;
        }
        let med_g = read_f32(blob, off);
        let iqr_g = read_f32(blob, off + 4);
        let te_count = read_u32(blob, off + 8) as usize;
        off += 12;
        if !med_g.is_finite() || !iqr_g.is_finite() {
            return None;
        }
        let te_off = off;
        off = off.checked_add(te_count.checked_mul(16)?)?;
        if off != sec_model_off {
            return None;
        }

        let backend = if is_v4 {
            // --- SEC_V4 (0..1 CDF Meta Header + Compact FP16 Models) ---
            if off + 12 > total_bytes {
                return None;
            }
            let grid_lo = read_f32(blob, off);
            let grid_hi = read_f32(blob, off + 4);
            let n_grid = read_u16(blob, off + 8) as usize;
            let m_hdr = read_u16(blob, off + 10) as usize;
            off += 12;
            if m_hdr != n_models
                || !(2..=MAX_V4_GRID).contains(&n_grid)
                || !grid_lo.is_finite()
                || !grid_hi.is_finite()
                || grid_hi <= grid_lo
            {
                return None;
            }
            if off.checked_add(n_models.checked_mul(16)?)? > total_bytes {
                return None;
            }
            let mut read_vec_f32 = |n: usize| -> Vec<f32> {
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(read_f32(blob, off));
                    off += 4;
                }
                v
            };
            let raw_w = read_vec_f32(n_models);
            let raw_temp = read_vec_f32(n_models);
            let nat_w = read_vec_f32(n_models);
            let nat_temp = read_vec_f32(n_models);

            let weights_ok = |ws: &[f32]| -> bool {
                ws.iter().all(|&w| w.is_finite() && w >= 0.0)
                    && ws.iter().copied().sum::<f32>() > 1e-6
            };
            let temps_ok = |ts: &[f32]| -> bool { ts.iter().all(|&t| t.is_finite() && t > 0.0) };
            if !weights_ok(&raw_w)
                || !weights_ok(&nat_w)
                || !temps_ok(&raw_temp)
                || !temps_ok(&nat_temp)
            {
                return None;
            }

            let mut grid = Vec::with_capacity(n_grid);
            let span = (grid_hi as f64) - (grid_lo as f64);
            let denom = (n_grid - 1) as f64;
            for i in 0..n_grid {
                grid.push(((grid_lo as f64) + span * (i as f64) / denom) as f32);
            }

            let mut models = Vec::with_capacity(n_models);
            for _ in 0..n_models {
                if off + 8 > total_bytes {
                    return None;
                }
                let kind = blob[off];
                let blen = read_u32(blob, off + 4) as usize;
                off += 8;
                let end_off = off.checked_add(blen)?;
                if end_off > total_bytes {
                    return None;
                }
                match kind {
                    KIND_TABM_HL_CORAL => {
                        if off + 20 > end_off {
                            return None;
                        }
                        let d_num = read_u16(blob, off) as usize;
                        let k_ens = read_u16(blob, off + 2) as usize;
                        let n_cats = read_u16(blob, off + 4) as usize;
                        let cat_dim = read_u16(blob, off + 6) as usize;
                        let h1 = read_u16(blob, off + 8) as usize;
                        let h2 = read_u16(blob, off + 10) as usize;
                        let n_hl = read_u16(blob, off + 12) as usize;
                        let n_coral = read_u16(blob, off + 14) as usize;
                        let hl_weight = read_f32(blob, off + 16);
                        off += 20;
                        if d_num != N_GBDT_V4 - 1
                            || k_ens == 0
                            || k_ens > MAX_V4_K
                            || h1 == 0
                            || h1 > MAX_V4_H
                            || h2 == 0
                            || h2 > MAX_V4_H
                            || d_num + cat_dim > MAX_V4_H
                            || n_hl == 0
                            || n_hl > MAX_V4_BINS
                            || n_coral == 0
                            || n_coral > MAX_V4_THRESH
                            || n_cats == 0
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
                        let trunk = parse_tabm_trunk_off(
                            &mut off, end_off, d_num, k_ens, n_cats, cat_dim, h1, h2,
                        )?;
                        let hl_head = parse_be_layer_off(&mut off, end_off, h2, n_hl, k_ens, true)?;
                        let coral_w = parse_be_layer_off(&mut off, end_off, h2, 1, k_ens, false)?;
                        let coral_b_off = off;
                        off = align4_checked(
                            off.checked_add(k_ens.checked_mul(n_coral)?.checked_mul(4)?)?,
                        )?;
                        if off != end_off {
                            return None;
                        }
                        models.push(V4ModelKind::TabMHlCoral {
                            d_num,
                            k_ens,
                            n_hl,
                            n_coral,
                            hl_weight,
                            mu_off,
                            inv_sd_off,
                            edges_off,
                            coral_thresh_off,
                            trunk,
                            hl_head,
                            coral_w,
                            coral_b_off,
                        });
                    }
                    KIND_TABM_AUTOMOE => {
                        if off + 16 > end_off {
                            return None;
                        }
                        let d_num = read_u16(blob, off) as usize;
                        let k_ens = read_u16(blob, off + 2) as usize;
                        let n_cats = read_u16(blob, off + 4) as usize;
                        let cat_dim = read_u16(blob, off + 6) as usize;
                        let h1 = read_u16(blob, off + 8) as usize;
                        let h2 = read_u16(blob, off + 10) as usize;
                        let n_exp = read_u16(blob, off + 12) as usize;
                        off += 16;
                        if d_num != N_GBDT_V4 - 1
                            || k_ens == 0
                            || k_ens > MAX_V4_K
                            || h1 == 0
                            || h1 > MAX_V4_H
                            || h2 == 0
                            || h2 > MAX_V4_H
                            || d_num + cat_dim > MAX_V4_H
                            || n_exp == 0
                            || n_exp > MAX_V4_EXP
                            || n_cats == 0
                        {
                            return None;
                        }
                        let mu_off = off;
                        off = off.checked_add(d_num.checked_mul(4)?)?;
                        let inv_sd_off = off;
                        off = off.checked_add(d_num.checked_mul(4)?)?;
                        let trunk = parse_tabm_trunk_off(
                            &mut off, end_off, d_num, k_ens, n_cats, cat_dim, h1, h2,
                        )?;
                        let gate = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, true)?;
                        let anchors_off = off;
                        off = off.checked_add(k_ens.checked_mul(n_exp)?.checked_mul(4)?)?;
                        let exp_mu = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, true)?;
                        let exp_b = parse_be_layer_off(&mut off, end_off, h2, n_exp, k_ens, true)?;
                        let exp_b_bias_off = off;
                        off = align4_checked(
                            off.checked_add(k_ens.checked_mul(n_exp)?.checked_mul(4)?)?,
                        )?;
                        if off != end_off {
                            return None;
                        }
                        models.push(V4ModelKind::TabMAutoMoE {
                            d_num,
                            k_ens,
                            n_exp,
                            mu_off,
                            inv_sd_off,
                            trunk,
                            gate,
                            anchors_off,
                            exp_mu,
                            exp_b,
                            exp_b_bias_off,
                        });
                    }
                    KIND_ORD_CATBOOST => {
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
                            off = align4_checked(
                                off.checked_add(n_trees.checked_mul(leaf_stride)?.checked_mul(2)?)?,
                            )?;
                            if off > end_off {
                                return None;
                            }
                            #[cfg(any(debug_assertions, test))]
                            validate_oblivious_splits(blob, n_trees, depth, splits_off, N_GBDT_V4)?;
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
                        models.push(V4ModelKind::OrdCatBoost {
                            depth,
                            thresh_off,
                            subs,
                            splits_ok,
                        });
                    }
                    KIND_ORD_LGBM => {
                        if off + 4 > end_off {
                            return None;
                        }
                        let n_th = read_u16(blob, off) as usize;
                        off += 4;
                        if n_th == 0 || n_th > MAX_V4_THRESH {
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
                        for _ in 0..n_th {
                            if off + 20 > end_off {
                                return None;
                            }
                            let init_score = read_f32(blob, off);
                            let n_trees = read_u32(blob, off + 4) as usize;
                            let n_splits = read_u32(blob, off + 8) as usize;
                            let n_leaves = read_u32(blob, off + 12) as usize;
                            let n_bitmasks = read_u32(blob, off + 16) as usize;
                            off += 20;
                            if !init_score.is_finite() {
                                return None;
                            }
                            let meta_off = off;
                            off = off.checked_add(n_trees.checked_mul(12)?)?;
                            let splits_off = off;
                            off = off.checked_add(n_splits.checked_mul(16)?)?;
                            let leaves_off = off;
                            off = align4_checked(off.checked_add(n_leaves.checked_mul(2)?)?)?;
                            let bitmasks_off = off;
                            off = off.checked_add(n_bitmasks.checked_mul(4)?)?;
                            if off > end_off {
                                return None;
                            }
                            subs.push(OrdLgbSub {
                                init_score,
                                n_trees,
                                n_splits,
                                n_leaves,
                                n_bitmasks,
                                meta_off,
                                splits_off,
                                leaves_off,
                                bitmasks_off,
                            });
                        }
                        off = align4_checked(off)?;
                        if off != end_off {
                            return None;
                        }
                        let fast_kind = OnceLock::new();
                        #[cfg(any(debug_assertions, test))]
                        {
                            let kind = validate_ord_lgb_subs(blob, &subs)?;
                            let _ = fast_kind.set(Some(kind));
                        }
                        models.push(V4ModelKind::OrdLgbm {
                            thresh_off,
                            subs,
                            fast_kind,
                        });
                    }
                    _ => return None,
                }
            }
            if off != total_bytes {
                return None;
            }
            ModelBackend::V4(V4Backend {
                grid_lo,
                grid_hi,
                grid,
                raw_w,
                raw_temp,
                nat_w,
                nat_temp,
                models,
            })
        } else {
            // --- SEC_GBDT (Legacy POE2M3) ---
            let mut boosters = Vec::with_capacity(n_models);
            for _ in 0..n_models {
                if off + 24 > total_bytes {
                    return None;
                }
                let kind = blob[off];
                let init_score = read_f32(blob, off + 4);
                let a0 = read_u32(blob, off + 8) as usize;
                let a1 = read_u32(blob, off + 12) as usize;
                let a2 = read_u32(blob, off + 16);
                let a3 = read_u32(blob, off + 20) as usize;
                off += 24;
                match kind {
                    0 => {
                        let n_trees = a0;
                        let n_splits = a1;
                        let n_leaves = a2 as usize;
                        let n_bitmasks = a3;
                        if !init_score.is_finite() {
                            return None;
                        }
                        let meta_off = off;
                        off = off.checked_add(n_trees.checked_mul(12)?)?;
                        let splits_off = off;
                        off = off.checked_add(n_splits.checked_mul(16)?)?;
                        let leaves_off = off;
                        off = off.checked_add(n_leaves.checked_mul(4)?)?;
                        let bitmasks_off = off;
                        off = off.checked_add(n_bitmasks.checked_mul(4)?)?;
                        if off > total_bytes {
                            return None;
                        }
                        #[cfg(any(debug_assertions, test))]
                        validate_standard_trees(
                            blob, n_trees, n_splits, n_leaves, n_bitmasks, meta_off, splits_off,
                            N_GBDT_V3,
                        )?;
                        boosters.push(BoosterKind::Standard {
                            init_score,
                            n_trees,
                            meta_off,
                            splits_off,
                            leaves_off,
                            bitmasks_off,
                        });
                    }
                    1 => {
                        let n_trees = a0;
                        let depth = a1;
                        let scale = f32::from_bits(a2);
                        let total_leaves = a3;
                        if !init_score.is_finite()
                            || !scale.is_finite()
                            || depth > 16
                            || total_leaves != n_trees.checked_mul(1usize << depth)?
                        {
                            return None;
                        }
                        let splits_off = off;
                        off = off.checked_add(n_trees.checked_mul(depth)?.checked_mul(8)?)?;
                        let leaves_off = off;
                        off = off.checked_add(total_leaves.checked_mul(4)?)?;
                        if off > total_bytes {
                            return None;
                        }
                        #[cfg(any(debug_assertions, test))]
                        validate_oblivious_splits(blob, n_trees, depth, splits_off, N_GBDT_V3)?;
                        boosters.push(BoosterKind::Oblivious {
                            bias: init_score,
                            scale,
                            n_trees,
                            depth,
                            splits_off,
                            leaves_off,
                        });
                    }
                    2 => {
                        let d_in = a0;
                        let h1 = a1;
                        let h2 = a2 as usize;
                        let skip_col = a3;
                        if d_in != N_GBDT_V3
                            || h1 == 0
                            || h2 == 0
                            || h1 > 512
                            || h2 > 512
                            || skip_col >= d_in
                        {
                            return None;
                        }
                        let n_floats = d_in
                            .checked_mul(2)?
                            .checked_add(h1.checked_mul(d_in)?)?
                            .checked_add(h1.checked_mul(3)?)?
                            .checked_add(h2.checked_mul(h1)?)?
                            .checked_add(h2.checked_mul(3)?)?
                            .checked_add(h2)?
                            .checked_add(1)?;
                        let data_off = off;
                        off = off.checked_add(n_floats.checked_mul(4)?)?;
                        if off > total_bytes {
                            return None;
                        }
                        boosters.push(BoosterKind::ResMlp {
                            d_in,
                            h1,
                            h2,
                            skip_col,
                            data_off,
                        });
                    }
                    _ => return None,
                }
            }
            if off != total_bytes {
                return None;
            }
            ModelBackend::V3 {
                blend_w,
                blend_bias,
                boosters,
            }
        };

        Some(Self {
            blob,
            ref_divine_ex,
            hash_seed,
            cqr_50,
            cqr_80,
            base_off,
            base_count,
            base_names_blob,
            mod_meta_off,
            mod_meta_count,
            roll_q_off,
            roll_q_count,
            roll_ms_off,
            roll_ms_count,
            b_huber,
            b_l1,
            b_nat,
            b_ridge,
            cat_sigma,
            tok_off,
            tok_count,
            med_g,
            iqr_g,
            te_off,
            te_count,
            backend,
        })
    }
}
