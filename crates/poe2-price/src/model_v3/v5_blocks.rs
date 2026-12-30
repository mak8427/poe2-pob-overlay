//! Zero-copy safe `POE2M5` types, feature blocks, PLE, DeepSets, CQR v5, and FX elasticity.
//!
//! Strictly 100% safe Rust — all SIMD kernels live exclusively in `kernel.rs`.

use std::sync::OnceLock;

use poe2_core::text::{contains_ascii_ci, starts_with_ascii_ci};

use super::features_pass1::ParsedMod;
use super::format::{
    BeLayerOff, OrdCbSub, TabMTrunkOff, fnv1a_32_salted, read_f32, read_u16, read_u32,
};
use super::kernel::read_f16;
use super::{N_GBDT_V5, N_GBDT_V5_BASE, N_STATIC_V3, N_V5_INTER, Poe2M3Model, V3RawExtract};

pub(super) const MAX_DEEPSETS_MODS: usize = 12;
pub(super) const MAX_PLE_FEATS: usize = 48;
pub(super) const MAX_PLE_BINS: usize = 32;
pub(super) const MAX_PLE_DOUT: usize = 16;
pub(super) const MAX_PLE_OUT: usize = 192;
pub(super) const MAX_DS_EMB: usize = 32;
pub(super) const MAX_DS_H: usize = 64;
pub(super) const MAX_DS_OUT: usize = 96;

/// Extra clipboard/Trade2 fields consumed by `POE2M5` static features `210..220`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct V5ExtraRaw {
    pub(super) is_exceptional: bool,
    pub(super) flask_rec_life: f64,
    pub(super) flask_rec_mana: f64,
    pub(super) flask_duration: f64,
    pub(super) flask_charges_used: f64,
    pub(super) flask_charges_max: f64,
}

impl V5ExtraRaw {
    #[inline]
    pub(super) fn from_raw(raw: &V3RawExtract) -> Self {
        Self {
            is_exceptional: raw.is_exceptional,
            flask_rec_life: raw.flask_rec_life,
            flask_rec_mana: raw.flask_rec_mana,
            flask_duration: raw.flask_duration,
            flask_charges_used: raw.flask_charges_used,
            flask_charges_max: raw.flask_charges_max,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PleBlockOff {
    pub(super) n_f: usize,
    pub(super) n_bins: usize,
    pub(super) d_out: usize,
    pub(super) cols_off: usize,
    pub(super) knots_off: usize,
    pub(super) w_off: usize,
    pub(super) b_off: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DeepSetsOff {
    pub(super) vocab_sz: usize,
    pub(super) emb_dim: usize,
    pub(super) f_dim: usize,
    pub(super) h_dim: usize,
    pub(super) out_dim: usize,
    pub(super) emb_off: usize,
    pub(super) fc1_w_off: usize,
    pub(super) fc1_b_off: usize,
    pub(super) fc2_w_off: usize,
    pub(super) fc2_b_off: usize,
    pub(super) ln_w_off: usize,
    pub(super) ln_b_off: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct V5CqrConfig {
    pub(super) mode: u8,
    pub(super) g50: f32,
    pub(super) g80: f32,
    pub(super) r50: [f32; 4],
    pub(super) r80: [f32; 4],
}

#[derive(Debug)]
pub(super) struct TabMV5HlCoral {
    pub(super) d_num: usize,
    pub(super) k_ens: usize,
    pub(super) n_hl: usize,
    pub(super) n_coral: usize,
    pub(super) hl_weight: f32,
    pub(super) mu_off: usize,
    pub(super) inv_sd_off: usize,
    pub(super) edges_off: usize,
    pub(super) coral_thresh_off: usize,
    pub(super) ple: Option<PleBlockOff>,
    pub(super) deepsets: Option<DeepSetsOff>,
    pub(super) trunk: TabMTrunkOff,
    pub(super) hl_head: BeLayerOff,
    pub(super) coral_w: BeLayerOff,
    pub(super) coral_b_off: usize,
}

#[derive(Debug)]
pub(super) struct TabMV5AutoMoE {
    pub(super) d_num: usize,
    pub(super) k_ens: usize,
    pub(super) n_exp: usize,
    pub(super) min_scale_floor: f32,
    pub(super) min_scale_other: f32,
    pub(super) mu_off: usize,
    pub(super) inv_sd_off: usize,
    pub(super) ple: Option<PleBlockOff>,
    pub(super) deepsets: Option<DeepSetsOff>,
    pub(super) trunk: TabMTrunkOff,
    pub(super) gate: BeLayerOff,
    pub(super) anchors_off: usize,
    pub(super) exp_mu: BeLayerOff,
    pub(super) exp_b: BeLayerOff,
    pub(super) exp_b_bias_off: usize,
}

#[derive(Debug)]
pub(super) enum V5ModelKind {
    TabMHlCoral(TabMV5HlCoral),
    TabMAutoMoE(TabMV5AutoMoE),
    OrdCatBoost {
        depth: usize,
        thresh_off: usize,
        subs: Vec<OrdCbSub>,
        splits_ok: OnceLock<bool>,
    },
}

pub(super) struct V5Backend {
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
    pub(super) models: Vec<V5ModelKind>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ModSetTensor {
    pub(super) ids: [u16; MAX_DEEPSETS_MODS],
    pub(super) feats: [[f32; 6]; MAX_DEEPSETS_MODS],
}

// ---------------------------------------------------------------------------
// 1. Flask/Charm Property Parsers, 10 Static Extras & 28 v5 Interactions
// ---------------------------------------------------------------------------

/// Extracts up to the first two signed decimal numbers matching `[-+]?\d+(?:\.\d+)?`.
fn extract_first_two_nums(s: &str) -> (Option<f64>, Option<f64>) {
    let bytes = s.as_bytes();
    let mut first = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_sign_num =
            (b == b'+' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit();
        if b.is_ascii_digit() || is_sign_num {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(v) = s[start..i].parse::<f64>()
                && v.is_finite()
            {
                if first.is_none() {
                    first = Some(v);
                } else {
                    return (first, Some(v));
                }
            }
        } else {
            i += 1;
        }
    }
    (first, None)
}

#[inline]
pub(super) fn apply_flask_charm_prop_nums(
    lower_or_line: &str,
    n0: f64,
    n1: Option<f64>,
    extra: &mut V5ExtraRaw,
) -> bool {
    if contains_ascii_ci(lower_or_line, "recovers") && contains_ascii_ci(lower_or_line, "life") {
        extra.flask_rec_life = extra.flask_rec_life.max(n0);
        if let Some(d) = n1 {
            extra.flask_duration = extra.flask_duration.max(d);
        }
        true
    } else if contains_ascii_ci(lower_or_line, "recovers")
        && contains_ascii_ci(lower_or_line, "mana")
    {
        extra.flask_rec_mana = extra.flask_rec_mana.max(n0);
        if let Some(d) = n1 {
            extra.flask_duration = extra.flask_duration.max(d);
        }
        true
    } else if contains_ascii_ci(lower_or_line, "lasts")
        && contains_ascii_ci(lower_or_line, "second")
    {
        extra.flask_duration = extra.flask_duration.max(n0);
        true
    } else if contains_ascii_ci(lower_or_line, "consumes")
        && contains_ascii_ci(lower_or_line, "charge")
    {
        extra.flask_charges_used = extra.flask_charges_used.max(n0);
        if let Some(m) = n1 {
            extra.flask_charges_max = extra.flask_charges_max.max(m);
        }
        true
    } else {
        false
    }
}

pub(super) fn parse_clipboard_flask_charm_prop(line: &str, extra: &mut V5ExtraRaw) -> bool {
    if !starts_with_ascii_ci(line, "recovers ")
        && !starts_with_ascii_ci(line, "lasts ")
        && !starts_with_ascii_ci(line, "consumes ")
    {
        return false;
    }
    let (Some(n0), n1) = extract_first_two_nums(line) else {
        return false;
    };
    apply_flask_charm_prop_nums(line, n0, n1, extra)
}

pub(super) fn compute_v5_extra10(
    extra: &V5ExtraRaw,
    base_type: &str,
    dense_static: &[f32; N_STATIC_V3],
    cat: &str,
) -> [f32; 10] {
    let is_excep = if extra.is_exceptional || contains_ascii_ci(base_type, "exceptional ") {
        1.0f32
    } else {
        0.0f32
    };
    let fl_life = extra.flask_rec_life.max(0.0).ln_1p() as f32;
    let fl_mana = extra.flask_rec_mana.max(0.0).ln_1p() as f32;
    let fl_dur = extra.flask_duration as f32;
    let fl_used = extra.flask_charges_used as f32;
    let fl_max = extra.flask_charges_max as f32;
    let fl_uses = if extra.flask_charges_max > 0.0 && extra.flask_charges_used > 0.0 {
        (extra.flask_charges_max / extra.flask_charges_used.max(1.0)) as f32
    } else {
        0.0f32
    };
    let ilvl = dense_static[6] as f64;
    let req_lv = dense_static[11] as f64;
    let req_ratio = if ilvl > 0.0 {
        (req_lv / ilvl.max(1.0)).min(1.5) as f32
    } else {
        0.0f32
    };
    let is_lvl_req = if req_lv > 0.0 && req_lv <= 50.0 {
        1.0f32
    } else {
        0.0f32
    };
    let is_fc = if cat == "flask" || cat == "charm" {
        1.0f32
    } else {
        0.0f32
    };
    [
        is_excep, fl_life, fl_mana, fl_dur, fl_used, fl_max, fl_uses, req_ratio, is_lvl_req, is_fc,
    ]
}

fn te_summary_stats(x: &[f32; N_GBDT_V5]) -> (f64, f64, f64) {
    const TE_MED_COLS: [usize; 7] = [278, 280, 283, 285, 286, 288, 290];
    let mut te_max = f64::NEG_INFINITY;
    let mut te_sum = 0.0f64;
    for &c in &TE_MED_COLS {
        let vf = x[c] as f64;
        te_max = te_max.max(vf);
        te_sum += vf;
    }
    let te_mean = te_sum / (TE_MED_COLS.len() as f64);
    let mut te_var = 0.0f64;
    for &c in &TE_MED_COLS {
        let d = (x[c] as f64) - te_mean;
        te_var += d * d;
    }
    (
        te_max,
        te_mean,
        (te_var / (TE_MED_COLS.len() as f64)).max(0.0).sqrt(),
    )
}

/// Computes the 28 deterministic zero-leakage v5 interactions (`features_v5.py::append_v5_interactions_matrix`).
pub(super) fn append_v5_interactions(x292: &[f32; N_GBDT_V5_BASE]) -> [f32; N_GBDT_V5] {
    let mut out = [0.0f32; N_GBDT_V5];
    for (dst, &src) in out.iter_mut().zip(x292.iter()) {
        *dst = if src.is_finite() { src } else { 0.0 };
    }
    let ilvl = out[6] as f64;
    let req_lv = out[11] as f64;
    let qual = out[18] as f64;
    let corrupted = out[23] as f64;
    let d_corrupt = out[24] as f64;
    let sanctified = out[25] as f64;
    let fractured = out[27] as f64;
    let desecrated = out[28] as f64;
    let n_exp = out[30] as f64;
    let n_imp = out[31] as f64;
    let n_rune = out[35] as f64;
    let open_aff = out[36] as f64;
    let plus_skills = out[63] as f64;
    let ar = out[70] as f64;
    let ev = out[72] as f64;
    let es = out[74] as f64;
    let is_norm = out[2] as f64;
    let is_magic = out[3] as f64;
    let forgemarked = out[206] as f64;
    let is_excep = out[210] as f64;
    let is_lvl_req = out[218] as f64;
    let is_fc = out[219] as f64;
    let n_t1 = out[220] as f64;
    let t1_ratio = out[238] as f64;
    let lin_h = out[252] as f64;
    let lin_nat = out[274] as f64;
    let (te_max, te_mean, te_std) = te_summary_stats(&out);

    let ilv_n = (ilvl / 84.0).clamp(0.0, 1.2);
    let req_n = (req_lv / 80.0).clamp(0.0, 1.2);
    let is_low_ilv = if ilvl > 0.0 && ilvl < 50.0 { 1.0 } else { 0.0 };
    let is_special = if fractured > 0.5
        || desecrated > 0.5
        || sanctified > 0.5
        || d_corrupt > 0.5
        || forgemarked > 0.5
    {
        1.0
    } else {
        0.0
    };
    let is_plain_low_ilv = is_low_ilv * (1.0 - is_special);
    let is_hi_ilv = if ilvl >= 80.0 { 1.0 } else { 0.0 };
    let def_w_ln = (ar + ev + 2.2 * es).max(0.0).ln_1p();

    let inter: [f32; N_V5_INTER] = [
        ilv_n as f32,
        req_n as f32,
        (ilv_n - req_n) as f32,
        is_low_ilv as f32,
        is_plain_low_ilv as f32,
        is_hi_ilv as f32,
        n_exp as f32,
        open_aff as f32,
        (open_aff * is_hi_ilv) as f32,
        (fractured * is_hi_ilv) as f32,
        desecrated as f32,
        def_w_ln as f32,
        (def_w_ln * ilv_n) as f32,
        plus_skills as f32,
        (plus_skills * ilv_n) as f32,
        (plus_skills * is_plain_low_ilv) as f32,
        (te_max * ilv_n) as f32,
        (te_max * is_plain_low_ilv) as f32,
        (te_mean * ilv_n) as f32,
        te_std as f32,
        (lin_h * ilv_n) as f32,
        ((lin_h - lin_nat) * is_plain_low_ilv) as f32,
        (is_magic + 2.0 * is_norm) as f32,
        ((qual / 20.0) + 0.25 * n_rune + 0.1 * n_imp + 0.5 * corrupted + 0.5 * sanctified) as f32,
        (is_excep * is_hi_ilv) as f32,
        (lin_h * is_lvl_req * (1.0 - is_special)) as f32,
        (t1_ratio * ilv_n * (1.0 - is_fc)) as f32,
        ((n_t1 + 0.5 * open_aff) * is_excep) as f32,
    ];
    for (dst, v) in out[N_GBDT_V5_BASE..].iter_mut().zip(inter) {
        *dst = if v.is_finite() { v } else { 0.0 };
    }
    out
}

// ---------------------------------------------------------------------------
// 2. PLE, DeepSets, Locally-Scaled CQR & Monotone FX Elasticity
// ---------------------------------------------------------------------------

#[inline]
fn silu_f64(x: f64) -> f64 {
    x / (1.0 + (-x.clamp(-30.0, 30.0)).exp())
}

pub(super) fn lookup_mod_vocab(blob: &[u8], off: usize, count: usize, hash: u32) -> u16 {
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = (lo + hi) >> 1;
        let h = read_u32(blob, off + mid * 8);
        match h.cmp(&hash) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return read_u16(blob, off + mid * 8 + 4),
        }
    }
    0
}

pub(super) fn build_mod_set_tensor_from_vocab(
    model: &Poe2M3Model,
    mod_vocab_off: usize,
    mod_vocab_count: usize,
    cat: &str,
    parsed_mods: &[ParsedMod],
) -> ModSetTensor {
    let mut order: Vec<usize> = (0..parsed_mods.len()).collect();
    order.sort_by(|&a, &b| {
        let ma = &parsed_mods[a];
        let mb = &parsed_mods[b];
        ma.gid.cmp(&mb.gid).then_with(|| ma.skel.cmp(&mb.skel))
    });
    let mut out = ModSetTensor {
        ids: [0u16; MAX_DEEPSETS_MODS],
        feats: [[0.0f32; 6]; MAX_DEEPSETS_MODS],
    };
    for (j, &idx) in order.iter().take(MAX_DEEPSETS_MODS).enumerate() {
        let m = &parsed_mods[idx];
        let (mut pct, z) = model.roll_pct_and_z(cat, &m.skel, m.num_v);
        if m.downside {
            pct = 1.0 - pct;
        }
        let h = fnv1a_32_salted(&m.skel, model.hash_seed);
        out.ids[j] = lookup_mod_vocab(model.blob, mod_vocab_off, mod_vocab_count, h);
        out.feats[j] = [
            pct as f32,
            (z * 0.25) as f32,
            m.pob_ratio as f32,
            if m.downside { 1.0 } else { 0.0 },
            if matches!(m.gid, 1 | 2 | 4 | 5) {
                1.0
            } else {
                0.0
            },
            1.0,
        ];
    }
    out
}

pub(super) fn build_mod_set_tensor(
    model: &Poe2M3Model,
    v5: &V5Backend,
    cat: &str,
    parsed_mods: &[ParsedMod],
) -> ModSetTensor {
    build_mod_set_tensor_from_vocab(
        model,
        v5.mod_vocab_off,
        v5.mod_vocab_count,
        cat,
        parsed_mods,
    )
}

pub(super) fn eval_ple(blob: &[u8], ple: PleBlockOff, x_num: &[f32], out: &mut [f32]) -> usize {
    let n_bins = ple.n_bins;
    let d_out = ple.d_out;
    let mut bins = [0.0f64; MAX_PLE_BINS];
    for j in 0..ple.n_f {
        let col = read_u16(blob, ple.cols_off + j * 2) as usize;
        let x = x_num[col] as f64;
        let k_base = ple.knots_off + j * (n_bins + 1) * 4;
        let mut lo = read_f32(blob, k_base) as f64;
        for (b, slot) in bins.iter_mut().enumerate().take(n_bins) {
            let hi = read_f32(blob, k_base + (b + 1) * 4) as f64;
            *slot = ((x - lo) / (hi - lo).max(1e-5)).clamp(0.0, 1.0);
            lo = hi;
        }
        for o in 0..d_out {
            let w_base = ple.w_off + ((j * d_out + o) * n_bins) * 4;
            let mut acc = read_f32(blob, ple.b_off + (j * d_out + o) * 4) as f64;
            for (b, &bv) in bins.iter().enumerate().take(n_bins) {
                acc += bv * (read_f32(blob, w_base + b * 4) as f64);
            }
            out[j * d_out + o] = silu_f64(acc) as f32;
        }
    }
    ple.n_f * d_out
}

pub(super) fn eval_deepsets(
    blob: &[u8],
    ds: DeepSetsOff,
    mods: &ModSetTensor,
    out: &mut [f32],
) -> usize {
    let d_z = ds.emb_dim + ds.f_dim;
    let out_dim = ds.out_dim;
    let out_total = out_dim * 3;
    let mut s_sum = [0.0f64; MAX_DS_OUT / 3];
    let mut s_max = [f64::NEG_INFINITY; MAX_DS_OUT / 3];
    let mut mask_sum = 0.0f64;
    let mut z = [0.0f64; MAX_DS_EMB + 6];
    let mut h1 = [0.0f64; MAX_DS_H];

    for m in 0..MAX_DEEPSETS_MODS {
        let mask = mods.feats[m][5] as f64;
        if mask <= 0.5 {
            for slot in s_max.iter_mut().take(out_dim) {
                *slot = slot.max(-1e4);
            }
            continue;
        }
        mask_sum += mask;
        let mid = (mods.ids[m] as usize).min(ds.vocab_sz - 1);
        let e_base = ds.emb_off + mid * ds.emb_dim * 2;
        for (i, slot) in z.iter_mut().enumerate().take(ds.emb_dim) {
            *slot = read_f16(blob, e_base + i * 2) as f64;
        }
        for i in 0..ds.f_dim {
            z[ds.emb_dim + i] = mods.feats[m][i] as f64;
        }
        for (h, h_slot) in h1.iter_mut().enumerate().take(ds.h_dim) {
            let w_base = ds.fc1_w_off + h * d_z * 4;
            let mut acc = read_f32(blob, ds.fc1_b_off + h * 4) as f64;
            for (i, &zv) in z.iter().enumerate().take(d_z) {
                acc += zv * (read_f32(blob, w_base + i * 4) as f64);
            }
            *h_slot = silu_f64(acc);
        }
        for o in 0..out_dim {
            let w_base = ds.fc2_w_off + o * ds.h_dim * 4;
            let mut acc = read_f32(blob, ds.fc2_b_off + o * 4) as f64;
            for (h, &hv) in h1.iter().enumerate().take(ds.h_dim) {
                acc += hv * (read_f32(blob, w_base + h * 4) as f64);
            }
            let v = acc * mask;
            s_sum[o] += v;
            s_max[o] = s_max[o].max(v);
        }
    }

    let mut cat_v = [0.0f64; MAX_DS_OUT];
    let denom = mask_sum.max(1.0);
    for o in 0..out_dim {
        cat_v[o] = s_sum[o];
        cat_v[out_dim + o] = if mask_sum > 0.5 { s_max[o] } else { 0.0 };
        cat_v[2 * out_dim + o] = s_sum[o] / denom;
    }
    let inv_d = 1.0 / (out_total as f64);
    let mean = cat_v[..out_total].iter().sum::<f64>() * inv_d;
    let var = cat_v[..out_total]
        .iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        * inv_d;
    let inv_sd = 1.0 / (var + 1e-5).sqrt();
    for (i, &v) in cat_v.iter().enumerate().take(out_total) {
        let lw = read_f32(blob, ds.ln_w_off + i * 4) as f64;
        let lb = read_f32(blob, ds.ln_b_off + i * 4) as f64;
        out[i] = (((v - mean) * inv_sd) * lw + lb) as f32;
    }
    out_total
}

#[inline]
pub(super) fn assign_cqr_regime(q50: f64, ilvl: f64, ref_div: f64) -> usize {
    if q50 <= 2.2_f64.ln() {
        0
    } else if q50 >= (5.0 * ref_div).ln() {
        2
    } else if ilvl > 0.0 && ilvl < 65.0 {
        1
    } else {
        3
    }
}

pub(super) fn apply_cqr_v5(
    qr: [f64; 5],
    ilvl: f64,
    ref_div: f64,
    cfg: &V5CqrConfig,
) -> (f64, f64, f64, f64, f64) {
    let [qr10, qr25, q50, qr75, qr90] = qr;
    let q25_c = qr25.min(q50 - 0.10);
    let q75_c = qr75.max(q50 + 0.10);
    let q10_c = qr10.min(q25_c);
    let q90_c = qr90.max(q75_c);
    if cfg.mode == 0 {
        let p25 = (q25_c - cfg.g50 as f64).min(q50 - 0.06);
        let p75 = (q75_c + cfg.g50 as f64).max(q50 + 0.06);
        let p10 = (q10_c - cfg.g80 as f64).min(p25);
        let p90 = (q90_c + cfg.g80 as f64).max(p75);
        return (p10, p25, q50, p75, p90);
    }
    let s_lo50 = (q50 - q25_c).clamp(0.12, 3.0);
    let s_hi50 = (q75_c - q50).clamp(0.12, 3.0);
    let s_lo80 = (q50 - q10_c).clamp(0.20, 4.5);
    let s_hi80 = (q90_c - q50).clamp(0.20, 4.5);
    let (m50, m80) = if cfg.mode == 1 {
        (cfg.g50 as f64, cfg.g80 as f64)
    } else {
        let r = assign_cqr_regime(q50, ilvl, ref_div);
        (cfg.r50[r] as f64, cfg.r80[r] as f64)
    };
    let p25 = (q25_c - m50 * s_lo50).min(q50 - 0.06);
    let p75 = (q75_c + m50 * s_hi50).max(q50 + 0.06);
    let p10 = (q10_c - m80 * s_lo80).min(p25);
    let p90 = (q90_c + m80 * s_hi80).max(p75);
    (p10, p25, q50, p75, p90)
}

/// Smooth monotone price-regime FX elasticity `T_d(z) = z + eps(z) * ln(live_div / ref_div)`.
/// For legacy `POE2M3`/`POE2M4` (`fx_scale == 0.0`), `eps == 1.0` (exact uniform shift).
#[inline]
pub(super) fn fx_shift_v5(
    z_ln: f64,
    live_div: f64,
    ref_div: f64,
    fx_mu_ln: f64,
    fx_scale: f64,
) -> f64 {
    let eff_live = if live_div.is_finite() && live_div > 1.0 {
        live_div
    } else {
        ref_div
    };
    let d = (eff_live.max(1.0) / ref_div.max(1.0)).ln();
    if !d.is_finite() || d == 0.0 {
        return z_ln;
    }
    let eps = if fx_scale > 0.0 && fx_scale.is_finite() && fx_mu_ln.is_finite() {
        let t = ((z_ln - fx_mu_ln) / fx_scale.max(0.25)).clamp(-30.0, 30.0);
        1.0 / (1.0 + (-t).exp())
    } else if fx_scale < 0.0 {
        0.0
    } else {
        1.0
    };
    z_ln + eps * d
}
