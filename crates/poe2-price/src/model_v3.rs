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

mod extract_clipboard;
mod extract_trade;
mod features_pass1;
mod features_pass2;
mod format;
mod kernel;
mod parity_bench;
mod trade_dto;
mod v3_gbdt;
mod v4_cdf;

#[cfg(test)]
mod tests;

use std::fmt;
use std::sync::OnceLock;

use format::ModelBackend;

pub use extract_clipboard::{evaluate_v3_from_clipboard, extract_v3_from_clipboard};
#[cfg(test)]
use extract_trade::evaluate_v3_from_trade_json;
pub(crate) use extract_trade::{evaluate_v3_from_trade_item_dto, evaluate_v3_from_trade_json_mode};
pub use features_pass2::evaluate_v3_raw_mode;
pub use format::fnv1a_32_salted;
pub use parity_bench::run_v4_parity_500_bench;
pub(crate) use trade_dto::{
    TradeFetchItemDto, TradeFetchSocketDto, de_bool_or_null, de_opt_map_or_php_empty,
    de_vec_or_null, normalize_trade_cat_root,
};

static PRICE_MODEL_BYTES: &[u8] = include_bytes!(concat!(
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
    /// Cross-model epistemic standard deviation (log-Exalt) across the active `POE2M4`
    /// ensemble families (`TabM-HL`, `TabM-AutoMoE`, `CatBoost`, `LightGBM`, `XGBoost`).
    /// Spikes when an input (e.g. a synthetic post-craft splice) lands in an out-of-distribution
    /// region where model families disagree.
    pub family_sigma: f64,
    pub lin_h_total: f64,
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

/// Reads `ref_divine_ex` directly from the embedded `POE2M4`/`POE2M3` header without
/// initializing `model_v3()` or paging in the 20 MiB model body.
pub fn model_ref_divine_ex() -> Option<f32> {
    let b = PRICE_MODEL_BYTES;
    if b.len() < 20 {
        return None;
    }
    if &b[0..8] != b"POE2M4\0\0" && &b[0..8] != b"POE2M3\0\0" {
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

pub fn evaluate_v3_raw(raw: &V3RawExtract) -> Option<V3Prediction> {
    evaluate_v3_raw_mode(raw, V3EvalMode::Full)
}
