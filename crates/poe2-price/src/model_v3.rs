//! Zero-copy, zero-ML-dependency pure-Rust runtime for the Wave-7/8 PoE 2 v4 pricing model
//! (`assets/pricing/price_model_v4.bin`, magic `POE2M4\0\0`, with backward support for `POE2M3`).
//!
//! Architecture:
//! - Reads packed little-endian `f32`/`f16` tables, baked PoB 2 base/mod/roll metadata,
//!   `TabM-8` (`HL-Gauss-64 + CORAL-36` and `Auto-MoE-12`), `Ord-CatBoost-24` oblivious trees,
//!   and `Ord-LGBM-24` / `Ord-XGBoost-24` binary trees directly from `&'static [u8]` embedded in
//!   `.rodata` via `include_bytes!` -> **0 KB Private_Dirty heap RAM**, 0 ms parse, with full
//!   structural bounds/acyclicity/float validation on lazy `OnceLock` init (plus IEEE CRC32 in
//!   debug/test builds).
//! - Extracts 306 clipboard-exact features (`210` static + `32` roll-percentile + `26` salted
//!   FNV-1a sparse pairwise-synergy linear + `14` Empirical-Bayes target encodings + `24`
//!   deterministic v4.1 interaction features).
//! - Fuses 0..1 calibrated model CDFs via Temperature-Calibrated MetaCDF + Pool-Adjacent-Violators
//!   (PAVA) isotonic monotonicity + Split-CQR `[Q25, Q75]` / `[Q10, Q90]` bounds in `~2 ms` on CPU.

use poe2_core::item_text::{
    clean_mod_multiline, collapse_ws, first_signed_num, normalize_mod_skeleton, parse_range_avg,
    strip_bracket_markup as strip_poe2_brackets,
};
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::OnceLock;

const PRICE_MODEL_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/pricing/price_model_v4.bin"
));

pub const N_CATS: usize = 25;
pub const N_DENSE_V2: usize = 119;
pub const N_STATIC_V3: usize = 210;
pub const N_ROLL_V3: usize = 32;
pub const N_LIN_V3: usize = 26;
pub const N_TE_V3: usize = 14;
pub const N_GBDT_V3: usize = N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3; // 282
pub const N_V4_INTER: usize = 24;
pub const N_GBDT_V4: usize = N_GBDT_V3 + N_V4_INTER; // 306

const KIND_TABM_HL_CORAL: u8 = 10;
const KIND_TABM_AUTOMOE: u8 = 11;
const KIND_ORD_CATBOOST: u8 = 12;
const KIND_ORD_LGBM: u8 = 13;

const MAX_V4_GRID: usize = 513;
const MAX_V4_H: usize = 512;
const MAX_V4_K: usize = 16;
const MAX_V4_BINS: usize = 128;
const MAX_V4_THRESH: usize = 64;
const MAX_V4_EXP: usize = 32;

const TK_BASE: u8 = 0;
const TK_STATE: u8 = 1;
const TK_MOD_PRES: u8 = 2;
const TK_MOD_TIER: u8 = 3;
const TK_MOD_MAG: u8 = 4;
const TK_SPEC: u8 = 5;
const TK_CAT_MOD: u8 = 6;
const TK_PAIR: u8 = 7;

const CANONICAL_CATS: [&str; N_CATS] = [
    "accessory.amulet",
    "accessory.belt",
    "accessory.ring",
    "armour.boots",
    "armour.buckler",
    "armour.chest",
    "armour.focus",
    "armour.gloves",
    "armour.helmet",
    "armour.quiver",
    "armour.shield",
    "jewel",
    "weapon.bow",
    "weapon.crossbow",
    "weapon.dagger",
    "weapon.onemace",
    "weapon.onesword",
    "weapon.sceptre",
    "weapon.spear",
    "weapon.staff",
    "weapon.talisman",
    "weapon.twomace",
    "weapon.twosword",
    "weapon.wand",
    "weapon.warstaff",
];

const V2_DOWNSIDE_PHRASES: [&str; 7] = [
    "reduced ",
    "less ",
    "slower ",
    "penalty",
    "cannot ",
    "deal no ",
    "take increased ",
];

const NON_PLAYER_PHRASES: [&str; 9] = [
    "minion",
    "totem",
    "enemies",
    "enemy",
    "ally",
    "allies",
    "presence",
    "companion",
    "spectre",
];

/// Exact mirror of `src/affix.rs::is_downside_mod` & `train_pricing_v3.py::BENEFICIAL_REDUCED_SUBSTRS`.
const BENEFICIAL_REDUCED_SUBSTRS: [&str; 28] = [
    "reduced attribute requirements",
    "reduced mana cost",
    "reduced cost of skills",
    "reduced flask charges used",
    "reduced reservation",
    "reduced slow potency",
    "reduced duration of ailments on you",
    "reduced effect of curses on you",
    "reduced reflected",
    "reduced damage taken",
    "reduced extra damage from critical",
    "reduced stun duration",
    "reduced ignite duration on you",
    "reduced chill duration on you",
    "reduced shock duration on you",
    "reduced freeze duration on you",
    "reduced bleed duration on you",
    "reduced poison duration on you",
    "reduced movement speed penalty",
    "reduced light radius",
    "reduced enemy",
    "enemies have reduced",
    "less damage taken",
    "less mana cost",
    "less duration of ailments on you",
    "less effect of curses on you",
    "less attribute requirements",
    "reduced spirit reservation",
];

const DEAD_MOD_SUBSTRS: [&str; 12] = [
    "thorns",
    "light radius",
    "per enemy killed",
    "reduced attribute requirements",
    "stun threshold",
    "stun recovery",
    "flask life recovery",
    "flask mana recovery",
    "bleed duration",
    "ignite duration",
    "chill duration",
    "shock duration",
];

const JEWEL_CLUSTER_KWDS: [&[&str]; 10] = [
    &["energy shield", "recharge", "faster start"],
    &["critical"],
    &[
        "physical damage",
        "attack speed",
        "melee",
        "mace",
        "sword",
        "axe",
        "spear",
        "quarterstaff",
        "bow",
        "crossbow",
    ],
    &[
        "spell damage",
        "cast speed",
        "fire damage",
        "cold damage",
        "lightning damage",
        "elemental damage",
        "penetrates",
    ],
    &["minion", "presence", "companion", "ally", "allies"],
    &[
        "armour",
        "block",
        "evasion",
        "deflection",
        "maximum fire",
        "maximum cold",
        "maximum lightning",
        "life",
    ],
    &["projectile", "quiver", "bow", "crossbow", "arrow", "pierce"],
    &[
        "ignite",
        "poison",
        "bleed",
        "shock",
        "freeze",
        "electrocute",
        "magnitude",
        "ailment",
        "chaos damage",
    ],
    &["rage", "warcry", "totem", "slam", "area of effect", "aftershock"],
    &[
        "movement speed",
        "skill speed",
        "cooldown",
        "duration",
        "rarity",
        "spirit",
        "reservation",
        "curse",
        "mark",
    ],
];

/// Controls which heads/models of the `POE2M4` (or legacy `POE2M3`) ensemble are evaluated:
/// - `Full`: all active models, computing full Split-CQR `[Q10, Q25, Q50, Q75, Q90]` and `nat_q50`.
/// - `PointOnly`: computes exact `q50_ln` and `nat_q50_ln`, using sigma bands instead of CQR tails.
/// - `RawPointOnly`: computes ONLY raw `q50_ln` (skips `cdf_nat` fusion and models with `raw_w == 0`),
///   used by the crafting profit simulator.
/// - `NatOnly`: computes ONLY `nat_q50_ln` (skips `cdf_raw` and models with `nat_w == 0`), used
///   when scoring live Trade2 comps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum V3EvalMode {
    Full,
    PointOnly,
    RawPointOnly,
    NatOnly,
}

/// Compact `Copy` prediction produced by the embedded `POE2M4` (or legacy `POE2M3`) model in
/// natural log-Exalt space at `ref_divine_ex` (shifted by `(live_div / ref_divine_ex).ln()`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct V3Prediction {
    pub ref_divine_ex: f64,
    pub q50_ln: f64,
    pub q25_ln: f64,
    pub q75_ln: f64,
    pub q10_ln: f64,
    pub q90_ln: f64,
    pub nat_q50_ln: f64,
    pub cat_sigma: f64,
    /// Cross-model epistemic standard deviation (log-Exalt) across the active `POE2M4`
    /// ensemble families (`TabM-HL`, `TabM-AutoMoE`, `CatBoost`, `LightGBM`, `XGBoost`).
    /// Spikes when an input (e.g. a synthetic post-craft splice) lands in an out-of-distribution
    /// region where model families disagree.
    pub family_sigma: f64,
    pub lin_h_total: f64,
}

#[derive(Debug, Clone, Copy)]
struct BaseInfo {
    req_level: f32,
    req_str: f32,
    req_dex: f32,
    req_int: f32,
    base_ar: f32,
    base_ev: f32,
    base_es: f32,
    base_block: f32,
    base_pdps: f32,
    base_aps: f32,
    base_crit: f32,
    base_spirit: f32,
    base_rank: f32,
}

#[derive(Debug, Clone, Copy)]
enum BoosterKind {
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
struct BeLayerOff {
    d_in: usize,
    d_out: usize,
    k_ens: usize,
    is_f16: bool,
    w_off: usize,
    r_off: usize,
    s_off: usize,
    b_off: usize,
}

#[derive(Debug, Clone, Copy)]
struct TabMTrunkOff {
    n_cats: usize,
    cat_dim: usize,
    h1: usize,
    h2: usize,
    cat_emb_off: usize,
    fc1: BeLayerOff,
    ln1w_off: usize,
    ln1b_off: usize,
    res_fc: BeLayerOff,
    res_lnw_off: usize,
    res_lnb_off: usize,
    fc2: BeLayerOff,
    ln2w_off: usize,
    ln2b_off: usize,
}

#[derive(Debug, Clone, Copy)]
struct OrdCbSub {
    bias: f32,
    scale: f32,
    n_trees: usize,
    splits_off: usize,
    leaves_off: usize,
}

#[derive(Debug, Clone, Copy)]
struct OrdLgbSub {
    init_score: f32,
    n_trees: usize,
    meta_off: usize,
    splits_off: usize,
    leaves_off: usize,
    bitmasks_off: usize,
}

#[derive(Debug, Clone)]
enum V4ModelKind {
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
    },
    OrdLgbm {
        thresh_off: usize,
        subs: Vec<OrdLgbSub>,
    },
}

struct V4Backend {
    grid_lo: f32,
    grid_hi: f32,
    grid: Vec<f32>,
    raw_w: Vec<f32>,
    raw_temp: Vec<f32>,
    nat_w: Vec<f32>,
    nat_temp: Vec<f32>,
    models: Vec<V4ModelKind>,
}

enum ModelBackend {
    V3 {
        blend_w: [f32; 6],
        blend_bias: f32,
        boosters: Vec<BoosterKind>,
    },
    V4(V4Backend),
}

pub struct Poe2M3Model {
    blob: &'static [u8],
    pub ref_divine_ex: f32,
    hash_seed: u32,
    cqr_50: f32,
    cqr_80: f32,
    // SEC_STATIC views
    base_off: usize,
    base_count: usize,
    base_names_blob: &'static [u8],
    mod_meta_off: usize,
    mod_meta_count: usize,
    roll_q_off: usize,
    roll_q_count: usize,
    roll_ms_off: usize,
    roll_ms_count: usize,
    // SEC_LINEAR views
    b_huber: f32,
    b_l1: f32,
    b_nat: f32,
    b_ridge: f32,
    cat_sigma: [f32; N_CATS + 1],
    tok_off: usize,
    tok_count: usize,
    // SEC_TE views
    med_g: f32,
    iqr_g: f32,
    te_off: usize,
    te_count: usize,
    // Backend (POE2M3 legacy boosters OR POE2M4 0..1 CDF ensemble)
    backend: ModelBackend,
}

impl fmt::Debug for Poe2M3Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Poe2M3Model")
            .field("ref_divine_ex", &self.ref_divine_ex)
            .field("base_count", &self.base_count)
            .field("mod_meta_count", &self.mod_meta_count)
            .field("tok_count", &self.tok_count)
            .finish_non_exhaustive()
    }
}

#[cold]
#[inline(never)]
fn f16_to_f32_special(sign: u32, exp: u32, frac: u32) -> f32 {
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let val = (frac as f32) * (1.0 / 16_777_216.0);
            if sign != 0 { -val } else { val }
        }
    } else {
        f32::from_bits(sign | 0x7F80_0000 | (frac << 13))
    }
}

#[inline]
fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    if exp != 0 && exp != 31 {
        f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
    } else {
        f16_to_f32_special(sign, exp, frac)
    }
}

/// Hardware AVX2 + FMA + F16C kernel for `POE2M4` TabM `k_ens == 8` FP16 BatchEnsemble layers.
/// Converts 4 FP16 weights per instruction via `_mm_cvtph_ps` and accumulates all 8 ensemble
/// lanes simultaneously via `_mm256_fmadd_ps`, giving ~3–5x TabM inference speedup with exact parity.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn eval_be_layer8_f16_avx2(
    b: &[u8],
    layer: BeLayerOff,
    xr: &[[f32; 8]],
    out: &mut [[f32; 8]],
) {
    use std::arch::x86_64::{
        _mm_cvtph_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtss_f32, _mm_storeu_ps,
        _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };
    let d_in = layer.d_in;
    let d_out = layer.d_out;
    let stride = d_in * 2;
    let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
    assert!(xr.len() >= d_in && out.len() >= d_out);

    let mut o = 0usize;
    while o + 4 <= d_out {
        let r0 = &w_all[o * stride..(o + 1) * stride];
        let r1 = &w_all[(o + 1) * stride..(o + 2) * stride];
        let r2 = &w_all[(o + 2) * stride..(o + 3) * stride];
        let r3 = &w_all[(o + 3) * stride..(o + 4) * stride];

        let mut a0 = _mm256_setzero_ps();
        let mut a1 = _mm256_setzero_ps();
        let mut a2 = _mm256_setzero_ps();
        let mut a3 = _mm256_setzero_ps();

        let mut i = 0usize;
        while i + 4 <= d_in {
            let off = i * 2;
            // SAFETY: `i + 3 < d_in <= xr.len()` and `off + 8 <= stride`.
            unsafe {
                let x0 = _mm256_loadu_ps(xr[i].as_ptr());
                let x1 = _mm256_loadu_ps(xr[i + 1].as_ptr());
                let x2 = _mm256_loadu_ps(xr[i + 2].as_ptr());
                let x3 = _mm256_loadu_ps(xr[i + 3].as_ptr());

                let mut wf0 = [0.0f32; 4];
                let mut wf1 = [0.0f32; 4];
                let mut wf2 = [0.0f32; 4];
                let mut wf3 = [0.0f32; 4];
                let u0 = i64::from_le_bytes(r0[off..off + 8].try_into().unwrap());
                let u1 = i64::from_le_bytes(r1[off..off + 8].try_into().unwrap());
                let u2 = i64::from_le_bytes(r2[off..off + 8].try_into().unwrap());
                let u3 = i64::from_le_bytes(r3[off..off + 8].try_into().unwrap());
                _mm_storeu_ps(wf0.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u0)));
                _mm_storeu_ps(wf1.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u1)));
                _mm_storeu_ps(wf2.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u2)));
                _mm_storeu_ps(wf3.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u3)));

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[0]), x0, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[0]), x0, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[0]), x0, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[0]), x0, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[1]), x1, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[1]), x1, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[1]), x1, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[1]), x1, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[2]), x2, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[2]), x2, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[2]), x2, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[2]), x2, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[3]), x3, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[3]), x3, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[3]), x3, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[3]), x3, a3);
            }
            i += 4;
        }
        while i < d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i < d_in <= xr.len()` and `off + 2 <= stride`.
            unsafe {
                let xv = _mm256_loadu_ps(xr[i].as_ptr());
                let w0 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(
                    u16::from_le_bytes([r0[off], r0[off + 1]]) as i32,
                )));
                let w1 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(
                    u16::from_le_bytes([r1[off], r1[off + 1]]) as i32,
                )));
                let w2 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(
                    u16::from_le_bytes([r2[off], r2[off + 1]]) as i32,
                )));
                let w3 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(
                    u16::from_le_bytes([r3[off], r3[off + 1]]) as i32,
                )));
                a0 = _mm256_fmadd_ps(_mm256_set1_ps(w0), xv, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(w1), xv, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(w2), xv, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(w3), xv, a3);
            }
            i += 1;
        }

        let mut s0 = [0.0f32; 8];
        let mut s1 = [0.0f32; 8];
        let mut s2 = [0.0f32; 8];
        let mut s3 = [0.0f32; 8];
        // SAFETY: AVX2 enabled by caller; `s0..s3` are valid 8-element `f32` stack arrays.
        unsafe {
            _mm256_storeu_ps(s0.as_mut_ptr(), a0);
            _mm256_storeu_ps(s1.as_mut_ptr(), a1);
            _mm256_storeu_ps(s2.as_mut_ptr(), a2);
            _mm256_storeu_ps(s3.as_mut_ptr(), a3);
        }
        for (dr, acc) in [(0usize, &s0), (1, &s1), (2, &s2), (3, &s3)] {
            let oo = o + dr;
            let out_row = &mut out[oo];
            for (k, &ak) in acc.iter().enumerate() {
                let idx = (k * d_out + oo) * 4;
                let s = read_f32(b, layer.s_off + idx);
                let bi = read_f32(b, layer.b_off + idx);
                out_row[k] = ak * s + bi;
            }
        }
        o += 4;
    }

    while o < d_out {
        let row = &w_all[o * stride..(o + 1) * stride];
        let mut acc = _mm256_setzero_ps();
        let mut i = 0usize;
        while i + 4 <= d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i + 3 < d_in <= xr.len()` and `off + 8 <= stride`.
            unsafe {
                let mut wf = [0.0f32; 4];
                let u = i64::from_le_bytes(row[off..off + 8].try_into().unwrap());
                _mm_storeu_ps(wf.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u)));
                acc = _mm256_fmadd_ps(_mm256_set1_ps(wf[0]), _mm256_loadu_ps(xr[i].as_ptr()), acc);
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[1]),
                    _mm256_loadu_ps(xr[i + 1].as_ptr()),
                    acc,
                );
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[2]),
                    _mm256_loadu_ps(xr[i + 2].as_ptr()),
                    acc,
                );
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[3]),
                    _mm256_loadu_ps(xr[i + 3].as_ptr()),
                    acc,
                );
            }
            i += 4;
        }
        while i < d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i < d_in <= xr.len()` and `off + 2 <= stride`.
            unsafe {
                let w = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(
                    u16::from_le_bytes([row[off], row[off + 1]]) as i32,
                )));
                acc = _mm256_fmadd_ps(_mm256_set1_ps(w), _mm256_loadu_ps(xr[i].as_ptr()), acc);
            }
            i += 1;
        }
        let mut buf = [0.0f32; 8];
        // SAFETY: AVX2 enabled by caller; `buf` is a valid 8-element `f32` stack array.
        unsafe {
            _mm256_storeu_ps(buf.as_mut_ptr(), acc);
        }
        let out_row = &mut out[o];
        for (k, &ak) in buf.iter().enumerate() {
            let idx = (k * d_out + o) * 4;
            let s = read_f32(b, layer.s_off + idx);
            let bi = read_f32(b, layer.b_off + idx);
            out_row[k] = ak * s + bi;
        }
        o += 1;
    }
}

#[inline]
fn read_f16(b: &[u8], off: usize) -> f32 {
    f16_to_f32(read_u16(b, off))
}

#[inline]
fn align4_checked(off: usize) -> Option<usize> {
    off.checked_add(3).map(|v| v & !3)
}

fn validate_oblivious_splits(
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
fn validate_standard_trees(
    blob: &[u8],
    n_trees: usize,
    n_splits: usize,
    n_leaves: usize,
    n_bitmasks: usize,
    meta_off: usize,
    splits_off: usize,
    n_feats: usize,
) -> Option<()> {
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
            if (flags & 1) != 0 && (thr_u32 as usize).checked_add(cw)? > n_bitmasks {
                return None;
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
    Some(())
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
    let w_bytes = d_out.checked_mul(d_in)?.checked_mul(if is_f16 { 2 } else { 4 })?;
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

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

#[inline]
fn read_f32(b: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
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

#[inline]
fn fnv1a_32_parts(parts: &[&[u8]], seed: u32) -> u32 {
    let mut h: u32 = 0x811c_9dc5 ^ seed;
    for &part in parts {
        for &b in part {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    h
}

/// Formats a small signed integer into a stack byte buffer without heap allocation.
#[inline]
fn fmt_i64_stack(v: i64, buf: &mut [u8; 24]) -> &[u8] {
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

pub fn model_v3() -> Option<&'static Poe2M3Model> {
    static MODEL: OnceLock<Option<Poe2M3Model>> = OnceLock::new();
    MODEL
        .get_or_init(|| Poe2M3Model::parse(PRICE_MODEL_BYTES))
        .as_ref()
}

impl Poe2M3Model {
    fn parse(blob: &'static [u8]) -> Option<Self> {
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
                        models.push(V4ModelKind::OrdCatBoost {
                            depth,
                            thresh_off,
                            subs,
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
                            validate_standard_trees(
                                blob,
                                n_trees,
                                n_splits,
                                n_leaves,
                                n_bitmasks,
                                meta_off,
                                splits_off,
                                N_GBDT_V4,
                            )?;
                            subs.push(OrdLgbSub {
                                init_score,
                                n_trees,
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
                        models.push(V4ModelKind::OrdLgbm { thresh_off, subs });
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
                        validate_standard_trees(
                            blob,
                            n_trees,
                            n_splits,
                            n_leaves,
                            n_bitmasks,
                            meta_off,
                            splits_off,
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

    #[inline]
    fn bsearch_entry(&self, base: usize, count: usize, stride: usize, target: u32) -> Option<usize> {
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + ((hi - lo) >> 1);
            let off = base + mid * stride;
            let k = read_u32(self.blob, off);
            if k < target {
                lo = mid + 1;
            } else if k > target {
                hi = mid;
            } else {
                return Some(off);
            }
        }
        None
    }

    #[inline]
    fn lookup_base(&self, base_low: &str) -> Option<BaseInfo> {
        let h = fnv1a_32_salted(base_low, self.hash_seed);
        let off = self.bsearch_entry(self.base_off, self.base_count, 56, h)?;
        let b = self.blob;
        Some(BaseInfo {
            req_level: read_f32(b, off + 4),
            req_str: read_f32(b, off + 8),
            req_dex: read_f32(b, off + 12),
            req_int: read_f32(b, off + 16),
            base_ar: read_f32(b, off + 20),
            base_ev: read_f32(b, off + 24),
            base_es: read_f32(b, off + 28),
            base_block: read_f32(b, off + 32),
            base_pdps: read_f32(b, off + 36),
            base_aps: read_f32(b, off + 40),
            base_crit: read_f32(b, off + 44),
            base_spirit: read_f32(b, off + 48),
            base_rank: read_f32(b, off + 52),
        })
    }

    /// Resolves Magic (`Cruel Gemini Bow of the Lynx`) & Normal (`Superior/Exceptional Gemini Bow`)
    /// clipboard base names back to canonical lowercase PoB 2 base name using longest-first scan.
    fn normalize_base_name(&self, raw_base: &str) -> String {
        let mut s = raw_base.trim().to_lowercase();
        if s.is_empty() {
            return s;
        }
        for pref in ["superior ", "exceptional ", "synthesised ", "corrupted "] {
            if let Some(rest) = s.strip_prefix(pref) {
                s = rest.trim().to_string();
            }
        }
        if self.lookup_base(&s).is_some() {
            return s;
        }
        if !self.base_names_blob.is_empty() {
            for slice in self.base_names_blob.split(|&b| b == 0) {
                if slice.is_empty() {
                    continue;
                }
                if let Ok(bn) = std::str::from_utf8(slice)
                    && s.contains(bn)
                {
                    return bn.to_string();
                }
            }
        }
        s
    }

    #[inline]
    fn lookup_mod_meta(&self, slot_g: &str, skel: &str) -> Option<(u8, u8, f32)> {
        let h = fnv1a_32_parts(&[slot_g.as_bytes(), b"::", skel.as_bytes()], self.hash_seed);
        let off = self.bsearch_entry(self.mod_meta_off, self.mod_meta_count, 12, h)?;
        Some((
            self.blob[off + 4],
            self.blob[off + 5],
            read_f32(self.blob, off + 8),
        ))
    }

    #[inline]
    fn lookup_roll_q(&self, cat: &str, skel: &str) -> Option<[f32; 6]> {
        let h_cm = fnv1a_32_parts(
            &[b"cm::", cat.as_bytes(), b"::", skel.as_bytes()],
            self.hash_seed,
        );
        let off = if let Some(o) = self.bsearch_entry(self.roll_q_off, self.roll_q_count, 28, h_cm) {
            o
        } else {
            let h_gm = fnv1a_32_parts(&[b"gm::", skel.as_bytes()], self.hash_seed);
            self.bsearch_entry(self.roll_q_off, self.roll_q_count, 28, h_gm)?
        };
        let b = self.blob;
        Some([
            read_f32(b, off + 4),
            read_f32(b, off + 8),
            read_f32(b, off + 12),
            read_f32(b, off + 16),
            read_f32(b, off + 20),
            read_f32(b, off + 24),
        ])
    }

    #[inline]
    fn lookup_roll_ms(&self, skel: &str) -> Option<(f32, f32)> {
        let h = fnv1a_32_salted(skel, self.hash_seed);
        let off = self.bsearch_entry(self.roll_ms_off, self.roll_ms_count, 12, h)?;
        Some((read_f32(self.blob, off + 4), read_f32(self.blob, off + 8)))
    }

    #[inline]
    fn roll_pct_and_z(&self, cat: &str, skel: &str, val: f64) -> (f64, f64) {
        if val <= 0.0 {
            return (0.5, 0.0);
        }
        let pct = if let Some(q) = self.lookup_roll_q(cat, skel) {
            let mut xs = [
                0.0f64,
                q[0] as f64,
                q[1] as f64,
                q[2] as f64,
                q[3] as f64,
                q[4] as f64,
                q[5] as f64,
                ((q[5] as f64) * 1.25).max((q[5] as f64) + 1.0),
            ];
            let ys = [0.0f64, 0.10, 0.25, 0.50, 0.75, 0.90, 0.95, 1.0];
            for j in 1..8 {
                if xs[j] <= xs[j - 1] {
                    xs[j] = xs[j - 1] + 1e-5;
                }
            }
            if val <= xs[0] {
                ys[0]
            } else if val >= xs[7] {
                ys[7]
            } else {
                let mut out = 0.5;
                for j in 1..8 {
                    if val <= xs[j] {
                        out = ys[j - 1] + ((val - xs[j - 1]) / (xs[j] - xs[j - 1])) * (ys[j] - ys[j - 1]);
                        break;
                    }
                }
                out
            }
        } else {
            0.5
        };
        let z = if let Some((m, s)) = self.lookup_roll_ms(skel) {
            ((val - (m as f64)) / (s as f64)).clamp(-4.0, 4.0)
        } else {
            0.0
        };
        (pct, z)
    }

    #[inline]
    fn lookup_token(&self, h: u32) -> Option<(u8, f32, f32, f32, f32)> {
        let off = self.bsearch_entry(self.tok_off, self.tok_count, 24, h)?;
        let b = self.blob;
        Some((
            b[off + 4],
            read_f32(b, off + 8),
            read_f32(b, off + 12),
            read_f32(b, off + 16),
            read_f32(b, off + 20),
        ))
    }

    #[inline]
    fn lookup_te(&self, h: u32) -> Option<(f32, f32, f32)> {
        let off = self.bsearch_entry(self.te_off, self.te_count, 16, h)?;
        let b = self.blob;
        Some((
            read_f32(b, off + 4),
            read_f32(b, off + 8),
            read_f32(b, off + 12),
        ))
    }

    fn eval_booster(&self, booster: BoosterKind, x: &[f32; N_GBDT_V3]) -> f64 {
        let b = self.blob;
        match booster {
            BoosterKind::Standard {
                init_score,
                n_trees,
                meta_off,
                splits_off,
                leaves_off,
                bitmasks_off,
            } => {
                let mut acc = init_score as f64;
                for t in 0..n_trees {
                    let m_off = meta_off + t * 12;
                    let sp_base = read_u32(b, m_off) as usize;
                    let lv_base = read_u32(b, m_off + 4) as usize;
                    let n_sp = read_u16(b, m_off + 8);
                    if n_sp == 0 {
                        acc += read_f32(b, leaves_off + lv_base * 4) as f64;
                        continue;
                    }
                    let mut cur: i32 = 0;
                    while cur >= 0 {
                        let s_off = splits_off + (sp_base + (cur as usize)) * 16;
                        let feat = read_u16(b, s_off) as usize;
                        let flags = b[s_off + 2];
                        let cw = b[s_off + 3] as usize;
                        let thr_u32 = read_u32(b, s_off + 4);
                        let lref = read_i32(b, s_off + 8);
                        let rref = read_i32(b, s_off + 12);
                        let v = x[feat];
                        if (flags & 1) != 0 {
                            let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                            let go_l = if iv >= 0 {
                                let wi = (iv as usize) >> 5;
                                let bi = (iv as usize) & 31;
                                wi < cw && ((read_u32(b, bitmasks_off + (thr_u32 as usize + wi) * 4) >> bi) & 1) != 0
                            } else {
                                false
                            };
                            cur = if go_l { lref } else { rref };
                        } else if !v.is_finite() {
                            cur = if (flags & 2) != 0 { lref } else { rref };
                        } else {
                            let thr_f = f32::from_bits(thr_u32);
                            let go_l = if (flags & 4) != 0 {
                                v < thr_f
                            } else {
                                v <= thr_f
                            };
                            cur = if go_l { lref } else { rref };
                        }
                    }
                    let leaf_idx = (-(cur + 1)) as usize;
                    acc += read_f32(b, leaves_off + (lv_base + leaf_idx) * 4) as f64;
                }
                acc
            }
            BoosterKind::Oblivious {
                bias,
                scale,
                n_trees,
                depth,
                splits_off,
                leaves_off,
            } => {
                let mut acc = 0.0f64;
                let stride = 1usize << depth;
                for t in 0..n_trees {
                    let mut idx = 0usize;
                    let sb = t * depth;
                    for d in 0..depth {
                        let s_off = splits_off + (sb + d) * 8;
                        let feat = read_u16(b, s_off) as usize;
                        let border = read_f32(b, s_off + 4);
                        if x[feat] > border {
                            idx |= 1usize << d;
                        }
                    }
                    acc += read_f32(b, leaves_off + (t * stride + idx) * 4) as f64;
                }
                (bias as f64) + (scale as f64) * acc
            }
            BoosterKind::ResMlp {
                d_in,
                h1,
                h2,
                skip_col,
                data_off,
            } => {
                let mut off = data_off;
                let mu_off = off;
                off += d_in * 4;
                let inv_off = off;
                off += d_in * 4;
                let w1_off = off;
                off += h1 * d_in * 4;
                let b1_off = off;
                off += h1 * 4;
                let ln1w_off = off;
                off += h1 * 4;
                let ln1b_off = off;
                off += h1 * 4;
                let w2_off = off;
                off += h2 * h1 * 4;
                let b2_off = off;
                off += h2 * 4;
                let ln2w_off = off;
                off += h2 * 4;
                let ln2b_off = off;
                off += h2 * 4;
                let w3_off = off;
                off += h2 * 4;
                let b3 = read_f32(b, off);

                let mut xs = [0.0f32; N_GBDT_V3];
                for i in 0..d_in {
                    let v = if x[i].is_finite() { x[i] } else { 0.0 };
                    let mu = read_f32(b, mu_off + i * 4);
                    let inv = read_f32(b, inv_off + i * 4);
                    xs[i] = ((v - mu) * inv).clamp(-8.0, 8.0);
                }

                // Layer 1: Linear -> LayerNorm -> SiLU
                let mut z1 = [0.0f32; 512];
                let mut m1 = 0.0f64;
                for (r, z1_slot) in z1.iter_mut().enumerate().take(h1) {
                    let row_off = w1_off + r * d_in * 4;
                    let mut sum = read_f32(b, b1_off + r * 4);
                    for (c, &xv) in xs.iter().enumerate().take(d_in) {
                        sum += read_f32(b, row_off + c * 4) * xv;
                    }
                    *z1_slot = sum;
                    m1 += sum as f64;
                }
                m1 /= h1 as f64;
                let mut v1 = 0.0f64;
                for &zv in z1.iter().take(h1) {
                    let d = (zv as f64) - m1;
                    v1 += d * d;
                }
                v1 /= h1 as f64;
                let inv_std1 = 1.0 / (v1 + 1e-5).sqrt();
                for (r, z1_slot) in z1.iter_mut().enumerate().take(h1) {
                    let norm = (((*z1_slot as f64) - m1) * inv_std1) as f32
                        * read_f32(b, ln1w_off + r * 4)
                        + read_f32(b, ln1b_off + r * 4);
                    *z1_slot = norm / (1.0 + (-norm.clamp(-30.0, 30.0)).exp());
                }

                // Layer 2: Linear -> LayerNorm -> SiLU
                let mut z2 = [0.0f32; 512];
                let mut m2 = 0.0f64;
                for (r, z2_slot) in z2.iter_mut().enumerate().take(h2) {
                    let row_off = w2_off + r * h1 * 4;
                    let mut sum = read_f32(b, b2_off + r * 4);
                    for (c, &hv) in z1.iter().enumerate().take(h1) {
                        sum += read_f32(b, row_off + c * 4) * hv;
                    }
                    *z2_slot = sum;
                    m2 += sum as f64;
                }
                m2 /= h2 as f64;
                let mut v2 = 0.0f64;
                for &zv in z2.iter().take(h2) {
                    let d = (zv as f64) - m2;
                    v2 += d * d;
                }
                v2 /= h2 as f64;
                let inv_std2 = 1.0 / (v2 + 1e-5).sqrt();
                let mut dot3 = 0.0f64;
                for (r, &zv) in z2.iter().enumerate().take(h2) {
                    let norm = (((zv as f64) - m2) * inv_std2) as f32
                        * read_f32(b, ln2w_off + r * 4)
                        + read_f32(b, ln2b_off + r * 4);
                    let h_r = norm / (1.0 + (-norm.clamp(-30.0, 30.0)).exp());
                    dot3 += (read_f32(b, w3_off + r * 4) as f64) * (h_r as f64);
                }
                let sk = if x[skip_col].is_finite() {
                    x[skip_col] as f64
                } else {
                    3.0
                };
                sk + dot3 + (b3 as f64)
            }
        }
    }

    fn predict(
        &self,
        dense_static: &[f32; N_STATIC_V3],
        roll_dense: &[f32; N_ROLL_V3],
        tokens: &[(u32, f32)],
        te_hashes: &[Option<u32>; 7],
        mode: V3EvalMode,
    ) -> V3Prediction {
        // 1. Sparse FNV-1a Linear accumulation (exact mirror of SparseLinearV3Prod::transform).
        // Zero-allocation stack sort + coalesce for normal items (<= 192 matched tokens),
        // with Vec fallback for unusually large token lists.
        type TokAcc = (u32, u8, f64, f32, f32, f32, f32);
        const STACK_CAP: usize = 192;
        let mut stack_buf: [TokAcc; STACK_CAP] = [(0, 0, 0.0, 0.0, 0.0, 0.0, 0.0); STACK_CAP];
        let mut stack_len = 0usize;
        let mut heap_buf: Vec<TokAcc> = Vec::new();
        for &(h, raw_v) in tokens {
            let Some((kd, wh, wl, wn, wr)) = self.lookup_token(h) else {
                continue;
            };
            let vv = (raw_v as f64).min(3.0);
            let entry = (h, kd, vv, wh, wl, wn, wr);
            if heap_buf.is_empty() && stack_len < STACK_CAP {
                stack_buf[stack_len] = entry;
                stack_len += 1;
            } else {
                if heap_buf.is_empty() {
                    heap_buf.reserve(tokens.len().max(STACK_CAP + 16));
                    heap_buf.extend_from_slice(&stack_buf[..stack_len]);
                }
                heap_buf.push(entry);
            }
        }
        let slice: &mut [TokAcc] = if !heap_buf.is_empty() {
            &mut heap_buf
        } else {
            &mut stack_buf[..stack_len]
        };
        slice.sort_unstable_by_key(|e| e.0);
        let mut unique_len = 0usize;
        for i in 0..slice.len() {
            if unique_len > 0 && slice[unique_len - 1].0 == slice[i].0 {
                slice[unique_len - 1].2 += slice[i].2;
            } else {
                slice[unique_len] = slice[i];
                unique_len += 1;
            }
        }

        let mut s_base = 0.0f64;
        let mut s_state = 0.0f64;
        let mut s_pres = 0.0f64;
        let mut s_tier = 0.0f64;
        let mut s_mag = 0.0f64;
        let mut s_spec = 0.0f64;
        let mut s_cm = 0.0f64;
        let mut s_pair = 0.0f64;
        let mut l1_tot = 0.0f64;
        let mut l1_mod = 0.0f64;
        let mut l1_pair = 0.0f64;
        let mut nat_tot = 0.0f64;
        let mut ridge_tot = 0.0f64;
        let mut top1 = -99.0f64;
        let mut top2 = -99.0f64;
        let mut top3 = -99.0f64;
        let mut top1_pair = -99.0f64;
        let mut min1 = 99.0f64;
        let mut pos_sum = 0.0f64;
        let mut neg_sum = 0.0f64;
        let mut n_pos = 0.0f64;
        let mut n_neg = 0.0f64;
        let mut pair_pos = 0.0f64;

        for &(_h, kd, v, wh, wl, wn, wr) in &slice[..unique_len] {
            let ch = (wh as f64) * v;
            let cl = (wl as f64) * v;
            nat_tot += (wn as f64) * v;
            ridge_tot += (wr as f64) * v;
            l1_tot += cl;
            match kd {
                TK_BASE => s_base += ch,
                TK_STATE => s_state += ch,
                TK_MOD_PRES => {
                    s_pres += ch;
                    l1_mod += cl;
                }
                TK_MOD_TIER => {
                    s_tier += ch;
                    l1_mod += cl;
                }
                TK_MOD_MAG => {
                    s_mag += ch;
                    l1_mod += cl;
                }
                TK_SPEC => s_spec += ch,
                TK_CAT_MOD => {
                    s_cm += ch;
                    l1_mod += cl;
                }
                TK_PAIR => {
                    s_pair += ch;
                    l1_pair += cl;
                    if ch > top1_pair {
                        top1_pair = ch;
                    }
                    if ch > 0.03 {
                        pair_pos += ch;
                    }
                }
                _ => {}
            }
            if matches!(kd, TK_MOD_PRES | TK_MOD_TIER | TK_MOD_MAG | TK_SPEC | TK_CAT_MOD) {
                if ch > top1 {
                    top3 = top2;
                    top2 = top1;
                    top1 = ch;
                } else if ch > top2 {
                    top3 = top2;
                    top2 = ch;
                } else if ch > top3 {
                    top3 = ch;
                }
                if ch < min1 {
                    min1 = ch;
                }
                if ch > 0.04 {
                    pos_sum += ch;
                    n_pos += 1.0;
                } else if ch < -0.04 {
                    neg_sum += ch;
                    n_neg += 1.0;
                }
            }
        }

        let h_tot = (self.b_huber as f64)
            + s_base
            + s_state
            + s_pres
            + s_tier
            + s_mag
            + s_spec
            + s_cm
            + s_pair;
        let l1_full = (self.b_l1 as f64) + l1_tot;
        let nat_full = (self.b_nat as f64) + nat_tot;
        let ridge_full = (self.b_ridge as f64) + ridge_tot;
        let lin_vec: [f32; N_LIN_V3] = [
            h_tot as f32,
            s_base as f32,
            s_state as f32,
            s_pres as f32,
            s_tier as f32,
            s_mag as f32,
            s_spec as f32,
            s_cm as f32,
            s_pair as f32,
            if top1 < -90.0 { 0.0 } else { top1 as f32 },
            if top2 < -90.0 { 0.0 } else { top2 as f32 },
            if top3 < -90.0 { 0.0 } else { top3 as f32 },
            if min1 > 90.0 { 0.0 } else { min1 as f32 },
            if top1_pair < -90.0 { 0.0 } else { top1_pair as f32 },
            pos_sum as f32,
            neg_sum as f32,
            n_pos as f32,
            n_neg as f32,
            pair_pos as f32,
            l1_full as f32,
            l1_mod as f32,
            l1_pair as f32,
            nat_full as f32,
            ridge_full as f32,
            (l1_full - h_tot) as f32,
            (nat_full - h_tot) as f32,
        ];

        // 2. Empirical-Bayes TE lookup: [cat, base, cri, cstate, copen, ct1, bi]
        let (c_m, c_i, _) = te_hashes[0]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((self.med_g, self.iqr_g, 0.0));
        let (b_m, b_i, b_ln) = te_hashes[1]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (cri_m, cri_i, _) = te_hashes[2]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (cs_m, _, _) = te_hashes[3]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (co_m, co_i, _) = te_hashes[4]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (ct1_m, ct1_i, _) = te_hashes[5]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (bi_m, bi_i, _) = te_hashes[6]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((b_m, b_i, 0.0));
        let te_vec: [f32; N_TE_V3] = [
            c_m, c_i, b_m, b_i, b_ln, cri_m, cri_i, cs_m, co_m, co_i, ct1_m, ct1_i, bi_m, bi_i,
        ];

        let mut x = [0.0f32; N_GBDT_V3];
        x[..N_STATIC_V3].copy_from_slice(dense_static);
        x[N_STATIC_V3..N_STATIC_V3 + N_ROLL_V3].copy_from_slice(roll_dense);
        x[N_STATIC_V3 + N_ROLL_V3..N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3].copy_from_slice(&lin_vec);
        x[N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3..].copy_from_slice(&te_vec);

        let cid = dense_static[0].round() as i32;
        let sigma = if (0..N_CATS as i32).contains(&cid) {
            self.cat_sigma[cid as usize] as f64
        } else {
            self.cat_sigma[N_CATS] as f64
        };

        let (q50, q25, q75, q10, q90, nat_q50, family_sigma) = match &self.backend {
            ModelBackend::V4(v4) => {
                let x306 = append_v4_interactions(&x);
                self.predict_v4(v4, &x306, sigma, mode)
            }
            ModelBackend::V3 {
                blend_w,
                blend_bias,
                boosters,
            } => match mode {
                V3EvalMode::NatOnly => {
                    let nat = self.eval_booster(boosters[4], &x);
                    let half50 = (0.6745 * sigma).max(0.08);
                    let half80 = (1.2816 * sigma).max(half50);
                    (
                        nat,
                        nat - half50,
                        nat + half50,
                        nat - half80,
                        nat + half80,
                        nat,
                        0.0,
                    )
                }
                V3EvalMode::PointOnly | V3EvalMode::RawPointOnly => {
                    let mut ps = [0.0f64; 6];
                    for (i, slot) in ps.iter_mut().enumerate() {
                        *slot = self.eval_booster(boosters[i], &x);
                    }
                    let mut q50 = *blend_bias as f64;
                    for i in 0..6 {
                        q50 += (blend_w[i] as f64) * ps[i];
                    }
                    let half50 = (0.6745 * sigma).max(0.08);
                    let half80 = (1.2816 * sigma).max(half50);
                    (
                        q50,
                        q50 - half50,
                        q50 + half50,
                        q50 - half80,
                        q50 + half80,
                        ps[4],
                        0.0,
                    )
                }
                V3EvalMode::Full => {
                    let mut ps = [0.0f64; 6];
                    for (i, slot) in ps.iter_mut().enumerate() {
                        *slot = self.eval_booster(boosters[i], &x);
                    }
                    let mut q50 = *blend_bias as f64;
                    for i in 0..6 {
                        q50 += (blend_w[i] as f64) * ps[i];
                    }
                    let q25_r = self.eval_booster(boosters[6], &x).min(q50 - 0.12);
                    let q75_r = self.eval_booster(boosters[7], &x).max(q50 + 0.12);
                    let q25 = (q25_r - self.cqr_50 as f64).min(q50 - 0.08);
                    let q75 = (q75_r + self.cqr_50 as f64).max(q50 + 0.08);
                    let q10 = (q25_r - self.cqr_80 as f64).min(q25);
                    let q90 = (q75_r + self.cqr_80 as f64).max(q75);
                    (q50, q25, q75, q10, q90, ps[4], 0.0)
                }
            },
        };

        V3Prediction {
            ref_divine_ex: self.ref_divine_ex as f64,
            q50_ln: q50,
            q25_ln: q25,
            q75_ln: q75,
            q10_ln: q10,
            q90_ln: q90,
            nat_q50_ln: nat_q50,
            cat_sigma: sigma,
            family_sigma,
            lin_h_total: h_tot,
        }
    }

    // -----------------------------------------------------------------------
    // Zero-Copy POE2M4 0..1 CDF Runtime (Compact Stack + AVX2 BatchEnsemble)
    // -----------------------------------------------------------------------

    fn eval_be_layer8(
        &self,
        layer: BeLayerOff,
        x: &[[f32; 8]],
        xr: &mut [[f32; 8]],
        out: &mut [[f32; 8]],
    ) {
        let b = self.blob;
        let d_in = layer.d_in;
        let d_out = layer.d_out;
        let k_ens = layer.k_ens;
        for k in 0..k_ens {
            let r_base = layer.r_off + k * d_in * 4;
            for i in 0..d_in {
                xr[i][k] = x[i][k] * read_f32(b, r_base + i * 4);
            }
        }
        if layer.is_f16 && k_ens == 8 {
            #[cfg(target_arch = "x86_64")]
            if std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
                && std::arch::is_x86_feature_detected!("f16c")
            {
                // SAFETY: Runtime CPUID verified AVX2, FMA, and F16C support, and slice bounds
                // are checked inside `eval_be_layer8_f16_avx2`.
                unsafe {
                    eval_be_layer8_f16_avx2(b, layer, xr, out);
                }
                return;
            }
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            let mut o = 0usize;
            while o + 4 <= d_out {
                let r0 = &w_all[o * stride..(o + 1) * stride];
                let r1 = &w_all[(o + 1) * stride..(o + 2) * stride];
                let r2 = &w_all[(o + 2) * stride..(o + 3) * stride];
                let r3 = &w_all[(o + 3) * stride..(o + 4) * stride];
                let mut a0 = [0.0f32; 8];
                let mut a1 = [0.0f32; 8];
                let mut a2 = [0.0f32; 8];
                let mut a3 = [0.0f32; 8];
                for ((((c0, c1), c2), c3), xr_row) in r0
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(r1.as_chunks::<2>().0.iter())
                    .zip(r2.as_chunks::<2>().0.iter())
                    .zip(r3.as_chunks::<2>().0.iter())
                    .zip(xr.iter().take(d_in))
                {
                    let w0 = f16_to_f32(u16::from_le_bytes(*c0));
                    let w1 = f16_to_f32(u16::from_le_bytes(*c1));
                    let w2 = f16_to_f32(u16::from_le_bytes(*c2));
                    let w3 = f16_to_f32(u16::from_le_bytes(*c3));
                    for k in 0..8 {
                        let xv = xr_row[k];
                        a0[k] += w0 * xv;
                        a1[k] += w1 * xv;
                        a2[k] += w2 * xv;
                        a3[k] += w3 * xv;
                    }
                }
                for (dr, acc) in [(0usize, &a0), (1, &a1), (2, &a2), (3, &a3)] {
                    let oo = o + dr;
                    let out_row = &mut out[oo];
                    for (k, &ak) in acc.iter().enumerate() {
                        let idx = (k * d_out + oo) * 4;
                        let s = read_f32(b, layer.s_off + idx);
                        let bi = read_f32(b, layer.b_off + idx);
                        out_row[k] = ak * s + bi;
                    }
                }
                o += 4;
            }
            while o < d_out {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..8 {
                        acc[k] += w * xr_row[k];
                    }
                }
                let out_row = &mut out[o];
                for (k, &ak) in acc.iter().enumerate() {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
                o += 1;
            }
            return;
        }
        if layer.is_f16 {
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        } else {
            let stride = d_in * 4;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<4>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f32::from_le_bytes(*c);
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        }
    }

    fn layernorm_silu8(
        &self,
        buf: &mut [[f32; 8]],
        dim: usize,
        k_ens: usize,
        lw_off: usize,
        lb_off: usize,
    ) {
        let b = self.blob;
        let inv_d = 1.0 / (dim as f64);
        let mut mean = [0.0f64; 8];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                mean[k] += row[k] as f64;
            }
        }
        for m in mean.iter_mut().take(k_ens) {
            *m *= inv_d;
        }
        let mut var = [0.0f64; 8];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                let d = (row[k] as f64) - mean[k];
                var[k] += d * d;
            }
        }
        let mut inv_sd = [0.0f64; 8];
        for k in 0..k_ens {
            inv_sd[k] = 1.0 / (var[k] * inv_d + 1e-5).sqrt();
        }
        for (o, row) in buf.iter_mut().enumerate().take(dim) {
            let lw = read_f32(b, lw_off + o * 4) as f64;
            let lb = read_f32(b, lb_off + o * 4) as f64;
            for k in 0..k_ens {
                let xn = (((row[k] as f64) - mean[k]) * inv_sd[k]) * lw + lb;
                let sig = 1.0 / (1.0 + (-xn.clamp(-30.0, 30.0)).exp());
                row[k] = (xn * sig) as f32;
            }
        }
    }

    /// Runs the TabM residual trunk using 3 compact 16 KiB buffers (`48 KiB` total stack instead
    /// of ~220 KiB) and leaves the final hidden state in `buf[..trunk.h2]`.
    #[allow(clippy::too_many_arguments)]
    fn eval_tabm_trunk8(
        &self,
        x306: &[f32; N_GBDT_V4],
        d_num: usize,
        k_ens: usize,
        mu_off: usize,
        inv_sd_off: usize,
        trunk: TabMTrunkOff,
        h: &mut [[f32; 8]; MAX_V4_H],
        buf: &mut [[f32; 8]; MAX_V4_H],
        xr: &mut [[f32; 8]; MAX_V4_H],
    ) {
        let b = self.blob;
        let cid = if x306[0].is_finite() {
            (x306[0].round() as i64).clamp(0, (trunk.n_cats - 1) as i64) as usize
        } else {
            0
        };
        let d_in0 = d_num + trunk.cat_dim;

        for i in 0..d_num {
            let mu = read_f32(b, mu_off + i * 4);
            let inv = read_f32(b, inv_sd_off + i * 4);
            let xi = if x306[i + 1].is_finite() {
                x306[i + 1]
            } else {
                0.0
            };
            let z = (xi - mu) * inv;
            let v = if z.is_finite() { z.clamp(-8.0, 8.0) } else { 0.0 };
            buf[i][..k_ens].fill(v);
        }
        let emb_row = trunk.cat_emb_off + cid * trunk.cat_dim * 2;
        for c in 0..trunk.cat_dim {
            let v = read_f16(b, emb_row + c * 2);
            let v = if v.is_finite() { v } else { 0.0 };
            buf[d_num + c][..k_ens].fill(v);
        }

        // fc1 -> ln1 -> SiLU (reads `buf[..d_in0]`, writes `h[..h1]`; `buf` is now free!)
        self.eval_be_layer8(trunk.fc1, &buf[..d_in0], &mut xr[..d_in0], &mut h[..trunk.h1]);
        self.layernorm_silu8(h, trunk.h1, k_ens, trunk.ln1w_off, trunk.ln1b_off);

        // residual: h += 0.5 * silu(res_ln(res_fc(h))) (reuses `buf[..h1]` as res_buf)
        self.eval_be_layer8(
            trunk.res_fc,
            &h[..trunk.h1],
            &mut xr[..trunk.h1],
            &mut buf[..trunk.h1],
        );
        self.layernorm_silu8(buf, trunk.h1, k_ens, trunk.res_lnw_off, trunk.res_lnb_off);
        for o in 0..trunk.h1 {
            for k in 0..k_ens {
                h[o][k] += 0.5 * buf[o][k];
            }
        }

        // fc2 -> ln2 -> SiLU (reads `h[..h1]`, writes final hidden state into `buf[..h2]`)
        self.eval_be_layer8(
            trunk.fc2,
            &h[..trunk.h1],
            &mut xr[..trunk.h1],
            &mut buf[..trunk.h2],
        );
        self.layernorm_silu8(buf, trunk.h2, k_ens, trunk.ln2w_off, trunk.ln2b_off);
    }

    #[cold]
    #[inline(never)]
    fn eval_be_layer_wide(
        &self,
        layer: BeLayerOff,
        x: &[[f32; MAX_V4_K]],
        xr: &mut [[f32; MAX_V4_K]],
        out: &mut [[f32; MAX_V4_K]],
    ) {
        let b = self.blob;
        let d_in = layer.d_in;
        let d_out = layer.d_out;
        let k_ens = layer.k_ens;
        for k in 0..k_ens {
            let r_base = layer.r_off + k * d_in * 4;
            for i in 0..d_in {
                xr[i][k] = x[i][k] * read_f32(b, r_base + i * 4);
            }
        }
        if layer.is_f16 {
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; MAX_V4_K];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        } else {
            let stride = d_in * 4;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; MAX_V4_K];
                for (c, xr_row) in row.as_chunks::<4>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f32::from_le_bytes(*c);
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn layernorm_silu_wide(
        &self,
        buf: &mut [[f32; MAX_V4_K]],
        dim: usize,
        k_ens: usize,
        lw_off: usize,
        lb_off: usize,
    ) {
        let b = self.blob;
        let inv_d = 1.0 / (dim as f64);
        let mut mean = [0.0f64; MAX_V4_K];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                mean[k] += row[k] as f64;
            }
        }
        for m in mean.iter_mut().take(k_ens) {
            *m *= inv_d;
        }
        let mut var = [0.0f64; MAX_V4_K];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                let d = (row[k] as f64) - mean[k];
                var[k] += d * d;
            }
        }
        let mut inv_sd = [0.0f64; MAX_V4_K];
        for k in 0..k_ens {
            inv_sd[k] = 1.0 / (var[k] * inv_d + 1e-5).sqrt();
        }
        for (o, row) in buf.iter_mut().enumerate().take(dim) {
            let lw = read_f32(b, lw_off + o * 4) as f64;
            let lb = read_f32(b, lb_off + o * 4) as f64;
            for k in 0..k_ens {
                let xn = (((row[k] as f64) - mean[k]) * inv_sd[k]) * lw + lb;
                let sig = 1.0 / (1.0 + (-xn.clamp(-30.0, 30.0)).exp());
                row[k] = (xn * sig) as f32;
            }
        }
    }

    /// Cold fallback for future models with `9 <= k_ens <= 16`; heap-boxed so it never inflates
    /// the hot `k_ens <= 8` stack frame on worker threads.
    #[cold]
    #[inline(never)]
    fn eval_tabm_wide_cdf(
        &self,
        v4: &V4Backend,
        model: &V4ModelKind,
        x306: &[f32; N_GBDT_V4],
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = v4.grid.len();
        let mut h = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];
        let mut buf = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];
        let mut xr = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];

        let run_trunk = |d_num: usize,
                         k_ens: usize,
                         mu_off: usize,
                         inv_sd_off: usize,
                         trunk: TabMTrunkOff,
                         h: &mut [[f32; MAX_V4_K]],
                         buf: &mut [[f32; MAX_V4_K]],
                         xr: &mut [[f32; MAX_V4_K]]| {
            let cid = if x306[0].is_finite() {
                (x306[0].round() as i64).clamp(0, (trunk.n_cats - 1) as i64) as usize
            } else {
                0
            };
            let d_in0 = d_num + trunk.cat_dim;
            for i in 0..d_num {
                let mu = read_f32(b, mu_off + i * 4);
                let inv = read_f32(b, inv_sd_off + i * 4);
                let xi = if x306[i + 1].is_finite() {
                    x306[i + 1]
                } else {
                    0.0
                };
                let z = (xi - mu) * inv;
                let v = if z.is_finite() { z.clamp(-8.0, 8.0) } else { 0.0 };
                buf[i][..k_ens].fill(v);
            }
            let emb_row = trunk.cat_emb_off + cid * trunk.cat_dim * 2;
            for c in 0..trunk.cat_dim {
                let v = read_f16(b, emb_row + c * 2);
                let v = if v.is_finite() { v } else { 0.0 };
                buf[d_num + c][..k_ens].fill(v);
            }
            self.eval_be_layer_wide(trunk.fc1, &buf[..d_in0], &mut xr[..d_in0], &mut h[..trunk.h1]);
            self.layernorm_silu_wide(h, trunk.h1, k_ens, trunk.ln1w_off, trunk.ln1b_off);
            self.eval_be_layer_wide(
                trunk.res_fc,
                &h[..trunk.h1],
                &mut xr[..trunk.h1],
                &mut buf[..trunk.h1],
            );
            self.layernorm_silu_wide(buf, trunk.h1, k_ens, trunk.res_lnw_off, trunk.res_lnb_off);
            for o in 0..trunk.h1 {
                for k in 0..k_ens {
                    h[o][k] += 0.5 * buf[o][k];
                }
            }
            self.eval_be_layer_wide(
                trunk.fc2,
                &h[..trunk.h1],
                &mut xr[..trunk.h1],
                &mut buf[..trunk.h2],
            );
            self.layernorm_silu_wide(buf, trunk.h2, k_ens, trunk.ln2w_off, trunk.ln2b_off);
        };

        match model {
            V4ModelKind::TabMHlCoral {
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
            } => {
                run_trunk(*d_num, *k_ens, *mu_off, *inv_sd_off, *trunk, &mut h, &mut buf, &mut xr);
                let mut hl_log = vec![[0.0f32; MAX_V4_K]; *n_hl];
                self.eval_be_layer_wide(
                    *hl_head,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut hl_log[..*n_hl],
                );
                let mut p_hl = [0.0f64; MAX_V4_BINS];
                let inv_k = 1.0 / (*k_ens as f64);
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in hl_log.iter().take(*n_hl) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_BINS];
                    for j in 0..*n_hl {
                        let e = ((hl_log[j][k] as f64) - mx).exp();
                        exps[j] = e;
                        sum_e += e;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for j in 0..*n_hl {
                        p_hl[j] += exps[j] * inv_s;
                    }
                }
                let mut edges = [0.0f32; MAX_V4_BINS + 1];
                for (j, slot) in edges.iter_mut().enumerate().take(*n_hl + 1) {
                    *slot = read_f32(b, *edges_off + j * 4);
                }
                let mut hl_cdf = [0.0f32; MAX_V4_GRID];
                interp_edges_cdf_to_grid(&edges[..=*n_hl], &p_hl[..*n_hl], &v4.grid, &mut hl_cdf);

                let mut cw_out = [[0.0f32; MAX_V4_K]; 1];
                self.eval_be_layer_wide(*coral_w, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut cw_out);
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (c, s_slot) in surv.iter_mut().enumerate().take(*n_coral) {
                    let mut acc = 0.0f64;
                    for (k, &cw_k) in cw_out[0].iter().enumerate().take(*k_ens) {
                        let cb = read_f32(b, *coral_b_off + (k * *n_coral + c) * 4) as f64;
                        let lg = ((cw_k as f64) + cb).clamp(-30.0, 30.0);
                        acc += 1.0 / (1.0 + (-lg).exp());
                    }
                    *s_slot = acc * inv_k;
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (c, slot) in thresh.iter_mut().enumerate().take(*n_coral) {
                    *slot = read_f32(b, *coral_thresh_off + c * 4);
                }
                let mut coral_cdf = [0.0f32; MAX_V4_GRID];
                survival_pava_to_grid_cdf(
                    &mut surv[..*n_coral],
                    &thresh[..*n_coral],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    &mut coral_cdf,
                );
                let hw = *hl_weight;
                let cw = 1.0 - hw;
                for g in 0..n_grid {
                    out_cdf[g] = hw * hl_cdf[g] + cw * coral_cdf[g];
                }
            }
            V4ModelKind::TabMAutoMoE {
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
            } => {
                run_trunk(*d_num, *k_ens, *mu_off, *inv_sd_off, *trunk, &mut h, &mut buf, &mut xr);
                let mut g_log = vec![[0.0f32; MAX_V4_K]; *n_exp];
                let mut mu_d = vec![[0.0f32; MAX_V4_K]; *n_exp];
                let mut b_raw = vec![[0.0f32; MAX_V4_K]; *n_exp];
                self.eval_be_layer_wide(*gate, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut g_log);
                self.eval_be_layer_wide(*exp_mu, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut mu_d);
                self.eval_be_layer_wide(*exp_b, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut b_raw);

                let mut cdf_acc = [0.0f64; MAX_V4_GRID];
                let inv_k = 1.0 / (*k_ens as f64);
                let g_lo = v4.grid_lo as f64;
                let dg = ((v4.grid_hi as f64) - g_lo) / ((n_grid - 1) as f64);
                let inv_dg = 1.0 / dg;
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in g_log.iter().take(*n_exp) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_EXP];
                    for e in 0..*n_exp {
                        let ev = ((g_log[e][k] as f64) - mx).exp();
                        exps[e] = ev;
                        sum_e += ev;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for e in 0..*n_exp {
                        let w_ke = exps[e] * inv_s;
                        if !w_ke.is_finite() || w_ke <= 1e-9 {
                            continue;
                        }
                        let off_ke = (k * *n_exp + e) * 4;
                        let mu_e = (read_f32(b, *anchors_off + off_ke) as f64) + (mu_d[e][k] as f64);
                        let rb = (b_raw[e][k] as f64)
                            + (read_f32(b, *exp_b_bias_off + off_ke) as f64);
                        let sp = if rb > 20.0 {
                            rb
                        } else {
                            rb.clamp(-30.0, 20.0).exp().ln_1p()
                        };
                        let inv_be = 1.0 / (0.22 + sp);
                        if !mu_e.is_finite() || !inv_be.is_finite() {
                            continue;
                        }
                        accumulate_laplace_cdf(&v4.grid, g_lo, dg, inv_dg, mu_e, inv_be, w_ke, &mut cdf_acc);
                    }
                }
                for g in 0..n_grid {
                    out_cdf[g] = cdf_acc[g].clamp(0.0, 1.0) as f32;
                }
            }
            _ => {}
        }
    }

    fn eval_v4_model_cdf(
        &self,
        v4: &V4Backend,
        model: &V4ModelKind,
        x306: &[f32; N_GBDT_V4],
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = v4.grid.len();
        match model {
            V4ModelKind::TabMHlCoral {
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
            } => {
                if *k_ens > 8 {
                    self.eval_tabm_wide_cdf(v4, model, x306, out_cdf);
                    return;
                }
                let mut h = [[0.0f32; 8]; MAX_V4_H];
                let mut buf = [[0.0f32; 8]; MAX_V4_H];
                let mut xr = [[0.0f32; 8]; MAX_V4_H];
                self.eval_tabm_trunk8(
                    x306,
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut hl_log = [[0.0f32; 8]; MAX_V4_BINS];
                self.eval_be_layer8(
                    *hl_head,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut hl_log[..*n_hl],
                );

                // Mean softmax across K ensemble members
                let mut p_hl = [0.0f64; MAX_V4_BINS];
                let inv_k = 1.0 / (*k_ens as f64);
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in hl_log.iter().take(*n_hl) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_BINS];
                    for j in 0..*n_hl {
                        let e = ((hl_log[j][k] as f64) - mx).exp();
                        exps[j] = e;
                        sum_e += e;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for j in 0..*n_hl {
                        p_hl[j] += exps[j] * inv_s;
                    }
                }

                let mut edges = [0.0f32; MAX_V4_BINS + 1];
                for (j, slot) in edges.iter_mut().enumerate().take(*n_hl + 1) {
                    *slot = read_f32(b, *edges_off + j * 4);
                }
                let mut hl_cdf = [0.0f32; MAX_V4_GRID];
                interp_edges_cdf_to_grid(&edges[..=*n_hl], &p_hl[..*n_hl], &v4.grid, &mut hl_cdf);

                // CORAL-36 survival head
                let mut cw_out = [[0.0f32; 8]; 1];
                self.eval_be_layer8(*coral_w, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut cw_out);
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (c, s_slot) in surv.iter_mut().enumerate().take(*n_coral) {
                    let mut acc = 0.0f64;
                    for (k, &cw_k) in cw_out[0].iter().enumerate().take(*k_ens) {
                        let cb = read_f32(b, *coral_b_off + (k * *n_coral + c) * 4) as f64;
                        let lg = ((cw_k as f64) + cb).clamp(-30.0, 30.0);
                        acc += 1.0 / (1.0 + (-lg).exp());
                    }
                    *s_slot = acc * inv_k;
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (c, slot) in thresh.iter_mut().enumerate().take(*n_coral) {
                    *slot = read_f32(b, *coral_thresh_off + c * 4);
                }
                let mut coral_cdf = [0.0f32; MAX_V4_GRID];
                survival_pava_to_grid_cdf(
                    &mut surv[..*n_coral],
                    &thresh[..*n_coral],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    &mut coral_cdf,
                );

                let hw = *hl_weight;
                let cw = 1.0 - hw;
                for g in 0..n_grid {
                    out_cdf[g] = hw * hl_cdf[g] + cw * coral_cdf[g];
                }
            }
            V4ModelKind::TabMAutoMoE {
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
            } => {
                if *k_ens > 8 {
                    self.eval_tabm_wide_cdf(v4, model, x306, out_cdf);
                    return;
                }
                let mut h = [[0.0f32; 8]; MAX_V4_H];
                let mut buf = [[0.0f32; 8]; MAX_V4_H];
                let mut xr = [[0.0f32; 8]; MAX_V4_H];
                self.eval_tabm_trunk8(
                    x306,
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut g_log = [[0.0f32; 8]; MAX_V4_EXP];
                let mut mu_d = [[0.0f32; 8]; MAX_V4_EXP];
                let mut b_raw = [[0.0f32; 8]; MAX_V4_EXP];

                self.eval_be_layer8(*gate, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut g_log[..*n_exp]);
                self.eval_be_layer8(
                    *exp_mu,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut mu_d[..*n_exp],
                );
                self.eval_be_layer8(
                    *exp_b,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut b_raw[..*n_exp],
                );

                let mut cdf_acc = [0.0f64; MAX_V4_GRID];
                let inv_k = 1.0 / (*k_ens as f64);
                let g_lo = v4.grid_lo as f64;
                let dg = ((v4.grid_hi as f64) - g_lo) / ((n_grid - 1) as f64);
                let inv_dg = 1.0 / dg;
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in g_log.iter().take(*n_exp) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_EXP];
                    for e in 0..*n_exp {
                        let ev = ((g_log[e][k] as f64) - mx).exp();
                        exps[e] = ev;
                        sum_e += ev;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for e in 0..*n_exp {
                        let w_ke = exps[e] * inv_s;
                        if !w_ke.is_finite() || w_ke <= 1e-9 {
                            continue;
                        }
                        let off_ke = (k * *n_exp + e) * 4;
                        let mu_e = (read_f32(b, *anchors_off + off_ke) as f64) + (mu_d[e][k] as f64);
                        let rb = (b_raw[e][k] as f64)
                            + (read_f32(b, *exp_b_bias_off + off_ke) as f64);
                        let sp = if rb > 20.0 {
                            rb
                        } else {
                            rb.clamp(-30.0, 20.0).exp().ln_1p()
                        };
                        let inv_be = 1.0 / (0.22 + sp);
                        if !mu_e.is_finite() || !inv_be.is_finite() {
                            continue;
                        }
                        accumulate_laplace_cdf(&v4.grid, g_lo, dg, inv_dg, mu_e, inv_be, w_ke, &mut cdf_acc);
                    }
                }
                for g in 0..n_grid {
                    out_cdf[g] = cdf_acc[g].clamp(0.0, 1.0) as f32;
                }
            }
            V4ModelKind::OrdCatBoost {
                depth,
                thresh_off,
                subs,
            } => {
                let n_th = subs.len();
                let depth = *depth;
                let stride = 1usize << depth;
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (j, sub) in subs.iter().enumerate() {
                    let sp_slice = &b[sub.splits_off..sub.splits_off + sub.n_trees * depth * 8];
                    let lv_slice = &b[sub.leaves_off..sub.leaves_off + sub.n_trees * stride * 2];
                    let mut acc = 0.0f64;
                    for t in 0..sub.n_trees {
                        let mut idx = 0usize;
                        let sp_tree = &sp_slice[t * depth * 8..(t + 1) * depth * 8];
                        for (d, chunk) in sp_tree.as_chunks::<8>().0.iter().enumerate() {
                            let feat = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                            let border =
                                f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                            if x306[feat] > border {
                                idx |= 1usize << d;
                            }
                        }
                        let lo = (t * stride + idx) * 2;
                        acc += f16_to_f32(u16::from_le_bytes([lv_slice[lo], lv_slice[lo + 1]]))
                            as f64;
                    }
                    let logit = ((sub.bias as f64) + (sub.scale as f64) * acc).clamp(-30.0, 30.0);
                    surv[j] = 1.0 / (1.0 + (-logit).exp());
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (j, slot) in thresh.iter_mut().enumerate().take(n_th) {
                    *slot = read_f32(b, *thresh_off + j * 4);
                }
                survival_pava_to_grid_cdf(
                    &mut surv[..n_th],
                    &thresh[..n_th],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    out_cdf,
                );
            }
            V4ModelKind::OrdLgbm { thresh_off, subs } => {
                let n_th = subs.len();
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (j, sub) in subs.iter().enumerate() {
                    let meta_slice = &b[sub.meta_off..sub.meta_off + sub.n_trees * 12];
                    let mut acc = sub.init_score as f64;
                    for m_chunk in meta_slice.as_chunks::<12>().0 {
                        let sp_base = u32::from_le_bytes([
                            m_chunk[0], m_chunk[1], m_chunk[2], m_chunk[3],
                        ]) as usize;
                        let lv_base = u32::from_le_bytes([
                            m_chunk[4], m_chunk[5], m_chunk[6], m_chunk[7],
                        ]) as usize;
                        let n_sp = u16::from_le_bytes([m_chunk[8], m_chunk[9]]);
                        if n_sp == 0 {
                            acc += read_f16(b, sub.leaves_off + lv_base * 2) as f64;
                            continue;
                        }
                        let mut cur: i32 = 0;
                        while cur >= 0 {
                            let s_off = sub.splits_off + (sp_base + (cur as usize)) * 16;
                            let feat = read_u16(b, s_off) as usize;
                            let flags = b[s_off + 2];
                            let cw = b[s_off + 3] as usize;
                            let thr_u32 = read_u32(b, s_off + 4);
                            let lref = read_i32(b, s_off + 8);
                            let rref = read_i32(b, s_off + 12);
                            let v = x306[feat];
                            if (flags & 1) != 0 {
                                let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                                let go_l = if iv >= 0 {
                                    let wi = (iv as usize) >> 5;
                                    let bi = (iv as usize) & 31;
                                    wi < cw
                                        && ((read_u32(b, sub.bitmasks_off + (thr_u32 as usize + wi) * 4)
                                            >> bi)
                                            & 1)
                                            != 0
                                } else {
                                    false
                                };
                                cur = if go_l { lref } else { rref };
                            } else if !v.is_finite() {
                                cur = if (flags & 2) != 0 { lref } else { rref };
                            } else {
                                let thr_f = f32::from_bits(thr_u32);
                                let go_l = if (flags & 4) != 0 {
                                    v < thr_f
                                } else {
                                    v <= thr_f
                                };
                                cur = if go_l { lref } else { rref };
                            }
                        }
                        let leaf_idx = (-(cur + 1)) as usize;
                        acc += read_f16(b, sub.leaves_off + (lv_base + leaf_idx) * 2) as f64;
                    }
                    let logit = acc.clamp(-30.0, 30.0);
                    surv[j] = 1.0 / (1.0 + (-logit).exp());
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (j, slot) in thresh.iter_mut().enumerate().take(n_th) {
                    *slot = read_f32(b, *thresh_off + j * 4);
                }
                survival_pava_to_grid_cdf(
                    &mut surv[..n_th],
                    &thresh[..n_th],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    out_cdf,
                );
            }
        }
    }

    fn predict_v4(
        &self,
        v4: &V4Backend,
        x306: &[f32; N_GBDT_V4],
        sigma: f64,
        mode: V3EvalMode,
    ) -> (f64, f64, f64, f64, f64, f64, f64) {
        let n_grid = v4.grid.len();
        let need_raw = mode != V3EvalMode::NatOnly;
        let need_nat = mode != V3EvalMode::RawPointOnly;
        let mut cdf_raw = [0.0f32; MAX_V4_GRID];
        let mut cdf_nat = [0.0f32; MAX_V4_GRID];
        let mut m_cdf = [0.0f32; MAX_V4_GRID];
        const MAX_SPREAD_MODELS: usize = 16;
        let mut m_meds = [(0.0f64, 0.0f64); MAX_SPREAD_MODELS];
        let mut n_meds = 0usize;

        for (m, model) in v4.models.iter().enumerate() {
            let rw = v4.raw_w[m];
            let nw = v4.nat_w[m];
            let use_raw = need_raw && rw > 1e-6;
            let use_nat = need_nat && nw > 1e-6;
            if !use_raw && !use_nat {
                continue;
            }
            self.eval_v4_model_cdf(v4, model, x306, &mut m_cdf);
            let spread_w = if need_raw {
                if use_raw { rw as f64 } else { 0.0 }
            } else if use_nat {
                nw as f64
            } else {
                0.0
            };
            if spread_w > 0.0 && n_meds < MAX_SPREAD_MODELS {
                let mq = cdf_quantile(&m_cdf[..n_grid], &v4.grid, 0.50);
                if mq.is_finite() {
                    m_meds[n_meds] = (spread_w, mq);
                    n_meds += 1;
                }
            }
            if use_raw && use_nat {
                let tr = v4.raw_temp[m] as f64;
                let wr = rw as f64;
                let tn = v4.nat_temp[m] as f64;
                let wn = nw as f64;
                const LG0_LO: f64 = -11.512915464920228; // ln(1e-5 / (1 - 1e-5))
                const LG0_HI: f64 = 11.512915464920228;
                let lo_r = (wr / (1.0 + (-(LG0_LO * tr).clamp(-30.0, 30.0)).exp())) as f32;
                let hi_r = (wr / (1.0 + (-(LG0_HI * tr).clamp(-30.0, 30.0)).exp())) as f32;
                let lo_n = (wn / (1.0 + (-(LG0_LO * tn).clamp(-30.0, 30.0)).exp())) as f32;
                let hi_n = (wn / (1.0 + (-(LG0_HI * tn).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_raw[g] += lo_r;
                        cdf_nat[g] += lo_n;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_raw[g] += hi_r;
                        cdf_nat[g] += hi_n;
                    } else {
                        let lg0 = (raw_c / (1.0 - raw_c)).ln();
                        let lgr = (lg0 * tr).clamp(-30.0, 30.0);
                        let lgn = (lg0 * tn).clamp(-30.0, 30.0);
                        cdf_raw[g] += (wr / (1.0 + (-lgr).exp())) as f32;
                        cdf_nat[g] += (wn / (1.0 + (-lgn).exp())) as f32;
                    }
                }
            } else if use_raw {
                let t = v4.raw_temp[m] as f64;
                let w = rw as f64;
                const LG0_LO: f64 = -11.512915464920228;
                const LG0_HI: f64 = 11.512915464920228;
                let lo = (w / (1.0 + (-(LG0_LO * t).clamp(-30.0, 30.0)).exp())) as f32;
                let hi = (w / (1.0 + (-(LG0_HI * t).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_raw[g] += lo;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_raw[g] += hi;
                    } else {
                        let lg = ((raw_c / (1.0 - raw_c)).ln() * t).clamp(-30.0, 30.0);
                        cdf_raw[g] += (w / (1.0 + (-lg).exp())) as f32;
                    }
                }
            } else {
                let t = v4.nat_temp[m] as f64;
                let w = nw as f64;
                const LG0_LO: f64 = -11.512915464920228;
                const LG0_HI: f64 = 11.512915464920228;
                let lo = (w / (1.0 + (-(LG0_LO * t).clamp(-30.0, 30.0)).exp())) as f32;
                let hi = (w / (1.0 + (-(LG0_HI * t).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_nat[g] += lo;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_nat[g] += hi;
                    } else {
                        let lg = ((raw_c / (1.0 - raw_c)).ln() * t).clamp(-30.0, 30.0);
                        cdf_nat[g] += (w / (1.0 + (-lg).exp())) as f32;
                    }
                }
            }
        }

        let family_sigma = if n_meds >= 2 {
            let w_sum: f64 = m_meds[..n_meds].iter().map(|(w, _)| *w).sum();
            if w_sum > 0.0 {
                let mean = m_meds[..n_meds]
                    .iter()
                    .map(|(w, q)| w * q)
                    .sum::<f64>()
                    / w_sum;
                let var = m_meds[..n_meds]
                    .iter()
                    .map(|(w, q)| {
                        let d = q - mean;
                        w * d * d
                    })
                    .sum::<f64>()
                    / w_sum;
                var.max(0.0).sqrt()
            } else {
                0.0
            }
        } else {
            0.0
        };

        let nat_q50 = if need_nat {
            normalize_cdf_inplace(&mut cdf_nat[..n_grid]);
            cdf_quantile(&cdf_nat[..n_grid], &v4.grid, 0.50)
        } else {
            0.0
        };

        match mode {
            V3EvalMode::NatOnly => {
                let half50 = (0.6745 * sigma).max(0.08);
                let half80 = (1.2816 * sigma).max(half50);
                (
                    nat_q50,
                    nat_q50 - half50,
                    nat_q50 + half50,
                    nat_q50 - half80,
                    nat_q50 + half80,
                    nat_q50,
                    family_sigma,
                )
            }
            V3EvalMode::RawPointOnly => {
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let qr25 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.25);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
                let qr75 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.75);
                let q25 = (qr25.min(q50 - 0.10) - self.cqr_50 as f64).min(q50 - 0.08);
                let q75 = (qr75.max(q50 + 0.10) + self.cqr_50 as f64).max(q50 + 0.08);
                let half80 = (1.2816 * sigma).max((q75 - q50).max(q50 - q25));
                (
                    q50,
                    q25,
                    q75,
                    (q50 - half80).min(q25),
                    (q50 + half80).max(q75),
                    q50,
                    family_sigma,
                )
            }
            V3EvalMode::PointOnly => {
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
                let half50 = (0.6745 * sigma).max(0.08);
                let half80 = (1.2816 * sigma).max(half50);
                (
                    q50,
                    q50 - half50,
                    q50 + half50,
                    q50 - half80,
                    q50 + half80,
                    nat_q50,
                    family_sigma,
                )
            }
            V3EvalMode::Full => {
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let qr10 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.10);
                let qr25 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.25);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
                let qr75 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.75);
                let qr90 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.90);

                let q25_r = qr25.min(q50 - 0.10);
                let q75_r = qr75.max(q50 + 0.10);
                let q10_r = qr10.min(q25_r);
                let q90_r = qr90.max(q75_r);
                let q25 = (q25_r - self.cqr_50 as f64).min(q50 - 0.08);
                let q75 = (q75_r + self.cqr_50 as f64).max(q50 + 0.08);
                let q10 = (q10_r - self.cqr_80 as f64).min(q25);
                let q90 = (q90_r + self.cqr_80 as f64).max(q75);
                (q50, q25, q75, q10, q90, nat_q50, family_sigma)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn accumulate_laplace_cdf(
    grid: &[f32],
    g_lo: f64,
    dg: f64,
    inv_dg: f64,
    mu_e: f64,
    inv_be: f64,
    w_ke: f64,
    cdf_acc: &mut [f64; MAX_V4_GRID],
) {
    let n_grid = grid.len();
    let step = (-dg * inv_be).exp();
    let mid_f = ((mu_e - g_lo) * inv_dg).ceil();
    let mid = if mid_f <= 0.0 {
        0usize
    } else if mid_f >= (n_grid as f64) {
        n_grid
    } else {
        mid_f as usize
    };
    if mid > 0 {
        let mut val = 0.5 * (((grid[mid - 1] as f64) - mu_e) * inv_be).clamp(-25.0, 0.0).exp();
        for g in (0..mid).rev() {
            cdf_acc[g] += w_ke * val;
            val *= step;
            if val < 1e-11 {
                break;
            }
        }
    }
    if mid < n_grid {
        let mut val = 0.5 * (-(((grid[mid] as f64) - mu_e) * inv_be)).clamp(-25.0, 0.0).exp();
        let mut g = mid;
        while g < n_grid {
            cdf_acc[g] += w_ke * (1.0 - val);
            val *= step;
            g += 1;
            if val < 1e-11 {
                for slot in &mut cdf_acc[g..n_grid] {
                    *slot += w_ke;
                }
                break;
            }
        }
    }
}

/// Computes the 24 deterministic v4.1 interaction features purely from `x[0..282]`
/// (bit-exact mirror of `tests/train_pricing_v4.py::append_v4_interactions_row`).
fn append_v4_interactions(x282: &[f32; N_GBDT_V3]) -> [f32; N_GBDT_V4] {
    const TE_MED_COLS: [usize; 7] = [268, 270, 273, 275, 276, 278, 280];
    let mut out = [0.0f32; N_GBDT_V4];
    for (dst, &src) in out.iter_mut().zip(x282.iter()) {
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
    let lin_h = out[242] as f64;
    let lin_nat = out[264] as f64;

    let mut te_max = f64::NEG_INFINITY;
    let mut te_sum = 0.0f64;
    for &c in &TE_MED_COLS {
        let vf = out[c] as f64;
        te_max = te_max.max(vf);
        te_sum += vf;
    }
    let te_mean = te_sum / (TE_MED_COLS.len() as f64);
    let mut te_var = 0.0f64;
    for &c in &TE_MED_COLS {
        let d = (out[c] as f64) - te_mean;
        te_var += d * d;
    }
    let te_std = (te_var / (TE_MED_COLS.len() as f64)).max(0.0).sqrt();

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

    let inter: [f32; N_V4_INTER] = [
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
    ];
    for (dst, v) in out[N_GBDT_V3..].iter_mut().zip(inter) {
        *dst = if v.is_finite() { v } else { 0.0 };
    }
    out
}

fn pava_nonincreasing_inplace(surv: &mut [f64]) {
    let mut sums = [0.0f64; MAX_V4_THRESH];
    let mut cnts = [0usize; MAX_V4_THRESH];
    let mut len = 0usize;
    for &raw in surv.iter() {
        let v = raw.clamp(1e-6, 1.0 - 1e-6);
        sums[len] = v;
        cnts[len] = 1;
        len += 1;
        while len >= 2 && (sums[len - 2] / (cnts[len - 2] as f64)) < (sums[len - 1] / (cnts[len - 1] as f64)) {
            sums[len - 2] += sums[len - 1];
            cnts[len - 2] += cnts[len - 1];
            len -= 1;
        }
    }
    let mut pos = 0usize;
    for b in 0..len {
        let avg = sums[b] / (cnts[b] as f64);
        let c = cnts[b];
        for slot in &mut surv[pos..pos + c] {
            *slot = avg;
        }
        pos += c;
    }
}

fn survival_pava_to_grid_cdf(
    surv: &mut [f64],
    thresh: &[f32],
    grid_lo: f32,
    grid_hi: f32,
    grid: &[f32],
    out_cdf: &mut [f32; MAX_V4_GRID],
) {
    pava_nonincreasing_inplace(surv);
    let k = surv.len();
    let n_edges = k + 2;
    let mut edges = [0.0f32; MAX_V4_THRESH + 2];
    let mut cdf_e = [0.0f32; MAX_V4_THRESH + 2];
    edges[0] = grid_lo;
    cdf_e[0] = 0.0;
    for i in 0..k {
        edges[i + 1] = thresh[i];
        cdf_e[i + 1] = (1.0 - surv[i]) as f32;
    }
    edges[k + 1] = grid_hi;
    cdf_e[k + 1] = 1.0;

    let mut ei = 0usize;
    for (g, &gv) in grid.iter().enumerate() {
        while ei + 2 < n_edges && edges[ei + 1] <= gv {
            ei += 1;
        }
        let e0 = edges[ei];
        let e1 = edges[ei + 1];
        let frac = ((gv - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
        out_cdf[g] = cdf_e[ei] + frac * (cdf_e[ei + 1] - cdf_e[ei]);
    }
}

fn interp_edges_cdf_to_grid(
    edges: &[f32],
    probs: &[f64],
    grid: &[f32],
    out_cdf: &mut [f32; MAX_V4_GRID],
) {
    let n_bins = probs.len();
    let n_edges = edges.len();
    let mut cdf_e = [0.0f32; MAX_V4_BINS + 1];
    let mut acc = 0.0f64;
    cdf_e[0] = 0.0;
    for i in 0..n_bins {
        acc += probs[i];
        cdf_e[i + 1] = acc as f32;
    }
    cdf_e[n_bins] = 1.0;

    let mut ei = 0usize;
    for (g, &gv) in grid.iter().enumerate() {
        while ei + 2 < n_edges && edges[ei + 1] <= gv {
            ei += 1;
        }
        let e0 = edges[ei];
        let e1 = edges[ei + 1];
        let frac = ((gv - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
        out_cdf[g] = cdf_e[ei] + frac * (cdf_e[ei + 1] - cdf_e[ei]);
    }
}

fn normalize_cdf_inplace(c: &mut [f32]) {
    if c.is_empty() {
        return;
    }
    let mut mx = 0.0f32;
    for v in c.iter_mut() {
        let cl = v.clamp(0.0, 1.0);
        if cl > mx {
            mx = cl;
        }
        *v = mx;
    }
    c[0] = 0.0;
    let last = c.len() - 1;
    c[last] = 1.0;
}

fn cdf_quantile(c: &[f32], grid: &[f32], q: f64) -> f64 {
    let qf = q as f32;
    let n_g = grid.len() - 1;
    let mut n_lt = 0usize;
    for &cv in c {
        if cv < qf {
            n_lt += 1;
        } else {
            break;
        }
    }
    let idx = n_lt.saturating_sub(1).min(n_g - 1);
    let c0 = c[idx] as f64;
    let c1 = c[idx + 1] as f64;
    let frac = ((q - c0) / (c1 - c0).max(1e-6)).clamp(0.0, 1.0);
    (grid[idx] as f64) + frac * ((grid[idx + 1] - grid[idx]) as f64)
}

// ---------------------------------------------------------------------------
// Exact Clipboard & Trade2-JSON Feature Extraction (mirrors train_pricing_v3.py!)
// ---------------------------------------------------------------------------

fn canonical_cat_id(cat: &str) -> (i32, &'static str) {
    let c = cat.trim();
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

fn cat_to_slot_group(cat: &str) -> &'static str {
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

fn normal_socket_cap_for_cat(cat: &str) -> i64 {
    match cat {
        "armour.chest"
        | "weapon.bow"
        | "weapon.crossbow"
        | "weapon.staff"
        | "weapon.warstaff"
        | "weapon.twomace"
        | "weapon.twosword"
        | "weapon.talisman" => 2,
        "armour.helmet"
        | "armour.gloves"
        | "armour.boots"
        | "armour.shield"
        | "armour.buckler"
        | "armour.focus"
        | "weapon.wand"
        | "weapon.sceptre"
        | "weapon.dagger"
        | "weapon.onemace"
        | "weapon.onesword"
        | "weapon.spear" => 1,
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

fn ilvl_bin(ilvl: i64) -> u8 {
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
        let dig_end = trimmed
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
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

fn parse_catalyst_key(prop_name: &str) -> Option<String> {
    let trimmed = prop_name.trim();
    let low = trimmed.to_ascii_lowercase();
    let rest = low.strip_prefix("quality")?;
    let rest = rest.trim_start();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.is_empty() {
        return None;
    }
    Some(collapse_ws(inner).replace(' ', "_"))
}

fn is_ignored_mod(cleaned: &str) -> bool {
    let low = cleaned.to_ascii_lowercase();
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
    if BENEFICIAL_REDUCED_SUBSTRS.iter().any(|ex| low.contains(ex)) {
        return false;
    }
    ["reduced ", "less ", "slower ", "cannot ", "deal no ", "take increased "]
        .iter()
        .any(|p| low.contains(p))
}

#[derive(Debug, Clone, Default)]
pub struct V3RawExtract {
    pub category: String,
    pub base_type: String,
    pub rarity: String,
    pub is_unique: bool,
    pub ilvl: i64,
    pub req_level: i64,
    pub req_str: i64,
    pub req_dex: i64,
    pub req_int: i64,
    pub quality: f64,
    pub catalyst_qual: f64,
    pub catalyst_type: String,
    pub jewel_radius: f64,
    pub runic_ward: f64,
    pub reload_time: f64,
    pub sockets: i64,
    pub jewel_sockets: i64,
    pub corrupted: bool,
    pub double_corrupted: bool,
    pub sanctified: bool,
    pub mirrored: bool,
    pub fractured: bool,
    pub desecrated: bool,
    pub is_forgemarked: bool,
    pub n_forgemarked: usize,
    pub has_granted_skill: bool,
    pub armour: f64,
    pub evasion: f64,
    pub prop_es: f64,
    pub block: f64,
    pub prop_spirit: f64,
    pub phys_avg: f64,
    pub ele_avg: f64,
    pub chaos_avg: f64,
    pub aps: f64,
    pub crit_base: f64,
    pub pure_exp_mods: Vec<String>,
    pub frac_mods: Vec<String>,
    pub desec_mods: Vec<String>,
    pub imp_mods: Vec<String>,
    pub ench_mods: Vec<String>,
    pub rune_mods: Vec<String>,
    pub granted_skills: Vec<String>,
}

pub fn evaluate_v3_raw(raw: &V3RawExtract) -> Option<V3Prediction> {
    evaluate_v3_raw_mode(raw, V3EvalMode::Full)
}

pub fn evaluate_v3_raw_mode(raw: &V3RawExtract, mode: V3EvalMode) -> Option<V3Prediction> {
    if raw.is_unique {
        return None;
    }
    let model = model_v3()?;
    let (cat_id, cat) = canonical_cat_id(&raw.category);
    if cat_id < 0 {
        return None;
    }
    let slot_g = cat_to_slot_group(cat);
    let seed = model.hash_seed;
    let base_low = model.normalize_base_name(&raw.base_type);
    let binfo = if base_low.is_empty() {
        None
    } else {
        model.lookup_base(&base_low)
    };

    let rarity_code = rarity_code_from_str(&raw.rarity);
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
    for g in &raw.granted_skills {
        let gs = strip_poe2_brackets(g);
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

    struct ParsedMod {
        skel: String,
        gid: usize,
        num_v: f64,
        downside: bool,
        is_p: u8,
        is_s: u8,
        pob_ratio: f64,
    }
    let mut parsed_mods: Vec<ParsedMod> = Vec::with_capacity(12);
    let mut total_mod_lines = 0usize;

    let mod_groups: [(&[String], usize); 6] = [
        (&raw.pure_exp_mods, 0),
        (&raw.frac_mods, 1),
        (&raw.desec_mods, 2),
        (&raw.imp_mods, 3),
        (&raw.ench_mods, 4),
        (&raw.rune_mods, 5),
    ];

    for (mlist, gid) in mod_groups {
        for raw_m in mlist {
            let cleaned = clean_mod_multiline(raw_m);
            if cleaned.is_empty() || is_ignored_mod(&cleaned) {
                continue;
            }
            total_mod_lines += 1;
            let low = cleaned.to_lowercase();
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

            let val_opt = first_signed_num(&cleaned);
            let num_v = if low.starts_with("adds ") && low.contains(" to ") {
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
                let (is_p, is_s, pob_max) = model.lookup_mod_meta(slot_g, &skel).unwrap_or((0, 0, 0.0));
                let pob_ratio = if pob_max > 0.0 {
                    (num_v / (pob_max as f64)).min(2.0)
                } else {
                    0.0
                };
                parsed_mods.push(ParsedMod {
                    skel,
                    gid,
                    num_v,
                    downside: downside_v3,
                    is_p,
                    is_s,
                    pob_ratio,
                });

                // P1 Domain Signals (exact mirror of train_pricing_v3.py!)
                if low.contains("bonded:") || (gid == 5 && low.contains("bonded")) {
                    bonded_rune_count += 1.0;
                }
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
                if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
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
                if (low.contains("magnitude of") || low.contains("increased effect of"))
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
                if low.starts_with("adds ") && low.contains("physical") {
                    has_flat_phys = 1.0;
                }
                if low.contains("increased physical damage") {
                    has_pct_phys = 1.0;
                }
                if low.starts_with("adds ")
                    && (low.contains("fire") || low.contains("cold") || low.contains("lightning"))
                {
                    has_flat_ele = 1.0;
                }
                if low.contains("increased attack speed")
                    && !low.contains("minion")
                    && !low.contains("allies")
                {
                    has_local_as = 1.0;
                }
                if low.contains("critical")
                    && (low.contains("chance") || low.contains("bonus"))
                    && !low.contains("taken")
                {
                    has_local_crit = 1.0;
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

            if low.contains("movement speed") && !low.contains("penalty") && !non_player {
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
            if low.contains("increased maximum life") && !non_player {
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
            if low.contains("of armour also applies to elemental damage") {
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
            if low.contains(" speed") && !non_player {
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
            if low.contains("as extra ") && low.contains("damage") && !non_player {
                gain_extra_dmg_pct += val.abs();
                continue;
            }
            if low.contains("minion") && low.contains("damage") {
                minion_dmg_pct += signed;
                continue;
            }
            if low.contains("spell damage") && low.contains("increased") && !non_player {
                spell_dmg_pct += signed;
                continue;
            }
            if low.contains("elemental damage") && low.contains("increased") && !non_player {
                ele_dmg_pct += signed;
                continue;
            }
            if low.contains("physical damage") && low.contains("increased") && !non_player {
                phys_dmg_pct += signed;
                continue;
            }
            if low.starts_with("adds ") && low.contains("damage") {
                let ravg = parse_range_avg(&cleaned);
                added_flat_dmg += ravg;
                if low.contains("physical") {
                    extra_mod_pdps += ravg;
                } else if low.contains("fire") || low.contains("cold") || low.contains("lightning") {
                    extra_mod_edps += ravg;
                }
                continue;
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

    let exp_cnt = parsed_mods.iter().filter(|m| m.gid <= 2).count();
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
        max_aff_v2.saturating_sub(raw.pure_exp_mods.len() + raw.frac_mods.len() + raw.desec_mods.len()) as f64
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

    let es = if raw.prop_es > 0.0 { raw.prop_es } else { mod_es };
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
    let es_ratio = if b_es > 0.0 { es_f / b_es.max(1.0) } else { 0.0 };
    let pdps_ratio = if b_pdps > 0.0 { pdps_f / b_pdps.max(1.0) } else { 0.0 };
    let aps_ratio = if b_aps > 0.0 && aps_f > 0.0 { aps_f / b_aps.max(0.1) } else { 0.0 };
    let crit_ratio = if b_crit > 0.0 && crit_bf > 0.0 { crit_bf / b_crit.max(1.0) } else { 0.0 };
    let spi_ratio = if b_spi > 0.0 && spi_f > 0.0 { spi_f / b_spi.max(1.0) } else { 0.0 };
    let def_ratio_max = ar_ratio.max(ev_ratio).max(es_ratio);
    let b_def_sum = b_ar + b_ev + 2.5 * b_es;
    let b_ar_share = if b_def_sum > 0.0 { b_ar / b_def_sum.max(1.0) } else { 0.0 };
    let b_ev_share = if b_def_sum > 0.0 { b_ev / b_def_sum.max(1.0) } else { 0.0 };
    let b_es_share = if b_def_sum > 0.0 { (2.5 * b_es) / b_def_sum.max(1.0) } else { 0.0 };

    // Prefix / Suffix slot accounting
    let n_pref = parsed_mods.iter().filter(|m| m.gid <= 2 && m.is_p == 1 && m.is_s == 0).count();
    let n_suff = parsed_mods.iter().filter(|m| m.gid <= 2 && m.is_s == 1 && m.is_p == 0).count();
    let n_ambig = parsed_mods.iter().filter(|m| m.gid <= 2 && m.is_p == m.is_s).count();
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
    let open_pref = if max_side > 0 { max_side.saturating_sub(n_pref_est) as f64 } else { 0.0 };
    let open_suff = if max_side > 0 { max_side.saturating_sub(n_suff_est) as f64 } else { 0.0 };

    // 12-Archetype PoE 2 Build Coherence
    let max_cluster_hits = *cluster_hits.iter().max().unwrap_or(&0) as f64;
    let arch_scores = [
        (pdps_f / 450.0) + 0.7 * (as_v / 20.0) + 0.6 * (crit_tot_f / 40.0) + 0.6 * ((p_mel + plus_attack_skills) / 4.0) + 0.4 * has_flat_phys + 0.4 * has_pct_phys,
        (edps_f / 400.0) + 0.7 * (as_v / 20.0) + 0.5 * (ele_d / 60.0) + 0.5 * (crit_tot_f / 40.0) + 0.4 * has_flat_ele,
        (tdps_f / 450.0) + 0.9 * (p_prj / 2.0) + 0.8 * (d119[62] as f64) + 0.6 * (as_v / 18.0) + 0.6 * (crit_tot_f / 40.0),
        1.1 * ((p_spl + p_ele + (d119[64] as f64) + plus_curse_skills) / 3.0) + 0.8 * (cs_v / 22.0) + 0.7 * (spell_d / 80.0) + 0.7 * (extra_d / 25.0) + 0.5 * (crit_tot_f / 50.0),
        1.2 * (p_min / 3.0) + 1.0 * (spi_f / 50.0) + 0.7 * (min_d / 60.0) + 0.35 * allies_mods + 0.4 * companion_mod_count + 0.25 * (granted_lvl / 20.0),
        1.2 * (es_f / 400.0) + 0.8 * (inc_max_es_pct / 20.0) + 0.6 * es_ratio + 0.7 * (eres_f / 90.0) + 0.6 * (cres_f / 30.0) + 0.5 * (ms_f / 30.0) + 0.4 * has_es_pct,
        1.0 * (life_f / 120.0) + 0.9 * (ar / 800.0) + 0.8 * (blk_f / 30.0) + 0.8 * (eres_f / 90.0) + 0.5 * (cres_f / 30.0) + 0.5 * ((d119[94] as f64) / 30.0),
        0.9 * (ev / 700.0) + 0.9 * (defl_f / 20.0) + 0.8 * (life_f / 110.0) + 0.8 * (eres_f / 90.0) + 0.6 * (ms_f / 30.0) + 0.5 * ev_ratio,
        1.3 * (rar_f / 35.0) + 0.8 * (eres_f / 90.0) + 0.7 * (life_f / 110.0) + 0.5 * (ms_f / 30.0) + 0.5 * (cres_f / 25.0),
        1.3 * (attrs_f / 80.0) + 0.9 * ((d119[101] as f64) / 25.0) + 0.7 * (inc_attr_pct / 10.0) + 0.6 * (life_f / 110.0) + 0.6 * (eres_f / 90.0),
        (1.0 - is_uncraft) * (0.8 * (open_aff / 3.0) + 0.9 * (d119[8] as f64) + 0.7 * (d119[10] as f64) + 0.9 * (d119[27] as f64) + 0.6 * b_rank),
        (if cat == "jewel" { 1.0 } else { 0.0 }) * (max_cluster_hits * 0.7 + (jewel_ps_eff / 15.0) + (crit_tot_f / 25.0) + (inc_max_es_pct / 15.0) + 0.5 * raw.jewel_radius),
    ];
    let mut sorted_arch = arch_scores;
    sorted_arch.sort_by(|a, b| b.total_cmp(a));
    let best_arch = sorted_arch[0];
    let second_arch = sorted_arch[1];
    let lse_arch = best_arch
        + arch_scores
            .iter()
            .map(|&a| (a - best_arch).min(20.0).exp())
            .sum::<f64>()
            .ln();
    let cluster_coherence = max_cluster_hits / (exp_cnt.max(1) as f64);
    let clean_ratio = (exp_cnt.saturating_sub(n_dead_mods) as f64) / (exp_cnt.max(1) as f64);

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
        if norm_sock_cap > 0 && raw.sockets > norm_sock_cap { 1.0 } else { 0.0 },
        if norm_sock_cap > 0 { (raw.sockets - norm_sock_cap).max(0) as f32 } else { 0.0 },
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
        if base_low.contains("ruby") && cat == "jewel" { 1.0 } else { 0.0 },
        if base_low.contains("sapphire") && cat == "jewel" { 1.0 } else { 0.0 },
        if base_low.contains("emerald") && cat == "jewel" { 1.0 } else { 0.0 },
        if base_low.contains("time-lost") && cat == "jewel" { 1.0 } else { 0.0 },
        if base_low.contains("diamond") && cat == "jewel" { 1.0 } else { 0.0 },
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
        if open_pref >= 1.0 && is_uncraft < 0.5 { 1.0 } else { 0.0 },
        if open_suff >= 1.0 && is_uncraft < 0.5 { 1.0 } else { 0.0 },
        n_dead_mods as f32,
        clean_ratio as f32,
        thorns_flag as f32,
        reduced_req_flag as f32,
        (has_flat_phys * has_pct_phys) as f32,
        (has_flat_phys * has_pct_phys * has_local_as) as f32,
        (has_flat_ele * has_local_as * has_local_crit) as f32,
        ((if (p_spl + p_ele + (d119[64] as f64)) >= 2.0 { 1.0 } else { 0.0 })
            * (if cs_v >= 10.0 { 1.0 } else { 0.0 })
            * (if (spell_d + extra_d) >= 20.0 { 1.0 } else { 0.0 })) as f32,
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

    let mut tokens: Vec<(u32, f32)> = Vec::with_capacity(96);
    let mut push_tok = |parts: &[&[u8]], v: f32| {
        tokens.push((fnv1a_32_parts(parts, seed), v));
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
        push_tok(&[b"base::", base_b], 1.0);
        push_tok(&[b"cb::", cat_b, b"::", base_b], 1.0);
    }
    push_tok(&[b"cat::", cat_b], 1.0);
    push_tok(&[b"cri::", cat_b, b"::", rar_b, b"::", ib_b], 1.0);
    push_tok(&[b"cs::", cat_b, b"::", st_b], 1.0);
    push_tok(&[b"co::", cat_b, b"::", rar_b, b"::", oa_b], 1.0);
    push_tok(&[b"csock::", cat_b, b"::", sk_b], 1.0);
    if !raw.catalyst_type.is_empty() {
        let ct_b = raw.catalyst_type.as_bytes();
        push_tok(&[b"catq::", ct_b], 1.0);
        push_tok(&[b"catqc::", cat_b, b"::", ct_b], 1.0);
    }
    if raw.jewel_radius > 0.0 {
        let jr_b = fmt_i64_stack(raw.jewel_radius as i32 as i64, &mut b_jr);
        push_tok(&[b"jrad::", jr_b], 1.0);
    }
    for gs in &granted_skill_names {
        let gs_b = gs.as_bytes();
        push_tok(&[b"gs::", gs_b], 1.0);
        push_tok(&[b"cgs::", cat_b, b"::", gs_b], 1.0);
    }

    let mut exp_pcts: Vec<f64> = Vec::with_capacity(8);
    let mut exp_zs: Vec<f64> = Vec::with_capacity(8);
    let mut exp_pob_r: Vec<f64> = Vec::with_capacity(8);
    let mut frac_pct = 0.0f64;
    let mut desec_pct = 0.0f64;
    let mut imp_pct = 0.0f64;
    let mut n_t1 = 0usize;
    let mut n_t2 = 0usize;
    let mut n_mid = 0usize;
    let mut n_brick = 0usize;
    let mut n_pob_t1 = 0usize;
    let mut n_down = 0usize;
    let mut pair_skels: BTreeSet<&str> = BTreeSet::new();

    const G_NAMES: [&[u8]; 6] = [b"exp", b"frac", b"desec", b"imp", b"ench", b"rune"];
    const TBIN_TAGS: [&[u8]; 4] = [b"::b0", b"::b1", b"::b2", b"::b3"];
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
            push_tok(&[b"sp::", gname, b"::", skel_b], 1.0);
            if (m.gid == 1 || m.gid == 2) && tbin >= 2 {
                push_tok(&[b"sp::", gname, b"::hi::", skel_b], 1.0);
            }
        }
        push_tok(&[b"mp::", skel_b], 1.0);
        push_tok(&[b"mt::", skel_b, TBIN_TAGS[tbin as usize]], 1.0);
        if m.num_v > 0.0 {
            push_tok(&[b"mv::", skel_b], pct as f32);
        }
        push_tok(&[b"cm::", cat_b, b"::", skel_b], 1.0);
        if tbin == 3 {
            push_tok(&[b"ct::", cat_b, b"::t1::", skel_b], 1.0);
        } else if tbin == 0 {
            push_tok(&[b"ct::", cat_b, b"::lo::", skel_b], 1.0);
        }

        if matches!(m.gid, 0 | 1 | 2 | 4 | 5)
            || (m.gid == 3
                && matches!(
                    cat,
                    "accessory.belt" | "jewel" | "weapon.wand" | "weapon.sceptre"
                ))
        {
            pair_skels.insert(&m.skel);
        }

        if m.gid <= 2 {
            exp_pcts.push(pct);
            exp_zs.push(z);
            exp_pob_r.push(m.pob_ratio);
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

    let uniq_ps: Vec<&str> = pair_skels.into_iter().take(12).collect();
    if uniq_ps.len() >= 2 {
        for a_i in 0..uniq_ps.len() {
            let sa_b = uniq_ps[a_i].as_bytes();
            for &sb in &uniq_ps[a_i + 1..] {
                let sb_b = sb.as_bytes();
                push_tok(&[b"pr::", sa_b, b"|", sb_b], 1.0);
                push_tok(&[b"cp::", cat_b, b"::", sa_b, b"|", sb_b], 1.0);
            }
        }
    }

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
    ) = if !exp_pcts.is_empty() {
        exp_pcts.sort_by(|a, b| b.total_cmp(a));
        let n_exp = exp_pcts.len() as f64;
        let mp = exp_pcts.iter().sum::<f64>() / n_exp;
        let vp = exp_pcts.iter().map(|&v| (v - mp) * (v - mp)).sum::<f64>() / n_exp;
        let sp = vp.sqrt();
        let mxp = exp_pcts[0];
        let mnp = *exp_pcts.last().unwrap();
        let k2 = exp_pcts.len().min(2);
        let k3 = exp_pcts.len().min(3);
        let k4 = exp_pcts.len().min(4);
        let t2p = exp_pcts[..k2].iter().sum::<f64>() / (k2 as f64);
        let t3p = exp_pcts[..k3].iter().sum::<f64>() / (k3 as f64);
        let t4p = exp_pcts[..k4].iter().sum::<f64>() / (k4 as f64);
        let mz = exp_zs.iter().sum::<f64>() / n_exp;
        let mxz = exp_zs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let mnz = exp_zs.iter().copied().fold(f64::INFINITY, f64::min);
        let pm = exp_pob_r.iter().sum::<f64>() / n_exp;
        let pmx = exp_pob_r.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let pt3 = exp_pcts[0]
            * (if exp_pcts.len() >= 2 { exp_pcts[1] } else { 0.5 })
            * (if exp_pcts.len() >= 3 { exp_pcts[2] } else { 0.5 });
        (
            mp,
            sp,
            mxp,
            mnp,
            t2p,
            t3p,
            t4p,
            mz,
            mxz,
            mnz,
            pm,
            pmx,
            (n_t1 as f64) / n_exp,
            ((n_t1 + n_t2) as f64) / n_exp,
            (n_brick as f64) / n_exp,
            pt3,
        )
    } else {
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
    };

    let mut b_t1 = [0u8; 24];
    let mut b_t1b = [0u8; 24];
    let t1_b = fmt_i64_stack(n_t1.min(4) as i64, &mut b_t1);
    push_tok(&[b"ct1::", cat_b, b"::", rar_b, b"::", t1_b], 1.0);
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

    Some(model.predict(&dense_static, &roll_dense, &tokens, &te_hashes, mode))
}

/// Parses PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard text into a reusable `V3RawExtract`
/// (shared by both offline pricing and profit-crafting simulation).
pub fn extract_v3_from_clipboard(
    raw: &str,
    category: &str,
    rarity: &str,
    name: &str,
    base_type: &str,
) -> Option<V3RawExtract> {
    let is_unique = rarity.eq_ignore_ascii_case("unique") || rarity.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    let effective_base = if !base_type.trim().is_empty() {
        base_type
    } else {
        name
    };
    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type: effective_base.to_string(),
        rarity: rarity.to_string(),
        is_unique,
        ..Default::default()
    };

    let mut in_flavor_or_note = false;
    let mut saw_adv_headers = false;
    let mut sec_idx = 0usize;

    for raw_sec in raw.split("--------") {
        if !raw_sec.lines().any(|l| !l.trim().is_empty()) {
            continue;
        }
        let idx = sec_idx;
        sec_idx += 1;
        let mut in_reqs = false;
        let mut pending_adv_tag: Option<&'static str> = None;
        if idx == 0 {
            continue;
        }

        // Join wrapped multiline mods (e.g. `Bonded: ... gain an\nadditional ... (rune)` or
        // `Ambushing Hits ... Corrupted Blood on\nHit equal to 30% ... (implicit)`), plus
        // wrapped multi-line `(reminder ...)` text so it is discarded cleanly, while never
        // mangling complete `Bonded:` lines onto following `(rune)` lines.
        let is_non_exp_tag = |s: &str| {
            let l = s.to_ascii_lowercase();
            l.ends_with("(implicit)") || l.ends_with("(rune)") || l.ends_with("(enchant)")
        };
        let ends_dangling = |s: &str| {
            let l = s.to_ascii_lowercase();
            [
                " on", " to", " of", " an", " a", " the", " with", " in", " for", " from", " per",
                " and", " or", " if", " as",
            ]
            .iter()
            .any(|w| l.ends_with(w))
        };
        let raw_lines: Vec<&str> = raw_sec
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut merged_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
        for rl in raw_lines {
            let starts_lower = rl.as_bytes().first().is_some_and(|b| b.is_ascii_lowercase());
            if let Some(prev) = merged_lines.last_mut() {
                if prev.starts_with('(') && !prev.ends_with(')') {
                    if !rl.starts_with('{') && !rl.starts_with('(') {
                        prev.push(' ');
                        prev.push_str(rl);
                        continue;
                    }
                } else if !prev.ends_with(':')
                    && !prev.starts_with('{')
                    && !prev.starts_with('(')
                {
                    let prev_is_bonded = prev
                        .get(..7)
                        .is_some_and(|h| h.eq_ignore_ascii_case("bonded:"));
                    let rl_starts_new_mod = rl
                        .as_bytes()
                        .first()
                        .is_some_and(|&b| b == b'+' || b == b'-' || b.is_ascii_digit())
                        || rl.get(..7).is_some_and(|h| h.eq_ignore_ascii_case("bonded:"))
                        || rl
                            .get(..13)
                            .is_some_and(|h| h.eq_ignore_ascii_case("grants skill:"));
                    if starts_lower
                        || ends_dangling(prev)
                        || (is_non_exp_tag(rl)
                            && !is_non_exp_tag(prev)
                            && !prev_is_bonded
                            && !rl_starts_new_mod)
                    {
                        prev.push(' ');
                        prev.push_str(rl);
                        continue;
                    }
                }
            }
            merged_lines.push(rl.to_string());
        }

        for line_owned in &merged_lines {
            let line = line_owned.as_str();
            if in_flavor_or_note {
                continue;
            }
            let bytes = line.as_bytes();
            if bytes[0] == b'{' && bytes[bytes.len() - 1] == b'}' {
                saw_adv_headers = true;
                let low = line.to_ascii_lowercase();
                if low.contains("forgemarked") {
                    ext.is_forgemarked = true;
                    pending_adv_tag = Some("frac");
                } else if low.contains("fractured") {
                    pending_adv_tag = Some("frac");
                } else if low.contains("desecrated") {
                    pending_adv_tag = Some("desec");
                } else if low.contains("implicit") {
                    pending_adv_tag = Some("imp");
                } else if low.contains("enchant") {
                    pending_adv_tag = Some("ench");
                } else if low.contains("rune") {
                    pending_adv_tag = Some("rune");
                } else {
                    pending_adv_tag = Some("exp");
                }
                continue;
            }
            if bytes[0] == b'(' && bytes[bytes.len() - 1] == b')' {
                continue;
            }
            if line.eq_ignore_ascii_case("requirements:") {
                in_reqs = true;
                continue;
            }
            if line.eq_ignore_ascii_case("twice corrupted") {
                ext.double_corrupted = true;
                ext.corrupted = true;
                continue;
            }
            if line.eq_ignore_ascii_case("corrupted") {
                ext.corrupted = true;
                continue;
            }
            if line.eq_ignore_ascii_case("sanctified") {
                ext.sanctified = true;
                continue;
            }
            if line.eq_ignore_ascii_case("mirrored") {
                ext.mirrored = true;
                continue;
            }
            if line.eq_ignore_ascii_case("forgemarked") {
                ext.is_forgemarked = true;
                continue;
            }
            if line.eq_ignore_ascii_case("desecrated")
                || line.eq_ignore_ascii_case("desecrated prefix")
                || line.eq_ignore_ascii_case("desecrated suffix")
                || line.eq_ignore_ascii_case("unrevealed desecrated prefix")
                || line.eq_ignore_ascii_case("unrevealed desecrated suffix")
            {
                ext.desecrated = true;
                continue;
            }
            if line.eq_ignore_ascii_case("fractured item") {
                ext.fractured = true;
                continue;
            }
            if line.eq_ignore_ascii_case("unidentified") {
                return None;
            }
            if in_reqs {
                if let Some((k_raw, rest)) = line.split_once(':') {
                    let k = k_raw.trim();
                    if k.eq_ignore_ascii_case("level") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_level = v.abs().round() as i64;
                        }
                    } else if k.eq_ignore_ascii_case("str") || k.eq_ignore_ascii_case("strength") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_str = v.abs().round() as i64;
                        }
                    } else if k.eq_ignore_ascii_case("dex") || k.eq_ignore_ascii_case("dexterity") {
                        if let Some(v) = first_signed_num(rest) {
                            ext.req_dex = v.abs().round() as i64;
                        }
                    } else if (k.eq_ignore_ascii_case("int")
                        || k.eq_ignore_ascii_case("intelligence"))
                        && let Some(v) = first_signed_num(rest)
                    {
                        ext.req_int = v.abs().round() as i64;
                    }
                }
                continue;
            }
            if let Some(rest) = line
                .get(..9)
                .filter(|h| h.eq_ignore_ascii_case("requires "))
                .map(|_| &line[9..])
            {
                parse_inline_requirements(rest, &mut ext);
                continue;
            }
            if let Some((k_raw, rest)) = line.split_once(':') {
                let k = k_raw.trim();
                let kl = k.to_ascii_lowercase();
                if kl == "note" {
                    in_flavor_or_note = true;
                    continue;
                } else if kl == "requires" || kl == "requirements" {
                    parse_inline_requirements(rest, &mut ext);
                    continue;
                } else if kl == "item level" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.ilvl = v.round() as i64;
                    }
                    continue;
                } else if kl == "quality" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.quality = ext.quality.max(v.abs());
                    }
                    continue;
                } else if let Some(cat_k) = parse_catalyst_key(k) {
                    if let Some(v) = first_signed_num(rest) {
                        ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                        ext.quality = ext.quality.max(v.abs());
                        ext.catalyst_type = cat_k;
                    }
                    continue;
                } else if kl == "radius" {
                    let rl = rest.trim().to_ascii_lowercase();
                    if rl.contains("large") {
                        ext.jewel_radius = 3.0;
                    } else if rl.contains("medium") {
                        ext.jewel_radius = 2.0;
                    } else if rl.contains("small") {
                        ext.jewel_radius = 1.0;
                    }
                    continue;
                } else if kl.contains("ward") {
                    if let Some(v) = first_signed_num(rest) {
                        ext.runic_ward = ext.runic_ward.max(v.abs());
                    }
                    continue;
                } else if kl == "reload time" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.reload_time = ext.reload_time.max(v.abs());
                    }
                    continue;
                } else if kl == "sockets" {
                    let mut sa = 0i64;
                    let mut jw = 0i64;
                    for tok in rest.split(|c: char| c.is_whitespace() || c == '-') {
                        if matches!(tok, "S" | "A") {
                            sa += 1;
                        } else if tok == "J" {
                            jw += 1;
                        }
                    }
                    ext.sockets = ext.sockets.max(sa);
                    ext.jewel_sockets = ext.jewel_sockets.max(jw);
                    continue;
                } else if kl == "armour" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.armour = v.abs();
                    }
                    continue;
                } else if kl == "evasion rating" || kl == "evasion" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.evasion = v.abs();
                    }
                    continue;
                } else if kl == "energy shield" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_es = v.abs();
                    }
                    continue;
                } else if kl == "block chance" || kl == "chance to block" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.block = v.abs();
                    }
                    continue;
                } else if kl == "spirit" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.prop_spirit = v.abs();
                    }
                    continue;
                } else if kl == "physical damage" {
                    ext.phys_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "elemental damage"
                    || kl == "fire damage"
                    || kl == "cold damage"
                    || kl == "lightning damage"
                {
                    ext.ele_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "chaos damage" {
                    ext.chaos_avg += parse_range_avg(rest);
                    continue;
                } else if kl == "attacks per second" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.aps = v.abs();
                    }
                    continue;
                } else if kl == "critical hit chance" || kl == "critical strike chance" {
                    if let Some(v) = first_signed_num(rest) {
                        ext.crit_base = v.abs();
                    }
                    continue;
                } else if kl == "grants skill" {
                    let rl = rest.to_ascii_lowercase();
                    let has_mod_tag = rl.contains("(fractured)")
                        || rl.contains("(forgemarked)")
                        || rl.contains("(desecrated)")
                        || rl.contains("(implicit)")
                        || rl.contains("(enchant)")
                        || rl.contains("(rune)");
                    if !has_mod_tag {
                        ext.has_granted_skill = true;
                        ext.granted_skills.push(rest.trim().to_string());
                        continue;
                    }
                } else if kl == "weapon range"
                    || kl == "limited to"
                    || kl == "stack size"
                {
                    continue;
                }
            }

            if line == name || line == base_type || poe2_core::affix::is_property_line(line) {
                continue;
            }
            let cleaned_adv = strip_adv_roll_annotations(line);
            let mod_line = cleaned_adv.as_ref();
            let low = mod_line.to_ascii_lowercase();
            let group = if low.contains("(forgemarked)") {
                ext.is_forgemarked = true;
                ext.n_forgemarked += 1;
                "frac"
            } else if low.contains("(fractured)") {
                "frac"
            } else if low.contains("(desecrated)") {
                "desec"
            } else if low.contains("(implicit)") {
                "imp"
            } else if low.contains("(enchant)") {
                "ench"
            } else if low.contains("(rune)") {
                "rune"
            } else {
                pending_adv_tag.unwrap_or("exp")
            };
            match group {
                "frac" => ext.frac_mods.push(mod_line.to_string()),
                "desec" => ext.desec_mods.push(mod_line.to_string()),
                "imp" => ext.imp_mods.push(mod_line.to_string()),
                "ench" => ext.ench_mods.push(mod_line.to_string()),
                "rune" => ext.rune_mods.push(mod_line.to_string()),
                _ => ext.pure_exp_mods.push(mod_line.to_string()),
            }
        }
    }

    if saw_adv_headers && ext.pure_exp_mods.len() >= 2 {
        merge_identical_skeleton_mods(&mut ext.pure_exp_mods);
    }

    Some(ext)
}

/// Parses single-line PoE 2 `Requires: Level 60, 121 Int` (and inline `Requirements: ...`).
fn parse_inline_requirements(rest: &str, ext: &mut V3RawExtract) {
    for part in rest.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some(v) = first_signed_num(p) else {
            continue;
        };
        let iv = v.abs().round() as i64;
        for tok in p.split(|c: char| c.is_whitespace() || matches!(c, ':' | '(' | ')')) {
            if tok.is_empty() {
                continue;
            }
            if tok.eq_ignore_ascii_case("level") {
                ext.req_level = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("str") || tok.eq_ignore_ascii_case("strength") {
                ext.req_str = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("dex") || tok.eq_ignore_ascii_case("dexterity") {
                ext.req_dex = iv;
                break;
            }
            if tok.eq_ignore_ascii_case("int") || tok.eq_ignore_ascii_case("intelligence") {
                ext.req_int = iv;
                break;
            }
        }
    }
}

/// Strips `Alt+Ctrl+C` inline numeric roll annotations like `(64-79)`, `(-10--5)`, `(3)` and
/// `(unscalable)` while leaving plain `Ctrl+C` lines untouched (zero-copy `Cow::Borrowed`).
fn strip_adv_roll_annotations(s: &str) -> Cow<'_, str> {
    if !s.contains('(') {
        return Cow::Borrowed(s);
    }
    let bytes = s.as_bytes();
    let mut out: Option<String> = None;
    let mut last_copy = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'('
            && let Some(rel_close) = s[i + 1..].find(')')
        {
            let inside = s[i + 1..i + 1 + rel_close].trim();
            let is_unscalable = inside.eq_ignore_ascii_case("unscalable");
            let is_fixed_num = !inside.is_empty()
                && inside.bytes().any(|b| b.is_ascii_digit())
                && inside.parse::<f64>().is_ok_and(f64::is_finite);
            let is_range = !inside.is_empty()
                && inside.contains('-')
                && inside.bytes().any(|b| b.is_ascii_digit())
                && inside
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b' '));
            if is_unscalable || is_fixed_num || is_range {
                let buf = out.get_or_insert_with(|| String::with_capacity(s.len()));
                buf.push_str(&s[last_copy..i]);
                let next_i = i + rel_close + 2;
                if is_unscalable && buf.ends_with(' ') && s[next_i..].starts_with(' ') {
                    buf.pop();
                }
                i = next_i;
                last_copy = i;
                continue;
            }
        }
        let ch_len = s[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&s[last_copy..]);
            let trimmed_end = buf.trim_end().len();
            buf.truncate(trimmed_end);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(s),
    }
}

/// Extracts all signed numeric token spans `(start, end, val, had_plus, is_float)` from `s`.
fn extract_numeric_spans(s: &str) -> Vec<(usize, usize, f64, bool, bool)> {
    let bytes = s.as_bytes();
    let mut spans = Vec::with_capacity(2);
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let is_num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit());
        if is_num_start {
            let start = i;
            let had_plus = b == b'+';
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            let mut is_float = false;
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                is_float = true;
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(val) = s[start..i].parse::<f64>()
                && val.is_finite()
            {
                spans.push((start, i, val, had_plus, is_float));
            }
        } else {
            i += 1;
        }
    }
    spans
}

fn try_sum_same_skeleton_lines(a: &str, b: &str) -> Option<String> {
    let sa = extract_numeric_spans(a);
    let sb = extract_numeric_spans(b);
    if sa.is_empty() || sa.len() != sb.len() {
        return None;
    }
    let mut out = String::with_capacity(a.len() + 4);
    let mut cursor = 0usize;
    for (pa, pb) in sa.iter().zip(sb.iter()) {
        out.push_str(&a[cursor..pa.0]);
        let sum = pa.2 + pb.2;
        if (pa.3 || pb.3) && sum >= 0.0 {
            out.push('+');
        }
        if !pa.4 && !pb.4 && (sum - sum.round()).abs() < 1e-6 {
            use std::fmt::Write as _;
            let _ = write!(out, "{}", sum.round() as i64);
        } else {
            let s = format!("{sum:.2}");
            let trimmed = s.trim_end_matches('0').trim_end_matches('.');
            out.push_str(trimmed);
        }
        cursor = pa.1;
    }
    out.push_str(&a[cursor..]);
    Some(out)
}

/// Merges identical-skeleton split hybrid+pure explicit lines produced by `Alt+Ctrl+C`
/// (e.g. `60% increased Energy Shield` + `24% increased Energy Shield` -> `84% increased Energy Shield`).
fn merge_identical_skeleton_mods(mods: &mut Vec<String>) {
    let mut out: Vec<String> = Vec::with_capacity(mods.len());
    let mut skel_to_idx: HashMap<String, usize> = HashMap::with_capacity(mods.len());
    for line in mods.drain(..) {
        let skel = normalize_mod_skeleton(&clean_mod_multiline(&line));
        if skel.is_empty() {
            out.push(line);
            continue;
        }
        if let Some(&prev_idx) = skel_to_idx.get(&skel)
            && let Some(merged) = try_sum_same_skeleton_lines(&out[prev_idx], &line)
        {
            out[prev_idx] = merged;
            continue;
        }
        let idx = out.len();
        skel_to_idx.insert(skel, idx);
        out.push(line);
    }
    *mods = out;
}

/// Parses PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard text directly into `V3RawExtract` and evaluates `model_v3`.
pub fn evaluate_v3_from_clipboard(
    raw: &str,
    category: &str,
    rarity: &str,
    name: &str,
    base_type: &str,
) -> Option<V3Prediction> {
    let ext = extract_v3_from_clipboard(raw, category, rarity, name, base_type)?;
    evaluate_v3_raw(&ext)
}

/// Parses a GGG Trade2 JSON `item` object into `V3RawExtract` (using ONLY clipboard-visible
/// fields, never `extended`!) and evaluates `model_v3` in full mode.
#[allow(dead_code)]
pub(crate) fn evaluate_v3_from_trade_json(item: &Value, category: &str) -> Option<V3Prediction> {
    evaluate_v3_from_trade_json_mode(item, category, V3EvalMode::Full)
}

/// Parses a GGG Trade2 JSON `item` object and evaluates `model_v3` with the requested [`V3EvalMode`].
pub(crate) fn evaluate_v3_from_trade_json_mode(
    item: &Value,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let frame_type = item.get("frameType").and_then(Value::as_u64);
    let rarity_str = match frame_type {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3 | 9) => "Unique",
        _ => item.get("rarity").and_then(Value::as_str).unwrap_or("Rare"),
    };
    let is_unique = matches!(frame_type, Some(3 | 9))
        || rarity_str.eq_ignore_ascii_case("unique")
        || rarity_str.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    if item.get("identified").and_then(Value::as_bool) == Some(false) {
        return None;
    }

    let base_type = item
        .get("baseType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| item.get("typeLine").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();

    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type,
        rarity: rarity_str.to_string(),
        is_unique,
        ilvl: item.get("ilvl").and_then(Value::as_i64).unwrap_or(0),
        corrupted: item.get("corrupted").and_then(Value::as_bool).unwrap_or(false),
        double_corrupted: item.get("doubleCorrupted").and_then(Value::as_bool).unwrap_or(false)
            || item.get("double_corrupted").and_then(Value::as_bool).unwrap_or(false),
        sanctified: item.get("sanctified").and_then(Value::as_bool).unwrap_or(false),
        mirrored: item.get("duplicated").and_then(Value::as_bool).unwrap_or(false)
            || item.get("mirrored").and_then(Value::as_bool).unwrap_or(false),
        fractured: item.get("fractured").and_then(Value::as_bool).unwrap_or(false),
        desecrated: item.get("desecrated").and_then(Value::as_bool).unwrap_or(false),
        is_forgemarked: item.get("is_forgemarked").and_then(Value::as_bool).unwrap_or(false)
            || item.get("forgemarked").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };

    if let Some(socks) = item.get("sockets").and_then(Value::as_array) {
        for sk in socks {
            let is_j = sk
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("J"));
            if is_j {
                ext.jewel_sockets += 1;
            } else {
                ext.sockets += 1;
            }
        }
    }

    if let Some(reqs) = item.get("requirements").and_then(Value::as_array) {
        for rq in reqs {
            let rn = strip_poe2_brackets(rq.get("name").and_then(Value::as_str).unwrap_or(""));
            let rnl = rn.trim().to_ascii_lowercase();
            let fv = rq
                .get("values")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(v) = first_signed_num(fv) else {
                continue;
            };
            let iv = v.abs().round() as i64;
            if rnl == "level" {
                ext.req_level = iv;
            } else if rnl == "str" || rnl == "strength" {
                ext.req_str = iv;
            } else if rnl == "dex" || rnl == "dexterity" {
                ext.req_dex = iv;
            } else if rnl == "int" || rnl == "intelligence" {
                ext.req_int = iv;
            }
        }
    }

    if let Some(props) = item.get("properties").and_then(Value::as_array) {
        for prop in props {
            let pn = strip_poe2_brackets(prop.get("name").and_then(Value::as_str).unwrap_or(""));
            let pnl = pn.trim().to_ascii_lowercase();
            let vals = prop.get("values").and_then(Value::as_array);
            let first_v = vals
                .and_then(|a| a.first())
                .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                .and_then(Value::as_str)
                .unwrap_or("");
            if pnl == "quality" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.quality = ext.quality.max(v.abs());
                }
            } else if let Some(cat_k) = parse_catalyst_key(&pn) {
                if let Some(v) = first_signed_num(first_v) {
                    ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                    ext.quality = ext.quality.max(v.abs());
                    ext.catalyst_type = cat_k;
                }
            } else if pnl == "radius" {
                let rl = first_v.trim().to_ascii_lowercase();
                if rl.contains("large") {
                    ext.jewel_radius = 3.0;
                } else if rl.contains("medium") {
                    ext.jewel_radius = 2.0;
                } else if rl.contains("small") {
                    ext.jewel_radius = 1.0;
                }
            } else if pnl.contains("ward") {
                if let Some(v) = first_signed_num(first_v) {
                    ext.runic_ward = ext.runic_ward.max(v.abs());
                }
            } else if pnl == "reload time" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.reload_time = ext.reload_time.max(v.abs());
                }
            } else if pnl == "armour" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.armour = v.abs();
                }
            } else if pnl == "evasion rating" || pnl == "evasion" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.evasion = v.abs();
                }
            } else if pnl == "energy shield" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.prop_es = v.abs();
                }
            } else if pnl == "block chance" || pnl == "chance to block" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.block = v.abs();
                }
            } else if pnl == "spirit" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.prop_spirit = v.abs();
                }
            } else if pnl == "physical damage" {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair.as_array().and_then(|p| p.first()).and_then(Value::as_str) {
                            ext.phys_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "elemental damage"
                || pnl == "fire damage"
                || pnl == "cold damage"
                || pnl == "lightning damage"
            {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair.as_array().and_then(|p| p.first()).and_then(Value::as_str) {
                            ext.ele_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "chaos damage" {
                if let Some(arr) = vals {
                    for pair in arr {
                        if let Some(s) = pair.as_array().and_then(|p| p.first()).and_then(Value::as_str) {
                            ext.chaos_avg += parse_range_avg(s);
                        }
                    }
                }
            } else if pnl == "attacks per second" {
                if let Some(v) = first_signed_num(first_v) {
                    ext.aps = v.abs();
                }
            } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
                && let Some(v) = first_signed_num(first_v)
            {
                ext.crit_base = v.abs();
            }
        }
    }

    if let Some(gs) = item.get("grantedSkills").and_then(Value::as_array) {
        for g in gs {
            if let Some(s) = g.as_str() {
                ext.has_granted_skill = true;
                ext.granted_skills.push(s.to_string());
            } else if let Some(arr) = g.get("values").and_then(Value::as_array)
                && let Some(s) = arr
                    .first()
                    .and_then(|v| v.as_array().and_then(|p| p.first()).or(Some(v)))
                    .and_then(Value::as_str)
            {
                ext.has_granted_skill = true;
                ext.granted_skills.push(s.to_string());
            }
        }
    }

    let push_simple_mods = |key: &str, dst: &mut Vec<String>| {
        if let Some(arr) = item.get(key).and_then(Value::as_array) {
            for m in arr {
                if let Some(s) = m.as_str() {
                    if !s.trim().is_empty() {
                        dst.push(s.to_string());
                    }
                } else if let Some(s) = m
                    .get("description")
                    .or_else(|| m.get("text"))
                    .and_then(Value::as_str)
                    && !s.trim().is_empty()
                {
                    dst.push(s.to_string());
                }
            }
        }
    };
    push_simple_mods("fracturedMods", &mut ext.frac_mods);
    push_simple_mods("desecratedMods", &mut ext.desec_mods);
    push_simple_mods("implicitMods", &mut ext.imp_mods);
    push_simple_mods("enchantMods", &mut ext.ench_mods);
    push_simple_mods("runeMods", &mut ext.rune_mods);

    let mut frac_set: BTreeSet<String> = ext
        .frac_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();
    let mut desec_set: BTreeSet<String> = ext
        .desec_mods
        .iter()
        .map(|m| clean_mod_multiline(m).to_lowercase())
        .collect();

    if let Some(arr) = item.get("explicitMods").and_then(Value::as_array) {
        for m in arr {
            if let Some(s) = m.as_str() {
                let cl = clean_mod_multiline(s).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(s.to_string());
                }
            } else if let Some(obj) = m.as_object() {
                let fl = obj.get("flags").and_then(Value::as_object);
                let dom = obj
                    .get("domain")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let desc = obj
                    .get("description")
                    .or_else(|| obj.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let is_fm_flag = fl
                    .and_then(|f| f.get("forgemarked"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_fm_flag {
                    ext.is_forgemarked = true;
                    ext.n_forgemarked += 1;
                }
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let is_fr = fl
                    .and_then(|f| f.get("fractured"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "fractured";
                let is_ds = fl
                    .and_then(|f| f.get("desecrated"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || dom == "desecrated";
                if is_fr {
                    if frac_set.insert(cl) {
                        ext.frac_mods.push(desc.to_string());
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        ext.desec_mods.push(desc.to_string());
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(desc.to_string());
                }
            }
        }
    }
    push_simple_mods("craftedMods", &mut ext.pure_exp_mods);

    evaluate_v3_raw_mode(&ext, mode)
}

// =============================================================================
// Typed Streaming DTOs for GGG Trade2 `/fetch` Items (Zero `serde_json::Value` DOM!)
// =============================================================================

pub(crate) fn normalize_trade_cat_root(k: &str) -> &str {
    let t = k.trim();
    if t.eq_ignore_ascii_case("weapons") {
        "weapon"
    } else if t.eq_ignore_ascii_case("accessories") {
        "accessory"
    } else if t.eq_ignore_ascii_case("jewels") {
        "jewel"
    } else if t.eq_ignore_ascii_case("maps") {
        "map"
    } else {
        t
    }
}

pub(crate) fn de_bool_or_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    struct BoolVis;
    impl<'de> serde::de::Visitor<'de> for BoolVis {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a bool, integer, or null")
        }
        fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            Ok(v != 0)
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(v != 0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(false)
        }
    }
    deserializer.deserialize_any(BoolVis)
}

fn de_string_or_null<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    struct StrVis;
    impl<'de> serde::de::Visitor<'de> for StrVis {
        type Value = String;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a string or null")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(v.to_string())
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(v)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(String::new())
        }
    }
    deserializer.deserialize_any(StrVis)
}

pub(crate) fn de_vec_or_null<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct VecVis<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for VecVis<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a sequence or null")
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(64));
            while let Some(elem) = seq.next_element::<Option<T>>()? {
                if let Some(v) = elem {
                    out.push(v);
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(VecVis(std::marker::PhantomData))
}

pub(crate) fn de_opt_map_or_php_empty<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct MapOrEmptyVis<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapOrEmptyVis<T> {
        type Value = Option<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object, null, or PHP empty array []")
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            map: A,
        ) -> Result<Self::Value, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Some)
        }
    }
    deserializer.deserialize_any(MapOrEmptyVis(std::marker::PhantomData))
}

pub(crate) struct OptLossyString(pub(crate) Option<String>);

impl<'de> Deserialize<'de> for OptLossyString {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LossyVis;
        impl<'de> serde::de::Visitor<'de> for LossyVis {
            type Value = OptLossyString;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string or ignorable non-string value")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(OptLossyString(Some(v.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(OptLossyString(Some(v)))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(OptLossyString(None))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(OptLossyString(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(OptLossyString(None))
            }
        }
        deserializer.deserialize_any(LossyVis)
    }
}

struct CategorySubVal(Option<String>);

impl<'de> Deserialize<'de> for CategorySubVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SubVis;
        impl<'de> serde::de::Visitor<'de> for SubVis {
            type Value = CategorySubVal;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a subcategory string, array of strings, or null")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                let t = v.trim();
                Ok(CategorySubVal((!t.is_empty()).then(|| t.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                let t = v.trim();
                Ok(CategorySubVal((!t.is_empty()).then(|| t.to_string())))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut first = None;
                while let Some(elem) = seq.next_element::<OptLossyString>()? {
                    if first.is_none()
                        && let Some(s) = elem.0
                    {
                        let t = s.trim();
                        if !t.is_empty() {
                            first = Some(t.to_string());
                        }
                    }
                }
                Ok(CategorySubVal(first))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(CategorySubVal(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(CategorySubVal(None))
            }
        }
        deserializer.deserialize_any(SubVis)
    }
}

fn de_trade_category<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    struct CatVis;
    impl<'de> serde::de::Visitor<'de> for CatVis {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a category string, map {\"armour\":[\"boots\"]}, null, or []")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            let t = v.trim();
            Ok((!t.is_empty()).then(|| t.to_string()))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            let t = v.trim();
            Ok((!t.is_empty()).then(|| t.to_string()))
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            let mut out: Option<String> = None;
            while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                if out.is_none() && !k.trim().is_empty() {
                    let sub = map.next_value::<CategorySubVal>()?.0;
                    let k_norm = normalize_trade_cat_root(k.as_ref());
                    out = Some(match sub {
                        Some(s) => format!("{k_norm}.{s}"),
                        None => k_norm.to_string(),
                    });
                } else {
                    let _ = map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(CatVis)
}

struct PropScalar(String);

impl<'de> Deserialize<'de> for PropScalar {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ScalarVis;
        impl<'de> serde::de::Visitor<'de> for ScalarVis {
            type Value = PropScalar;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a property scalar value")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(PropScalar(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(PropScalar(v.to_string()))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(PropScalar(String::new()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(PropScalar(String::new()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(PropScalar(String::new()))
            }
        }
        deserializer.deserialize_any(ScalarVis)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchPropVal(pub(crate) String);

impl<'de> Deserialize<'de> for TradeFetchPropVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PropValVis;
        impl<'de> serde::de::Visitor<'de> for PropValVis {
            type Value = TradeFetchPropVal;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a scalar or [scalar, ...] property value tuple")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(v.to_string()))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let first = seq
                    .next_element::<PropScalar>()?
                    .map(|s| s.0)
                    .unwrap_or_default();
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchPropVal(first))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchPropVal(String::new()))
            }
        }
        deserializer.deserialize_any(PropValVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchPropDto {
    #[serde(default, deserialize_with = "de_string_or_null")]
    pub(crate) name: String,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) values: Vec<TradeFetchPropVal>,
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchSocketDto {
    pub(crate) sock_type: Option<String>,
    pub(crate) attr: Option<String>,
    pub(crate) s_colour: Option<String>,
}

impl<'de> Deserialize<'de> for TradeFetchSocketDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SockVis;
        impl<'de> serde::de::Visitor<'de> for SockVis {
            type Value = TradeFetchSocketDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a socket object, string, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto {
                    sock_type: Some(v.to_string()),
                    attr: None,
                    s_colour: None,
                })
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto {
                    sock_type: Some(v),
                    attr: None,
                    s_colour: None,
                })
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchSocketDto::default())
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut out = TradeFetchSocketDto::default();
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    match k.as_ref() {
                        "type" => out.sock_type = map.next_value::<OptLossyString>()?.0,
                        "attr" => out.attr = map.next_value::<OptLossyString>()?.0,
                        "sColour" => out.s_colour = map.next_value::<OptLossyString>()?.0,
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
        }
        deserializer.deserialize_any(SockVis)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchGrantedSkillDto(pub(crate) Option<String>);

impl<'de> Deserialize<'de> for TradeFetchGrantedSkillDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct GsVis;
        impl<'de> serde::de::Visitor<'de> for GsVis {
            type Value = TradeFetchGrantedSkillDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a granted skill string, object, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(Some(v.to_string())))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(Some(v)))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchGrantedSkillDto(None))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut vals: Option<Vec<TradeFetchPropVal>> = None;
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    if k.as_ref() == "values" {
                        vals = map.next_value()?;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                let first = vals
                    .and_then(|mut v| if v.is_empty() { None } else { Some(v.swap_remove(0).0) })
                    .filter(|s| !s.is_empty());
                Ok(TradeFetchGrantedSkillDto(first))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(None))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchGrantedSkillDto(None))
            }
        }
        deserializer.deserialize_any(GsVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchModFlagsDto {
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) fractured: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) desecrated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) forgemarked: bool,
}

struct OptModFlags(Option<TradeFetchModFlagsDto>);

impl<'de> Deserialize<'de> for OptModFlags {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        de_opt_map_or_php_empty(deserializer).map(OptModFlags)
    }
}

#[derive(Debug, Default)]
pub(crate) struct TradeFetchModDto {
    pub(crate) text: String,
    pub(crate) domain: Option<String>,
    pub(crate) flags: TradeFetchModFlagsDto,
    pub(crate) is_object: bool,
}

impl<'de> Deserialize<'de> for TradeFetchModDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ModVis;
        impl<'de> serde::de::Visitor<'de> for ModVis {
            type Value = TradeFetchModDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a mod string, structured mod object, null, or []")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto {
                    text: v.to_string(),
                    domain: None,
                    flags: TradeFetchModFlagsDto::default(),
                    is_object: false,
                })
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto {
                    text: v,
                    domain: None,
                    flags: TradeFetchModFlagsDto::default(),
                    is_object: false,
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchModDto::default())
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut desc: Option<String> = None;
                let mut text: Option<String> = None;
                let mut domain: Option<String> = None;
                let mut flags: Option<TradeFetchModFlagsDto> = None;
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    match k.as_ref() {
                        "description" => desc = map.next_value::<OptLossyString>()?.0,
                        "text" => text = map.next_value::<OptLossyString>()?.0,
                        "domain" => domain = map.next_value::<OptLossyString>()?.0,
                        "flags" => flags = map.next_value::<OptModFlags>()?.0,
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                Ok(TradeFetchModDto {
                    text: desc.or(text).unwrap_or_default(),
                    domain,
                    flags: flags.unwrap_or_default(),
                    is_object: true,
                })
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchModDto::default())
            }
        }
        deserializer.deserialize_any(ModVis)
    }
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchExtendedDto {
    #[serde(default, deserialize_with = "de_trade_category")]
    pub(crate) category: Option<String>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) subcategories: Vec<String>,
    #[serde(default)]
    pub(crate) pdps: Option<f64>,
    #[serde(default)]
    pub(crate) edps: Option<f64>,
    #[serde(default)]
    pub(crate) ar: Option<f64>,
    #[serde(default)]
    pub(crate) ev: Option<f64>,
    #[serde(default)]
    pub(crate) es: Option<f64>,
    #[serde(default)]
    pub(crate) prefixes: Option<u64>,
    #[serde(default)]
    pub(crate) suffixes: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct TradeFetchItemDto {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default, rename = "baseType")]
    pub(crate) base_type: Option<String>,
    #[serde(default, rename = "typeLine")]
    pub(crate) type_line: Option<String>,
    #[serde(default)]
    pub(crate) ilvl: Option<i64>,
    #[serde(default, rename = "frameType")]
    pub(crate) frame_type: Option<u64>,
    #[serde(default)]
    pub(crate) rarity: Option<String>,
    #[serde(default)]
    pub(crate) identified: Option<bool>,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) corrupted: bool,
    #[serde(
        default,
        rename = "doubleCorrupted",
        deserialize_with = "de_bool_or_null"
    )]
    pub(crate) double_corrupted: bool,
    #[serde(
        default,
        rename = "double_corrupted",
        deserialize_with = "de_bool_or_null"
    )]
    pub(crate) double_corrupted_snake: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) duplicated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) mirrored: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) sanctified: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) fractured: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) desecrated: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) is_forgemarked: bool,
    #[serde(default, deserialize_with = "de_bool_or_null")]
    pub(crate) forgemarked: bool,
    #[serde(default, deserialize_with = "de_trade_category")]
    pub(crate) category: Option<String>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) sockets: Vec<TradeFetchSocketDto>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) requirements: Vec<TradeFetchPropDto>,
    #[serde(default, deserialize_with = "de_vec_or_null")]
    pub(crate) properties: Vec<TradeFetchPropDto>,
    #[serde(default, rename = "grantedSkills", deserialize_with = "de_vec_or_null")]
    pub(crate) granted_skills: Vec<TradeFetchGrantedSkillDto>,
    #[serde(default, deserialize_with = "de_opt_map_or_php_empty")]
    pub(crate) extended: Option<TradeFetchExtendedDto>,
    #[serde(default, rename = "implicitMods", deserialize_with = "de_vec_or_null")]
    pub(crate) implicit_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "enchantMods", deserialize_with = "de_vec_or_null")]
    pub(crate) enchant_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "runeMods", deserialize_with = "de_vec_or_null")]
    pub(crate) rune_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "fracturedMods", deserialize_with = "de_vec_or_null")]
    pub(crate) fractured_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "explicitMods", deserialize_with = "de_vec_or_null")]
    pub(crate) explicit_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "craftedMods", deserialize_with = "de_vec_or_null")]
    pub(crate) crafted_mods: Vec<TradeFetchModDto>,
    #[serde(default, rename = "desecratedMods", deserialize_with = "de_vec_or_null")]
    pub(crate) desecrated_mods: Vec<TradeFetchModDto>,
}

/// Evaluates `model_v3` directly from a typed [`TradeFetchItemDto`] (using ONLY clipboard-visible
/// fields, never `extended`!), avoiding `serde_json::Value` DOM allocations on `/fetch`.
pub(crate) fn evaluate_v3_from_trade_item_dto(
    item: &TradeFetchItemDto,
    category: &str,
    mode: V3EvalMode,
) -> Option<V3Prediction> {
    let rarity_str = match item.frame_type {
        Some(0) => "Normal",
        Some(1) => "Magic",
        Some(2) => "Rare",
        Some(3 | 9) => "Unique",
        _ => item.rarity.as_deref().unwrap_or("Rare"),
    };
    let is_unique = matches!(item.frame_type, Some(3 | 9))
        || rarity_str.eq_ignore_ascii_case("unique")
        || rarity_str.eq_ignore_ascii_case("relic");
    if is_unique || canonical_cat_id(category).0 < 0 {
        return None;
    }
    if item.identified == Some(false) {
        return None;
    }

    let base_type = item
        .base_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(item.type_line.as_deref())
        .unwrap_or("")
        .to_string();

    let mut ext = V3RawExtract {
        category: category.to_string(),
        base_type,
        rarity: rarity_str.to_string(),
        is_unique,
        ilvl: item.ilvl.unwrap_or(0),
        corrupted: item.corrupted,
        double_corrupted: item.double_corrupted || item.double_corrupted_snake,
        sanctified: item.sanctified,
        mirrored: item.duplicated || item.mirrored,
        fractured: item.fractured,
        desecrated: item.desecrated,
        is_forgemarked: item.is_forgemarked || item.forgemarked,
        ..Default::default()
    };

    for sk in &item.sockets {
        let is_j = sk
            .sock_type
            .as_deref()
            .is_some_and(|t| t.eq_ignore_ascii_case("J") || t.eq_ignore_ascii_case("jewel"))
            || sk.attr.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("J"))
            || sk
                .s_colour
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case("J"));
        if is_j {
            ext.jewel_sockets += 1;
        } else {
            ext.sockets += 1;
        }
    }

    for rq in &item.requirements {
        let rn = strip_poe2_brackets(&rq.name);
        let rnl = rn.trim().to_ascii_lowercase();
        let fv = rq.values.first().map(|v| v.0.as_str()).unwrap_or("");
        let Some(v) = first_signed_num(fv) else {
            continue;
        };
        let iv = v.abs().round() as i64;
        if rnl == "level" {
            ext.req_level = iv;
        } else if rnl == "str" || rnl == "strength" {
            ext.req_str = iv;
        } else if rnl == "dex" || rnl == "dexterity" {
            ext.req_dex = iv;
        } else if rnl == "int" || rnl == "intelligence" {
            ext.req_int = iv;
        }
    }

    for prop in &item.properties {
        let pn = strip_poe2_brackets(&prop.name);
        let pnl = pn.trim().to_ascii_lowercase();
        let first_v = prop.values.first().map(|v| v.0.as_str()).unwrap_or("");
        if pnl == "quality" {
            if let Some(v) = first_signed_num(first_v) {
                ext.quality = ext.quality.max(v.abs());
            }
        } else if let Some(cat_k) = parse_catalyst_key(&pn) {
            if let Some(v) = first_signed_num(first_v) {
                ext.catalyst_qual = ext.catalyst_qual.max(v.abs());
                ext.quality = ext.quality.max(v.abs());
                ext.catalyst_type = cat_k;
            }
        } else if pnl == "radius" {
            let rl = first_v.trim().to_ascii_lowercase();
            if rl.contains("large") {
                ext.jewel_radius = 3.0;
            } else if rl.contains("medium") {
                ext.jewel_radius = 2.0;
            } else if rl.contains("small") {
                ext.jewel_radius = 1.0;
            }
        } else if pnl.contains("ward") {
            if let Some(v) = first_signed_num(first_v) {
                ext.runic_ward = ext.runic_ward.max(v.abs());
            }
        } else if pnl == "reload time" {
            if let Some(v) = first_signed_num(first_v) {
                ext.reload_time = ext.reload_time.max(v.abs());
            }
        } else if pnl == "armour" {
            if let Some(v) = first_signed_num(first_v) {
                ext.armour = v.abs();
            }
        } else if pnl == "evasion rating" || pnl == "evasion" {
            if let Some(v) = first_signed_num(first_v) {
                ext.evasion = v.abs();
            }
        } else if pnl == "energy shield" {
            if let Some(v) = first_signed_num(first_v) {
                ext.prop_es = v.abs();
            }
        } else if pnl == "block chance" || pnl == "chance to block" {
            if let Some(v) = first_signed_num(first_v) {
                ext.block = v.abs();
            }
        } else if pnl == "spirit" {
            if let Some(v) = first_signed_num(first_v) {
                ext.prop_spirit = v.abs();
            }
        } else if pnl == "physical damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.phys_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "elemental damage"
            || pnl == "fire damage"
            || pnl == "cold damage"
            || pnl == "lightning damage"
        {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.ele_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "chaos damage" {
            for pv in &prop.values {
                if !pv.0.is_empty() {
                    ext.chaos_avg += parse_range_avg(&pv.0);
                }
            }
        } else if pnl == "attacks per second" {
            if let Some(v) = first_signed_num(first_v) {
                ext.aps = v.abs();
            }
        } else if (pnl == "critical hit chance" || pnl == "critical strike chance")
            && let Some(v) = first_signed_num(first_v)
        {
            ext.crit_base = v.abs();
        }
    }

    for g in &item.granted_skills {
        if let Some(ref s) = g.0 {
            ext.has_granted_skill = true;
            ext.granted_skills.push(s.clone());
        }
    }

    let push_simple_mods = |src: &[TradeFetchModDto], dst: &mut Vec<String>| {
        for m in src {
            if !m.text.trim().is_empty() {
                dst.push(m.text.clone());
            }
        }
    };
    push_simple_mods(&item.fractured_mods, &mut ext.frac_mods);
    push_simple_mods(&item.desecrated_mods, &mut ext.desec_mods);
    push_simple_mods(&item.implicit_mods, &mut ext.imp_mods);
    push_simple_mods(&item.enchant_mods, &mut ext.ench_mods);
    push_simple_mods(&item.rune_mods, &mut ext.rune_mods);

    let has_special_mods =
        !ext.frac_mods.is_empty() || !ext.desec_mods.is_empty() || item.explicit_mods.iter().any(|m| m.is_object);
    if !has_special_mods {
        for m in &item.explicit_mods {
            if !m.text.trim().is_empty() {
                ext.pure_exp_mods.push(m.text.clone());
            }
        }
    } else {
        let mut frac_set: BTreeSet<String> = ext
            .frac_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();
        let mut desec_set: BTreeSet<String> = ext
            .desec_mods
            .iter()
            .map(|m| clean_mod_multiline(m).to_lowercase())
            .collect();

        for m in &item.explicit_mods {
            if !m.is_object {
                let cl = clean_mod_multiline(&m.text).to_lowercase();
                if !cl.is_empty() && !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(m.text.clone());
                }
            } else {
                if m.flags.forgemarked {
                    ext.is_forgemarked = true;
                    ext.n_forgemarked += 1;
                }
                let desc = m.text.trim();
                if desc.is_empty() {
                    continue;
                }
                let cl = clean_mod_multiline(desc).to_lowercase();
                let dom = m.domain.as_deref().unwrap_or("");
                let is_fr = m.flags.fractured || dom.eq_ignore_ascii_case("fractured");
                let is_ds = m.flags.desecrated || dom.eq_ignore_ascii_case("desecrated");
                if is_fr {
                    if frac_set.insert(cl) {
                        ext.frac_mods.push(desc.to_string());
                    }
                } else if is_ds {
                    if desec_set.insert(cl) {
                        ext.desec_mods.push(desc.to_string());
                    }
                } else if !frac_set.contains(&cl) && !desec_set.contains(&cl) {
                    ext.pure_exp_mods.push(desc.to_string());
                }
            }
        }
    }
    push_simple_mods(&item.crafted_mods, &mut ext.pure_exp_mods);

    evaluate_v3_raw_mode(&ext, mode)
}

/// Runs the 500-item `POE2M4` Python↔Rust parity and warm latency benchmark against
/// `parity_v4_500.json`. Exposed both via the `validate-v4-parity` CLI subcommand (so
/// `./scripts/check.sh --release` tests the already-compiled release binary with zero extra
/// compilation) and via `cargo test --release -- --ignored v3_parity_500_items_and_latency_bench`.
pub fn run_v4_parity_500_bench(
    path_override: Option<&std::path::Path>,
) -> Result<(), crate::EconomyError> {
    use crate::EconomyError;
    let path = if let Some(p) = path_override {
        p.to_path_buf()
    } else {
        let lab_dir = std::env::var_os("POE2_WAVE7_LAB_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let cache_base = std::env::var_os("XDG_CACHE_HOME")
                    .filter(|v| !v.is_empty())
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        let home = std::env::var_os("HOME")
                            .map(std::path::PathBuf::from)
                            .unwrap_or_else(|| std::path::PathBuf::from("."));
                        home.join(".cache")
                    });
                cache_base.join("poe2-wave7-lab")
            });
        lab_dir.join("parity_v4_500.json")
    };
    let txt = std::fs::read_to_string(&path)
        .map_err(|source| EconomyError::Io { path, source })?;
    let root: Value = serde_json::from_str(&txt)?;
    let items = root["items"]
        .as_array()
        .ok_or_else(|| EconomyError::InvalidData("parity JSON missing 'items' array".to_string()))?;
    if items.is_empty() {
        return Err(EconomyError::InvalidData(
            "parity JSON 'items' array is empty".to_string(),
        ));
    }

    let mut max_diff = 0.0f64;
    let mut max_q10_diff = 0.0f64;
    let mut max_q25_diff = 0.0f64;
    let mut max_q75_diff = 0.0f64;
    let mut max_q90_diff = 0.0f64;
    let mut max_nat_diff = 0.0f64;
    let mut worst_info = String::new();
    let mut sum_diff = 0.0f64;
    let mut n_gt_1e3 = 0usize;
    let mut times_us: Vec<f64> = Vec::with_capacity(items.len());

    // Warm up model OnceLock
    let _ = model_v3().ok_or_else(|| {
        EconomyError::InvalidData("embedded POE2M4 model failed to load".to_string())
    })?;

    for (i, it) in items.iter().enumerate() {
        let clip = it["clipboard"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing clipboard")))?;
        let cat = it["category"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing category")))?;
        let rar = it["rarity"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing rarity")))?;
        let base = it["base_type"]
            .as_str()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing base_type")))?;
        let lines: Vec<&str> = clip
            .split("--------")
            .next()
            .unwrap_or("")
            .lines()
            .map(str::trim)
            .filter(|l| {
                !l.is_empty() && !l.starts_with("Item Class:") && !l.starts_with("Rarity:")
            })
            .collect();
        let (hdr_name, hdr_base) = if lines.len() >= 2 {
            (lines[0], lines[1])
        } else if lines.len() == 1 {
            (lines[0], "")
        } else {
            ("", base)
        };

        let t0 = std::time::Instant::now();
        let pred = evaluate_v3_from_clipboard(clip, cat, rar, hdr_name, hdr_base).ok_or_else(
            || EconomyError::InvalidData(format!("Item {i} ({cat}/{rar}/{base}) returned None!")),
        )?;
        let dt_us = t0.elapsed().as_secs_f64() * 1e6;
        times_us.push(dt_us);

        let py_q50 = it["q50"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q50")))?;
        let py_q25 = it["q25"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q25")))?;
        let py_q75 = it["q75"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing q75")))?;
        let py_nat = it["nat_q50"]
            .as_f64()
            .ok_or_else(|| EconomyError::InvalidData(format!("item {i} missing nat_q50")))?;
        if let Some(py_q10) = it["q10"].as_f64() {
            max_q10_diff = max_q10_diff.max((pred.q10_ln - py_q10).abs());
        }
        if let Some(py_q90) = it["q90"].as_f64() {
            max_q90_diff = max_q90_diff.max((pred.q90_ln - py_q90).abs());
        }
        let diff = (pred.q50_ln - py_q50).abs();
        max_q25_diff = max_q25_diff.max((pred.q25_ln - py_q25).abs());
        max_q75_diff = max_q75_diff.max((pred.q75_ln - py_q75).abs());
        max_nat_diff = max_nat_diff.max((pred.nat_q50_ln - py_nat).abs());
        sum_diff += diff;
        if diff > 1e-3 {
            n_gt_1e3 += 1;
            if n_gt_1e3 <= 10 {
                eprintln!(
                    "  DIFF item {i} ({cat} {rar} '{base}' hdr=('{hdr_name}','{hdr_base}')): py={py_q50:.5} rust={:.5} diff={diff:.5}",
                    pred.q50_ln
                );
            }
        }
        if diff > max_diff {
            max_diff = diff;
            worst_info = format!(
                "item {i} ({cat} {rar} '{base}'): py={py_q50:.6} rust={:.6}",
                pred.q50_ln
            );
        }
    }
    times_us.sort_by(|a, b| a.total_cmp(b));
    let p50_us = times_us[times_us.len() / 2];
    let p95_us = times_us[(times_us.len() * 95) / 100];
    let p99_us = times_us[(times_us.len() * 99) / 100];
    let mean_diff = sum_diff / (items.len() as f64);
    eprintln!(
        "V4 POE2M4 PARITY ({} items): mean_diff={:.6} max_q50={:.6} max_q10={:.6} max_q25={:.6} max_q75={:.6} max_q90={:.6} max_nat={:.6} (n>1e-3: {}) worst=[{}] | warm latency p50={:.0}µs p95={:.0}µs p99={:.0}µs",
        items.len(),
        mean_diff,
        max_diff,
        max_q10_diff,
        max_q25_diff,
        max_q75_diff,
        max_q90_diff,
        max_nat_diff,
        n_gt_1e3,
        worst_info,
        p50_us,
        p95_us,
        p99_us
    );
    if !(mean_diff < 1e-4
        && n_gt_1e3 <= 2
        && max_diff < 5e-3
        && max_q25_diff < 5e-3
        && max_q75_diff < 5e-3
        && max_nat_diff < 5e-3
        && max_q10_diff < 1e-2
        && max_q90_diff < 1e-2)
    {
        return Err(EconomyError::InvalidData(format!(
            "Parity mismatch! mean={mean_diff:.6} n>1e-3={n_gt_1e3} q50={max_diff:.6} q10={max_q10_diff:.6} q25={max_q25_diff:.6} q75={max_q75_diff:.6} q90={max_q90_diff:.6} nat={max_nat_diff:.6} ({worst_info})"
        )));
    }
    if p99_us >= 8000.0 {
        return Err(EconomyError::InvalidData(format!(
            "Warm p99 latency exceeded 8ms: {p99_us:.0}µs"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poe2m3_binary_loads_and_crc_valid() {
        let m = model_v3().expect("embedded POE2M4 binary must load and pass CRC32");
        assert!(m.ref_divine_ex > 50.0 && m.ref_divine_ex.is_finite());
        assert!(m.base_count >= 1500, "baked PoB 2 base DB should have 1500+ bases");
        assert!(m.mod_meta_count >= 1000, "baked per-slot mod_meta should have 1000+ entries");
        assert!(m.tok_count >= 10000, "sparse linear vocab should have 10k+ tokens");
        match &m.backend {
            ModelBackend::V4(v4) => {
                assert!(!v4.models.is_empty(), "POE2M4 must contain >= 1 active 0..1 CDF model");
                let raw_sum: f32 = v4.raw_w.iter().copied().sum();
                let nat_sum: f32 = v4.nat_w.iter().copied().sum();
                assert!(
                    (raw_sum - 1.0).abs() < 1e-3 && (nat_sum - 1.0).abs() < 1e-3,
                    "MetaCDF weights must sum to 1.0 (raw_sum={raw_sum}, nat_sum={nat_sum})"
                );
                assert_eq!(v4.grid.len(), 257);
            }
            ModelBackend::V3 { boosters, .. } => assert_eq!(boosters.len(), 8),
        }
    }

    #[test]
    fn magic_and_superior_base_resolution_works() {
        let m = model_v3().unwrap();
        assert_eq!(m.normalize_base_name("Cruel Gemini Bow of the Lynx"), "gemini bow");
        assert_eq!(m.normalize_base_name("Superior Gemini Bow"), "gemini bow");
        assert_eq!(m.normalize_base_name("Exceptional Sleek Jacket"), "sleek jacket");
    }

    #[test]
    fn catalyst_forgemarked_and_radius_features_sensible() {
        let ring_plain = "\
Item Class: Rings
Rarity: Rare
Test Band
Gold Ring
--------
Item Level: 81
--------
+65 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance";
        let ring_cat = "\
Item Class: Rings
Rarity: Rare
Test Band
Gold Ring
--------
Quality (Life Modifiers): +20% (augmented)
--------
Item Level: 81
--------
+65 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance";
        let p_plain = evaluate_v3_from_clipboard(ring_plain, "accessory.ring", "Rare", "Test Band", "Gold Ring")
            .expect("plain ring");
        let p_cat = evaluate_v3_from_clipboard(ring_cat, "accessory.ring", "Rare", "Test Band", "Gold Ring")
            .expect("catalyst ring");
        assert!(
            p_cat.q50_ln > p_plain.q50_ln,
            "20% Life Catalyst should lift ring price: plain={} cat={}",
            p_plain.q50_ln,
            p_cat.q50_ln
        );
        assert!(p_cat.q10_ln <= p_cat.q25_ln && p_cat.q25_ln <= p_cat.q50_ln);
        assert!(p_cat.q50_ln <= p_cat.q75_ln && p_cat.q75_ln <= p_cat.q90_ln);
    }

    #[test]
    fn malformed_and_unidentified_clipboards_safe() {
        assert!(evaluate_v3_from_clipboard("Item Class: Rings\nRarity: Rare\nFoo\nGold Ring\n--------\nUnidentified", "accessory.ring", "Rare", "Foo", "Gold Ring").is_none());
        assert!(evaluate_v3_from_clipboard("Item Class: Rings\nRarity: Unique\nHeadhunter\nHeavy Belt", "accessory.belt", "Unique", "Headhunter", "Heavy Belt").is_none());
        assert!(evaluate_v3_from_clipboard("", "currency", "Normal", "", "").is_none());
    }

    /// Run explicitly via: `cargo test --release -- --ignored --nocapture v3_parity_500_items_and_latency_bench`
    /// or directly on the compiled release binary via `target/release/poe2-pob-overlay validate-v4-parity`.
    #[test]
    #[ignore]
    fn v3_parity_500_items_and_latency_bench() {
        run_v4_parity_500_bench(None).unwrap_or_else(|e| panic!("{e}"));
    }

    #[test]
    fn r06_01_02_13_alt_ctrl_c_requires_multiline_reminder_and_bonded() {
        let plain = "\
Item Class: Body Armours
Rarity: Rare
Grim Shell
Silk Robe
--------
Energy Shield: 310 (augmented)
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
112% increased Energy Shield
+72 to maximum Life
+38% to Fire Resistance
+30 to Spirit (rune)
Bonded: +20% to Cold Resistance
+15% to Lightning Resistance (rune)";

        let alt_ctrl_c = "\
Item Class: Body Armours
Rarity: Rare
Grim Shell
Silk Robe
--------
Energy Shield: 310 (augmented)
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
{ Prefix Modifier \"Resplendent\" (Tier: 3) — Defences }
72(68-79)% increased Energy Shield
{ Prefix Modifier \"Seraphim's\" (Tier: 2) — Defences }
40(35-42)% increased Energy Shield
+14(12-16) to Stun Threshold
(Stun Threshold determines how much damage is needed to Stun you
and also increases your resistance against Heavy Stun)
{ Prefix Modifier \"Vigorous\" (Tier: 3) — Life }
+72(70-79) to maximum Life
{ Suffix Modifier \"of the Furnace\" (Tier: 2) — Elemental, Fire, Resistance }
+38(36-41)% to Fire Resistance (unscalable)
{ Rune Modifier }
+30(30) to Spirit (rune)
Bonded: +20% to Cold Resistance
+15% to Lightning Resistance (rune)";

        let ext_plain = extract_v3_from_clipboard(plain, "armour.chest", "Rare", "Grim Shell", "Silk Robe")
            .expect("plain extract");
        let ext_alt = extract_v3_from_clipboard(alt_ctrl_c, "armour.chest", "Rare", "Grim Shell", "Silk Robe")
            .expect("alt extract");

        // R06-02: Single-line `Requires: Level 60, 121 Int` and inline `Requirements:`
        assert_eq!(ext_plain.req_level, 60);
        assert_eq!(ext_plain.req_int, 121);
        assert_eq!(ext_alt.req_level, 60);
        assert_eq!(ext_alt.req_int, 121);
        let inline_req = "Item Class: Wands\nRarity: Rare\nTest\nAttuned Wand\n--------\nRequirements: Level 52, 88 Int, 30 Dex\n--------\nItem Level: 75\n--------\n+2 to Level of all Spell Skills";
        let ext_req = extract_v3_from_clipboard(inline_req, "weapon.wand", "Rare", "Test", "Attuned Wand")
            .expect("inline req extract");
        assert_eq!(ext_req.req_level, 52);
        assert_eq!(ext_req.req_int, 88);
        assert_eq!(ext_req.req_dex, 30);

        // R06-01: Split hybrid+pure `% increased Energy Shield` (72 + 40 = 112) merged on Alt+Ctrl+C,
        // inline `(a-b)` / `(N)` and `(unscalable)` stripped.
        assert!(
            ext_alt.pure_exp_mods.iter().any(|m| m == "112% increased Energy Shield"),
            "expected merged 112% increased Energy Shield, got: {:?}",
            ext_alt.pure_exp_mods
        );
        assert!(
            ext_alt.pure_exp_mods.iter().any(|m| m == "+38% to Fire Resistance"),
            "expected stripped Fire Res without (a-b)/(unscalable), got: {:?}",
            ext_alt.pure_exp_mods
        );

        // R06-13: Wrapped multi-line `(reminder ...)` discarded, complete `Bonded:` + `(rune)` kept separate.
        assert!(
            !ext_alt.pure_exp_mods.iter().any(|m| m.contains("Heavy Stun")),
            "multi-line reminder leaked into mods: {:?}",
            ext_alt.pure_exp_mods
        );
        assert!(
            ext_alt
                .rune_mods
                .iter()
                .any(|m| m == "+15% to Lightning Resistance (rune)"),
            "following (rune) line was mangled onto Bonded: line! rune_mods={:?}",
            ext_alt.rune_mods
        );

        // Verify dangling wrapped `Bonded:` still merges properly
        let dangling = "\
Item Class: Gloves
Rarity: Rare
Test
Linen Wraps
--------
Item Level: 75
--------
Bonded: Gain 10% of Damage as
Extra Fire Damage
+60 to maximum Life";
        let ext_dang = extract_v3_from_clipboard(dangling, "armour.gloves", "Rare", "Test", "Linen Wraps")
            .expect("dangling extract");
        assert!(
            ext_dang
                .pure_exp_mods
                .iter()
                .any(|m| m == "Bonded: Gain 10% of Damage as Extra Fire Damage"),
            "dangling Bonded wrap should merge: {:?}",
            ext_dang.pure_exp_mods
        );
    }

    #[test]
    fn p04_01_06_v3_eval_modes_dto_and_streaming_fnv1a() {
        // Streaming zero-alloc fnv1a_32_parts must be bit-identical to fnv1a_32_salted
        for seed in [0u32, 1337, 0x9E37_79B9] {
            assert_eq!(
                fnv1a_32_parts(&[b"armour.boots", b"|", b"+# to maximum life"], seed),
                fnv1a_32_salted("armour.boots|+# to maximum life", seed)
            );
            assert_eq!(
                fnv1a_32_parts(&[b"m:", b"armour.boots", b":", b"e:+# to spirit"], seed),
                fnv1a_32_salted("m:armour.boots:e:+# to spirit", seed)
            );
        }

        // V3EvalMode::PointOnly & NatOnly match Full on their active outputs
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
+42% to Fire Resistance";
        let raw = extract_v3_from_clipboard(clip, "armour.boots", "Rare", "Dusk Stride", "Silk Slippers")
            .expect("boots extract");
        let full = evaluate_v3_raw_mode(&raw, V3EvalMode::Full).unwrap();
        let point = evaluate_v3_raw_mode(&raw, V3EvalMode::PointOnly).unwrap();
        let raw_pt = evaluate_v3_raw_mode(&raw, V3EvalMode::RawPointOnly).unwrap();
        let nat = evaluate_v3_raw_mode(&raw, V3EvalMode::NatOnly).unwrap();
        assert_eq!(point.q50_ln.to_bits(), full.q50_ln.to_bits());
        assert_eq!(point.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());
        assert_eq!(raw_pt.q50_ln.to_bits(), full.q50_ln.to_bits());
        assert_eq!(nat.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());

        // Typed TradeFetchItemDto matches untyped serde_json::Value bit-for-bit
        let item_val = serde_json::json!({
            "name": "Dusk Stride",
            "baseType": "Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "properties": [
                { "name": "Energy Shield", "values": [["145", 1]] }
            ],
            "explicitMods": [
                "30% increased Movement Speed",
                "+92 to maximum Life",
                "+42% to Fire Resistance"
            ],
            "extended": { "category": "armour", "subcategories": ["boots"] }
        });
        let dto: TradeFetchItemDto = serde_json::from_value(item_val.clone()).unwrap();
        let p_val = evaluate_v3_from_trade_json(&item_val, "armour.boots").unwrap();
        let p_dto = evaluate_v3_from_trade_item_dto(&dto, "armour.boots", V3EvalMode::Full).unwrap();
        assert_eq!(p_dto.q50_ln.to_bits(), p_val.q50_ln.to_bits());
        assert_eq!(p_dto.nat_q50_ln.to_bits(), p_val.nat_q50_ln.to_bits());
    }

    #[test]
    fn p05_07_colonless_requires_matches_colon_requires_and_dto_php_shapes() {
        let with_colon = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Requires: Level 60, 121 Int
--------
Item Level: 81
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
+140 to maximum Mana";
        let without_colon = "\
Item Class: Wands
Rarity: Rare
Storm Rod
Attuned Wand
--------
Requires Level 60, 121 Int
--------
Item Level: 81
--------
+4 to Level of all Lightning Spell Skills
24% increased Cast Speed
+140 to maximum Mana";

        let raw_c = extract_v3_from_clipboard(
            with_colon,
            "weapon.wand",
            "Rare",
            "Storm Rod",
            "Attuned Wand",
        )
        .expect("with colon");
        let raw_nc = extract_v3_from_clipboard(
            without_colon,
            "weapon.wand",
            "Rare",
            "Storm Rod",
            "Attuned Wand",
        )
        .expect("without colon");

        assert_eq!(raw_c.req_level, 60);
        assert_eq!(raw_c.req_int, 121);
        assert_eq!(raw_nc.req_level, 60);
        assert_eq!(raw_nc.req_int, 121);
        assert_eq!(raw_nc.pure_exp_mods, raw_c.pure_exp_mods);

        let pred_c = evaluate_v3_raw_mode(&raw_c, V3EvalMode::Full).expect("pred colon");
        let pred_nc = evaluate_v3_raw_mode(&raw_nc, V3EvalMode::Full).expect("pred colonless");
        assert_eq!(pred_nc.q50_ln.to_bits(), pred_c.q50_ln.to_bits());
        assert_eq!(pred_nc.nat_q50_ln.to_bits(), pred_c.nat_q50_ln.to_bits());

        // Multi-attribute colon-less line
        let all_reqs = "\
Item Class: Body Armours
Rarity: Rare
Titan Coat
Expert Waxed Jacket
--------
Requires Level 72, 65 Str, 44 Dex, 108 Int
--------
Item Level: 82
--------
+110 to maximum Life";
        let raw_all = extract_v3_from_clipboard(
            all_reqs,
            "armour.chest",
            "Rare",
            "Titan Coat",
            "Expert Waxed Jacket",
        )
        .expect("all reqs");
        assert_eq!(
            (raw_all.req_level, raw_all.req_str, raw_all.req_dex, raw_all.req_int),
            (72, 65, 44, 108)
        );
        assert_eq!(raw_all.pure_exp_mods.len(), 1);

        // TradeFetchItemDto tolerates object category, PHP [], null fields, and numeric property values
        let exotic_item = serde_json::json!({
            "baseType": "Silk Slippers",
            "ilvl": 82,
            "frameType": 2,
            "identified": true,
            "corrupted": null,
            "fractured": null,
            "category": { "armour": ["boots"] },
            "extended": [],
            "sockets": [null, { "type": "S", "attr": false }],
            "properties": [
                { "name": "Energy Shield", "values": [[145, 1]] },
                { "name": null, "values": [99, null] }
            ],
            "explicitMods": [null, "30% increased Movement Speed", "+92 to maximum Life"]
        });
        let dto: TradeFetchItemDto =
            serde_json::from_value(exotic_item).expect("exotic item dto must deserialize");
        assert_eq!(dto.category.as_deref(), Some("armour.boots"));
        assert!(dto.extended.is_none());
        assert!(!dto.corrupted);
        assert_eq!(dto.sockets.len(), 1);
        assert_eq!(dto.properties[0].values[0].0, "145");
        assert_eq!(dto.properties[1].values[0].0, "99");
        assert_eq!(dto.explicit_mods.len(), 2);
    }

    #[test]
    fn v4_runs_cleanly_on_256kib_worker_stack() {
        // Warm OnceLock first on main test thread, then verify inference fits cleanly inside
        // a tight 256 KiB stack (regression guard against stack-overflow SIGSEGV on workers).
        let _ = model_v3().expect("model loads");
        let handle = std::thread::Builder::new()
            .name("v4-stack-test".to_string())
            .stack_size(256 * 1024)
            .spawn(|| {
                let clip = "\
Item Class: Wands
Rarity: Rare
Storm Spire
Attuned Wand
--------
Item Level: 82
--------
+4 to Level of all Lightning Spell Skills
88% increased Spell Damage
24% increased Cast Speed
Gain 22% of Damage as Extra Lightning Damage
+110 to maximum Mana";
                let raw = extract_v3_from_clipboard(
                    clip,
                    "weapon.wand",
                    "Rare",
                    "Storm Spire",
                    "Attuned Wand",
                )
                .expect("wand extract");
                let full = evaluate_v3_raw_mode(&raw, V3EvalMode::Full).expect("full");
                let raw_pt = evaluate_v3_raw_mode(&raw, V3EvalMode::RawPointOnly).expect("raw_pt");
                let nat = evaluate_v3_raw_mode(&raw, V3EvalMode::NatOnly).expect("nat");
                assert!(full.q50_ln.is_finite() && full.q25_ln <= full.q50_ln && full.q50_ln <= full.q75_ln);
                assert_eq!(raw_pt.q50_ln.to_bits(), full.q50_ln.to_bits());
                assert_eq!(nat.nat_q50_ln.to_bits(), full.nat_q50_ln.to_bits());
            })
            .expect("spawn 256 KiB stack thread");
        handle.join().expect("256 KiB worker stack evaluation must not overflow");
    }

    #[test]
    fn v4_handles_extreme_overflow_and_nan_inputs_without_nan() {
        let mut x282 = [0.0f32; N_GBDT_V3];
        x282[0] = f32::NAN;
        x282[6] = 100.0; // ilv_n = 1.2
        x282[63] = 3.0e38; // plus_skills * 1.2 overflows f32 -> Inf before sanitization
        x282[242] = 3.0e38; // lin_h * 1.2 overflows f32
        x282[268] = f32::INFINITY;
        x282[270] = f32::NAN;
        let x306 = append_v4_interactions(&x282);
        assert!(
            x306.iter().all(|v| v.is_finite()),
            "append_v4_interactions must sanitize all 306 outputs to finite f32"
        );
        let m = model_v3().expect("model loads");
        if let ModelBackend::V4(ref v4) = m.backend {
            let mut x_bad = x306;
            x_bad[1] = f32::NAN;
            x_bad[2] = f32::INFINITY;
            let (q50, q25, q75, q10, q90, nat, fam_sig) =
                m.predict_v4(v4, &x_bad, 1.0, V3EvalMode::Full);
            for (name, val) in [
                ("q50", q50),
                ("q25", q25),
                ("q75", q75),
                ("q10", q10),
                ("q90", q90),
                ("fam_sig", fam_sig),
                ("nat", nat),
            ] {
                assert!(val.is_finite(), "{name} became non-finite on NaN/Inf input: {val}");
            }
        }
    }

    #[test]
    fn v4_parser_rejects_malformed_tree_bounds_and_cycles() {
        // Construct a minimal synthetic tree split buffer with (a) OOB feature, (b) cycle 0->0,
        // and (c) i32::MIN leaf ref; verify validate_standard_trees rejects every single one.
        let mut meta = [0u8; 12];
        meta[8..10].copy_from_slice(&1u16.to_le_bytes()); // n_sp = 1
        meta[10..12].copy_from_slice(&1u16.to_le_bytes()); // n_lv = 1
        let mk_split = |feat: u16, flags: u8, cw: u8, thr: u32, lref: i32, rref: i32| -> [u8; 16] {
            let mut s = [0u8; 16];
            s[0..2].copy_from_slice(&feat.to_le_bytes());
            s[2] = flags;
            s[3] = cw;
            s[4..8].copy_from_slice(&thr.to_le_bytes());
            s[8..12].copy_from_slice(&lref.to_le_bytes());
            s[12..16].copy_from_slice(&rref.to_le_bytes());
            s
        };
        let check = |sp: [u8; 16], n_bm: usize| -> bool {
            let mut buf = Vec::new();
            buf.extend_from_slice(&meta);
            buf.extend_from_slice(&sp);
            validate_standard_trees(&buf, 1, 1, 1, n_bm, 0, 12, N_GBDT_V4).is_some()
        };
        // Valid leaf-leaf split
        assert!(check(mk_split(0, 0, 0, 0, -1, -1), 0));
        // OOB feature index
        assert!(!check(mk_split(N_GBDT_V4 as u16, 0, 0, 0, -1, -1), 0));
        // Self-cycle 0 -> 0
        assert!(!check(mk_split(0, 0, 0, 0, 0, -1), 0));
        // i32::MIN leaf reference overflow
        assert!(!check(mk_split(0, 0, 0, 0, i32::MIN, -1), 0));
        // OOB leaf index (-2 -> leaf 1 >= n_lv=1)
        assert!(!check(mk_split(0, 0, 0, 0, -2, -1), 0));
        // OOB categorical bitmask
        assert!(!check(mk_split(0, 1, 2, 0, -1, -1), 1));
        assert!(check(mk_split(0, 1, 2, 0, -1, -1), 2));
    }
}
