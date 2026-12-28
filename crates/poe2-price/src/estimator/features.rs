use poe2_core::text::{contains_ascii_ci, starts_with_ascii_ci};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

pub(super) const N_NONLINEAR_FEATS: usize = 46;

/// Normalized feature vector extracted from either clipboard item text or a GGG Trade2 JSON item.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemFeatures {
    pub category: String,
    pub base_type: String,
    pub is_unique: bool,
    pub ilvl: i64,
    #[serde(default)]
    pub req_lvl: i64,
    pub corrupted: bool,
    #[serde(default)]
    pub mirrored: bool,
    #[serde(default)]
    pub sanctified: bool,
    pub sockets: i64,
    pub pdps: f64,
    pub edps: f64,
    pub armour: f64,
    pub evasion: f64,
    pub es: f64,
    pub block: f64,
    pub spirit: f64,
    pub life: f64,
    pub mana: f64,
    pub total_ele_res: f64,
    pub chaos_res: f64,
    pub move_speed: f64,
    pub plus_skills: f64,
    pub attack_cast_speed: f64,
    pub crit: f64,
    pub total_attrs: f64,
    pub rarity_pct: f64,
    pub open_affixes: f64,
    /// `true` when the item is explicitly `Unidentified` (`identified == false` in Trade2 JSON
    /// or `Unidentified` line in clipboard), so mixed-batch hedonic scoring does not score it
    /// as a 0-mod blank rare.
    #[serde(default)]
    pub unidentified: bool,
    /// Precomputed offline `POE2M4` prediction (populated from clipboard or Trade2 JSON).
    #[serde(skip)]
    pub v3_pred: Option<crate::model_v3::V3Prediction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemArchetype {
    Boots,
    BodyArmour,
    Helmet,
    Gloves,
    ShieldOrFocus,
    Quiver,
    MartialWeapon,
    CasterWeapon,
    Amulet,
    Ring,
    Belt,
    Jewel,
    Generic,
}

impl ItemFeatures {
    /// Returns `true` for any uncraftable item state (`Corrupted`, `Mirrored`, or `Sanctified`).
    pub fn is_uncraftable(&self) -> bool {
        self.corrupted || self.mirrored || self.sanctified
    }

    pub(super) fn clamp_non_negative(&mut self) {
        self.pdps = non_neg_finite(self.pdps);
        self.edps = non_neg_finite(self.edps);
        self.armour = non_neg_finite(self.armour);
        self.evasion = non_neg_finite(self.evasion);
        self.es = non_neg_finite(self.es);
        self.block = non_neg_finite(self.block);
        self.spirit = non_neg_finite(self.spirit);
        self.life = non_neg_finite(self.life);
        self.mana = non_neg_finite(self.mana);
        self.total_ele_res = non_neg_finite(self.total_ele_res);
        self.chaos_res = non_neg_finite(self.chaos_res);
        self.move_speed = non_neg_finite(self.move_speed);
        self.plus_skills = non_neg_finite(self.plus_skills);
        self.attack_cast_speed = non_neg_finite(self.attack_cast_speed);
        self.crit = non_neg_finite(self.crit);
        self.total_attrs = non_neg_finite(self.total_attrs);
        self.rarity_pct = non_neg_finite(self.rarity_pct);
        self.open_affixes = non_neg_finite(self.open_affixes);
    }

    #[inline]
    fn archetype(&self) -> ItemArchetype {
        let cat = self.category.as_str();
        // Fast exact path for canonical lowercase Trade2 category slugs (zero allocation).
        match cat {
            "armour.boots" => return ItemArchetype::Boots,
            "armour.chest" => return ItemArchetype::BodyArmour,
            "armour.helmet" => return ItemArchetype::Helmet,
            "armour.gloves" => return ItemArchetype::Gloves,
            "armour.shield" | "armour.buckler" | "armour.focus" => {
                return ItemArchetype::ShieldOrFocus;
            }
            "armour.quiver" => return ItemArchetype::Quiver,
            "weapon.wand" | "weapon.staff" | "weapon.sceptre" => {
                return ItemArchetype::CasterWeapon;
            }
            "weapon.onemace"
            | "weapon.twomace"
            | "weapon.oneaxe"
            | "weapon.twoaxe"
            | "weapon.onesword"
            | "weapon.twosword"
            | "weapon.bow"
            | "weapon.crossbow"
            | "weapon.warstaff"
            | "weapon.quarterstaff"
            | "weapon.spear"
            | "weapon.flail"
            | "weapon.dagger"
            | "weapon.claw"
            | "weapon.talisman" => {
                return ItemArchetype::MartialWeapon;
            }
            "accessory.amulet" => return ItemArchetype::Amulet,
            "accessory.ring" => return ItemArchetype::Ring,
            "accessory.belt" => return ItemArchetype::Belt,
            "jewel" => return ItemArchetype::Jewel,
            _ => {}
        }
        if contains_ascii_ci(cat, "boot") {
            ItemArchetype::Boots
        } else if contains_ascii_ci(cat, "chest") || contains_ascii_ci(cat, "body") {
            ItemArchetype::BodyArmour
        } else if contains_ascii_ci(cat, "helmet") {
            ItemArchetype::Helmet
        } else if contains_ascii_ci(cat, "glove") {
            ItemArchetype::Gloves
        } else if contains_ascii_ci(cat, "shield")
            || contains_ascii_ci(cat, "buckler")
            || contains_ascii_ci(cat, "focus")
        {
            ItemArchetype::ShieldOrFocus
        } else if contains_ascii_ci(cat, "quiver") {
            ItemArchetype::Quiver
        } else if contains_ascii_ci(cat, "wand")
            || contains_ascii_ci(cat, "sceptre")
            || (contains_ascii_ci(cat, "staff")
                && !contains_ascii_ci(cat, "warstaff")
                && !contains_ascii_ci(cat, "quarter"))
        {
            ItemArchetype::CasterWeapon
        } else if starts_with_ascii_ci(cat, "weapon") {
            ItemArchetype::MartialWeapon
        } else if contains_ascii_ci(cat, "amulet") {
            ItemArchetype::Amulet
        } else if contains_ascii_ci(cat, "ring") {
            ItemArchetype::Ring
        } else if contains_ascii_ci(cat, "belt") {
            ItemArchetype::Belt
        } else if starts_with_ascii_ci(cat, "jewel") {
            ItemArchetype::Jewel
        } else {
            ItemArchetype::Generic
        }
    }

    /// Visits `(value_self, value_other, scale, weight)` entries strictly for features relevant
    /// to this item's category archetype with zero heap allocations.
    #[inline]
    fn for_each_relevant_feature(
        &self,
        other: Option<&Self>,
        visit: impl FnMut(f64, f64, f64, f64),
    ) {
        self.for_each_relevant_feature_with_arch(self.archetype(), other, visit);
    }

    #[inline]
    fn for_each_relevant_feature_with_arch(
        &self,
        arch: ItemArchetype,
        other: Option<&Self>,
        mut visit: impl FnMut(f64, f64, f64, f64),
    ) {
        let mut emit = |a: f64, b: f64, scale: f64, weight: f64| {
            visit(a, b, scale, weight);
        };
        let sockets = |s: &Self| s.sockets.max(0) as f64;
        let ilvl_bonus = |s: &Self| (s.ilvl.saturating_sub(65)).max(0) as f64;

        macro_rules! p {
            ($field:ident, $scale:expr, $weight:expr) => {
                emit(
                    self.$field,
                    other.map_or(0.0, |o| o.$field),
                    $scale,
                    $weight,
                );
            };
        }

        match arch {
            ItemArchetype::Boots => {
                p!(move_speed, 35.0, 3.0);
                p!(life, 120.0, 2.0);
                p!(total_ele_res, 90.0, 2.0);
                p!(chaos_res, 30.0, 1.4);
                p!(es, 200.0, 1.2);
                p!(armour, 400.0, 0.8);
                p!(evasion, 400.0, 0.8);
                p!(mana, 120.0, 0.5);
                p!(total_attrs, 50.0, 0.6);
                p!(rarity_pct, 25.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.2);
            }
            ItemArchetype::BodyArmour => {
                p!(es, 650.0, 2.2);
                p!(armour, 1400.0, 1.5);
                p!(evasion, 1400.0, 1.5);
                p!(spirit, 60.0, 2.0);
                p!(life, 160.0, 2.2);
                p!(total_ele_res, 100.0, 2.0);
                p!(chaos_res, 35.0, 1.4);
                p!(total_attrs, 60.0, 0.7);
                emit(sockets(self), other.map_or(0.0, sockets), 2.0, 0.5);
                p!(open_affixes, 2.0, 0.35);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.2);
            }
            ItemArchetype::Helmet => {
                p!(plus_skills, 2.0, 2.5);
                p!(es, 350.0, 2.0);
                p!(life, 140.0, 2.0);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.3);
                p!(rarity_pct, 30.0, 1.5);
                p!(armour, 500.0, 1.0);
                p!(evasion, 500.0, 1.0);
                p!(crit, 30.0, 1.0);
                p!(mana, 140.0, 0.7);
                p!(total_attrs, 50.0, 0.6);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Gloves => {
                p!(plus_skills, 2.0, 2.8);
                p!(attack_cast_speed, 16.0, 1.8);
                p!(life, 120.0, 1.8);
                p!(total_ele_res, 90.0, 1.7);
                p!(chaos_res, 30.0, 1.2);
                p!(es, 220.0, 1.3);
                p!(armour, 400.0, 0.8);
                p!(evasion, 400.0, 0.8);
                p!(crit, 30.0, 0.9);
                p!(rarity_pct, 25.0, 0.9);
                p!(total_attrs, 50.0, 0.6);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::ShieldOrFocus => {
                p!(plus_skills, 2.0, 2.6);
                p!(es, 350.0, 2.0);
                p!(block, 35.0, 1.8);
                p!(armour, 700.0, 1.4);
                p!(evasion, 600.0, 1.2);
                p!(life, 140.0, 1.8);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.2);
                p!(attack_cast_speed, 20.0, 1.2);
                p!(crit, 40.0, 1.0);
                p!(spirit, 40.0, 1.0);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Quiver => {
                p!(plus_skills, 2.0, 3.0);
                p!(attack_cast_speed, 16.0, 1.8);
                p!(crit, 40.0, 1.6);
                p!(pdps, 40.0, 1.2);
                p!(edps, 60.0, 1.2);
                p!(life, 100.0, 1.2);
                p!(total_attrs, 50.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::MartialWeapon => {
                p!(pdps, 450.0, 3.2);
                p!(edps, 450.0, 2.8);
                p!(plus_skills, 4.0, 2.5);
                p!(crit, 40.0, 1.5);
                p!(attack_cast_speed, 25.0, 1.2);
                emit(sockets(self), other.map_or(0.0, sockets), 2.0, 0.6);
                p!(total_attrs, 50.0, 0.5);
                p!(open_affixes, 2.0, 0.3);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.25);
            }
            ItemArchetype::CasterWeapon => {
                p!(plus_skills, 4.0, 3.5);
                p!(spirit, 140.0, 2.4);
                p!(attack_cast_speed, 25.0, 1.8);
                p!(crit, 60.0, 1.5);
                p!(mana, 150.0, 1.0);
                p!(total_attrs, 50.0, 0.7);
                p!(open_affixes, 2.0, 0.3);
                emit(ilvl_bonus(self), other.map_or(0.0, ilvl_bonus), 20.0, 0.25);
            }
            ItemArchetype::Amulet => {
                p!(plus_skills, 3.0, 3.5);
                p!(spirit, 50.0, 2.6);
                p!(life, 130.0, 1.8);
                p!(total_ele_res, 90.0, 1.6);
                p!(total_attrs, 70.0, 1.5);
                p!(rarity_pct, 35.0, 1.4);
                p!(chaos_res, 30.0, 1.3);
                p!(es, 60.0, 1.2);
                p!(crit, 35.0, 1.0);
                p!(mana, 140.0, 0.8);
                p!(open_affixes, 2.0, 0.35);
            }
            ItemArchetype::Ring => {
                p!(total_ele_res, 100.0, 2.2);
                p!(life, 120.0, 2.0);
                p!(rarity_pct, 35.0, 1.8);
                p!(chaos_res, 30.0, 1.6);
                p!(total_attrs, 65.0, 1.5);
                p!(attack_cast_speed, 12.0, 1.2);
                p!(mana, 130.0, 1.0);
                p!(pdps, 30.0, 0.8);
                p!(edps, 40.0, 0.8);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Belt => {
                p!(life, 140.0, 2.2);
                p!(total_ele_res, 90.0, 2.0);
                p!(chaos_res, 30.0, 1.5);
                p!(total_attrs, 50.0, 1.2);
                p!(mana, 120.0, 0.8);
                p!(rarity_pct, 25.0, 0.8);
                p!(armour, 250.0, 0.6);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Jewel => {
                p!(crit, 30.0, 1.8);
                p!(attack_cast_speed, 8.0, 1.8);
                p!(es, 20.0, 1.6);
                p!(move_speed, 5.0, 1.5);
                p!(life, 20.0, 1.4);
                p!(total_ele_res, 30.0, 1.2);
                p!(chaos_res, 15.0, 1.2);
                p!(total_attrs, 20.0, 1.0);
                p!(rarity_pct, 15.0, 1.0);
                p!(open_affixes, 2.0, 0.3);
            }
            ItemArchetype::Generic => {
                p!(plus_skills, 3.0, 2.5);
                p!(pdps, 450.0, 2.0);
                p!(edps, 450.0, 2.0);
                p!(move_speed, 35.0, 2.0);
                p!(spirit, 60.0, 2.0);
                p!(life, 130.0, 1.8);
                p!(total_ele_res, 90.0, 1.8);
                p!(chaos_res, 30.0, 1.3);
                p!(es, 300.0, 1.2);
                p!(armour, 600.0, 1.0);
                p!(evasion, 600.0, 1.0);
                p!(attack_cast_speed, 20.0, 1.2);
                p!(crit, 40.0, 1.2);
                p!(total_attrs, 60.0, 1.0);
                p!(rarity_pct, 30.0, 1.0);
            }
        }
    }

    /// Clean category-aware scalar quality metric combining the relevant normalized stats.
    /// Typically ranges from ~0.3 (low rare) to ~3.5 (mirror-tier rare), so roll upgrades
    /// cleanly exceed the `0.12` Theil-Sen separation threshold.
    pub fn quality_score(&self) -> f64 {
        let mut weighted_sum = 0.0f64;
        self.for_each_relevant_feature(None, |val, _, scale, weight| {
            weighted_sum += weight * (val / scale).clamp(0.0, 3.0);
        });
        // Divide by a stable category normalization constant (~4.5) so typical items span ~0.5..3.0.
        weighted_sum / 4.5
    }

    /// True when the item is a PoE 2 Runeforged / Runemastered variant (special augmented
    /// socket/rune scaling that trades in a separate tier from plain craftable bases).
    pub fn is_runeforged(&self) -> bool {
        starts_with_ascii_ci(&self.base_type, "runeforged ")
            || starts_with_ascii_ci(&self.base_type, "runemastered ")
    }

    /// Weighted normalized L2 distance across category-relevant features, ignoring irrelevant
    /// stats (like pDPS on boots or Armour on rings).
    pub fn feature_distance(&self, other: &ItemFeatures) -> f64 {
        let arch = self.archetype();
        let mut sq_sum = 0.0f64;
        let mut active_w = 0.0f64;
        self.for_each_relevant_feature_with_arch(arch, Some(other), |a, b, scale, weight| {
            if a > 0.0 || b > 0.0 {
                let diff = (a - b) / scale;
                sq_sum += weight * diff * diff;
                active_w += weight;
            }
        });
        // Structural penalties for special item variants (Corrupted/Mirrored/Sanctified,
        // Runeforged/Runemastered) and base-type mismatches so plain gear does not treat
        // corrupted or Runeforged twink variants as 95% identical twins.
        if self.is_uncraftable() != other.is_uncraftable() {
            sq_sum += 0.55;
            active_w += 0.7;
        }
        if self.is_runeforged() != other.is_runeforged() {
            sq_sum += 1.0;
            active_w += 1.0;
        }
        if !self.base_type.is_empty()
            && !other.base_type.is_empty()
            && !self.base_type.eq_ignore_ascii_case(&other.base_type)
            && matches!(
                arch,
                ItemArchetype::MartialWeapon
                    | ItemArchetype::CasterWeapon
                    | ItemArchetype::BodyArmour
                    | ItemArchetype::ShieldOrFocus
            )
        {
            sq_sum += 0.16;
            active_w += 0.4;
        }

        let denom = active_w.max(4.0);
        (sq_sum / denom).sqrt()
    }

    /// Pure-arithmetic 46-dimensional nonlinear PoE 2 feature vector matching
    /// `tests/train_pricing_model.py::extract_nonlinear_features` bit-for-bit.
    pub fn nonlinear_features(&self) -> [f64; N_NONLINEAR_FEATS] {
        self.nonlinear_features_with_quality(self.quality_score())
    }

    /// Computes [`Self::nonlinear_features`] reusing a precomputed `quality_score()`.
    pub(super) fn nonlinear_features_with_quality(&self, qual: f64) -> [f64; N_NONLINEAR_FEATS] {
        let ilvl_a = ((self.ilvl as f64) - 65.0).max(0.0);
        let ilvl_ge81 = if self.ilvl >= 81 { 1.0 } else { 0.0 };
        let sock = self.sockets.max(0) as f64;
        let sock_ge2 = if self.sockets >= 2 { 1.0 } else { 0.0 };
        let pdps = non_neg_finite(self.pdps);
        let edps = non_neg_finite(self.edps);
        let arm = non_neg_finite(self.armour);
        let eva = non_neg_finite(self.evasion);
        let es = non_neg_finite(self.es);
        let blk = non_neg_finite(self.block);
        let blk_a = (blk - 20.0).max(0.0);
        let spi = non_neg_finite(self.spirit);
        let life = non_neg_finite(self.life);
        let mana = non_neg_finite(self.mana);
        let eres = non_neg_finite(self.total_ele_res);
        let cres = non_neg_finite(self.chaos_res);
        let ms = non_neg_finite(self.move_speed);
        let skl = non_neg_finite(self.plus_skills);
        let spd = non_neg_finite(self.attack_cast_speed);
        let crit = non_neg_finite(self.crit);
        let attrs = non_neg_finite(self.total_attrs);
        let rar = non_neg_finite(self.rarity_pct);
        let open_af = non_neg_finite(self.open_affixes);
        let full6 = if open_af <= 0.5 { 1.0 } else { 0.0 };
        let corr = if self.is_uncraftable() { 1.0 } else { 0.0 };
        let qual = non_neg_finite(qual);
        let blk_19 = (blk - 19.0).max(0.0);

        [
            ilvl_a / 20.0,
            ilvl_ge81,
            sock,
            sock_ge2,
            ln_1p_pos(pdps),
            ln_1p_pos(edps),
            ln_1p_pos(arm),
            ln_1p_pos(eva),
            ln_1p_pos(es),
            blk_a / 15.0,
            spi / 45.0,
            life / 100.0,
            ln_1p_pos(mana),
            eres / 90.0,
            cres / 30.0,
            ms / 30.0,
            skl,
            spd / 15.0,
            crit / 35.0,
            attrs / 50.0,
            rar / 30.0,
            open_af,
            full6,
            corr,
            pdps / 350.0,
            edps / 250.0,
            (arm + eva) / 800.0,
            es / 300.0,
            // Nonlinear pairwise & 3-way synergies (18)
            (ms / 30.0) * (life / 85.0),
            (ms / 30.0) * (eres / 90.0),
            (ms / 30.0) * (life / 85.0) * (eres / 95.0),
            (if ms >= 30.0 { 1.0 } else { 0.0 }) * (cres / 25.0),
            (life / 85.0) * (eres / 95.0),
            (life / 85.0) * (cres / 30.0),
            (rar / 30.0) * (eres / 95.0),
            (pdps / 350.0) * (1.0 + 0.5 * skl),
            (pdps / 350.0) * (crit / 40.0),
            (edps / 250.0) * (spd / 20.0),
            (arm / 500.0) * (blk_19 / 15.0),
            (arm / 550.0) * (blk_19 / 15.0) * (life / 100.0),
            (spi / 45.0) * skl,
            (spi / 45.0) * (es / 500.0 + life / 130.0),
            (skl / 2.0) * (crit / 40.0),
            (ilvl_a / 20.0) * qual,
            sock * (1.0 + 0.5 * skl),
            qual,
        ]
    }

    /// Concise one-line stat summary for display in comparable listing rows.
    pub fn summarize(&self) -> String {
        let mut out = String::with_capacity(32);
        let mut count = 0usize;
        macro_rules! push_part {
            ($($arg:tt)*) => {
                if count < 4 {
                    if count > 0 {
                        out.push_str(" · ");
                    }
                    let _ = write!(out, $($arg)*);
                    count += 1;
                }
            };
        }
        match self.archetype() {
            ItemArchetype::MartialWeapon => {
                if self.pdps >= 20.0 {
                    push_part!("{:.0} pDPS", self.pdps);
                }
                if self.edps >= 20.0 {
                    push_part!("{:.0} eDPS", self.edps);
                }
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.crit >= 10.0 {
                    push_part!("{:.0} Crit", self.crit);
                }
            }
            ItemArchetype::CasterWeapon => {
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.spirit >= 10.0 {
                    push_part!("{:.0} Spirit", self.spirit);
                }
                if self.attack_cast_speed >= 5.0 {
                    push_part!("{:.0}% Speed", self.attack_cast_speed);
                }
                if self.crit >= 10.0 {
                    push_part!("{:.0} Crit", self.crit);
                }
            }
            _ => {
                if self.move_speed >= 5.0 {
                    push_part!("{:.0}% MS", self.move_speed);
                }
                if self.plus_skills >= 1.0 {
                    push_part!("+{:.0} Skills", self.plus_skills);
                }
                if self.spirit >= 10.0 {
                    push_part!("{:.0} Spirit", self.spirit);
                }
                if self.life >= 20.0 {
                    push_part!("{:.0} Life", self.life);
                }
                if self.es >= 80.0 {
                    push_part!("{:.0} ES", self.es);
                } else if self.armour >= 200.0 {
                    push_part!("{:.0} AR", self.armour);
                } else if self.evasion >= 200.0 {
                    push_part!("{:.0} EV", self.evasion);
                }
                if self.block >= 20.0 {
                    push_part!("{:.0}% Blk", self.block);
                }
                if self.total_ele_res >= 15.0 {
                    push_part!("{:.0}% Res", self.total_ele_res);
                }
                if self.chaos_res >= 10.0 {
                    push_part!("{:.0}% Chaos", self.chaos_res);
                }
                if self.rarity_pct >= 12.0 {
                    push_part!("{:.0}% IIR", self.rarity_pct);
                }
                if self.total_attrs >= 25.0 {
                    push_part!("{:.0} Attrs", self.total_attrs);
                }
            }
        }
        if count < 4 {
            if self.corrupted {
                push_part!("Corrupted");
            } else if self.mirrored {
                push_part!("Mirrored");
            } else if self.sanctified {
                push_part!("Sanctified");
            }
        }
        if count == 0 {
            if !self.base_type.is_empty() {
                let _ = write!(out, "{} (iLvl {})", self.base_type, self.ilvl);
            } else {
                out.push_str("Comparable listing");
            }
        }
        out
    }
}

#[inline]
fn non_neg_finite(v: f64) -> f64 {
    if v.is_finite() { v.max(0.0) } else { 0.0 }
}

#[inline]
fn ln_1p_pos(v: f64) -> f64 {
    if v > 0.0 { v.ln_1p() } else { 0.0 }
}
