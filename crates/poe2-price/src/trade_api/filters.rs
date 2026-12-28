use super::stats_index::{
    TradeStatsIndex, clean_mod_line_cow, extract_mod_filter_value_cleaned,
    is_live_comp_equipment_category, normalize_cleaned_into,
};
use super::stats_map::fast_is_property_line;
use crate::estimator::ItemFeatures;
use poe2_core::affix::is_downside_mod;
use poe2_core::item_text::{first_signed_num as first_signed_number, strip_ascii_suffix_ci};
use poe2_core::text::strip_ascii_prefix_ci;
use poe2_core::types::{ItemHeader, ItemRarity, PriceFilterSpec, PriceQueryOptions};

// One universal selectivity budget across ALL items (campaign & endgame):
// up to 3 top native stats in strict AND hits the 10–60 comp sweet spot on POST #1
// without brittle level-specific filter count or roll-ratio overrides.
const MAX_AUTO_ENABLED: usize = 3;
const MAX_TOTAL_FILTERS: usize = 16;

fn scaled_filter_min(val: f64, ratio: f64) -> f64 {
    if !val.is_finite() || val <= 0.0 {
        return 1.0;
    }
    let raw = val * ratio;
    if (val - val.round()).abs() < 0.01 {
        raw.floor().max(1.0)
    } else {
        ((raw * 10.0).floor() / 10.0).max(0.1)
    }
}

#[inline]
pub(super) fn is_ignored_cleaned_mod(cleaned: &str) -> bool {
    strip_ascii_prefix_ci(cleaned, "bonded:").is_some()
        || strip_ascii_prefix_ci(cleaned, "grants skill:").is_some()
}

#[inline]
fn has_filter_id(list: &[PriceFilterSpec], id: &str) -> bool {
    list.iter().any(|f| f.id == id)
}

#[inline]
fn push_filter(list: &mut Vec<PriceFilterSpec>, spec: PriceFilterSpec) -> bool {
    if list.len() < MAX_TOTAL_FILTERS && !spec.id.is_empty() && !has_filter_id(list, &spec.id) {
        list.push(spec);
        true
    } else {
        false
    }
}

#[inline]
fn to_lowercase_into(src: &str, out: &mut String) {
    out.clear();
    out.reserve(src.len());
    if src.is_ascii() {
        for b in src.bytes() {
            out.push(b.to_ascii_lowercase() as char);
        }
    } else {
        for ch in src.chars() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ExplicitModFlags(u8);

impl ExplicitModFlags {
    const DOWNSIDE: u8 = 1 << 0;
    const PLUS_SKILLS: u8 = 1 << 1;
    const FLAT_LIFE: u8 = 1 << 2;
    const ELE_RES: u8 = 1 << 3;
    const CHAOS_RES: u8 = 1 << 4;
    const ATTR: u8 = 1 << 5;
    const WEAPON_DMG: u8 = 1 << 6;

    #[inline]
    fn from_low(low: &str, is_downside: bool) -> Self {
        let mut bits = 0u8;
        if is_downside {
            bits |= Self::DOWNSIDE;
        } else {
            if low.contains("to level of all") && (low.contains("skill") || low.contains("gem")) {
                bits |= Self::PLUS_SKILLS;
            }
            if low.contains("to maximum life") {
                bits |= Self::FLAT_LIFE;
            }
            if low.contains("resistance") && !low.contains("chaos") && !low.contains("maximum") {
                bits |= Self::ELE_RES;
            }
            if low.contains("chaos resistance") {
                bits |= Self::CHAOS_RES;
            }
            if !low.contains("requirement")
                && (low.contains("to strength")
                    || low.contains("to dexterity")
                    || low.contains("to intelligence")
                    || low.contains("to all attributes"))
            {
                bits |= Self::ATTR;
            }
            if low.contains("increased physical damage")
                || (low.starts_with("adds ") && low.contains("damage"))
            {
                bits |= Self::WEAPON_DMG;
            }
        }
        Self(bits)
    }

    #[inline]
    fn is_downside(self) -> bool {
        (self.0 & Self::DOWNSIDE) != 0
    }
    #[inline]
    fn is_plus_skills(self) -> bool {
        (self.0 & Self::PLUS_SKILLS) != 0
    }
    #[inline]
    fn is_flat_life(self) -> bool {
        (self.0 & Self::FLAT_LIFE) != 0
    }
    #[inline]
    fn is_ele_res(self) -> bool {
        (self.0 & Self::ELE_RES) != 0
    }
    #[inline]
    fn is_chaos_res(self) -> bool {
        (self.0 & Self::CHAOS_RES) != 0
    }
    #[inline]
    fn is_attr(self) -> bool {
        (self.0 & Self::ATTR) != 0
    }
    #[inline]
    fn is_weapon_dmg(self) -> bool {
        (self.0 & Self::WEAPON_DMG) != 0
    }
}

struct ParsedExplicitMod<'a> {
    flags: ExplicitModFlags,
    priority: i32,
    val: Option<f64>,
    stat: Option<(&'a str, &'a str)>,
}

struct ParsedImplicitMod<'a> {
    stat_id: &'a str,
    raw_label: &'a str,
    val: f64,
    is_chase_charm_slots: bool,
}

struct ParsedClipboardMods<'a> {
    explicit_mods: Vec<ParsedExplicitMod<'a>>,
    implicit_mods: Vec<ParsedImplicitMod<'a>>,
    explicit_move_speed: f64,
    explicit_spirit: f64,
}

#[derive(Clone, Copy)]
struct SlotFlags {
    is_jewel: bool,
    is_boots: bool,
    is_gloves: bool,
    is_chest: bool,
    is_helm: bool,
    is_shield_or_focus: bool,
    is_armour_piece: bool,
    is_sceptre: bool,
    is_martial_weapon: bool,
    is_offensive_slot: bool,
}

impl SlotFlags {
    fn from_category(cat: &str) -> Self {
        let is_jewel = cat.starts_with("jewel");
        let is_boots = cat == "armour.boots";
        let is_gloves = cat == "armour.gloves";
        let is_chest = cat == "armour.chest";
        let is_helm = cat == "armour.helmet";
        let is_shield_or_focus = matches!(cat, "armour.shield" | "armour.buckler" | "armour.focus");
        let is_armour_piece = cat.starts_with("armour.") && cat != "armour.quiver";
        let is_sceptre = cat == "weapon.sceptre";
        let is_caster_weapon = matches!(cat, "weapon.wand" | "weapon.staff" | "weapon.sceptre");
        let is_martial_weapon = cat.starts_with("weapon") && !is_caster_weapon;
        let is_offensive_slot = is_martial_weapon
            || matches!(
                cat,
                "weapon.wand"
                    | "weapon.staff"
                    | "weapon.sceptre"
                    | "armour.quiver"
                    | "armour.focus"
            )
            || is_jewel;
        Self {
            is_jewel,
            is_boots,
            is_gloves,
            is_chest,
            is_helm,
            is_shield_or_focus,
            is_armour_piece,
            is_sceptre,
            is_martial_weapon,
            is_offensive_slot,
        }
    }
}

/// Single-pass extraction + pre-parsing of explicit & implicit mod lines:
/// uses a single reusable `low_buf`, `Copy` mod flags, and pre-parsed implicit metadata
/// to avoid redundant lowercasing, per-mod `String` allocations, and duplicate `stats_idx` lookups.
fn parse_clipboard_mods<'a>(
    raw_text: &str,
    hdr: &ItemHeader,
    cat: &str,
    stats_idx: &'a TradeStatsIndex,
    norm_buf: &mut String,
) -> ParsedClipboardMods<'a> {
    let mut clean_buf = String::with_capacity(96);
    let mut low_buf = String::with_capacity(96);
    let mut explicit_mods: Vec<ParsedExplicitMod<'a>> = Vec::with_capacity(8);
    let mut implicit_mods: Vec<ParsedImplicitMod<'a>> = Vec::new();
    let mut explicit_ms_sum = 0.0f64;
    let mut explicit_spirit_sum = 0.0f64;

    let mut seen_first_non_empty = false;
    for sec_str in raw_text.split("--------") {
        let mut sec_has_line = false;
        for raw_l in sec_str.lines() {
            let l = raw_l.trim();
            if l.is_empty() {
                continue;
            }
            if !seen_first_non_empty {
                sec_has_line = true;
                break;
            }
            if l.starts_with('{') || (l.starts_with('(') && l.ends_with(')')) {
                continue;
            }
            if fast_is_property_line(l) || l == hdr.name || l == hdr.base {
                continue;
            }

            // Strip trailing neutral tags in a loop before classifying `(implicit)`, `(rune)`,
            // and `(enchant)` (e.g. `Has 2 Charm Slots (implicit) (unscalable)`).
            let mut tag_view = l;
            loop {
                let trimmed_end = tag_view.trim_end();
                let next = strip_ascii_suffix_ci(trimmed_end, "(unscalable)")
                    .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(augmented)"))
                    .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(unmet)"))
                    .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(scourged)"))
                    .or_else(|| strip_ascii_suffix_ci(trimmed_end, "(mutated)"));
                match next {
                    Some(rest) => tag_view = rest,
                    None => {
                        tag_view = trimmed_end;
                        break;
                    }
                }
            }

            if strip_ascii_suffix_ci(tag_view, "(implicit)").is_some() {
                let cleaned = clean_mod_line_cow(tag_view, &mut clean_buf);
                if !cleaned.is_empty() && !is_ignored_cleaned_mod(cleaned) {
                    to_lowercase_into(cleaned, &mut low_buf);
                    if !is_downside_mod(&low_buf)
                        && let Some(val) = extract_mod_filter_value_cleaned(cleaned, &low_buf)
                        && val.is_finite()
                        && val > 0.0
                    {
                        normalize_cleaned_into(cleaned, norm_buf);
                        if let Some((stat_id, raw_label)) =
                            stats_idx.lookup_implicit_norm_ref(norm_buf)
                        {
                            let is_chase_charm_slots = low_buf.contains("charm slot") && val >= 2.0;
                            implicit_mods.push(ParsedImplicitMod {
                                stat_id,
                                raw_label,
                                val,
                                is_chase_charm_slots,
                            });
                        }
                    }
                }
                continue;
            }
            if strip_ascii_suffix_ci(tag_view, "(rune)").is_some()
                || strip_ascii_suffix_ci(tag_view, "(enchant)").is_some()
            {
                continue;
            }
            let cleaned = clean_mod_line_cow(tag_view, &mut clean_buf);
            if cleaned.is_empty() || is_ignored_cleaned_mod(cleaned) {
                continue;
            }

            to_lowercase_into(cleaned, &mut low_buf);
            let is_downside = is_downside_mod(&low_buf);
            let flags = ExplicitModFlags::from_low(&low_buf, is_downside);
            let priority = if is_downside {
                0
            } else {
                explicit_mod_market_priority(&low_buf)
            };

            let val = if !is_downside {
                extract_mod_filter_value_cleaned(cleaned, &low_buf)
                    .filter(|v| v.is_finite() && *v > 0.0)
            } else {
                None
            };
            // Resolve BOTH numeric AND non-numeric boolean stats (`Upgrades Radius to Large`,
            // `Loads an additional bolt`, `Attacks Chain an additional time`, `Cannot be Frozen`,
            // `Corrupted Blood cannot be inflicted on you`, etc.).
            let stat = if !is_downside {
                normalize_cleaned_into(cleaned, norm_buf);
                stats_idx.lookup_norm_for_category_ref(norm_buf, cat)
            } else {
                None
            };

            // Restrict explicit MS / Spirit anchor totals strictly to unconditional templates
            // (`explicit.stat_2250533757` / `explicit.stat_3981240776`) so conditional mods like
            // "while Sprinting" or "per Socket filled" never over-constrain anchors!
            if let (Some(v), Some((stat_id, _))) = (val, stat) {
                if stat_id == "explicit.stat_2250533757" {
                    explicit_ms_sum += v;
                } else if stat_id == "explicit.stat_3981240776" {
                    explicit_spirit_sum += v;
                }
            } else if is_downside && let Some(v) = first_signed_number(cleaned) {
                normalize_cleaned_into(cleaned, norm_buf);
                if norm_buf == "#% reduced movement speed"
                    || norm_buf == "-#% increased movement speed"
                {
                    explicit_ms_sum -= v.abs();
                } else if norm_buf == "-# to spirit" || norm_buf == "# reduced spirit" {
                    explicit_spirit_sum -= v.abs();
                }
            }

            // Aggregate duplicate `stat_id` values emitted by `Alt+Ctrl+C` hybrid+pure splits
            // (e.g. `60% increased Energy Shield` + `24% increased Energy Shield` -> `84%`).
            if let (Some(v), Some((stat_id, _))) = (val, stat)
                && let Some(existing) = explicit_mods.iter_mut().find(|prev| {
                    !prev.flags.is_downside()
                        && prev.val.is_some()
                        && prev.stat.is_some_and(|(prev_id, _)| prev_id == stat_id)
                })
            {
                if let Some(ref mut prev_v) = existing.val {
                    *prev_v += v;
                }
                continue;
            }

            explicit_mods.push(ParsedExplicitMod {
                flags,
                priority,
                val,
                stat,
            });
        }
        if !seen_first_non_empty && sec_has_line {
            seen_first_non_empty = true;
        }
    }

    ParsedClipboardMods {
        explicit_mods,
        implicit_mods,
        explicit_move_speed: explicit_ms_sum.max(0.0),
        explicit_spirit: explicit_spirit_sum.max(0.0),
    }
}

/// Phase 1: Smart Default Anchors (`enabled: true`, `is_anchor: true`, max 2, or 3 for martial +Skills).
#[allow(clippy::too_many_arguments)]
fn append_anchor_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    is_high_ilvl_normal: bool,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    let mut anchor_count = 0usize;

    // Chase `Has >=2 Charm Slots (implicit)` anchor belongs in Phase 1 so Phase 2 flex stats
    // (Life / Ele Res / Chaos Res / Attrs) can never starve out multi-Divine 2-/3-Charm belts!
    for imp in &parsed.implicit_mods {
        if imp.is_chase_charm_slots && anchor_count < 2 && !has_filter_id(filters, imp.stat_id) {
            let label = if strip_ascii_suffix_ci(imp.raw_label, "(implicit)").is_some() {
                imp.raw_label.to_string()
            } else {
                format!("{} (implicit)", imp.raw_label)
            };
            if push_filter(
                filters,
                PriceFilterSpec {
                    id: imp.stat_id.to_string(),
                    label,
                    item_value: imp.val,
                    min_value: Some(imp.val.floor()),
                    enabled: true,
                    is_anchor: true,
                },
            ) {
                anchor_count += 1;
                *enabled_count += 1;
            }
        }
    }

    // For high-iLvl Normal crafting bases (ilvl >= 75), skip white base-property anchors
    // (`equip.pdps`/`edps`/`es`/`ar`/`ev`/`spirit`) so the crafting base anchors on `type.ilvl`.
    if !is_high_ilvl_normal && slots.is_martial_weapon {
        if features.pdps >= 50.0
            && features.pdps >= features.edps * 0.5
            && anchor_count < 2
            && push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.pdps".to_string(),
                    label: "Physical DPS".to_string(),
                    item_value: features.pdps.round(),
                    min_value: Some((features.pdps * ratio).floor().max(1.0)),
                    enabled: true,
                    is_anchor: true,
                },
            )
        {
            anchor_count += 1;
            *enabled_count += 1;
        }
        if features.edps >= 50.0
            && features.edps >= features.pdps * 0.5
            && anchor_count < 2
            && push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.edps".to_string(),
                    label: "Elemental DPS".to_string(),
                    item_value: features.edps.round(),
                    min_value: Some((features.edps * ratio).floor().max(1.0)),
                    enabled: true,
                    is_anchor: true,
                },
            )
        {
            anchor_count += 1;
            *enabled_count += 1;
        }
    }

    if !is_high_ilvl_normal
        && slots.is_sceptre
        && features.spirit >= 100.0
        && anchor_count < 2
        && push_filter(
            filters,
            PriceFilterSpec {
                id: "equip.spirit".to_string(),
                label: "Spirit".to_string(),
                item_value: features.spirit.round(),
                min_value: Some((features.spirit * ratio).floor().max(1.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        anchor_count += 1;
        *enabled_count += 1;
    }

    if !is_high_ilvl_normal
        && (slots.is_chest || slots.is_helm || slots.is_shield_or_focus)
        && anchor_count < 2
    {
        let es_min = if slots.is_chest { 200.0 } else { 120.0 };
        let ar_ev_min = if slots.is_chest { 400.0 } else { 220.0 };
        // Pick the single strongest defense anchor on armour pieces
        if features.es >= es_min && features.es * 2.0 >= features.armour.max(features.evasion) {
            if push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.es".to_string(),
                    label: "Energy Shield".to_string(),
                    item_value: features.es.round(),
                    min_value: Some((features.es * ratio).floor().max(1.0)),
                    enabled: true,
                    is_anchor: true,
                },
            ) {
                anchor_count += 1;
                *enabled_count += 1;
            }
        } else if features.armour >= ar_ev_min && features.armour >= features.evasion {
            if push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.ar".to_string(),
                    label: "Armour".to_string(),
                    item_value: features.armour.round(),
                    min_value: Some((features.armour * ratio).floor().max(1.0)),
                    enabled: true,
                    is_anchor: true,
                },
            ) {
                anchor_count += 1;
                *enabled_count += 1;
            }
        } else if features.evasion >= ar_ev_min
            && push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.ev".to_string(),
                    label: "Evasion Rating".to_string(),
                    item_value: features.evasion.round(),
                    min_value: Some((features.evasion * ratio).floor().max(1.0)),
                    enabled: true,
                    is_anchor: true,
                },
            )
        {
            anchor_count += 1;
            *enabled_count += 1;
        }
    }

    // High-ES Boots & Gloves (e.g. >= 180 ES endgame bases) also anchor Energy Shield
    if !is_high_ilvl_normal
        && (slots.is_boots || slots.is_gloves)
        && features.es >= 180.0
        && features.es * 2.0 >= features.armour.max(features.evasion)
        && anchor_count < 2
        && push_filter(
            filters,
            PriceFilterSpec {
                id: "equip.es".to_string(),
                label: "Energy Shield".to_string(),
                item_value: features.es.round(),
                min_value: Some((features.es * ratio).floor().max(1.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        anchor_count += 1;
        *enabled_count += 1;
    }

    // Boots Movement Speed anchor uses explicit-only MS (never rune/implicit MS!)
    if slots.is_boots
        && parsed.explicit_move_speed >= 10.0
        && anchor_count < 2
        && let Some((ms_id, _)) =
            stats_idx.lookup_norm_for_category_ref("#% increased movement speed", cat)
        && !has_filter_id(filters, ms_id)
    {
        let min_ms = (parsed.explicit_move_speed * ratio).floor().max(10.0);
        if push_filter(
            filters,
            PriceFilterSpec {
                id: ms_id.to_string(),
                label: "Movement Speed".to_string(),
                item_value: parsed.explicit_move_speed.round(),
                min_value: Some(min_ms),
                enabled: true,
                is_anchor: true,
            },
        ) {
            anchor_count += 1;
            *enabled_count += 1;
        }
    }

    // +Level of all ... Skills anchor on Weapons / Amulets / Gloves / Shields / Focus / Quivers / Helms
    // Allow +Skills even when hybrid phys+ele martial weapons already used both DPS anchors.
    let skill_anchor_cap = if slots.is_martial_weapon { 3 } else { 2 };
    if anchor_count < skill_anchor_cap {
        for m in &parsed.explicit_mods {
            if m.flags.is_plus_skills()
                && let Some(val) = m.val
                && val >= 1.0
                && let Some((stat_id, label)) = m.stat
                && !has_filter_id(filters, stat_id)
            {
                let min_s = if val <= 2.0 {
                    val
                } else {
                    (val * ratio).ceil().clamp(1.0, val)
                };
                if push_filter(
                    filters,
                    PriceFilterSpec {
                        id: stat_id.to_string(),
                        label: label.to_string(),
                        item_value: val,
                        min_value: Some(min_s),
                        enabled: true,
                        is_anchor: true,
                    },
                ) {
                    anchor_count += 1;
                    *enabled_count += 1;
                    if anchor_count >= skill_anchor_cap {
                        break;
                    }
                }
            }
        }
    }

    // Spirit anchor on Body Armour / Amulet uses explicit-only Spirit (never implicit/rune Spirit!).
    // (`equipment_filters.filters.spirit` only exists on Sceptres.)
    if (slots.is_chest || cat == "accessory.amulet")
        && parsed.explicit_spirit >= 20.0
        && anchor_count < 2
        && let Some((sp_id, _)) = stats_idx.lookup_norm_for_category_ref("+# to spirit", cat)
        && !has_filter_id(filters, sp_id)
        && push_filter(
            filters,
            PriceFilterSpec {
                id: sp_id.to_string(),
                label: "+Spirit".to_string(),
                item_value: parsed.explicit_spirit.round(),
                min_value: Some((parsed.explicit_spirit * ratio).floor().max(10.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        *enabled_count += 1;
    }
}

/// Phase 2: High-Signal Enabled Flex Group (`enabled: true`, total enabled <= 3) + Campaign cap.
/// On offensive slots (Weapons, Quivers, Focus, Jewels), defer generic `pseudo_attrs` /
/// `pseudo_ele_res` until AFTER primary offensive explicit mods so Spell/Attack Damage,
/// Cast/Attack Speed, Crit, Gain as Extra, Mana on Kill, and Time-Lost Radius mods are never
/// starved by `+28 Int` or `+26% Fire Res`.
///
/// Returns `is_campaign_gear`.
#[allow(clippy::too_many_arguments)]
fn append_flex_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    cat: &str,
    slots: SlotFlags,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    explicit_mods: &[ParsedExplicitMod<'_>],
    ratio: f64,
) -> bool {
    let mut covered_life = false;
    let mut covered_ele_res = false;
    let mut covered_chaos_res = false;
    let mut covered_attrs = false;

    if !slots.is_offensive_slot
        && *enabled_count < MAX_AUTO_ENABLED
        && features.life >= 30.0
        && let Some(id) = stats_idx.pseudo_life()
        && push_filter(
            filters,
            PriceFilterSpec {
                id: id.to_string(),
                label: "Total Maximum Life".to_string(),
                item_value: features.life.round(),
                min_value: Some((features.life * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_life = true;
        *enabled_count += 1;
    }

    if !slots.is_offensive_slot
        && *enabled_count < MAX_AUTO_ENABLED
        && features.total_ele_res >= 25.0
        && let Some(id) = stats_idx.pseudo_ele_res()
        && push_filter(
            filters,
            PriceFilterSpec {
                id: id.to_string(),
                label: "Total Elemental Resistance".to_string(),
                item_value: features.total_ele_res.round(),
                min_value: Some((features.total_ele_res * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_ele_res = true;
        *enabled_count += 1;
    }

    if !slots.is_offensive_slot
        && *enabled_count < MAX_AUTO_ENABLED
        && features.chaos_res >= 12.0
        && let Some(id) = stats_idx.pseudo_chaos_res()
        && push_filter(
            filters,
            PriceFilterSpec {
                id: id.to_string(),
                label: "Total Chaos Resistance".to_string(),
                item_value: features.chaos_res.round(),
                min_value: Some((features.chaos_res * ratio).floor().max(8.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_chaos_res = true;
        *enabled_count += 1;
    }

    if !slots.is_offensive_slot
        && *enabled_count < MAX_AUTO_ENABLED
        && features.total_attrs >= 25.0
        && let Some(id) = stats_idx.pseudo_attrs()
        && push_filter(
            filters,
            PriceFilterSpec {
                id: id.to_string(),
                label: "Total Attributes".to_string(),
                item_value: features.total_attrs.round(),
                min_value: Some((features.total_attrs * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_attrs = true;
        *enabled_count += 1;
    }

    // Score remaining high-priority explicit mods (including non-numeric boolean chase mods!)
    // into a fixed stack top-3 array to fill up to `MAX_AUTO_ENABLED` with zero heap allocs.
    if *enabled_count < MAX_AUTO_ENABLED {
        let has_weapon_dps_anchor = slots.is_martial_weapon
            && (has_filter_id(filters, "equip.pdps") || has_filter_id(filters, "equip.edps"));
        let mut top: [(i32, &str, &str, Option<f64>); MAX_AUTO_ENABLED] =
            [(0, "", "", None); MAX_AUTO_ENABLED];
        let mut top_len = 0usize;

        for m in explicit_mods {
            if m.flags.is_downside() {
                continue;
            }
            if (covered_life || slots.is_offensive_slot) && m.flags.is_flat_life() {
                continue;
            }
            if (covered_ele_res || slots.is_offensive_slot) && m.flags.is_ele_res() {
                continue;
            }
            if (covered_chaos_res || slots.is_offensive_slot) && m.flags.is_chaos_res() {
                continue;
            }
            if covered_attrs && m.flags.is_attr() {
                continue;
            }
            // Skip local weapon damage mods already anchored via equip.pdps / equip.edps
            if has_weapon_dps_anchor && m.flags.is_weapon_dmg() {
                continue;
            }

            let Some((stat_id, label)) = m.stat else {
                continue;
            };
            if has_filter_id(filters, stat_id) {
                continue;
            }

            let score = m.priority;
            if score >= 50 {
                if top[..top_len].iter().any(|(_, id, _, _)| *id == stat_id) {
                    continue;
                }
                let mut pos = top_len;
                while pos > 0 && score > top[pos - 1].0 {
                    pos -= 1;
                }
                if pos < MAX_AUTO_ENABLED {
                    let end = top_len.min(MAX_AUTO_ENABLED - 1);
                    for i in (pos..end).rev() {
                        top[i + 1] = top[i];
                    }
                    top[pos] = (score, stat_id, label, m.val);
                    if top_len < MAX_AUTO_ENABLED {
                        top_len += 1;
                    }
                }
            }
        }

        for &(_score, stat_id, label, val_opt) in &top[..top_len] {
            if *enabled_count >= MAX_AUTO_ENABLED {
                break;
            }
            if has_filter_id(filters, stat_id) {
                continue;
            }
            let (item_value, min_value) = match val_opt {
                Some(v) => (v, Some(scaled_filter_min(v, ratio))),
                None => (0.0, None),
            };
            if push_filter(
                filters,
                PriceFilterSpec {
                    id: stat_id.to_string(),
                    label: label.to_string(),
                    item_value,
                    min_value,
                    enabled: true,
                    is_anchor: false,
                },
            ) {
                *enabled_count += 1;
            }
        }
    }

    // For offensive slots that still have spare slots after scoring primary damage/speed/crit
    // mods, allow high-value Life / Ele Res / Chaos Res / Attrs pseudos to fill remaining slots.
    if slots.is_offensive_slot && *enabled_count < MAX_AUTO_ENABLED {
        for (val, thresh, floor_min, id_opt, label) in [
            (
                features.life,
                30.0,
                15.0,
                stats_idx.pseudo_life(),
                "Total Maximum Life",
            ),
            (
                features.total_ele_res,
                25.0,
                15.0,
                stats_idx.pseudo_ele_res(),
                "Total Elemental Resistance",
            ),
            (
                features.chaos_res,
                12.0,
                8.0,
                stats_idx.pseudo_chaos_res(),
                "Total Chaos Resistance",
            ),
            (
                features.total_attrs,
                25.0,
                15.0,
                stats_idx.pseudo_attrs(),
                "Total Attributes",
            ),
        ] {
            if *enabled_count >= MAX_AUTO_ENABLED {
                break;
            }
            if val >= thresh
                && let Some(id) = id_opt
                && !has_filter_id(filters, id)
                && push_filter(
                    filters,
                    PriceFilterSpec {
                        id: id.to_string(),
                        label: label.to_string(),
                        item_value: val.round(),
                        min_value: Some((val * ratio).floor().max(floor_min)),
                        enabled: true,
                        is_anchor: false,
                    },
                )
            {
                *enabled_count += 1;
            }
        }
    }

    // Natural Campaign vs. Endgame Equipability Cap (`req_filters.filters.lvl.max`):
    // Separates campaign gear from Lv 65+ endgame mapping dump tabs using the item's true
    // progression tier `max(req_lvl, ilvl)` with a generous campaign window (`(tier + 15).clamp(40, 62)`)
    // so Lv 17–32 campaign drops are NEVER trapped inside tiny 1–2 Div twink micro-brackets,
    // while Lv 65–82 endgame gear stays completely excluded.
    let tier_lvl = features.req_lvl.max(features.ilvl);
    let is_campaign_gear = !slots.is_jewel
        && is_live_comp_equipment_category(cat)
        && tier_lvl >= 1
        && features.req_lvl < 60
        && features.ilvl < 65;
    if is_campaign_gear && !has_filter_id(filters, "req.lvl_max") {
        let cap = (tier_lvl + 15).clamp(40, 62) as f64;
        let display_lvl = if features.req_lvl > 0 {
            features.req_lvl
        } else {
            tier_lvl
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: "req.lvl_max".to_string(),
                label: "Max Req. Level".to_string(),
                item_value: display_lvl as f64,
                min_value: Some(cap),
                enabled: true,
                is_anchor: true,
            },
        );
    }

    is_campaign_gear
}

/// Phase 3: ALL Remaining Equipment Stats & Selectable Modifiers (`enabled: false`),
/// ordered cleanly: enabled anchors/mods first, then unchecked equipment stats,
/// then unchecked explicit/implicit/pseudo modifiers (capped at 16 total).
#[allow(clippy::too_many_arguments)]
fn append_remaining_filters(
    filters: &mut Vec<PriceFilterSpec>,
    enabled_count: &mut usize,
    hdr: &ItemHeader,
    cat: &str,
    slots: SlotFlags,
    is_campaign_gear: bool,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    parsed: &ParsedClipboardMods<'_>,
    ratio: f64,
) {
    if slots.is_martial_weapon {
        if features.pdps > 0.0 && !has_filter_id(filters, "equip.pdps") {
            let v = features.pdps.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.pdps".to_string(),
                    label: "Physical DPS".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
        if features.edps > 0.0 && !has_filter_id(filters, "equip.edps") {
            let v = features.edps.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.edps".to_string(),
                    label: "Elemental DPS".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
    }

    if slots.is_sceptre && features.spirit > 0.0 && !has_filter_id(filters, "equip.spirit") {
        let v = features.spirit.round();
        push_filter(
            filters,
            PriceFilterSpec {
                id: "equip.spirit".to_string(),
                label: "Spirit".to_string(),
                item_value: v,
                min_value: Some(scaled_filter_min(v, ratio)),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    if slots.is_armour_piece {
        if features.armour > 0.0 && !has_filter_id(filters, "equip.ar") {
            let v = features.armour.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.ar".to_string(),
                    label: "Armour".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
        if features.evasion > 0.0 && !has_filter_id(filters, "equip.ev") {
            let v = features.evasion.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.ev".to_string(),
                    label: "Evasion Rating".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
        if features.es > 0.0 && !has_filter_id(filters, "equip.es") {
            let v = features.es.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.es".to_string(),
                    label: "Energy Shield".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
        if features.block > 0.0 && !has_filter_id(filters, "equip.block") {
            let v = features.block.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: "equip.block".to_string(),
                    label: "Block Chance".to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
    }

    if !slots.is_jewel
        && !is_campaign_gear
        && features.req_lvl > 0
        && !has_filter_id(filters, "req.lvl_max")
    {
        push_filter(
            filters,
            PriceFilterSpec {
                id: "req.lvl_max".to_string(),
                label: "Max Req. Level".to_string(),
                item_value: features.req_lvl as f64,
                min_value: Some(features.req_lvl as f64),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    if features.ilvl >= 1 && !has_filter_id(filters, "type.ilvl") {
        let v = features.ilvl as f64;
        // Exiled Exchange 2–style useful iLvl breakpoint floor:
        // keep exact endgame crafting breakpoints (82, or 81 on Wands/Staves) instead of scaling
        // iLv 82 down to 61 via `min_roll_ratio`.
        let max_useful_ilvl = if matches!(cat, "weapon.wand" | "weapon.staff") {
            81
        } else {
            82
        };
        let smart_min_ilvl = if features.ilvl >= max_useful_ilvl {
            max_useful_ilvl as f64
        } else if features.ilvl >= 80 {
            80.0
        } else {
            (features.ilvl - 2).max(1) as f64
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: "type.ilvl".to_string(),
                label: "Item Level".to_string(),
                item_value: v,
                min_value: Some(smart_min_ilvl),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining parseable explicit modifiers on the item (in tooltip order, including boolean mods)
    for m in &parsed.explicit_mods {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if m.flags.is_downside() {
            continue;
        }
        let Some((stat_id, label)) = m.stat else {
            continue;
        };
        if has_filter_id(filters, stat_id) {
            continue;
        }
        let (item_value, min_value) = match m.val {
            Some(val) => (val, Some(scaled_filter_min(val, ratio))),
            None => (0.0, None),
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: stat_id.to_string(),
                label: label.to_string(),
                item_value,
                min_value,
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining parseable implicit modifiers on the item (strictly via `implicit.*` stat IDs)
    for imp in &parsed.implicit_mods {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if has_filter_id(filters, imp.stat_id) {
            continue;
        }
        let label = if strip_ascii_suffix_ci(imp.raw_label, "(implicit)").is_some() {
            imp.raw_label.to_string()
        } else {
            format!("{} (implicit)", imp.raw_label)
        };
        let min_v = if imp.is_chase_charm_slots {
            imp.val.floor()
        } else {
            scaled_filter_min(imp.val, ratio)
        };
        push_filter(
            filters,
            PriceFilterSpec {
                id: imp.stat_id.to_string(),
                label,
                item_value: imp.val,
                min_value: Some(min_v),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining pseudo totals present on the item (unchecked) so the user can toggle e.g.
    // Total Ele Res / Total Life / Chaos Res / Total Attrs even below auto-enable thresholds.
    for (val, id_opt, label) in [
        (features.life, stats_idx.pseudo_life(), "Total Maximum Life"),
        (
            features.total_ele_res,
            stats_idx.pseudo_ele_res(),
            "Total Elemental Resistance",
        ),
        (
            features.chaos_res,
            stats_idx.pseudo_chaos_res(),
            "Total Chaos Resistance",
        ),
        (
            features.total_attrs,
            stats_idx.pseudo_attrs(),
            "Total Attributes",
        ),
    ] {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if val > 0.0
            && let Some(id) = id_opt
            && !has_filter_id(filters, id)
        {
            let v = val.round();
            push_filter(
                filters,
                PriceFilterSpec {
                    id: id.to_string(),
                    label: label.to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
    }

    // For high-iLv Normal crafting bases (ilvl >= 75), unconditionally auto-enable `type.ilvl`
    // as an anchor so white crafting bases always price by their iLvl crafting breakpoint.
    let is_normal_base = hdr.rarity == ItemRarity::Normal;
    if is_normal_base
        && features.ilvl >= 75
        && let Some(pos) = filters.iter().position(|f| f.id == "type.ilvl")
    {
        if !filters[pos].enabled {
            filters[pos].enabled = true;
            *enabled_count += 1;
        }
        filters[pos].is_anchor = true;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }

    // If a leveling/niche rare had no endgame anchor or high-signal mod (`enabled_count == 0`),
    // promote the single first real equipment/explicit/implicit/pseudo stat — NEVER metadata
    // (`type.ilvl`, `misc.ilvl`, `req.lvl_max`) so Normal crafting bases & low-mod endgame rares
    // never turn into Lv 12 wildcard searches!
    if *enabled_count == 0
        && let Some(pos) = filters
            .iter()
            .position(|f| !matches!(f.id.as_str(), "type.ilvl" | "misc.ilvl" | "req.lvl_max"))
    {
        filters[pos].enabled = true;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }
}

/// Builds smart, non-over-restricted default Trade2 filters for an item:
/// - Top 2–3 highest-signal anchors & flex mods pre-checked (`enabled: true`) for fast,
///   accurate 1-click pricing without over-constraining leveling or niche rares.
/// - ALL remaining relevant equipment stats (`equip.*`, `type.ilvl`) and parseable item
///   modifiers (explicit, implicit, pseudos) appended below with `enabled: false` (up to 16
///   total filters) so the user can toggle/adjust any stat on the item in the HUD.
pub fn build_default_filters(
    raw_text: &str,
    hdr: &ItemHeader,
    features: &ItemFeatures,
    stats_idx: &TradeStatsIndex,
    opts: &PriceQueryOptions,
) -> Vec<PriceFilterSpec> {
    // Unique / foil Relic items search directly by name + base type unless custom filters are provided.
    if hdr.rarity.is_unique_like() {
        return Vec::new();
    }

    let ratio = if opts.min_roll_ratio.is_finite() {
        opts.min_roll_ratio.clamp(0.30, 1.0)
    } else {
        0.85
    };
    let mut filters: Vec<PriceFilterSpec> = Vec::with_capacity(8);
    let mut enabled_count = 0usize;

    let cat = features.category.as_str();
    let slots = SlotFlags::from_category(cat);
    let mut norm_buf = String::with_capacity(96);
    let parsed = parse_clipboard_mods(raw_text, hdr, cat, stats_idx, &mut norm_buf);

    let is_high_ilvl_normal = hdr.rarity == ItemRarity::Normal && features.ilvl >= 75;
    append_anchor_filters(
        &mut filters,
        &mut enabled_count,
        cat,
        slots,
        is_high_ilvl_normal,
        features,
        stats_idx,
        &parsed,
        ratio,
    );
    let is_campaign_gear = append_flex_filters(
        &mut filters,
        &mut enabled_count,
        cat,
        slots,
        features,
        stats_idx,
        &parsed.explicit_mods,
        ratio,
    );
    append_remaining_filters(
        &mut filters,
        &mut enabled_count,
        hdr,
        cat,
        slots,
        is_campaign_gear,
        features,
        stats_idx,
        &parsed,
        ratio,
    );

    filters
}

fn explicit_mod_market_priority(low: &str) -> i32 {
    if low.contains("to level of all") {
        98
    } else if low.contains("movement speed") {
        95
    } else if low.contains("to spirit") {
        92
    } else if low.contains("charm slot")
        || low.contains("upgrades radius")
        || low.contains("loads an additional bolt")
        || low.contains("chain an additional")
        || low.contains("fire an additional projectile")
    {
        88
    } else if low.contains("attack speed")
        || low.contains("cast speed")
        || low.contains("effect of small passive")
    {
        86
    } else if low.contains("critical hit chance")
        || low.contains("critical strike chance")
        || low.contains("critical damage bonus")
        || low.contains("increased maximum energy shield")
        || low.contains("increased maximum life")
    {
        84
    } else if low.contains("mana on kill")
        || low.contains("cannot be frozen")
        || low.contains("corrupted blood cannot")
    {
        82
    } else if low.contains("rarity of items found") {
        80
    } else if low.contains("spell damage")
        || low.contains("elemental damage with attacks")
        || low.contains("additional arrow")
    {
        78
    } else if low.starts_with("adds ") && low.contains("damage to attacks") {
        76
    } else if low.contains("to maximum life") || low.contains("resistance") {
        70
    } else if low.contains("bow damage")
        || low.contains("projectile speed")
        || low.contains("minion")
        || low.contains("area of effect")
    {
        68
    } else if low.contains("to maximum mana") {
        66
    } else if low.contains("to maximum energy shield") || low.contains("increased energy shield") {
        64
    } else if low.contains("block") {
        62
    } else if low.contains("leech") || (low.contains("gain") && low.contains("as extra")) {
        60
    } else {
        35
    }
}
