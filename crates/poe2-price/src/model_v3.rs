//! Zero-copy, zero-ML-dependency pure-Rust runtime for the Wave 1–10 PoE 2 v6 pricing model
//! (`assets/pricing/price_model_v6.bin`, magic `POE2M6\0\0`, with backward support for `POE2M3`–`POE2M5`).
//!
//! Architecture:
//! - Reads packed little-endian `f32`/`f16` tables, baked 6-file PoB 2 base/mod/roll metadata
//!   (`1,745` mods across 27 categories incl. Flask & Charm), 2× 3-layer Pre-LN 4-Head
//!   `ModSetTransformer`, `TabM-V5` (`PLE-24 + DeepSets` Auto-MoE-12 & HL-64+CORAL-36),
//!   `Ord-CatBoost`, and 6 Stage-2 Direct + Residual L1/Huber GBDTs (`LGBM`, `LGBM-ET`,
//!   `CatBoost-MAE`, `XGB-PH`, `Res-LGB`, `Res-CB`) directly from `&'static [u8]` embedded in
//!   `.rodata` via `include_bytes!` -> **0 KB Private_Dirty heap RAM**, 0 ms parse, with full
//!   structural bounds/acyclicity/float validation on lazy `OnceLock` init (plus IEEE CRC32 in
//!   debug/test builds).
//! - Extracts 320 clipboard-exact features (`220` static + `32` roll-percentile + `26` salted
//!   FNV-1a sparse pairwise-synergy linear + `14` Empirical-Bayes target encodings + `28`
//!   deterministic interactions) plus 16 Stage-1 rotation-invariant semantic features (`336` total).
//! - Combines Stage-1 + Stage-2 medians via a 6-Regime Probability-Gated Combiner and calibrates
//!   `[Q10, Q25, Q75, Q90]` bounds via locally-scaled finite-sample Split-CQR in `~1.5–2 ms` on CPU.

mod extract_clipboard;
mod extract_trade;
mod features_pass1;
mod features_pass2;
mod format;
mod kernel;
mod kernel_v6;
mod parity_bench;
mod trade_dto;
mod v3_gbdt;
mod v4_cdf;
mod v5_blocks;
mod v5_cdf;
mod v5_format;
mod v6_format;
mod v6_predict;
mod v6_transformer;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::OnceLock;

use format::ModelBackend;

pub use extract_clipboard::{evaluate_v3_from_clipboard, extract_v3_from_clipboard};
#[cfg(test)]
use extract_trade::evaluate_v3_from_trade_json;
pub(crate) use extract_trade::{evaluate_v3_from_trade_item_dto, evaluate_v3_from_trade_json_mode};
pub use format::fnv1a_32_salted;
pub use parity_bench::run_v4_parity_500_bench;
pub(crate) use trade_dto::{
    TradeFetchItemDto, TradeFetchSocketDto, de_bool_or_null, de_opt_map_or_php_empty,
    de_vec_or_null, normalize_trade_cat_root,
};

static PRICE_MODEL_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/pricing/price_model_v6.bin"
));

pub const N_CATS: usize = 27;
pub const N_DENSE_V2: usize = 119;
pub const N_STATIC_V3: usize = 210;
pub const N_STATIC_V5: usize = 220;
pub const N_ROLL_V3: usize = 32;
pub const N_LIN_V3: usize = 26;
pub const N_TE_V3: usize = 14;
pub const N_GBDT_V3: usize = N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3; // 282
pub const N_V4_INTER: usize = 24;
pub const N_GBDT_V4: usize = N_GBDT_V3 + N_V4_INTER; // 306
pub const N_GBDT_V5_BASE: usize = N_STATIC_V5 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3; // 292
pub const N_V5_INTER: usize = 28;
pub const N_GBDT_V5: usize = N_GBDT_V5_BASE + N_V5_INTER; // 320
pub const N_SEM_V6: usize = 16;
pub const N_GBDT_V6: usize = N_GBDT_V5 + N_SEM_V6; // 336

const KIND_TABM_HL_CORAL: u8 = 10;
const KIND_TABM_AUTOMOE: u8 = 11;
const KIND_ORD_CATBOOST: u8 = 12;
const KIND_ORD_LGBM: u8 = 13;
const KIND_TABM_V5_HL_CORAL: u8 = 20;
const KIND_TABM_V5_AUTOMOE: u8 = 21;
const KIND_MOD_TRANSFORMER_V6: u8 = 30;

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
    "flask",
    "charm",
];

pub(super) fn canonical_cat_id(cat: &str) -> (i32, &'static str) {
    let c = cat.trim();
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
        "flask" | "flask.life" | "flask.mana" | "flask.hybrid" | "flask.utility" => {
            return (25, "flask");
        }
        "charm" | "flask.charm" => return (26, "charm"),
        _ => {}
    }
    if c.eq_ignore_ascii_case("weapon.quarterstaff") {
        return (24, "weapon.warstaff");
    }
    if c.eq_ignore_ascii_case("flask.charm") || c.eq_ignore_ascii_case("charm") {
        return (26, "charm");
    }
    if c.eq_ignore_ascii_case("flask") || poe2_core::text::starts_with_ascii_ci(c, "flask.") {
        return (25, "flask");
    }
    for (i, &name) in CANONICAL_CATS.iter().enumerate() {
        if c.eq_ignore_ascii_case(name) {
            return (i as i32, name);
        }
    }
    (-1, "")
}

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
    &[
        "rage",
        "warcry",
        "totem",
        "slam",
        "area of effect",
        "aftershock",
    ],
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
    /// Cross-model epistemic standard deviation (log-Exalt) across the active `POE2M5`/`POE2M4`
    /// ensemble families. Spikes when an input (e.g. a synthetic post-craft splice) lands in an
    /// out-of-distribution region where model families disagree.
    pub family_sigma: f64,
    pub lin_h_total: f64,
    /// Smooth monotone FX elasticity midpoint (log-Exalt at `ref_divine_ex`); `0.0` for v3/v4.
    pub fx_mu_ln: f64,
    /// Smooth monotone FX elasticity width (`>0` sigmoid, `0` full uniform shift, `<0` none).
    pub fx_scale: f64,
}

impl V3Prediction {
    /// Maps a reference-regime log-Exalt value `z_ln` into live-regime log-Exalt at `live_div`
    /// using `POE2M5`'s smooth monotone price-regime elasticity (or exact uniform shift for v3/v4).
    #[inline]
    pub fn fx_to_live(&self, z_ln: f64, live_div: f64) -> f64 {
        v5_blocks::fx_shift_v5(
            z_ln,
            live_div,
            self.ref_divine_ex,
            self.fx_mu_ln,
            self.fx_scale,
        )
    }
}

pub struct Poe2M3Model {
    blob: &'static [u8],
    pub ref_divine_ex: f32,
    hash_seed: u32,
    cqr_50: f32,
    cqr_80: f32,
    fx_mu_ln: f32,
    fx_scale: f32,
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
    pub is_exceptional: bool,
    pub flask_rec_life: f64,
    pub flask_rec_mana: f64,
    pub flask_duration: f64,
    pub flask_charges_used: f64,
    pub flask_charges_max: f64,
    pub pure_exp_mods: Vec<String>,
    pub frac_mods: Vec<String>,
    pub desec_mods: Vec<String>,
    pub imp_mods: Vec<String>,
    pub ench_mods: Vec<String>,
    pub rune_mods: Vec<String>,
    pub granted_skills: Vec<String>,
}

/// Reads `ref_divine_ex` directly from the embedded `POE2M5`/`POE2M4`/`POE2M3` header without
/// initializing `model_v3()` or paging in the model body.
pub fn model_ref_divine_ex() -> Option<f32> {
    let b = PRICE_MODEL_BYTES;
    if b.len() < 20 {
        return None;
    }
    if &b[0..8] != b"POE2M6\0\0"
        && &b[0..8] != b"POE2M5\0\0"
        && &b[0..8] != b"POE2M4\0\0"
        && &b[0..8] != b"POE2M3\0\0"
    {
        return None;
    }
    let v = f32::from_le_bytes(b[16..20].try_into().ok()?);
    (v.is_finite() && v > 1.0).then_some(v)
}

pub fn model_v3() -> Option<&'static Poe2M3Model> {
    static MODEL: OnceLock<Option<Poe2M3Model>> = OnceLock::new();
    MODEL
        .get_or_init(|| Poe2M3Model::parse(PRICE_MODEL_BYTES))
        .as_ref()
}

pub fn evaluate_v3_raw_mode(raw: &V3RawExtract, mode: V3EvalMode) -> Option<V3Prediction> {
    let input = features_pass1::V3Input::from_raw(raw);
    features_pass2::evaluate_v3_input_mode(&input, mode)
}

pub fn evaluate_v3_raw(raw: &V3RawExtract) -> Option<V3Prediction> {
    evaluate_v3_raw_mode(raw, V3EvalMode::Full)
}
