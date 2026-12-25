//! Zero-copy, zero-ML-dependency pure-Rust runtime for the Wave-7 PoE 2 v3 pricing model
//! (`assets/pricing/price_model_v3.bin`, magic `POE2M3\0\0`).
//!
//! Architecture:
//! - Reads packed little-endian `f32` tables, baked PoB 2 base/mod/roll metadata, LightGBM trees,
//!   XGBoost trees, CatBoost Oblivious symmetric trees, and the compact Residual Tabular MLP
//!   directly from `&'static [u8]` embedded in `.rodata` via `include_bytes!` -> **0 KB
//!   Private_Dirty heap RAM**, 0 ms parse, IEEE CRC32 verified once on lazy `OnceLock` init.
//! - Extracts 282 clipboard-exact features (`210` static + `32` roll-percentile + `26` salted
//!   FNV-1a sparse pairwise-synergy linear + `14` Empirical-Bayes target encodings), including
//!   longest-first Magic/Superior/Exceptional base resolution, Forgemarked/multi-fractured counts,
//!   Catalyst Quality, Time-Lost Jewel Radius, Bonded runes, normalized `Grants Skill`, and
//!   per-slot PoB 2 affix metadata.
//! - Evaluates the full 4-framework ensemble (`LightGBM ET L1`, `LightGBM Huber`, `XGBoost L1`,
//!   `CatBoost Oblivious d7`, `LightGBM Natural-Debiased L1`, `ResMLP L1`) + disjoint Split-CQR
//!   `[Q25, Q75]` / `[Q10, Q90]` bounds in `< 2 ms` on CPU.

use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

const PRICE_MODEL_V3_BYTES: &[u8] = include_bytes!("../../assets/pricing/price_model_v3.bin");

pub const N_CATS: usize = 25;
pub const N_DENSE_V2: usize = 119;
pub const N_STATIC_V3: usize = 210;
pub const N_ROLL_V3: usize = 32;
pub const N_LIN_V3: usize = 26;
pub const N_TE_V3: usize = 14;
pub const N_GBDT_V3: usize = N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3; // 282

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

const MOD_TAG_SUFFIXES: [&str; 10] = [
    "(implicit)",
    "(fractured)",
    "(forgemarked)",
    "(desecrated)",
    "(enchant)",
    "(rune)",
    "(crafted)",
    "(augmented)",
    "(unmet)",
    "(scourged)",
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

/// Compact `Copy` prediction produced by the v3 `POE2M3` model in natural log-Exalt space
/// at `ref_divine_ex` (shifted cleanly by `(live_div / ref_divine_ex).ln()` at pricing time).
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
    blend_w: [f32; 6],
    blend_bias: f32,
    cat_sigma: [f32; N_CATS + 1],
    tok_off: usize,
    tok_count: usize,
    // SEC_TE views
    med_g: f32,
    iqr_g: f32,
    te_off: usize,
    te_count: usize,
    // SEC_GBDT views
    boosters: Vec<BoosterKind>,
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
    let mut h: u32 = 0x811c_9dc5 ^ seed;
    for &b in s.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn model_v3() -> Option<&'static Poe2M3Model> {
    static MODEL: OnceLock<Option<Poe2M3Model>> = OnceLock::new();
    MODEL
        .get_or_init(|| Poe2M3Model::parse(PRICE_MODEL_V3_BYTES))
        .as_ref()
}

impl Poe2M3Model {
    fn parse(blob: &'static [u8]) -> Option<Self> {
        if blob.len() < 64 || &blob[0..8] != b"POE2M3\0\0" {
            return None;
        }
        let version = read_u16(blob, 8);
        let n_static = read_u16(blob, 10) as usize;
        let n_gbdt = read_u16(blob, 12) as usize;
        let n_boosters = read_u16(blob, 14) as usize;
        let ref_divine_ex = read_f32(blob, 16);
        let hash_seed = read_u32(blob, 20);
        let cqr_50 = read_f32(blob, 24);
        let cqr_80 = read_f32(blob, 28);
        let total_bytes = read_u32(blob, 32) as usize;
        let expected_crc = read_u32(blob, 36);
        let sec_static_off = read_u32(blob, 40) as usize;
        let sec_lin_off = read_u32(blob, 44) as usize;
        let sec_te_off = read_u32(blob, 48) as usize;
        let sec_gbdt_off = read_u32(blob, 52) as usize;

        if version != 3
            || n_static != N_STATIC_V3
            || n_gbdt != N_GBDT_V3
            || n_boosters < 8
            || total_bytes != blob.len()
            || sec_static_off != 64
            || sec_lin_off > sec_te_off
            || sec_te_off > sec_gbdt_off
            || sec_gbdt_off > total_bytes
            || !ref_divine_ex.is_finite()
            || ref_divine_ex <= 1.0
        {
            return None;
        }
        if ieee_crc32(&blob[40..]) != expected_crc {
            return None;
        }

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
        if off + 12 > sec_gbdt_off {
            return None;
        }
        let med_g = read_f32(blob, off);
        let iqr_g = read_f32(blob, off + 4);
        let te_count = read_u32(blob, off + 8) as usize;
        off += 12;
        let te_off = off;
        off = off.checked_add(te_count.checked_mul(16)?)?;
        if off != sec_gbdt_off {
            return None;
        }

        // --- SEC_GBDT ---
        let mut boosters = Vec::with_capacity(n_boosters);
        for _ in 0..n_boosters {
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
                    if depth > 16 || total_leaves != n_trees.checked_mul(1usize << depth)? {
                        return None;
                    }
                    let splits_off = off;
                    off = off.checked_add(n_trees.checked_mul(depth)?.checked_mul(8)?)?;
                    let leaves_off = off;
                    off = off.checked_add(total_leaves.checked_mul(4)?)?;
                    if off > total_bytes {
                        return None;
                    }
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
                    if d_in != N_GBDT_V3 || h1 == 0 || h2 == 0 || h1 > 512 || h2 > 512 || skip_col >= d_in {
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
            blend_w,
            blend_bias,
            cat_sigma,
            tok_off,
            tok_count,
            med_g,
            iqr_g,
            te_off,
            te_count,
            boosters,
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
        let mut buf = String::with_capacity(slot_g.len() + 2 + skel.len());
        buf.push_str(slot_g);
        buf.push_str("::");
        buf.push_str(skel);
        let h = fnv1a_32_salted(&buf, self.hash_seed);
        let off = self.bsearch_entry(self.mod_meta_off, self.mod_meta_count, 12, h)?;
        Some((
            self.blob[off + 4],
            self.blob[off + 5],
            read_f32(self.blob, off + 8),
        ))
    }

    #[inline]
    fn lookup_roll_q(&self, cat: &str, skel: &str) -> Option<[f32; 6]> {
        let mut buf = String::with_capacity(cat.len() + skel.len() + 8);
        buf.push_str("cm::");
        buf.push_str(cat);
        buf.push_str("::");
        buf.push_str(skel);
        let h_cm = fnv1a_32_salted(&buf, self.hash_seed);
        let off = if let Some(o) = self.bsearch_entry(self.roll_q_off, self.roll_q_count, 28, h_cm) {
            o
        } else {
            buf.clear();
            buf.push_str("gm::");
            buf.push_str(skel);
            let h_gm = fnv1a_32_salted(&buf, self.hash_seed);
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

    fn eval_booster(&self, b_idx: usize, x: &[f32; N_GBDT_V3]) -> f64 {
        let b = self.blob;
        match self.boosters[b_idx] {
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
    ) -> V3Prediction {
        // 1. Sparse FNV-1a Linear accumulation (exact mirror of SparseLinearV3Prod::transform)
        let mut acc: HashMap<u32, (u8, f64, f32, f32, f32, f32)> =
            HashMap::with_capacity(tokens.len().min(64));
        for &(h, raw_v) in tokens {
            let Some((kd, wh, wl, wn, wr)) = self.lookup_token(h) else {
                continue;
            };
            let vv = (raw_v as f64).min(3.0);
            acc.entry(h)
                .and_modify(|e| e.1 += vv)
                .or_insert((kd, vv, wh, wl, wn, wr));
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

        for (_h, (kd, v, wh, wl, wn, wr)) in acc {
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

        let mut ps = [0.0f64; 6];
        for (i, slot) in ps.iter_mut().enumerate() {
            *slot = self.eval_booster(i, &x);
        }
        let mut q50 = self.blend_bias as f64;
        for i in 0..6 {
            q50 += (self.blend_w[i] as f64) * ps[i];
        }
        let q25_r = self.eval_booster(6, &x).min(q50 - 0.12);
        let q75_r = self.eval_booster(7, &x).max(q50 + 0.12);
        let q25 = (q25_r - self.cqr_50 as f64).min(q50 - 0.08);
        let q75 = (q75_r + self.cqr_50 as f64).max(q50 + 0.08);
        let q10 = (q25_r - self.cqr_80 as f64).min(q25);
        let q90 = (q75_r + self.cqr_80 as f64).max(q75);

        let cid = dense_static[0].round() as i32;
        let sigma = if (0..N_CATS as i32).contains(&cid) {
            self.cat_sigma[cid as usize] as f64
        } else {
            self.cat_sigma[N_CATS] as f64
        };

        V3Prediction {
            ref_divine_ex: self.ref_divine_ex as f64,
            q50_ln: q50,
            q25_ln: q25,
            q75_ln: q75,
            q10_ln: q10,
            q90_ln: q90,
            nat_q50_ln: ps[4],
            cat_sigma: sigma,
            lin_h_total: h_tot,
        }
    }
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

fn strip_poe2_brackets(s: &str) -> String {
    if !s.contains('[') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        if let Some(close) = after.find(']') {
            let inner = &after[..close];
            if let Some(bar) = inner.rfind('|') {
                out.push_str(&inner[bar + 1..]);
            } else {
                out.push_str(inner);
            }
            rest = &after[close + 1..];
        } else {
            out.push('[');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn clean_mod_multiline(raw: &str) -> String {
    let collapsed = collapse_ws(raw);
    let mut s = strip_poe2_brackets(&collapsed).trim().to_string();
    loop {
        let low = s.to_ascii_lowercase();
        let mut stripped = false;
        for suf in MOD_TAG_SUFFIXES {
            if low.ends_with(suf) {
                let new_len = s.len().saturating_sub(suf.len());
                if s.is_char_boundary(new_len) {
                    s.truncate(new_len);
                    s = s.trim().to_string();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

fn normalize_mod_skeleton(cleaned: &str) -> String {
    let low = cleaned.to_lowercase();
    let bytes = low.as_bytes();
    let mut out = String::with_capacity(low.len());
    let mut i = 0usize;
    let mut prev_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        let is_num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit());
        if is_num_start {
            if b == b'+' || b == b'-' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
            }
            out.push('#');
            prev_ws = false;
        } else if b.is_ascii_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            i += 1;
        } else {
            let ch = low[i..].chars().next().unwrap();
            out.push(ch);
            prev_ws = false;
            i += ch.len_utf8();
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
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

fn first_signed_num(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        let num_start = b.is_ascii_digit()
            || ((b == b'+' || b == b'-')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_digit());
        if num_start {
            let start = i;
            if b == b'+' || b == b'-' {
                i += 1;
            }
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
                return Some(v);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn parse_range_avg(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut total = 0.0f64;
    let mut found = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let a_start = i;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            let a_str = &s[a_start..i];
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let sep_len = if j < bytes.len() && bytes[j] == b'-' {
                1
            } else if j + 2 <= bytes.len() && bytes[j..j + 2].eq_ignore_ascii_case(b"to") {
                2
            } else {
                0
            };
            if sep_len > 0 {
                j += sep_len;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j].is_ascii_digit() {
                    let b_start = j;
                    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                        j += 1;
                    }
                    if let (Ok(fa), Ok(fb)) = (a_str.parse::<f64>(), s[b_start..j].parse::<f64>())
                        && fa.is_finite()
                        && fb.is_finite()
                    {
                        total += 0.5 * (fa + fb);
                        found = true;
                        i = j;
                        continue;
                    }
                }
            }
        } else {
            i += 1;
        }
    }
    if found {
        total
    } else {
        first_signed_num(s).map_or(0.0, f64::abs)
    }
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

#[derive(Default)]
pub(crate) struct V3RawExtract {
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

pub(crate) fn evaluate_v3_raw(raw: &V3RawExtract) -> Option<V3Prediction> {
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
    let mut push_tok = |s: &str, v: f32| {
        tokens.push((fnv1a_32_salted(s, seed), v));
    };

    if !base_low.is_empty() {
        push_tok(&format!("base::{base_low}"), 1.0);
        push_tok(&format!("cb::{cat}::{base_low}"), 1.0);
    }
    push_tok(&format!("cat::{cat}"), 1.0);
    push_tok(&format!("cri::{cat}::{rarity_code}::{ib}"), 1.0);
    push_tok(&format!("cs::{cat}::{state_code}"), 1.0);
    push_tok(&format!("co::{cat}::{rarity_code}::{oa}"), 1.0);
    push_tok(&format!("csock::{cat}::{sk}"), 1.0);
    if !raw.catalyst_type.is_empty() {
        push_tok(&format!("catq::{}", raw.catalyst_type), 1.0);
        push_tok(&format!("catqc::{cat}::{}", raw.catalyst_type), 1.0);
    }
    if raw.jewel_radius > 0.0 {
        push_tok(&format!("jrad::{}", raw.jewel_radius as i32), 1.0);
    }
    for gs in &granted_skill_names {
        push_tok(&format!("gs::{gs}"), 1.0);
        push_tok(&format!("cgs::{cat}::{gs}"), 1.0);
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

    const G_NAMES: [&str; 6] = ["exp", "frac", "desec", "imp", "ench", "rune"];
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

        if m.gid != 0 {
            let gname = G_NAMES[m.gid];
            push_tok(&format!("sp::{gname}::{}", m.skel), 1.0);
            if (m.gid == 1 || m.gid == 2) && tbin >= 2 {
                push_tok(&format!("sp::{gname}::hi::{}", m.skel), 1.0);
            }
        }
        push_tok(&format!("mp::{}", m.skel), 1.0);
        push_tok(&format!("mt::{}::b{tbin}", m.skel), 1.0);
        if m.num_v > 0.0 {
            push_tok(&format!("mv::{}", m.skel), pct as f32);
        }
        push_tok(&format!("cm::{cat}::{}", m.skel), 1.0);
        if tbin == 3 {
            push_tok(&format!("ct::{cat}::t1::{}", m.skel), 1.0);
        } else if tbin == 0 {
            push_tok(&format!("ct::{cat}::lo::{}", m.skel), 1.0);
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
            let sa = uniq_ps[a_i];
            for &sb in &uniq_ps[a_i + 1..] {
                push_tok(&format!("pr::{sa}|{sb}"), 1.0);
                push_tok(&format!("cp::{cat}::{sa}|{sb}"), 1.0);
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

    push_tok(&format!("ct1::{cat}::{rarity_code}::{}", n_t1.min(4)), 1.0);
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

    let t1b = n_t1.min(3);
    let te_hashes: [Option<u32>; 7] = [
        Some(fnv1a_32_salted(&format!("te_cat::{cat}"), seed)),
        if base_low.is_empty() {
            None
        } else {
            Some(fnv1a_32_salted(&format!("te_base::{base_low}"), seed))
        },
        Some(fnv1a_32_salted(&format!("te_cri::{cat}::{rarity_code}::{ib}"), seed)),
        Some(fnv1a_32_salted(&format!("te_cs::{cat}::{state_code}"), seed)),
        Some(fnv1a_32_salted(&format!("te_co::{cat}::{rarity_code}::{oa}"), seed)),
        Some(fnv1a_32_salted(&format!("te_ct1::{cat}::{rarity_code}::{t1b}"), seed)),
        if base_low.is_empty() {
            None
        } else {
            Some(fnv1a_32_salted(&format!("te_bi::{base_low}::{ib}"), seed))
        },
    ];

    Some(model.predict(&dense_static, &roll_dense, &tokens, &te_hashes))
}

/// Parses PoE 2 `Ctrl+C` / `Alt+Ctrl+C` clipboard text directly into `V3RawExtract` and evaluates `model_v3`.
pub(crate) fn evaluate_v3_from_clipboard(
    raw: &str,
    category: &str,
    rarity: &str,
    name: &str,
    base_type: &str,
) -> Option<V3Prediction> {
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
        // `Ambushing Hits ... Corrupted Blood on\nHit equal to 30% ... (implicit)`):
        // merge when the continuation starts lowercase, OR when `prev` ends with a dangling
        // preposition, OR inside non-explicit tagged sections (`(implicit)/(rune)/(enchant)`).
        let is_non_exp_tag = |s: &str| {
            let l = s.to_ascii_lowercase();
            l.ends_with("(implicit)") || l.ends_with("(rune)") || l.ends_with("(enchant)")
        };
        let ends_dangling = |s: &str| {
            let l = s.to_ascii_lowercase();
            [" on", " to", " of", " an", " a", " the", " with", " in", " for", " from", " per", " and", " or"]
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
            if let Some(prev) = merged_lines.last_mut()
                && !prev.ends_with(':')
                && !prev.starts_with('{')
                && !prev.starts_with('(')
                && (starts_lower
                    || ends_dangling(prev)
                    || (is_non_exp_tag(rl) && !is_non_exp_tag(prev)))
            {
                prev.push(' ');
                prev.push_str(rl);
                continue;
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
            if let Some((k_raw, rest)) = line.split_once(':') {
                let k = k_raw.trim();
                let kl = k.to_ascii_lowercase();
                if kl == "note" {
                    in_flavor_or_note = true;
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

            if line == name || line == base_type || crate::affix::is_property_line(line) {
                continue;
            }
            let low = line.to_ascii_lowercase();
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
                "frac" => ext.frac_mods.push(line.to_string()),
                "desec" => ext.desec_mods.push(line.to_string()),
                "imp" => ext.imp_mods.push(line.to_string()),
                "ench" => ext.ench_mods.push(line.to_string()),
                "rune" => ext.rune_mods.push(line.to_string()),
                _ => ext.pure_exp_mods.push(line.to_string()),
            }
        }
    }

    evaluate_v3_raw(&ext)
}

/// Parses a GGG Trade2 JSON `item` object into `V3RawExtract` (using ONLY clipboard-visible
/// fields, never `extended`!) and evaluates `model_v3`.
pub(crate) fn evaluate_v3_from_trade_json(item: &Value, category: &str) -> Option<V3Prediction> {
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

    evaluate_v3_raw(&ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poe2m3_binary_loads_and_crc_valid() {
        let m = model_v3().expect("embedded POE2M3 binary must load and pass CRC32");
        assert!(m.ref_divine_ex > 50.0 && m.ref_divine_ex.is_finite());
        assert!(m.base_count >= 1500, "baked PoB 2 base DB should have 1500+ bases");
        assert!(m.mod_meta_count >= 1000, "baked per-slot mod_meta should have 1000+ entries");
        assert!(m.tok_count >= 10000, "sparse linear vocab should have 10k+ tokens");
        assert_eq!(m.boosters.len(), 8);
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
    #[test]
    #[ignore]
    fn v3_parity_500_items_and_latency_bench() {
        let path = "/home/mak8427/.cache/poe2-wave7-lab/parity_v3_500.json";
        let txt = std::fs::read_to_string(path).expect("parity_v3_500.json must exist");
        let root: Value = serde_json::from_str(&txt).expect("valid parity JSON");
        let items = root["items"].as_array().expect("items array");
        assert!(!items.is_empty());

        let mut max_diff = 0.0f64;
        let mut worst_info = String::new();
        let mut sum_diff = 0.0f64;
        let mut n_gt_1e3 = 0usize;
        let mut times_us: Vec<f64> = Vec::with_capacity(items.len());

        // Warm up model OnceLock
        let _ = model_v3().unwrap();

        for (i, it) in items.iter().enumerate() {
            let clip = it["clipboard"].as_str().unwrap();
            let cat = it["category"].as_str().unwrap();
            let rar = it["rarity"].as_str().unwrap();
            let base = it["base_type"].as_str().unwrap();
            // Extract header name/base from clipboard just like production app!
            let lines: Vec<&str> = clip
                .split("--------")
                .next()
                .unwrap_or("")
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("Item Class:") && !l.starts_with("Rarity:"))
                .collect();
            let (hdr_name, hdr_base) = if lines.len() >= 2 {
                (lines[0], lines[1])
            } else if lines.len() == 1 {
                (lines[0], "")
            } else {
                ("", base)
            };

            let t0 = std::time::Instant::now();
            let pred = evaluate_v3_from_clipboard(clip, cat, rar, hdr_name, hdr_base)
                .unwrap_or_else(|| panic!("Item {i} ({cat}/{rar}/{base}) returned None!"));
            let dt_us = t0.elapsed().as_secs_f64() * 1e6;
            times_us.push(dt_us);

            let py_q50 = it["q50"].as_f64().unwrap();
            let diff = (pred.q50_ln - py_q50).abs();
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
                worst_info = format!("item {i} ({cat} {rar} '{base}'): py={py_q50:.6} rust={:.6}", pred.q50_ln);
            }
        }
        times_us.sort_by(|a, b| a.total_cmp(b));
        let p50_us = times_us[times_us.len() / 2];
        let p95_us = times_us[(times_us.len() * 95) / 100];
        let p99_us = times_us[(times_us.len() * 99) / 100];
        eprintln!(
            "V3 PARITY ({} items): mean_diff={:.6} max_diff={:.6} (n>1e-3: {}) worst=[{}] | warm latency p50={:.0}µs p95={:.0}µs p99={:.0}µs",
            items.len(),
            sum_diff / (items.len() as f64),
            max_diff,
            n_gt_1e3,
            worst_info,
            p50_us,
            p95_us,
            p99_us
        );
        assert!(
            max_diff < 1e-3,
            "Parity mismatch! max_diff={max_diff:.6} ({worst_info})"
        );
        assert!(p99_us < 5000.0, "Warm p99 latency exceeded 5ms: {p99_us:.0}µs");
    }
}
