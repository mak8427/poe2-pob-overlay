//! Precursor Tablet & Trial of the Sekhemas Relic Scanner.
//!
//! Fast (`< 0.02 ms`) clipboard detector and endgame value evaluator for PoE 2
//! Atlas Precursor Tablets (Breach, Delirium, Ritual, Expedition, Overseer, Precursor)
//! and Trial of the Sekhemas Relics (Urn, Amphora, Vase, Seal, Coffer, Tapestry, Incense).

use crate::affix::{contains_ascii_ci, ends_with_ascii_ci, lowercase_into, starts_with_ascii_ci};
use crate::pob::parse_item_header;
use crate::price::economy::EconomySnapshot;
use crate::types::ItemRarity;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fmt;

/// Distinguishes Atlas Precursor Tablets from Trial of the Sekhemas Relics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabletRelicKind {
    PrecursorTablet,
    SekhemaRelic,
}

/// Endgame Atlas mechanic associated with a Precursor Tablet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TabletMechanic {
    Breach,
    Delirium,
    Ritual,
    Expedition,
    Overseer,
    Precursor,
    None,
}

impl TabletMechanic {
    pub fn label(self) -> &'static str {
        match self {
            TabletMechanic::Breach => "Breach",
            TabletMechanic::Delirium => "Delirium",
            TabletMechanic::Ritual => "Ritual",
            TabletMechanic::Expedition => "Expedition",
            TabletMechanic::Overseer => "Overseer (Map Boss)",
            TabletMechanic::Precursor => "Precursor (Irradiated)",
            TabletMechanic::None => "Sekhema Relic",
        }
    }
}

/// Trial of the Sekhemas Relic altar footprint shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelicShape {
    Urn,      // 1x2
    Amphora,  // 1x3
    Vase,     // 1x4
    Seal,     // 2x1
    Coffer,   // 2x2
    Tapestry, // 3x1
    Incense,  // 4x1
    Unknown,
}

impl RelicShape {
    pub fn footprint(self) -> &'static str {
        match self {
            RelicShape::Urn => "1×2",
            RelicShape::Amphora => "1×3",
            RelicShape::Vase => "1×4",
            RelicShape::Seal => "2×1",
            RelicShape::Coffer => "2×2",
            RelicShape::Tapestry => "3×1",
            RelicShape::Incense => "4×1",
            RelicShape::Unknown => "?",
        }
    }

    pub fn is_compact(self) -> bool {
        matches!(self, RelicShape::Urn | RelicShape::Seal)
    }
}

/// Tier grade for a Precursor Tablet / Sekhema Relic or individual rolled modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TabletTier {
    #[serde(rename = "S")]
    S,
    #[serde(rename = "A")]
    A,
    #[serde(rename = "B")]
    B,
    #[default]
    #[serde(rename = "C", other)]
    C,
}

impl TabletTier {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
        }
    }
}

impl fmt::Display for TabletTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Actionable verdict for a Precursor Tablet or Trial of the Sekhemas Relic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TabletVerdict {
    #[serde(rename = "KEEP / JUICE")]
    KeepJuice,
    #[serde(rename = "SELLABLE")]
    Sellable,
    #[serde(rename = "CRAFT")]
    Craft,
    #[serde(rename = "REFORGE 3:1")]
    Reforge,
    #[default]
    #[serde(rename = "SOLID", other)]
    Solid,
}

impl TabletVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KeepJuice => "KEEP / JUICE",
            Self::Sellable => "SELLABLE",
            Self::Solid => "SOLID",
            Self::Craft => "CRAFT",
            Self::Reforge => "REFORGE 3:1",
        }
    }
}

impl fmt::Display for TabletVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Individual scored modifier on a Precursor Tablet or Sekhema Relic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabletRelicModScore {
    pub text: String,
    pub tag: String,
    /// `"S"` | `"A"` | `"B"` | `"C"`
    pub tier: TabletTier,
    pub rolled_value: Option<f64>,
    pub points: u8,
    pub note: String,
}

/// Full endgame evaluation report for a PoE 2 Precursor Tablet or Sekhema Relic.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabletRelicReport {
    pub kind: TabletRelicKind,
    pub name: String,
    pub base: String,
    pub rarity: ItemRarity,
    pub mechanic: TabletMechanic,
    pub relic_shape: Option<RelicShape>,
    pub maps_in_range: Option<u32>,
    pub item_level: Option<u32>,
    pub unidentified: bool,
    pub corrupted: bool,
    /// `"S"` | `"A"` | `"B"` | `"C"`
    pub tier: TabletTier,
    /// `"KEEP / JUICE"` | `"SELLABLE"` | `"SOLID"` | `"CRAFT"` | `"REFORGE 3:1"`
    pub verdict: TabletVerdict,
    /// Normalized endgame quality score (`0..=100`).
    pub juice_score: u8,
    pub synergies: Vec<String>,
    pub plain_summary: String,
    pub mods: Vec<TabletRelicModScore>,
    pub economy_price_ex: Option<f64>,
}

const RELIC_BASES: &[(&str, RelicShape)] = &[
    ("urn relic", RelicShape::Urn),
    ("amphora relic", RelicShape::Amphora),
    ("vase relic", RelicShape::Vase),
    ("seal relic", RelicShape::Seal),
    ("coffer relic", RelicShape::Coffer),
    ("tapestry relic", RelicShape::Tapestry),
    ("incense relic", RelicShape::Incense),
];

const CHASE_UNIQUE_NAMES: &[&str] = &[
    "the last flame",
    "the desperate alliance",
    "the burden of leadership",
    "the peacemaker's draught",
    "the changing seasons",
    "grand project",
    "visions of paradise",
    "overseer's tablet",
];

/// Fast (`< 0.02 ms`, zero-allocation) detector for PoE 2 Precursor Tablets and
/// Trial of the Sekhemas Relics.
///
/// Explicitly rejects foil Reliquary gear (`Rarity: Relic` on Belts/Armour/Weapons),
/// Waystones, Jewels, Currency, Gems, and normal equipment.
pub fn is_tablet_or_relic(raw_text: &str) -> bool {
    detect_kind_fast(raw_text).is_some()
}

fn detect_kind_fast(raw_text: &str) -> Option<TabletRelicKind> {
    let trimmed = raw_text.trim_start();
    if !(starts_with_ascii_ci(trimmed, "item class:") || starts_with_ascii_ci(trimmed, "rarity:")) {
        return None;
    }

    let mut title_lines_checked = 0usize;

    for raw_line in trimmed.lines().take(12) {
        let l = raw_line.trim();
        if l.is_empty() {
            continue;
        }
        if l.starts_with("--------") {
            break;
        }
        if let Some(cls) = strip_prefix_ci(l, "Item Class:") {
            let c = cls.trim();
            if contains_ascii_ci(c, "tablet") {
                return Some(TabletRelicKind::PrecursorTablet);
            }
            if contains_ascii_ci(c, "relic") {
                return Some(TabletRelicKind::SekhemaRelic);
            }
            // Explicit non-tablet/non-relic Item Class (e.g. Rings, Belts, Waystones, Jewels)
            return None;
        }
        if strip_prefix_ci(l, "Rarity:").is_some() {
            // Never inspect Rarity value here (foil unique gear has `Rarity: Relic`!)
            continue;
        }

        // Only reached when `Item Class:` was omitted (e.g. trade scrape)
        if title_lines_checked < 2 {
            title_lines_checked += 1;
            if contains_ascii_ci(l, "precursor tablet") || ends_with_ascii_ci(l, " tablet") {
                return Some(TabletRelicKind::PrecursorTablet);
            }
            if RELIC_BASES.iter().any(|&(b, _)| contains_ascii_ci(l, b)) {
                return Some(TabletRelicKind::SekhemaRelic);
            }
        }
    }

    None
}

/// Evaluates a PoE 2 Precursor Tablet or Trial of the Sekhemas Relic from clipboard text.
/// Returns `None` for any item that is not a Precursor Tablet or Sekhema Relic.
pub fn evaluate_tablet_or_relic(
    raw_text: &str,
    economy: Option<&EconomySnapshot>,
) -> Option<TabletRelicReport> {
    let kind = detect_kind_fast(raw_text)?;
    let header = parse_item_header(raw_text);

    let is_unique = header.rarity.is_unique_like();
    let mut item_level: Option<u32> = None;
    let mut maps_in_range: Option<u32> = None;
    let mut unidentified = false;
    let mut corrupted = false;
    let mut implicit_lines: Vec<&str> = Vec::new();
    let mut explicit_lines: Vec<&str> = Vec::new();

    let has_dividers = raw_text.contains("--------");
    let mut non_empty_sec_idx = 0usize;
    let mut seen_explicit_section = false;

    for raw_sec in raw_text.split("--------") {
        let mut has_any = false;
        for line in raw_sec.lines().map(str::trim) {
            if !line.is_empty() {
                has_any = true;
                break;
            }
        }
        if !has_any {
            continue;
        }
        let sec_idx = non_empty_sec_idx;
        non_empty_sec_idx += 1;

        // Skip Unique prose flavor-text section (digit-free prose block appearing after explicit mods)
        // while preserving status flag sections (`Corrupted`, `Unidentified`, `Mirrored`).
        if has_dividers
            && sec_idx > 0
            && is_unique
            && seen_explicit_section
            && is_unique_flavor_section(raw_sec)
        {
            continue;
        }

        let mut sec_added_explicit = false;
        let mut paren_depth: i32 = 0;
        for raw_line in raw_sec.lines() {
            let l = raw_line.trim();
            if l.is_empty() || l.starts_with("{ ") {
                continue;
            }
            if paren_depth > 0 {
                for b in l.bytes() {
                    if b == b'(' {
                        paren_depth += 1;
                    } else if b == b')' {
                        paren_depth = (paren_depth - 1).max(0);
                    }
                }
                continue;
            }
            if l.starts_with('(') {
                let mut depth = 0i32;
                for b in l.bytes() {
                    if b == b'(' {
                        depth += 1;
                    } else if b == b')' {
                        depth = (depth - 1).max(0);
                    }
                }
                paren_depth = depth;
                continue;
            }
            if l == header.name || l == header.base {
                continue;
            }
            if l.eq_ignore_ascii_case("unidentified") {
                unidentified = true;
                continue;
            }
            if l.eq_ignore_ascii_case("corrupted")
                || l.eq_ignore_ascii_case("twice corrupted")
                || l.eq_ignore_ascii_case("mirrored")
            {
                corrupted = true;
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Item Level:") {
                if let Some(v) = parse_first_positive_f64(rest) {
                    item_level = Some(v.round() as u32);
                }
                continue;
            }
            if let Some(rest) = strip_prefix_ci(l, "Uses Remaining:")
                .or_else(|| strip_prefix_ci(l, "Uses:"))
            {
                if let Some(v) = parse_first_positive_f64(rest) {
                    maps_in_range = Some(v.round() as u32);
                }
                continue;
            }
            if is_non_mod_metadata_line(l) {
                continue;
            }

            let is_implicit = ends_with_ascii_ci(l, "(implicit)");
            let clean = strip_trailing_tags(l);
            if clean.is_empty() {
                continue;
            }

            let allow_untagged_reach = !seen_explicit_section
                && !sec_added_explicit
                && (clean.as_bytes().first().is_some_and(u8::is_ascii_digit)
                    || starts_with_ascii_ci(clean, "affects "));
            if kind == TabletRelicKind::PrecursorTablet
                && (is_implicit || allow_untagged_reach)
                && maps_in_range.is_none()
                && let Some(n) = parse_maps_in_range_line(clean)
            {
                maps_in_range = Some(n);
                implicit_lines.push(clean);
                continue;
            }

            if is_implicit {
                implicit_lines.push(clean);
            } else {
                explicit_lines.push(clean);
                sec_added_explicit = true;
            }
        }

        if sec_added_explicit {
            seen_explicit_section = true;
        }
    }

    let mechanic = match kind {
        TabletRelicKind::PrecursorTablet => {
            detect_tablet_mechanic(&header.name, &header.base, &implicit_lines, &explicit_lines)
        }
        TabletRelicKind::SekhemaRelic => TabletMechanic::None,
    };

    let relic_shape = match kind {
        TabletRelicKind::SekhemaRelic => Some(detect_relic_shape(&header.name, &header.base)),
        TabletRelicKind::PrecursorTablet => None,
    };

    let economy_price_ex = economy
        .and_then(|eco| {
            eco.lookup_item(
                &header.name,
                &header.base,
                header.rarity.as_str(),
                &header.item_class,
            )
        })
        .map(|hit| hit.total_price_ex);

    if unidentified {
        return Some(TabletRelicReport {
            kind,
            name: display_name(&header.name, &header.base),
            base: header.base,
            rarity: header.rarity,
            mechanic,
            relic_shape,
            maps_in_range,
            item_level,
            unidentified: true,
            corrupted,
            tier: TabletTier::B,
            verdict: TabletVerdict::Solid,
            juice_score: 50,
            synergies: Vec::new(),
            plain_summary: "Unidentified · Identify before running or 3:1 reforging."
                .to_string(),
            mods: Vec::new(),
            economy_price_ex,
        });
    }

    if header.rarity == ItemRarity::Normal && !corrupted && explicit_lines.is_empty() {
        let plain_summary = match kind {
            TabletRelicKind::PrecursorTablet => {
                let reach = maps_in_range
                    .map(|n| format!(" ({n} maps)"))
                    .unwrap_or_default();
                format!(
                    "Uncrafted Normal {} Tablet{reach}. Use Transmutation + Augmentation before running or 3:1 reforging.",
                    mechanic.label()
                )
            }
            TabletRelicKind::SekhemaRelic => {
                let fp = relic_shape.map(RelicShape::footprint).unwrap_or("?");
                format!(
                    "Uncrafted Normal {fp} Sekhema Relic. Use Transmutation + Augmentation to roll Honour Resistance or Merchant mods first."
                )
            }
        };
        return Some(TabletRelicReport {
            kind,
            name: display_name(&header.name, &header.base),
            base: header.base,
            rarity: header.rarity,
            mechanic,
            relic_shape,
            maps_in_range,
            item_level,
            unidentified: false,
            corrupted: false,
            tier: TabletTier::B,
            verdict: TabletVerdict::Craft,
            juice_score: 50,
            synergies: Vec::new(),
            plain_summary,
            mods: Vec::new(),
            economy_price_ex,
        });
    }

    let mut low_buf = String::with_capacity(96);

    match kind {
        TabletRelicKind::PrecursorTablet => {
            let mut mods: Vec<TabletRelicModScore> = explicit_lines
                .iter()
                .map(|line| score_tablet_mod(line, &mut low_buf))
                .collect();
            mods.sort_by_key(|m| std::cmp::Reverse(m.points));

            let (juice_score, synergies, tier, verdict, plain_summary) = finalize_tablet_score(
                &header.name,
                mechanic,
                maps_in_range,
                is_unique,
                &mods,
                economy_price_ex,
            );

            Some(TabletRelicReport {
                kind,
                name: display_name(&header.name, &header.base),
                base: header.base,
                rarity: header.rarity,
                mechanic,
                relic_shape: None,
                maps_in_range,
                item_level,
                unidentified: false,
                corrupted,
                tier,
                verdict,
                juice_score,
                synergies,
                plain_summary,
                mods,
                economy_price_ex,
            })
        }
        TabletRelicKind::SekhemaRelic => {
            let mut mods: Vec<TabletRelicModScore> = explicit_lines
                .iter()
                .map(|line| score_relic_mod(line, &mut low_buf))
                .collect();
            mods.sort_by_key(|m| std::cmp::Reverse(m.points));

            let shape = relic_shape.unwrap_or(RelicShape::Unknown);
            let (juice_score, synergies, tier, verdict, plain_summary) = finalize_relic_score(
                &header.name,
                shape,
                is_unique,
                &mods,
                economy_price_ex,
            );

            Some(TabletRelicReport {
                kind,
                name: display_name(&header.name, &header.base),
                base: header.base,
                rarity: header.rarity,
                mechanic: TabletMechanic::None,
                relic_shape: Some(shape),
                maps_in_range: None,
                item_level,
                unidentified: false,
                corrupted,
                tier,
                verdict,
                juice_score,
                synergies,
                plain_summary,
                mods,
                economy_price_ex,
            })
        }
    }
}

// =============================================================================
// Precursor Tablet Scoring
// =============================================================================

fn detect_tablet_mechanic(
    name: &str,
    base: &str,
    implicits: &[&str],
    explicits: &[&str],
) -> TabletMechanic {
    let check_all = |needle: &str| {
        contains_ascii_ci(name, needle)
            || contains_ascii_ci(base, needle)
            || implicits.iter().any(|s| contains_ascii_ci(s, needle))
    };

    if check_all("breach") {
        TabletMechanic::Breach
    } else if check_all("delirium") {
        TabletMechanic::Delirium
    } else if check_all("ritual") {
        TabletMechanic::Ritual
    } else if check_all("expedition") {
        TabletMechanic::Expedition
    } else if check_all("overseer") || check_all("map boss") {
        TabletMechanic::Overseer
    } else if explicits.iter().any(|s| contains_ascii_ci(s, "breach")) {
        TabletMechanic::Breach
    } else if explicits.iter().any(|s| contains_ascii_ci(s, "delirium")) {
        TabletMechanic::Delirium
    } else if explicits.iter().any(|s| contains_ascii_ci(s, "ritual")) {
        TabletMechanic::Ritual
    } else if explicits.iter().any(|s| contains_ascii_ci(s, "expedition")) {
        TabletMechanic::Expedition
    } else {
        TabletMechanic::Precursor
    }
}

fn score_tablet_mod(line: &str, low_buf: &mut String) -> TabletRelicModScore {
    let stripped = strip_numeric_ranges(line);
    lowercase_into(&stripped, low_buf);
    let m = low_buf.as_str();
    let val = parse_first_positive_f64(&stripped);

    // Hazard downsides on tablets
    if m.contains("burning ground")
        || m.contains("ignited ground")
        || m.contains("chilled ground")
        || m.contains("shocked ground")
    {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Hazard Ground".to_string(),
            tier: TabletTier::C,
            rolled_value: val,
            points: 0,
            note: "Adds annoying ground hazards across Tower range (-12 score penalty).".to_string(),
        };
    }

    // S-tier: Additional mechanic encounters / high-value mechanic reward rolls
    // Checked BEFORE global `quantity of items` / `rarity of items` so Map Boss or Runic
    // Monster drop rolls don't masquerade as global map-wide Item Quantity.
    if (m.contains("map boss") && (m.contains("drop") || m.contains("quantity") || m.contains("rarity")))
        || m.contains("runic monster")
        || (m.contains("additional breach")
            || (m.contains("breach") && (m.contains("splinter") || m.contains("monster density") || m.contains("hands"))))
        || (m.contains("additional ritual")
            || (m.contains("ritual") && (m.contains("defer") || m.contains("omen") || m.contains("reroll"))))
        || (m.contains("additional delirium")
            || (m.contains("delirium") && (m.contains("splinter") || m.contains("reward"))))
        || (m.contains("expedition")
            && (m.contains("logbook") || m.contains("runic") || m.contains("explosive")))
    {
        let roll = val.unwrap_or(10.0);
        let pts = (32.0 + (roll * 0.4).min(10.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Mechanic Juice".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Premium mechanic reward modifier for dedicated Tower stacking.".to_string(),
        };
    }

    // S-tier: Global Item Quantity
    if m.contains("quantity of items") {
        let roll = val.unwrap_or(5.0);
        let pts = (34.0 + (roll * 1.8).min(14.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Item Quantity".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Top Tower multiplier that directly scales raw currency and splinter drops."
                .to_string(),
        };
    }

    // A-tier: Item Rarity
    if m.contains("rarity of items") {
        let roll = val.unwrap_or(12.0);
        let pts = (24.0 + (roll * 0.6).min(12.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Item Rarity".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: pts,
            note: "Strong currency & unique upgrade multiplier in PoE 2.".to_string(),
        };
    }

    // A-tier: Pack Size
    if m.contains("pack size") {
        let roll = val.unwrap_or(6.0);
        let pts = (24.0 + (roll * 1.3).min(12.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Pack Size".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: pts,
            note: "Adds more monsters per map, scaling loot, XP, and Breach/Delirium density."
                .to_string(),
        };
    }

    // B+/A-tier: Rare Monsters
    if m.contains("rare monster") {
        let roll = val.unwrap_or(15.0);
        let pts = (22.0 + (roll * 0.35).min(10.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Rare Monsters".to_string(),
            tier: if roll >= 15.0 { TabletTier::A } else { TabletTier::B },
            rolled_value: val,
            points: pts,
            note: "Extra Rare monsters drive raw Exalt/Divine and high-tier rare drops.".to_string(),
        };
    }

    // B-tier: Magic Monsters, Waystones, Gold, XP, Shrines, Strongboxes, Essences
    if m.contains("magic monster") {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Magic Monsters".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 16,
            note: "Good pack density & XP filler mod.".to_string(),
        };
    }
    if m.contains("waystone") {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Waystones".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 16,
            note: "Helps sustain T15 Waystone drops.".to_string(),
        };
    }
    if m.contains("gold") {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Gold".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 13,
            note: "Useful for Alva exchange fees and vendor gambles.".to_string(),
        };
    }
    if m.contains("experience")
        || m.contains("shrine")
        || m.contains("strongbox")
        || m.contains("essence")
        || m.contains("wisp")
    {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Map Extra".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 15,
            note: "Decent bonus encounter / XP modifier.".to_string(),
        };
    }

    // C-tier filler
    TabletRelicModScore {
        text: line.to_string(),
        tag: "Filler".to_string(),
        tier: TabletTier::C,
        rolled_value: val,
        points: 8,
        note: "Low-impact Tower modifier with minimal loot or density scaling.".to_string(),
    }
}

fn finalize_tablet_score(
    name: &str,
    mechanic: TabletMechanic,
    maps_in_range: Option<u32>,
    is_unique: bool,
    mods: &[TabletRelicModScore],
    economy_price_ex: Option<f64>,
) -> (u8, Vec<String>, TabletTier, TabletVerdict, String) {
    let mut score: f64 = mods.iter().map(|m| f64::from(m.points)).sum();
    let mut synergies: Vec<String> = Vec::new();

    let has = |tag: &str| mods.iter().any(|m| m.tag == tag);
    let map_suffix = maps_in_range
        .map(|n| format!(" across {n} maps"))
        .unwrap_or_default();

    if has("Item Quantity") && has("Item Rarity") {
        score += 18.0;
        synergies.push("Combo: Quantity + Rarity".to_string());
    } else if has("Item Quantity") && has("Rare Monsters") {
        score += 16.0;
        synergies.push("Combo: Quantity + Rare Monsters".to_string());
    } else if has("Item Quantity") && has("Pack Size") {
        score += 16.0;
        synergies.push("Combo: Quantity + Pack Size".to_string());
    } else if has("Item Quantity") && has("Mechanic Juice") {
        score += 18.0;
        synergies.push("Combo: Quantity + Mechanic Juice".to_string());
    } else if has("Item Rarity") && (has("Rare Monsters") || has("Pack Size")) {
        score += 12.0;
        synergies.push("Combo: Rarity + Monster Density".to_string());
    } else if has("Pack Size") && has("Rare Monsters") {
        score += 10.0;
        synergies.push("Combo: Pack Size + Rare Monsters".to_string());
    }

    if let Some(maps) = maps_in_range {
        if maps >= 8 {
            score *= 1.18;
            synergies.push("High Tower reach".to_string());
        } else if maps >= 6 {
            score *= 1.05;
        } else if maps <= 4 {
            score *= 0.85;
        }
    }

    let hazard_count = mods.iter().filter(|m| m.tag == "Hazard Ground").count();
    if hazard_count > 0 {
        let penalty = 12.0 * (hazard_count as f64);
        score -= penalty;
        synergies.push(format!("Hazard Ground (-{})", penalty.round() as i32));
    }

    let is_chase_unique = is_unique
        && (CHASE_UNIQUE_NAMES.iter().any(|&u| contains_ascii_ci(name, u))
            || economy_price_ex.is_some_and(|ex| ex >= 50.0));
    if is_chase_unique {
        score = score.max(85.0);
        synergies.push("Chase Unique Precursor Tablet".to_string());
    } else if is_unique {
        score = score.max(62.0);
    }

    let final_score = score.round().clamp(0.0, 100.0) as u8;
    let (tier, verdict) = score_to_tier_verdict(final_score, is_unique);

    let plain_summary = if is_unique {
        format!(
            "Unique {} Tablet ({tier}-tier · {final_score}/100) · Never 3:1 reforge uniques.",
            mechanic.label()
        )
    } else if !synergies.is_empty() {
        format!(
            "{} Tablet ({tier}-tier · {final_score}/100) · {}.",
            mechanic.label(),
            synergies[0]
        )
    } else if tier == TabletTier::C {
        format!(
            "Low-value {} Tablet ({final_score}/100) · {verdict}.",
            mechanic.label()
        )
    } else {
        format!(
            "{} Tablet ({tier}-tier · {final_score}/100){map_suffix} · {}.",
            mechanic.label(),
            verdict
        )
    };

    (final_score, synergies, tier, verdict, plain_summary)
}

// =============================================================================
// Trial of the Sekhemas Relic Scoring
// =============================================================================

fn detect_relic_shape(name: &str, base: &str) -> RelicShape {
    for &(needle, shape) in RELIC_BASES {
        if contains_ascii_ci(base, needle) || contains_ascii_ci(name, needle) {
            return shape;
        }
    }
    RelicShape::Unknown
}

fn is_downside_relic_mod(m: &str) -> bool {
    let trimmed = m.trim_start();
    trimmed.starts_with('-')
        || trimmed.contains("reduced")
        || trimmed.contains("less")
        || trimmed.ends_with(" is 1")
        || trimmed.contains(" is 1 ")
}

fn score_relic_mod(line: &str, low_buf: &mut String) -> TabletRelicModScore {
    let stripped = strip_numeric_ranges(line);
    lowercase_into(&stripped, low_buf);
    let m = low_buf.as_str();
    let val = parse_first_positive_f64(&stripped);
    let downside = is_downside_relic_mod(m);

    // S-tier: Honour Resistance (mandatory 75% cap)
    if m.contains("honour resistance") {
        if downside {
            return TabletRelicModScore {
                text: line.to_string(),
                tag: "Downside".to_string(),
                tier: TabletTier::C,
                rolled_value: val,
                points: 0,
                note: "Negative or challenge Honour Resistance modifier.".to_string(),
            };
        }
        let roll = val.unwrap_or(25.0);
        let pts = (32.0 + (roll * 0.35).min(14.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Honour Resistance".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Mandatory until you hit the 75% Honour Resistance cap.".to_string(),
        };
    }

    // S-tier: Merchant additional Choices
    if m.contains("merchant") && m.contains("choice") {
        let roll = val.unwrap_or(1.0);
        let pts = (34.0 + (roll * 4.0).min(10.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Merchant Choices".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Extra Merchant choices let you snowball Boons every floor.".to_string(),
        };
    }

    // S-tier: Bosses take increased Damage
    if m.contains("bosses take") && m.contains("increased damage") {
        let roll = val.unwrap_or(15.0);
        let pts = (32.0 + (roll * 0.5).min(12.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Boss Damage".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Directly melts Trial bosses including Zarokh on Floor 4.".to_string(),
        };
    }

    // S-tier: Quantity of Relics dropped
    if m.contains("quantity of relics") {
        let roll = val.unwrap_or(15.0);
        let pts = (34.0 + (roll * 0.6).min(12.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Relic Quantity".to_string(),
            tier: TabletTier::S,
            rolled_value: val,
            points: pts,
            note: "Top profit stat for farming Vase / Desperate Alliance / Last Flame drops."
                .to_string(),
        };
    }

    // A-tier: Maximum Honour
    if m.contains("maximum honour") {
        if downside {
            return TabletRelicModScore {
                text: line.to_string(),
                tag: "Downside".to_string(),
                tier: TabletTier::C,
                rolled_value: val,
                points: 0,
                note: "Negative or challenge Maximum Honour modifier.".to_string(),
            };
        }
        let roll = val.unwrap_or(20.0);
        let pts = (24.0 + (roll * 0.3).min(10.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Maximum Honour".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: pts,
            note: "Bigger Honour pool gives more breathing room for traps and Floor 4.".to_string(),
        };
    }

    // A-tier: Movement Speed
    if m.contains("movement speed") {
        if downside {
            return TabletRelicModScore {
                text: line.to_string(),
                tag: "Downside".to_string(),
                tier: TabletTier::C,
                rolled_value: val,
                points: 0,
                note: "Negative or challenge Movement Speed modifier.".to_string(),
            };
        }
        let roll = val.unwrap_or(7.0);
        let pts = (25.0 + (roll * 1.1).min(10.0)).round() as u8;
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Movement Speed".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: pts,
            note: "Huge for Gauntlet traps, Hourglass trials, and faster clears.".to_string(),
        };
    }

    // A-tier: Reduced Merchant prices / Revealed Rooms
    if m.contains("merchant") && (m.contains("price") || m.contains("reduced")) {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Merchant Discount".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: 26,
            note: "Pairs with Merchant Choices to buy every strong Boon.".to_string(),
        };
    }
    if m.contains("additional room") || m.contains("rooms ahead") {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Room Vision".to_string(),
            tier: TabletTier::A,
            rolled_value: val,
            points: 24,
            note: "Avoids brick Afflictions by revealing paths ahead.".to_string(),
        };
    }

    // B-tier: Sacred Water, Defences, Fountains, Honour Restored
    if m.contains("sacred water") || m.contains("fountain") {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Sacred Water".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 17,
            note: "Funds Merchant Boon purchases across the Trial.".to_string(),
        };
    }
    if !downside
        && (m.contains("increased defences")
            || m.contains("increased armour")
            || m.contains("energy shield"))
    {
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Defences".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 18,
            note: "Boosts Armour/Evasion/ES inside the Trial to shrink Honour hits.".to_string(),
        };
    }
    if m.contains("honour restored") {
        if downside {
            return TabletRelicModScore {
                text: line.to_string(),
                tag: "Downside".to_string(),
                tier: TabletTier::C,
                rolled_value: val,
                points: 0,
                note: "Negative or reduced Honour Restored modifier.".to_string(),
            };
        }
        return TabletRelicModScore {
            text: line.to_string(),
            tag: "Honour Restored".to_string(),
            tier: TabletTier::B,
            rolled_value: val,
            points: 15,
            note: "Extra recovery from shrines and rooms.".to_string(),
        };
    }

    // C-tier filler (trap damage reduction, keys, gold, etc.)
    TabletRelicModScore {
        text: line.to_string(),
        tag: "Filler".to_string(),
        tier: TabletTier::C,
        rolled_value: val,
        points: 7,
        note: "Low-demand Trial modifier with minimal combat or Merchant value.".to_string(),
    }
}

fn finalize_relic_score(
    name: &str,
    shape: RelicShape,
    is_unique: bool,
    mods: &[TabletRelicModScore],
    economy_price_ex: Option<f64>,
) -> (u8, Vec<String>, TabletTier, TabletVerdict, String) {
    let mut score: f64 = mods.iter().map(|m| f64::from(m.points)).sum();
    let mut synergies: Vec<String> = Vec::new();

    let has = |tag: &str| mods.iter().any(|m| m.tag == tag);

    if has("Honour Resistance") && has("Merchant Choices") {
        score += 18.0;
        synergies.push("Combo: Honour Res + Merchant Choices".to_string());
    } else if has("Honour Resistance") && has("Maximum Honour") {
        score += 15.0;
        synergies.push("Combo: Honour Res + Max Honour (core survival relic)".to_string());
    } else if has("Relic Quantity") && (has("Boss Damage") || has("Movement Speed") || has("Merchant Choices")) {
        score += 18.0;
        synergies.push("Combo: Relic Quantity + Speed/Boss/Merchant (Zarokh farm BiS)".to_string());
    } else if has("Boss Damage") && (has("Movement Speed") || has("Honour Resistance")) {
        score += 15.0;
        synergies.push("Combo: Boss Damage + Utility/Defense".to_string());
    } else if has("Merchant Choices") && has("Merchant Discount") {
        score += 16.0;
        synergies.push("Combo: Merchant Choices + Discount (Boon printer)".to_string());
    }

    if shape.is_compact() && score >= 45.0 {
        score += 5.0;
        synergies.push(format!("Compact {} altar footprint", shape.footprint()));
    }

    let is_chase_unique = is_unique
        && (CHASE_UNIQUE_NAMES.iter().any(|&u| contains_ascii_ci(name, u))
            || economy_price_ex.is_some_and(|ex| ex >= 50.0));
    if is_chase_unique {
        score = score.max(92.0);
        synergies.push("Chase Unique Sekhema Relic (boss-altering run)".to_string());
    } else if is_unique {
        score = score.max(65.0);
    }

    let final_score = score.round().clamp(0.0, 100.0) as u8;
    let (tier, verdict) = score_to_tier_verdict(final_score, is_unique);

    let plain_summary = if is_unique {
        format!(
            "Unique {} Sekhema Relic ({tier}-tier · {final_score}/100) · Check Trade price before running.",
            shape.footprint()
        )
    } else if !synergies.is_empty() {
        format!(
            "{} Sekhema Relic ({tier}-tier · {final_score}/100) · {}.",
            shape.footprint(),
            synergies[0]
        )
    } else if tier == TabletTier::C {
        format!(
            "Low-value {} Sekhema Relic ({final_score}/100) · {verdict}.",
            shape.footprint()
        )
    } else {
        format!(
            "{} Sekhema Relic ({tier}-tier · {final_score}/100) · {}.",
            shape.footprint(),
            verdict
        )
    };

    (final_score, synergies, tier, verdict, plain_summary)
}

fn score_to_tier_verdict(score: u8, is_unique: bool) -> (TabletTier, TabletVerdict) {
    if score >= 78 {
        (TabletTier::S, TabletVerdict::KeepJuice)
    } else if score >= 58 || is_unique {
        (TabletTier::A, TabletVerdict::Sellable)
    } else if score >= 36 {
        (TabletTier::B, TabletVerdict::Solid)
    } else {
        (TabletTier::C, TabletVerdict::Reforge)
    }
}

// =============================================================================
// Parsing Helpers
// =============================================================================

fn strip_prefix_ci<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ascii_ci(line, prefix) {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}

fn display_name(name: &str, base: &str) -> String {
    if !name.is_empty() && !base.is_empty() && !name.eq_ignore_ascii_case(base) {
        format!("{name} ({base})")
    } else if !name.is_empty() {
        name.to_string()
    } else {
        base.to_string()
    }
}

fn is_non_mod_metadata_line(l: &str) -> bool {
    starts_with_ascii_ci(l, "item class:")
        || starts_with_ascii_ci(l, "rarity:")
        || starts_with_ascii_ci(l, "item level:")
        || starts_with_ascii_ci(l, "quality:")
        || starts_with_ascii_ci(l, "note:")
        || starts_with_ascii_ci(l, "limited to:")
        || starts_with_ascii_ci(l, "cannot be traded")
        || l.eq_ignore_ascii_case("split")
        || l.eq_ignore_ascii_case("sanctified")
        || starts_with_ascii_ci(l, "can be used in")
        || starts_with_ascii_ci(l, "place this item")
        || starts_with_ascii_ci(l, "place in a")
        || starts_with_ascii_ci(l, "tablets are consumed")
        || starts_with_ascii_ci(l, "right click")
        || (l.starts_with('(') && l.ends_with(')'))
}

fn strip_trailing_tags(line: &str) -> &str {
    let mut s = line.trim();
    loop {
        let mut stripped = false;
        for tag in [
            "(implicit)",
            "(enchant)",
            "(fractured)",
            "(corrupted)",
            "(augmented)",
            "(unscalable)",
        ] {
            if ends_with_ascii_ci(s, tag) {
                s = s[..s.len() - tag.len()].trim_end();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

fn strip_numeric_ranges(line: &str) -> Cow<'_, str> {
    if !line.as_bytes().contains(&b'(') {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i] == b'('
            && let Some(rel_end) = line[i + 1..].find(')')
        {
            let inner = line[i + 1..i + 1 + rel_end].trim();
            let is_range = !inner.is_empty()
                && inner.chars().any(|c| c.is_ascii_digit())
                && inner
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c == '.' || c == ' ');
            if is_range {
                i += rel_end + 2;
                continue;
            }
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Cow::Owned(out)
}

fn parse_first_positive_f64(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if bytes[i].is_ascii_digit() {
            let mut end = i + 1;
            let mut seen_dot = false;
            while end < len {
                let b = bytes[end];
                if b.is_ascii_digit() {
                    end += 1;
                } else if b == b'.' && !seen_dot && end + 1 < len && bytes[end + 1].is_ascii_digit()
                {
                    seen_dot = true;
                    end += 1;
                } else {
                    break;
                }
            }
            return s[i..end].parse::<f64>().ok();
        }
        i += 1;
    }
    None
}

fn is_unique_flavor_section(raw_sec: &str) -> bool {
    raw_sec
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .all(|l| {
            !l.as_bytes().iter().any(u8::is_ascii_digit)
                && !l.starts_with("{ ")
                && !ends_with_ascii_ci(l, "(implicit)")
                && !ends_with_ascii_ci(l, "(enchant)")
                && !ends_with_ascii_ci(l, "(fractured)")
                && !l.eq_ignore_ascii_case("unidentified")
                && !l.eq_ignore_ascii_case("corrupted")
                && !l.eq_ignore_ascii_case("twice corrupted")
                && !l.eq_ignore_ascii_case("mirrored")
                && !starts_with_ascii_ci(l, "item level:")
                && !starts_with_ascii_ci(l, "uses remaining:")
                && !starts_with_ascii_ci(l, "uses:")
                && !starts_with_ascii_ci(l, "note:")
        })
}

fn parse_maps_in_range_line(line: &str) -> Option<u32> {
    if line.contains('%')
        || contains_ascii_ci(line, "increased")
        || contains_ascii_ci(line, "more")
        || contains_ascii_ci(line, "reduced")
        || contains_ascii_ci(line, "less")
        || contains_ascii_ci(line, "patches of")
        || contains_ascii_ci(line, "additional")
    {
        return None;
    }
    if contains_ascii_ci(line, "maps in range")
        || contains_ascii_ci(line, "map in range")
        || contains_ascii_ci(line, "uses remaining")
        || contains_ascii_ci(line, "use remaining")
        || (starts_with_ascii_ci(line, "affects ") && contains_ascii_ci(line, "map"))
    {
        let n = parse_first_positive_f64(line)?.round() as u32;
        if (1..=30).contains(&n) {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breach_delirium_ritual_expedition_and_overseer_tablets_score_accurately() {
        // S-tier Breach Tablet: Quant + Rare Monsters across 9 maps
        let s_breach = "\
Item Class: Tablet
Rarity: Magic
Bountiful Breach Precursor Tablet of the Hoard
--------
Item Level: 81
--------
9 Maps in Range contain a Breach (implicit)
--------
7% increased Quantity of Items found in your Maps
18% increased Rare Monsters in your Maps
--------
Can be used in a completed Tower on your Atlas to influence surrounding Maps.";

        assert!(is_tablet_or_relic(s_breach));
        let rep = evaluate_tablet_or_relic(s_breach, None).unwrap();
        assert_eq!(rep.kind, TabletRelicKind::PrecursorTablet);
        assert_eq!(rep.mechanic, TabletMechanic::Breach);
        assert_eq!(rep.maps_in_range, Some(9));
        assert_eq!(rep.tier, TabletTier::S);
        assert_eq!(rep.verdict, TabletVerdict::KeepJuice);
        assert!(rep.juice_score >= 85);
        assert!(rep.synergies.iter().any(|s| s == "Combo: Quantity + Rare Monsters"));
        assert!(rep.synergies.iter().any(|s| s == "High Tower reach"));
        assert!(
            !rep.synergies.iter().any(|s| s.contains("9 maps")),
            "header already shows 9 MAPS; synergies must not repeat map count: {:?}",
            rep.synergies
        );

        // Delirium Tablet
        let del = "\
Item Class: Precursor Tablets
Rarity: Magic
Delirium Precursor Tablet
--------
8 Maps in Range contain a Delirium Mirror (implicit)
--------
6% increased Quantity of Items found in your Maps
20% increased Simulacrum Splinters dropped by Delirium Monsters in your Maps";
        let del_rep = evaluate_tablet_or_relic(del, None).unwrap();
        assert_eq!(del_rep.mechanic, TabletMechanic::Delirium);
        assert_eq!(del_rep.tier, TabletTier::S);
        assert_eq!(del_rep.verdict, TabletVerdict::KeepJuice);

        // Ritual Tablet
        let rit = "\
Item Class: Tablet
Rarity: Magic
Ritual Precursor Tablet
--------
7 Maps in Range contain Ritual Altars (implicit)
--------
14% increased Rarity of Items found in your Maps
7% increased Pack Size in your Maps";
        let rit_rep = evaluate_tablet_or_relic(rit, None).unwrap();
        assert_eq!(rit_rep.mechanic, TabletMechanic::Ritual);
        assert!(matches!(rit_rep.tier, TabletTier::S | TabletTier::A));

        // Expedition Tablet (junk filler -> C-tier REFORGE 3:1)
        let junk_exp = "\
Item Class: Tablet
Rarity: Magic
Expedition Precursor Tablet
--------
4 Maps in Range contain an Expedition Encounter (implicit)
--------
12% increased Chests in your Maps";
        let exp_rep = evaluate_tablet_or_relic(junk_exp, None).unwrap();
        assert_eq!(exp_rep.mechanic, TabletMechanic::Expedition);
        assert_eq!(exp_rep.tier, TabletTier::C);
        assert_eq!(exp_rep.verdict, TabletVerdict::Reforge);

        // Overseer Tablet
        let overseer = "\
Item Class: Tablet
Rarity: Magic
Overseer Precursor Tablet
--------
8 Maps in Range contain a Map Boss (implicit)
--------
15% increased Rarity of Items found in your Maps
18% increased Waystones found in your Maps";
        let ov_rep = evaluate_tablet_or_relic(overseer, None).unwrap();
        assert_eq!(ov_rep.mechanic, TabletMechanic::Overseer);
        assert!(matches!(ov_rep.tier, TabletTier::A | TabletTier::B));
    }

    #[test]
    fn sekhema_relics_detect_s_tier_combos_shapes_and_c_tier_reforge() {
        // S-tier Urn Relic: Honour Res + Merchant Choices (compact 1x2)
        let urn = "\
Item Class: Relics
Rarity: Magic
Sanctified Urn Relic of the Merchant
--------
Item Level: 80
--------
+38% to Honour Resistance
The Merchant has 2 additional Choices
--------
Place this item on the Relic Altar at the start of the Trial of the Sekhemas";
        assert!(is_tablet_or_relic(urn));
        let rep = evaluate_tablet_or_relic(urn, None).unwrap();
        assert_eq!(rep.kind, TabletRelicKind::SekhemaRelic);
        assert_eq!(rep.relic_shape, Some(RelicShape::Urn));
        assert_eq!(rep.tier, TabletTier::S);
        assert_eq!(rep.verdict, TabletVerdict::KeepJuice);
        assert!(rep.synergies.iter().any(|s| s.contains("Honour Res + Merchant Choices")));

        // S-tier Vase Relic for Zarokh Relic Quantity + Boss Damage farming
        let vase = "\
Item Class: Relic
Rarity: Magic
Vase Relic of the Slayer
--------
18% increased Quantity of Relics dropped by Monsters
Bosses take 20% increased Damage";
        let vase_rep = evaluate_tablet_or_relic(vase, None).unwrap();
        assert_eq!(vase_rep.relic_shape, Some(RelicShape::Vase));
        assert_eq!(vase_rep.tier, TabletTier::S);
        assert_eq!(vase_rep.verdict, TabletVerdict::KeepJuice);

        // Solid Amphora Relic (Movement Speed + Defences)
        let amphora = "\
Item Class: Relics
Rarity: Magic
Amphora Relic
--------
8% increased Movement Speed
18% increased Defences";
        let amp_rep = evaluate_tablet_or_relic(amphora, None).unwrap();
        assert_eq!(amp_rep.relic_shape, Some(RelicShape::Amphora));
        assert!(matches!(amp_rep.tier, TabletTier::B | TabletTier::A));

        // Junk Tapestry Relic -> REFORGE 3:1
        let junk_tap = "\
Item Class: Relics
Rarity: Magic
Tapestry Relic of Keys
--------
Traps deal 14% reduced Damage
15% increased Keys dropped by Monsters";
        let tap_rep = evaluate_tablet_or_relic(junk_tap, None).unwrap();
        assert_eq!(tap_rep.relic_shape, Some(RelicShape::Tapestry));
        assert_eq!(tap_rep.tier, TabletTier::C);
        assert_eq!(tap_rep.verdict, TabletVerdict::Reforge);

        // Chase Unique Incense Relic (The Last Flame) MUST NEVER be recommended for Reforge 3:1!
        let last_flame = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
Maximum Honour is 1
The Boss drops Temporalis";
        let lf_rep = evaluate_tablet_or_relic(last_flame, None).unwrap();
        assert_eq!(lf_rep.relic_shape, Some(RelicShape::Incense));
        assert_eq!(lf_rep.tier, TabletTier::S);
        assert_eq!(lf_rep.verdict, TabletVerdict::KeepJuice);
    }

    #[test]
    fn zero_false_positives_on_gear_waystones_jewels_and_foil_reliquary_uniques() {
        let fixtures = [
            // Normal Rare Ring with "Relic" in random rare name!
            "Item Class: Rings\nRarity: Rare\nRelic Band\nRuby Ring\n--------\n+90 to maximum Life",
            // Foil Reliquary Unique Belt (Rarity: Relic, NOT a Sekhema Relic!)
            "Item Class: Belts\nRarity: Relic\nHeadhunter\nHeavy Belt\n--------\n+40 to Strength",
            // Waystone
            "Item Class: Waystones\nRarity: Rare\nGilded Path\nWaystone (Tier 15)\n--------\n30% increased Rare Monsters",
            // Jewel
            "Item Class: Jewels\nRarity: Rare\nPrism Eye\nTime-Lost Emerald\n--------\n10% increased Attack Speed",
            // Currency
            "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n--------\nStack Size: 10/20",
            // Random non-PoE clipboard text
            "https://www.pathofexile.com/trade2/search/poe2",
        ];

        for raw in fixtures {
            assert!(!is_tablet_or_relic(raw), "false positive on: {raw}");
            assert!(evaluate_tablet_or_relic(raw, None).is_none());
        }
    }

    #[test]
    fn handles_alt_ctrl_c_ranges_unidentified_uses_remaining_and_economy_lookup() {
        // Alt+Ctrl+C advanced clipboard with numeric ranges + Uses Remaining + Precursor (Irradiated)
        let adv_tab = "\
Item Class: Tablet
Rarity: Magic
Precursor Tablet
--------
Uses Remaining: 10
Item Level: 82
--------
{ Prefix Modifier \"Bountiful\" (Tier: 1) }
7(5-7)% increased Quantity of Items found in your Maps
{ Suffix Modifier \"of Wealth\" (Tier: 1) }
18(12-18)% increased Rarity of Items found in your Maps
--------
Corrupted";
        let rep = evaluate_tablet_or_relic(adv_tab, None).unwrap();
        assert_eq!(rep.mechanic, TabletMechanic::Precursor);
        assert_eq!(rep.maps_in_range, Some(10));
        assert!(rep.corrupted);
        assert_eq!(rep.tier, TabletTier::S);
        assert_eq!(rep.verdict, TabletVerdict::KeepJuice);
        assert_eq!(rep.mods[0].rolled_value, Some(7.0));

        // Unidentified relic should NEVER be flagged as REFORGE 3:1
        let unid = "Item Class: Relics\nRarity: Magic\nSeal Relic\n--------\nUnidentified";
        let unid_rep = evaluate_tablet_or_relic(unid, None).unwrap();
        assert!(unid_rep.unidentified);
        assert_eq!(unid_rep.relic_shape, Some(RelicShape::Seal));
        assert_ne!(unid_rep.verdict, TabletVerdict::Reforge);

        // Trade-scrape style fallback (no Item Class line) + EconomySnapshot price lookup
        let mut eco = EconomySnapshot::default();
        eco.uniques.insert(
            "the desperate alliance".to_string(),
            vec![crate::price::economy::UniqueItemEntry {
                name: "The Desperate Alliance".to_string(),
                base_type: "Vase Relic".to_string(),
                price_ex: 320.0,
                trend_7d_pct: Some(5.0),
                quantity: 12,
                image_url: None,
            }],
        );
        let scrape_relic = "\
Rarity: Unique
The Desperate Alliance
Vase Relic
--------
The Boss drops Against the Darkness";
        assert!(is_tablet_or_relic(scrape_relic));
        let scrape_rep = evaluate_tablet_or_relic(scrape_relic, Some(&eco)).unwrap();
        assert_eq!(scrape_rep.kind, TabletRelicKind::SekhemaRelic);
        assert_eq!(scrape_rep.economy_price_ex, Some(320.0));
        assert_eq!(scrape_rep.tier, TabletTier::S);
        assert_eq!(scrape_rep.verdict, TabletVerdict::KeepJuice);
    }

    #[test]
    fn explicit_maps_in_range_mods_not_swallowed_and_unique_flavor_not_scored_as_filler() {
        // 1. Precursor Tablet missing implicit/Uses Remaining line with explicit "Maps in Range" mods:
        //    must NOT swallow explicit Quant/Pack Size as implicit `maps_in_range`!
        let trade_tab = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet
--------
Item Level: 81
--------
Maps in Range have 15% increased Quantity of Items found in your Maps
20% increased Pack Size in Maps in Range";
        let rep = evaluate_tablet_or_relic(trade_tab, None).expect("valid tablet");
        assert_eq!(rep.maps_in_range, None);
        assert_eq!(rep.mods.len(), 2);
        assert!(rep.mods.iter().any(|m| m.tag == "Item Quantity" && m.tier == TabletTier::S));
        assert!(rep.mods.iter().any(|m| m.tag == "Pack Size" && m.tier == TabletTier::A));
        assert_eq!(rep.tier, TabletTier::S);

        // 2. Unique Relic & Unique Tablet with multi-line prose flavor text + trailing Corrupted:
        //    flavor text must NOT be scored as Filler mods, while Corrupted is preserved!
        let unique_relic_with_flavor = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
Item Level: 80
--------
Maximum Honour is 1
The Boss drops Temporalis
--------
The flame burns brightest just before the dark.
Only those who risk everything can bend time itself.
--------
Corrupted";
        let ur = evaluate_tablet_or_relic(unique_relic_with_flavor, None).expect("unique relic");
        assert!(ur.corrupted);
        assert_eq!(ur.mods.len(), 2, "flavor text lines must not leak into mods: {:?}", ur.mods);
        assert!(
            !ur.mods.iter().any(|m| m.text.contains("burns brightest")),
            "flavor text must be skipped"
        );

        let unique_tablet_with_flavor = "\
Item Class: Tablet
Rarity: Unique
Visions of Paradise
Precursor Tablet
--------
8 Maps in Range are Irradiated (implicit)
--------
Maps in Range can be run twice
--------
A fleeting mirage of a world untouched by corruption.";
        let ut = evaluate_tablet_or_relic(unique_tablet_with_flavor, None).expect("unique tablet");
        assert_eq!(ut.maps_in_range, Some(8));
        assert_eq!(ut.mods.len(), 1, "unique tablet flavor must not leak: {:?}", ut.mods);
        assert!(ut.mods[0].text.contains("run twice"));

        // 3. Deduplicated "8 maps" subtitle: synergies never repeat "8 maps" when header shows it
        let eight_map_tab = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet
--------
8 Maps in Range contain a Breach (implicit)
--------
7% increased Quantity of Items found in your Maps
10% increased Pack Size in your Maps";
        let r8 = evaluate_tablet_or_relic(eight_map_tab, None).expect("8-map tablet");
        assert_eq!(r8.maps_in_range, Some(8));
        assert_eq!(
            r8.synergies,
            vec!["Combo: Quantity + Pack Size".to_string(), "High Tower reach".to_string()]
        );
    }

    #[test]
    fn normal_uncrafted_uses_remaining_shapes_boss_runic_hazard_and_relic_downsides() {
        // R11-05: Normal uncrafted Tablet & Relic receive CRAFT verdict instead of REFORGE 3:1
        let white_tab = "\
Item Class: Tablet
Rarity: Normal
Breach Precursor Tablet
--------
Item Level: 81
--------
10 uses remaining (implicit)";
        let wt_rep = evaluate_tablet_or_relic(white_tab, None).unwrap();
        assert_eq!(wt_rep.verdict, TabletVerdict::Craft);
        assert_eq!(wt_rep.tier, TabletTier::B);
        assert_eq!(wt_rep.maps_in_range, Some(10));

        let white_relic = "Item Class: Relics\nRarity: Normal\nUrn Relic\n--------\nItem Level: 80";
        let wr_rep = evaluate_tablet_or_relic(white_relic, None).unwrap();
        assert_eq!(wr_rep.verdict, TabletVerdict::Craft);
        assert_eq!(wr_rep.tier, TabletTier::B);

        // Corrupted Normal 0-mod cannot be crafted -> falls through to REFORGE 3:1
        let brick_white =
            "Item Class: Tablet\nRarity: Normal\nPrecursor Tablet\n--------\nCorrupted";
        let bw_rep = evaluate_tablet_or_relic(brick_white, None).unwrap();
        assert_eq!(bw_rep.verdict, TabletVerdict::Reforge);

        // R11-06: PoE 2 0.3.1+ singular "1 use remaining" and untagged "X Maps in Range..."
        let untagged_tab = "\
Item Class: Tablet
Rarity: Magic
Delirium Precursor Tablet
--------
Item Level: 80
--------
9 Maps in Range contain a Delirium Mirror
--------
7% increased Quantity of Items found in your Maps";
        let ut_rep = evaluate_tablet_or_relic(untagged_tab, None).unwrap();
        assert_eq!(ut_rep.maps_in_range, Some(9));
        assert_eq!(ut_rep.mods.len(), 1);
        assert_eq!(ut_rep.mods[0].tag, "Item Quantity");

        let one_use_tab = "\
Item Class: Tablet
Rarity: Magic
Breach Precursor Tablet
--------
1 use remaining (implicit)
--------
7% increased Quantity of Items found in your Maps";
        assert_eq!(
            evaluate_tablet_or_relic(one_use_tab, None)
                .unwrap()
                .maps_in_range,
            Some(1)
        );

        // R11-07: Tapestry is 3×1 and Incense is 4×1
        assert_eq!(RelicShape::Tapestry.footprint(), "3×1");
        assert_eq!(RelicShape::Incense.footprint(), "4×1");

        // R11-08: Map Boss Quant checked before global Quant; Runic Monster without "expedition"; Hazard Ground -12
        let boss_runic_haz = "\
Item Class: Tablet
Rarity: Magic
Overseer Precursor Tablet
--------
20% increased Quantity of Items dropped by Map Bosses
25% increased number of Runic Monster Markers in your Maps";
        let br_rep = evaluate_tablet_or_relic(boss_runic_haz, None).unwrap();
        assert!(br_rep.mods.iter().all(|m| m.tag == "Mechanic Juice"));
        assert!(!br_rep.mods.iter().any(|m| m.tag == "Item Quantity"));

        let clean_q = "\
Item Class: Tablet
Rarity: Magic
Precursor Tablet
--------
7% increased Quantity of Items found in your Maps";
        let hazard_q = "\
Item Class: Tablet
Rarity: Magic
Precursor Tablet
--------
7% increased Quantity of Items found in your Maps
Maps in Range have patches of Burning Ground";
        let cq = evaluate_tablet_or_relic(clean_q, None).unwrap();
        let hq = evaluate_tablet_or_relic(hazard_q, None).unwrap();
        assert_eq!(cq.juice_score - hq.juice_score, 12);
        assert!(hq.synergies.iter().any(|s| s.contains("Hazard Ground")));

        // R11-09: Downside relic mods, metadata lines, and multi-line reminder blocks
        let last_flame_full = "\
Item Class: Relics
Rarity: Unique
The Last Flame
Incense Relic
--------
Limited to: 1
Cannot be traded or modified
Split
Sanctified
--------
Maximum Honour is 1
(Honour Resistance reduces Honour lost
when taking Damage in the Trial)
-20% to Honour Resistance
10% reduced Movement Speed
15% less Honour Restored
The Boss drops Temporalis";
        let lf = evaluate_tablet_or_relic(last_flame_full, None).unwrap();
        assert_eq!(lf.tier, TabletTier::S);
        assert_eq!(lf.verdict, TabletVerdict::KeepJuice);
        assert_eq!(lf.mods.len(), 5, "metadata & multi-line reminder must be filtered: {:?}", lf.mods);
        for text_needle in [
            "Maximum Honour is 1",
            "-20% to Honour Resistance",
            "10% reduced Movement Speed",
            "15% less Honour Restored",
        ] {
            let m = lf
                .mods
                .iter()
                .find(|m| m.text == text_needle)
                .expect("expected downside mod present");
            assert_eq!(m.tier, TabletTier::C, "downside mod {text_needle} must be C-tier");
            assert_eq!(m.points, 0, "downside mod {text_needle} must score 0 pts");
        }
    }
}
