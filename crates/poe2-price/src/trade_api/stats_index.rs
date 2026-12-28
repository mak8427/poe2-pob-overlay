use super::stats_map::{TradeStatsBuilder, TradeStatsTables, write_unsigned_norm_into};
use super::{STATS_CACHE_TTL_SECS, TradeApiError};
use crate::estimator::ItemFeatures;
use poe2_core::config::cache_dir;
use poe2_core::item_text::{
    clean_mod_line, first_signed_num as first_signed_number, strip_ascii_suffix_ci,
    strip_bracket_markup, strip_bracket_markup_into,
};
use poe2_core::text::{contains_ascii_ci, strip_ascii_prefix_ci};
use poe2_core::types::ItemHeader;
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

struct CowStrVisitor;

impl<'de> serde::de::Visitor<'de> for CowStrVisitor {
    type Value = Cow<'de, str>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a string")
    }

    fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
        Ok(Cow::Borrowed(v))
    }

    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
        Ok(Cow::Owned(v.to_owned()))
    }

    fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
        Ok(Cow::Owned(v))
    }
}

fn de_opt_cow_str<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Cow<'de, str>>, D::Error> {
    struct OptCowVisitor;

    impl<'de> serde::de::Visitor<'de> for OptCowVisitor {
        type Value = Option<Cow<'de, str>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional string")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_str(CowStrVisitor).map(Some)
        }

        fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }

        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v)))
        }
    }

    deserializer.deserialize_option(OptCowVisitor)
}

fn de_has_non_null_option<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<bool, D::Error> {
    let opt: Option<serde::de::IgnoredAny> = Option::deserialize(deserializer)?;
    Ok(opt.is_some())
}

#[derive(Deserialize)]
struct RawStatsPayload<'a> {
    #[serde(borrow, default)]
    result: Vec<RawStatsGroup<'a>>,
}

#[derive(Deserialize)]
struct RawStatsGroup<'a> {
    #[serde(borrow, default, deserialize_with = "de_opt_cow_str")]
    id: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    entries: Vec<RawStatsEntry<'a>>,
}

#[derive(Deserialize)]
struct RawStatsEntry<'a> {
    #[serde(borrow, default, deserialize_with = "de_opt_cow_str")]
    id: Option<Cow<'a, str>>,
    #[serde(borrow, default, deserialize_with = "de_opt_cow_str")]
    text: Option<Cow<'a, str>>,
    #[serde(
        default,
        rename = "option",
        deserialize_with = "de_has_non_null_option"
    )]
    has_option: bool,
}

/// Indexed lookup table built from GGG's `/api/trade2/data/stats` payload.
/// Internal tables are stored in a compact contiguous arena behind `Arc` so cloning on every
/// `Ctrl+C` is O(1) (~100 ns, zero table copies).
#[derive(Debug, Clone)]
pub struct TradeStatsIndex {
    tables: Arc<TradeStatsTables>,
    pub pseudo_life: Option<String>,
    pub pseudo_ele_res: Option<String>,
    pub pseudo_chaos_res: Option<String>,
    pub pseudo_attrs: Option<String>,
    pub loaded_from_api: bool,
}

impl Default for TradeStatsIndex {
    fn default() -> Self {
        Self::builtin_fallback()
    }
}

const BUILTIN_EXPLICIT_STATS: &[(&str, &str)] = &[
    ("explicit.stat_2250533757", "#% increased Movement Speed"),
    ("explicit.stat_3299347043", "+# to maximum Life"),
    ("explicit.stat_1050105434", "+# to maximum Mana"),
    ("explicit.stat_3981240776", "+# to Spirit"),
    (
        "explicit.stat_2901986750",
        "+#% to all Elemental Resistances",
    ),
    ("explicit.stat_3372524247", "+#% to Fire Resistance"),
    ("explicit.stat_4220027924", "+#% to Cold Resistance"),
    ("explicit.stat_1671376347", "+#% to Lightning Resistance"),
    ("explicit.stat_2923486259", "+#% to Chaos Resistance"),
    ("explicit.stat_4080418644", "+# to Strength"),
    ("explicit.stat_3261801346", "+# to Dexterity"),
    ("explicit.stat_328541901", "+# to Intelligence"),
    ("explicit.stat_1379411836", "+# to all Attributes"),
    (
        "explicit.stat_3917489142",
        "#% increased Rarity of Items found",
    ),
    ("explicit.stat_681332047", "#% increased Attack Speed"),
    ("explicit.stat_2891184298", "#% increased Cast Speed"),
    (
        "explicit.stat_587431675",
        "#% increased Critical Hit Chance",
    ),
    (
        "explicit.stat_3556824919",
        "#% increased Critical Damage Bonus",
    ),
    ("explicit.stat_124131830", "+# to Level of all Spell Skills"),
    ("explicit.stat_9187492", "+# to Level of all Melee Skills"),
    (
        "explicit.stat_1202301673",
        "+# to Level of all Projectile Skills",
    ),
    (
        "explicit.stat_2162097452",
        "+# to Level of all Minion Skills",
    ),
    (
        "explicit.stat_591105508",
        "+# to Level of all Fire Spell Skills",
    ),
    (
        "explicit.stat_2254480358",
        "+# to Level of all Cold Spell Skills",
    ),
    (
        "explicit.stat_1545858329",
        "+# to Level of all Lightning Spell Skills",
    ),
    (
        "explicit.stat_4226189338",
        "+# to Level of all Chaos Spell Skills",
    ),
    (
        "explicit.stat_1600707273",
        "+# to Level of all Physical Spell Skills",
    ),
    ("explicit.stat_2974417149", "#% increased Spell Damage"),
    ("explicit.stat_1509134228", "#% increased Physical Damage"),
    (
        "explicit.stat_387439868",
        "#% increased Elemental Damage with Attacks",
    ),
    ("explicit.stat_809229260", "+# to Armour"),
    ("explicit.stat_2866361420", "#% increased Armour"),
    ("explicit.stat_2144192055", "+# to Evasion Rating"),
    ("explicit.stat_2106365538", "#% increased Evasion Rating"),
    ("explicit.stat_3489782002", "+# to maximum Energy Shield"),
    ("explicit.stat_4015621042", "#% increased Energy Shield"),
    ("explicit.stat_915769802", "+# to Stun Threshold"),
    ("explicit.stat_4147897060", "#% increased Block chance"),
    ("explicit.stat_1702195217", "+#% to Block chance"),
    ("explicit.stat_803737631", "+# to Accuracy Rating"),
    ("explicit.stat_2582079000", "Has # Charm Slot"),
    (
        "explicit.stat_1030153674",
        "Recover #% of maximum Mana on Kill",
    ),
    ("explicit.stat_3984865854", "#% increased Spirit"),
];

const BUILTIN_LOCAL_EXPLICIT_STATS: &[(&str, &str)] = &[
    ("explicit.stat_3484657501", "+# to Armour (Local)"),
    ("explicit.stat_1062208444", "#% increased Armour (Local)"),
    ("explicit.stat_53045048", "+# to Evasion Rating (Local)"),
    (
        "explicit.stat_124859000",
        "#% increased Evasion Rating (Local)",
    ),
    (
        "explicit.stat_4052037485",
        "+# to maximum Energy Shield (Local)",
    ),
    (
        "explicit.stat_2481353198",
        "#% increased Block chance (Local)",
    ),
    (
        "explicit.stat_210067635",
        "#% increased Attack Speed (Local)",
    ),
    ("explicit.stat_691932474", "+# to Accuracy Rating (Local)"),
];

const BUILTIN_JEWEL_EXPLICIT_STATS: &[(&str, &str)] = &[(
    "explicit.stat_1604736568",
    "Recover #% of maximum Mana on Kill (Jewel)",
)];

pub(super) fn strip_local_suffix(s: &str) -> Option<&str> {
    strip_ascii_suffix_ci(s.trim_end(), "(local)").map(str::trim_end)
}

pub(super) fn strip_jewel_suffix(s: &str) -> Option<&str> {
    strip_ascii_suffix_ci(s.trim_end(), "(jewel)").map(str::trim_end)
}

/// Returns `true` for Trade2 equipment categories supported by live comp valuation.
pub(super) fn is_live_comp_equipment_category(category: &str) -> bool {
    category.starts_with("armour.")
        || category.starts_with("weapon.")
        || category.starts_with("accessory.")
        || category == "jewel"
        || category == "flask"
        || category.starts_with("flask.")
}

/// Guards live GGG Trade2 comp searches so carved Skill Gems, Djinn Baryas, Inscribed Ultimatums,
/// Sanctum Relics, or unmapped non-equipment items missing from `poe.ninja` NEVER fall through
/// into a server-wide nameless wildcard search.
pub(crate) fn validate_live_trade_target(
    hdr: &ItemHeader,
    features: &ItemFeatures,
) -> Result<(), TradeApiError> {
    if hdr.rarity.is_unique_like() {
        if hdr.name.trim().is_empty() && features.base_type.trim().is_empty() {
            return Err(TradeApiError::MissingTargetIdentity);
        }
        return Ok(());
    }
    if is_live_comp_equipment_category(&features.category) && hdr.rarity.is_craftable() {
        return Ok(());
    }
    let label = if !hdr.item_class.trim().is_empty() {
        hdr.item_class.trim()
    } else if !hdr.name.trim().is_empty() {
        hdr.name.trim()
    } else {
        "this item"
    };
    Err(TradeApiError::UnsupportedTarget {
        label: label.to_string(),
    })
}

fn should_prefer_local_explicit(norm: &str, category: &str) -> bool {
    let cat = category.trim();
    if strip_ascii_prefix_ci(cat, "armour.").is_some() && !cat.eq_ignore_ascii_case("armour.quiver")
    {
        norm.contains("armour")
            || norm.contains("evasion")
            || norm.contains("energy shield")
            || norm.contains("block")
    } else if strip_ascii_prefix_ci(cat, "weapon.").is_some() || cat.eq_ignore_ascii_case("weapon")
    {
        norm.contains("attack speed") || norm.contains("accuracy")
    } else {
        false
    }
}

fn fill_missing_builtin_stats(builder: &mut TradeStatsBuilder) {
    for &(id, text) in BUILTIN_EXPLICIT_STATS {
        strip_bracket_markup_into(text, &mut builder.disp_buf);
        normalize_mod_template_into(
            &builder.disp_buf,
            &mut builder.clean_buf,
            &mut builder.norm_buf,
        );
        if builder.norm_buf.is_empty() {
            continue;
        }
        write_unsigned_norm_into(&builder.norm_buf, &mut builder.uns_buf);
        if builder
            .by_norm
            .get(&builder.key_arena, &builder.norm_buf)
            .is_none()
            && builder
                .by_unsigned
                .get(&builder.key_arena, &builder.uns_buf)
                .is_none()
        {
            builder.insert_entry(id, text, false);
        }
    }
    for &(id, text) in BUILTIN_LOCAL_EXPLICIT_STATS {
        strip_bracket_markup_into(text, &mut builder.disp_buf);
        if let Some(base_len) = strip_local_suffix(&builder.disp_buf).map(str::len) {
            normalize_mod_template_into(
                &builder.disp_buf[..base_len],
                &mut builder.clean_buf,
                &mut builder.norm_buf,
            );
            if builder.norm_buf.is_empty() {
                continue;
            }
            write_unsigned_norm_into(&builder.norm_buf, &mut builder.uns_buf);
            if builder
                .local_norm
                .get(&builder.key_arena, &builder.norm_buf)
                .is_none()
                && builder
                    .local_unsigned
                    .get(&builder.key_arena, &builder.uns_buf)
                    .is_none()
            {
                builder.insert_local_explicit_entry(id, text);
            }
        }
    }
    for &(id, text) in BUILTIN_JEWEL_EXPLICIT_STATS {
        strip_bracket_markup_into(text, &mut builder.disp_buf);
        if let Some(base_len) = strip_jewel_suffix(&builder.disp_buf).map(str::len) {
            normalize_mod_template_into(
                &builder.disp_buf[..base_len],
                &mut builder.clean_buf,
                &mut builder.norm_buf,
            );
            if builder.norm_buf.is_empty() {
                continue;
            }
            write_unsigned_norm_into(&builder.norm_buf, &mut builder.uns_buf);
            if builder
                .jewel_norm
                .get(&builder.key_arena, &builder.norm_buf)
                .is_none()
                && builder
                    .jewel_unsigned
                    .get(&builder.key_arena, &builder.uns_buf)
                    .is_none()
            {
                builder.insert_jewel_explicit_entry(id, text);
            }
        }
    }
}

fn update_pseudo_from_entry(
    id: &str,
    raw_text: &str,
    disp_buf: &mut String,
    pseudo_life: &mut Option<String>,
    pseudo_ele_res: &mut Option<String>,
    pseudo_chaos_res: &mut Option<String>,
    pseudo_attrs: &mut Option<String>,
) {
    strip_bracket_markup_into(raw_text, disp_buf);
    if id == "pseudo.pseudo_total_life" {
        *pseudo_life = Some(id.to_string());
    } else if pseudo_life.as_deref() != Some("pseudo.pseudo_total_life")
        && (contains_ascii_ci(disp_buf, "total maximum life")
            || contains_ascii_ci(disp_buf, "total to maximum life"))
    {
        pseudo_life.get_or_insert_with(|| id.to_string());
    } else if id == "pseudo.pseudo_total_elemental_resistance" {
        *pseudo_ele_res = Some(id.to_string());
    } else if pseudo_ele_res.as_deref() != Some("pseudo.pseudo_total_elemental_resistance")
        && contains_ascii_ci(disp_buf, "total elemental resistance")
    {
        pseudo_ele_res.get_or_insert_with(|| id.to_string());
    } else if id == "pseudo.pseudo_total_chaos_resistance" {
        *pseudo_chaos_res = Some(id.to_string());
    } else if pseudo_chaos_res.as_deref() != Some("pseudo.pseudo_total_chaos_resistance")
        && (contains_ascii_ci(disp_buf, "total chaos resistance")
            || contains_ascii_ci(disp_buf, "total to chaos resistance"))
    {
        pseudo_chaos_res.get_or_insert_with(|| id.to_string());
    } else if id == "pseudo.pseudo_total_attributes" {
        *pseudo_attrs = Some(id.to_string());
    } else if pseudo_attrs.as_deref() != Some("pseudo.pseudo_total_attributes")
        && (contains_ascii_ci(disp_buf, "total attributes")
            || contains_ascii_ci(disp_buf, "total to attributes")
            || contains_ascii_ci(disp_buf, "total to all attributes"))
    {
        pseudo_attrs.get_or_insert_with(|| id.to_string());
    }
}

struct BuiltTradeStats {
    builder: TradeStatsBuilder,
    pseudo_life: Option<String>,
    pseudo_ele_res: Option<String>,
    pseudo_chaos_res: Option<String>,
    pseudo_attrs: Option<String>,
}

impl TradeStatsIndex {
    /// Built-in PoE 2 stat IDs so filter construction & offline tests always work cleanly even
    /// before `/api/trade2/data/stats` has been downloaded.
    pub fn builtin_fallback() -> Self {
        static BUILTIN: OnceLock<TradeStatsIndex> = OnceLock::new();
        BUILTIN
            .get_or_init(|| {
                let mut builder = TradeStatsBuilder::new(
                    BUILTIN_EXPLICIT_STATS.len()
                        + BUILTIN_LOCAL_EXPLICIT_STATS.len()
                        + BUILTIN_JEWEL_EXPLICIT_STATS.len(),
                );
                for &(id, text) in BUILTIN_EXPLICIT_STATS {
                    builder.insert_entry(id, text, false);
                }
                for &(id, text) in BUILTIN_LOCAL_EXPLICIT_STATS {
                    builder.insert_local_explicit_entry(id, text);
                }
                for &(id, text) in BUILTIN_JEWEL_EXPLICIT_STATS {
                    builder.insert_jewel_explicit_entry(id, text);
                }
                Self {
                    tables: builder.finish(),
                    pseudo_life: Some("pseudo.pseudo_total_life".to_string()),
                    pseudo_ele_res: Some("pseudo.pseudo_total_elemental_resistance".to_string()),
                    pseudo_chaos_res: Some("pseudo.pseudo_total_chaos_resistance".to_string()),
                    pseudo_attrs: Some("pseudo.pseudo_total_attributes".to_string()),
                    loaded_from_api: false,
                }
            })
            .clone()
    }

    /// Parses GGG's `/api/trade2/data/stats` JSON string directly via zero-copy borrowed serde
    /// structs (uses `serde_json`'s fastest `StrRead` path and avoids an ~8 MB `Value` DOM).
    pub fn from_stats_str(raw: &str) -> Option<Self> {
        let built = Self::build_from_stats_str(raw)?;
        Some(Self {
            tables: built.builder.finish(),
            pseudo_life: built.pseudo_life,
            pseudo_ele_res: built.pseudo_ele_res,
            pseudo_chaos_res: built.pseudo_chaos_res,
            pseudo_attrs: built.pseudo_attrs,
            loaded_from_api: true,
        })
    }

    fn build_from_stats_str(raw: &str) -> Option<BuiltTradeStats> {
        let payload: RawStatsPayload<'_> = serde_json::from_str(raw).ok()?;
        if payload.result.is_empty() {
            return None;
        }

        let total_entries: usize = payload.result.iter().map(|g| g.entries.len()).sum();
        let mut builder = TradeStatsBuilder::new(total_entries);
        let mut pseudo_life = None;
        let mut pseudo_ele_res = None;
        let mut pseudo_chaos_res = None;
        let mut pseudo_attrs = None;

        // First pass: non-explicit, non-pseudo groups as lower priority
        for group in &payload.result {
            let gid = group.id.as_deref().unwrap_or("");
            if gid == "explicit" || gid == "pseudo" {
                continue;
            }
            let is_implicit = gid == "implicit";
            for entry in &group.entries {
                if entry.has_option {
                    continue;
                }
                if let (Some(id), Some(text)) = (entry.id.as_deref(), entry.text.as_deref()) {
                    builder.insert_entry_and_maybe_implicit(id, text, is_implicit);
                }
            }
        }

        // Second pass: explicit group overwrites non-explicit only + populates `(Local)` explicit map
        for group in &payload.result {
            if group.id.as_deref().unwrap_or("") != "explicit" {
                continue;
            }
            for entry in &group.entries {
                if entry.has_option {
                    continue;
                }
                if let (Some(id), Some(text)) = (entry.id.as_deref(), entry.text.as_deref()) {
                    builder.insert_explicit_canonical(id, text);
                    if strip_local_suffix(&builder.disp_buf).is_some() {
                        builder.insert_local_explicit_entry(id, text);
                    } else if strip_jewel_suffix(&builder.disp_buf).is_some() {
                        builder.insert_jewel_explicit_entry(id, text);
                    }
                }
            }
        }

        fill_missing_builtin_stats(&mut builder);

        // Third pass: exact pseudo stat IDs strictly from the API `pseudo` group
        for group in &payload.result {
            if group.id.as_deref().unwrap_or("") != "pseudo" {
                continue;
            }
            for entry in &group.entries {
                if entry.has_option {
                    continue;
                }
                let Some(id) = entry.id.as_deref() else {
                    continue;
                };
                let text = entry.text.as_deref().unwrap_or("");
                update_pseudo_from_entry(
                    id,
                    text,
                    &mut builder.disp_buf,
                    &mut pseudo_life,
                    &mut pseudo_ele_res,
                    &mut pseudo_chaos_res,
                    &mut pseudo_attrs,
                );
            }
        }

        // `payload` drops here before `builder.finish()` runs, slashing peak transient heap!
        Some(BuiltTradeStats {
            builder,
            pseudo_life,
            pseudo_ele_res,
            pseudo_chaos_res,
            pseudo_attrs,
        })
    }

    /// Parses GGG's `/api/trade2/data/stats` JSON into an indexed lookup table.
    #[allow(dead_code)]
    pub fn from_stats_json(val: &Value) -> Option<Self> {
        let groups = val.get("result").and_then(Value::as_array)?;
        if groups.is_empty() {
            return None;
        }
        let total_entries: usize = groups
            .iter()
            .filter_map(|g| g.get("entries").and_then(Value::as_array).map(Vec::len))
            .sum();
        let mut builder = TradeStatsBuilder::new(total_entries);
        let mut pseudo_life = None;
        let mut pseudo_ele_res = None;
        let mut pseudo_chaos_res = None;
        let mut pseudo_attrs = None;

        let has_non_null_option = |entry: &Value| entry.get("option").is_some_and(|v| !v.is_null());

        // First pass: index non-explicit groups (implicit/enchant/rune/fractured) as lower priority,
        // skipping option-parameterized stats which fail `{"min": X}` queries on Trade2.
        for group in groups {
            let group_id = group.get("id").and_then(Value::as_str).unwrap_or("");
            if group_id == "explicit" || group_id == "pseudo" {
                continue;
            }
            let is_implicit = group_id == "implicit";
            if let Some(entries) = group.get("entries").and_then(Value::as_array) {
                for entry in entries {
                    if has_non_null_option(entry) {
                        continue;
                    }
                    if let (Some(id), Some(text)) = (
                        entry.get("id").and_then(Value::as_str),
                        entry.get("text").and_then(Value::as_str),
                    ) {
                        builder.insert_entry_and_maybe_implicit(id, text, is_implicit);
                    }
                }
            }
        }

        // Second pass: index `explicit` overwriting non-explicit entries ONLY — never letting
        // a later duplicate-text explicit entry clobber an earlier canonical explicit ID!
        // Also populate `local_explicit_*` dynamically for every explicit stat ending in `(Local)`.
        for group in groups {
            let group_id = group.get("id").and_then(Value::as_str).unwrap_or("");
            if group_id != "explicit" {
                continue;
            }
            if let Some(entries) = group.get("entries").and_then(Value::as_array) {
                for entry in entries {
                    if has_non_null_option(entry) {
                        continue;
                    }
                    if let (Some(id), Some(text)) = (
                        entry.get("id").and_then(Value::as_str),
                        entry.get("text").and_then(Value::as_str),
                    ) {
                        builder.insert_explicit_canonical(id, text);
                        if strip_local_suffix(&builder.disp_buf).is_some() {
                            builder.insert_local_explicit_entry(id, text);
                        } else if strip_jewel_suffix(&builder.disp_buf).is_some() {
                            builder.insert_jewel_explicit_entry(id, text);
                        }
                    }
                }
            }
        }

        fill_missing_builtin_stats(&mut builder);

        // Third pass: resolve exact pseudo stat IDs strictly from the API `pseudo` group
        // (never let a loose substring match overwrite an exact canonical ID).
        for group in groups {
            let group_id = group.get("id").and_then(Value::as_str).unwrap_or("");
            if group_id != "pseudo" {
                continue;
            }
            if let Some(entries) = group.get("entries").and_then(Value::as_array) {
                for entry in entries {
                    if has_non_null_option(entry) {
                        continue;
                    }
                    let Some(id) = entry.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
                    update_pseudo_from_entry(
                        id,
                        text,
                        &mut builder.disp_buf,
                        &mut pseudo_life,
                        &mut pseudo_ele_res,
                        &mut pseudo_chaos_res,
                        &mut pseudo_attrs,
                    );
                }
            }
        }

        Some(Self {
            tables: builder.finish(),
            pseudo_life,
            pseudo_ele_res,
            pseudo_chaos_res,
            pseudo_attrs,
            loaded_from_api: true,
        })
    }

    #[inline]
    pub(super) fn lookup_norm_for_category_ref(
        &self,
        norm: &str,
        category: &str,
    ) -> Option<(&str, &str)> {
        if norm.is_empty() {
            return None;
        }
        let unsigned = norm.trim_start_matches('+');
        let cat = category.trim();
        // Category-specific PoE 2 Trade2 disambiguation where GGG maps duplicate English text
        // to distinct stat IDs per equipment slot.
        if unsigned == "#% increased critical hit chance"
            && strip_ascii_prefix_ci(cat, "weapon.").is_some()
            && !cat.eq_ignore_ascii_case("weapon.wand")
            && !cat.eq_ignore_ascii_case("weapon.staff")
            && !cat.eq_ignore_ascii_case("weapon.sceptre")
        {
            return Some((
                "explicit.stat_2375316951",
                "#% increased Critical Hit Chance",
            ));
        }
        if unsigned == "#% more spell damage" {
            if cat.eq_ignore_ascii_case("weapon.wand") {
                return Some(("explicit.stat_586295982", "#% more Spell Damage"));
            }
            if cat.eq_ignore_ascii_case("armour.focus") {
                return Some(("explicit.stat_3217704906", "#% more Spell Damage"));
            }
        }
        if unsigned == "#% increased spirit" && cat.eq_ignore_ascii_case("armour.chest") {
            return Some(("explicit.stat_1416406066", "#% increased Spirit"));
        }
        if cat.eq_ignore_ascii_case("jewel")
            && let Some(jewel_hit) = self.tables.lookup_pair(
                &self.tables.jewel_explicit_norm,
                &self.tables.jewel_explicit_unsigned_fallback,
                norm,
            )
        {
            return Some(jewel_hit);
        }
        if should_prefer_local_explicit(norm, category)
            && let Some(local_hit) = self.tables.lookup_pair(
                &self.tables.local_explicit_norm,
                &self.tables.local_explicit_unsigned_fallback,
                norm,
            )
        {
            return Some(local_hit);
        }
        self.tables.lookup_pair(
            &self.tables.by_norm,
            &self.tables.by_unsigned_fallback,
            norm,
        )
    }

    #[inline]
    pub(super) fn lookup_implicit_norm_ref(&self, norm: &str) -> Option<(&str, &str)> {
        if norm.is_empty() {
            return None;
        }
        self.tables.lookup_pair(
            &self.tables.implicit_norm,
            &self.tables.implicit_unsigned_fallback,
            norm,
        )
    }

    /// Maps any raw PoE 2 clipboard modifier line to `(stat_id, display_template)`.
    pub fn lookup_mod(&self, raw_mod_line: &str) -> Option<(String, String)> {
        let mut clean_buf = String::new();
        let mut norm_buf = String::new();
        normalize_mod_template_into(raw_mod_line, &mut clean_buf, &mut norm_buf);
        if norm_buf.is_empty() {
            return None;
        }
        self.tables
            .lookup_pair(
                &self.tables.by_norm,
                &self.tables.by_unsigned_fallback,
                &norm_buf,
            )
            .map(|(id, disp)| (id.to_string(), disp.to_string()))
    }

    /// Category-aware modifier lookup disambiguating `(Local)` explicit stats from global stats:
    /// - `armour.*` (excluding `armour.quiver`): prefers `(Local)` for Armour / Evasion / ES / Block.
    /// - `weapon.*`: prefers `(Local)` for Attack Speed / Accuracy Rating.
    /// - `accessory.*` / `jewel` / `armour.quiver` / other: prefers global stats.
    #[allow(dead_code)]
    pub fn lookup_mod_for_category(
        &self,
        raw_mod_line: &str,
        category: &str,
    ) -> Option<(String, String)> {
        let mut clean_buf = String::new();
        let mut norm_buf = String::new();
        normalize_mod_template_into(raw_mod_line, &mut clean_buf, &mut norm_buf);
        self.lookup_norm_for_category_ref(&norm_buf, category)
            .map(|(id, disp)| (id.to_string(), disp.to_string()))
    }

    /// Maps a PoE 2 `(implicit)` clipboard modifier line strictly to an `implicit.*` stat ID.
    #[allow(dead_code)]
    pub fn lookup_implicit_mod(&self, raw_mod_line: &str) -> Option<(String, String)> {
        let mut clean_buf = String::new();
        let mut norm_buf = String::new();
        normalize_mod_template_into(raw_mod_line, &mut clean_buf, &mut norm_buf);
        self.lookup_implicit_norm_ref(&norm_buf)
            .map(|(id, disp)| (id.to_string(), disp.to_string()))
    }
}

/// Buffer-reusing mirror of `item_text::clean_mod_line` that avoids heap allocation when the
/// line contains neither `[` nor `(` (the common case for >95% of trade stats & clipboard mods),
/// and additionally strips PoE 2 `(forgemarked)` tags.
pub(super) fn clean_mod_line_cow<'a>(line: &'a str, buf: &'a mut String) -> &'a str {
    let trimmed = line.trim();
    if !trimmed.as_bytes().iter().any(|&b| b == b'[' || b == b'(') {
        return trimmed;
    }
    let mut s = clean_mod_line(trimmed);
    if s.contains('[') {
        s = strip_bracket_markup(&s);
    }
    loop {
        let trimmed_end = s.trim_end();
        if let Some(rest) = strip_ascii_suffix_ci(trimmed_end, "(forgemarked)") {
            let new_len = rest.trim_end().len();
            s.truncate(new_len);
            s = clean_mod_line(&s);
        } else {
            let new_len = trimmed_end.len();
            s.truncate(new_len);
            break;
        }
    }
    *buf = s;
    buf.as_str()
}

/// Normalizes an already-cleaned mod line into `out` in a single pass (no pre-scan, zero extra alloc).
pub(super) fn normalize_cleaned_into(cleaned: &str, out: &mut String) {
    out.clear();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return;
    }
    let bytes = trimmed.as_bytes();
    out.reserve(bytes.len());
    let mut i = 0;
    let mut prev_space = false;
    let mut any_non_ascii = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            while i < bytes.len()
                && (bytes[i].is_ascii_digit()
                    || (bytes[i] == b'.' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit()))
            {
                i += 1;
            }
            out.push('#');
            prev_space = false;
            continue;
        }
        if b.is_ascii_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
            i += 1;
            continue;
        }
        if b < 0x80 {
            out.push(b.to_ascii_lowercase() as char);
            prev_space = false;
            i += 1;
            continue;
        }
        any_non_ascii = true;
        let ch = trimmed[i..].chars().next().unwrap_or(' ');
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
        prev_space = false;
        i += ch.len_utf8();
    }

    while out.ends_with(' ') {
        out.pop();
    }
    if any_non_ascii {
        let trim_len = out.trim_end().len();
        out.truncate(trim_len);
    }
    if let Some(rest) = strip_ascii_suffix_ci(out, " (global)") {
        let new_len = rest.trim_end().len();
        out.truncate(new_len);
    }
    if out == "has # charm slots" || out == "# charm slots" || out == "+# charm slots" {
        out.pop();
    }
}

pub(super) fn normalize_mod_template_into(line: &str, clean_buf: &mut String, out: &mut String) {
    let cleaned = clean_mod_line_cow(line, clean_buf);
    normalize_cleaned_into(cleaned, out);
}

/// Normalizes a PoE 2 mod line by replacing numeric values with `#` and lowercasing.
#[allow(dead_code)]
pub fn normalize_mod_template(line: &str) -> String {
    let mut clean_buf = String::new();
    let mut out = String::with_capacity(line.len());
    normalize_mod_template_into(line, &mut clean_buf, &mut out);
    out
}

/// Parses the midpoint of any numeric `A to B` range in `low` (e.g. `"adds 10 to 20 fire damage"`,
/// `"12 to 24 physical thorns damage"`, `"allies in your presence deal 10 to 20 added attack damage"`).
fn extract_numeric_to_range_midpoint(low: &str) -> Option<f64> {
    let mut search_start = 0usize;
    while let Some(rel) = low[search_start..].find(" to ") {
        let pos = search_start + rel;
        let left = low[..pos].trim_end();
        let right = low[pos + 4..].trim_start();
        let lb = left.as_bytes();
        let rb = right.as_bytes();
        if lb.last().is_some_and(u8::is_ascii_digit)
            && (rb.first().is_some_and(u8::is_ascii_digit)
                || (rb.first().is_some_and(|&b| b == b'+' || b == b'-')
                    && rb.get(1).is_some_and(u8::is_ascii_digit)))
        {
            let mut lstart = lb.len();
            let mut ldot = false;
            while lstart > 0 {
                let c = lb[lstart - 1];
                if c.is_ascii_digit() {
                    lstart -= 1;
                } else if c == b'.' && !ldot && lstart >= 2 && lb[lstart - 2].is_ascii_digit() {
                    ldot = true;
                    lstart -= 1;
                } else {
                    break;
                }
            }
            if lstart > 0 && matches!(lb[lstart - 1], b'+' | b'-') {
                lstart -= 1;
            }
            let left_boundary_ok = lstart == 0 || lb[lstart - 1].is_ascii_whitespace();

            let mut rend = if matches!(rb[0], b'+' | b'-') { 1 } else { 0 };
            let mut rdot = false;
            while rend < rb.len() {
                let c = rb[rend];
                if c.is_ascii_digit() {
                    rend += 1;
                } else if c == b'.' && !rdot && rend + 1 < rb.len() && rb[rend + 1].is_ascii_digit()
                {
                    rdot = true;
                    rend += 1;
                } else {
                    break;
                }
            }
            let right_boundary_ok = rend == rb.len() || rb[rend].is_ascii_whitespace();
            if left_boundary_ok
                && right_boundary_ok
                && let (Ok(a), Ok(b)) =
                    (left[lstart..].parse::<f64>(), right[..rend].parse::<f64>())
                && a.is_finite()
                && b.is_finite()
            {
                return Some(0.5 * (a + b));
            }
        }
        search_start = pos + 4;
    }
    None
}

/// Extracts numeric value from an already-cleaned, already-lowercased mod line.
#[inline]
pub(super) fn extract_mod_filter_value_cleaned(cleaned: &str, low: &str) -> Option<f64> {
    if let Some(mid) = extract_numeric_to_range_midpoint(low) {
        return Some(mid);
    }
    first_signed_number(cleaned)
}

pub(super) fn trade_stats_cache_path() -> PathBuf {
    cache_dir().join("trade2_stats.json")
}

/// Returns the elapsed age of `trade2_stats.json` via `fs::metadata` alone (zero file read / parse).
pub(crate) fn trade_stats_cache_age() -> Option<Duration> {
    let path = trade_stats_cache_path();
    let mt = std::fs::metadata(&path).ok()?.modified().ok()?;
    SystemTime::now().duration_since(mt).ok()
}

/// Loads `trade2_stats.json` from local disk cache along with its age (elapsed since mtime),
/// rejecting corrupt/oversized files above `MAX_CACHE_BYTES` (16 MiB).
pub(crate) fn load_cached_trade_stats_with_age() -> Option<(TradeStatsIndex, Option<Duration>)> {
    use crate::economy::MAX_CACHE_BYTES;
    let path = trade_stats_cache_path();
    let file = File::open(&path).ok()?;
    let meta = file.metadata().ok();
    if meta.as_ref().is_some_and(|m| m.len() > MAX_CACHE_BYTES) {
        return None;
    }
    let age = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|mt| SystemTime::now().duration_since(mt).ok());
    // +1 prevents `read_to_end` from doubling capacity on EOF check!
    let cap = meta.map_or(0, |m| {
        (m.len() as usize)
            .min(MAX_CACHE_BYTES as usize)
            .saturating_add(1)
    });
    let mut raw = Vec::with_capacity(cap);
    file.take(MAX_CACHE_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .ok()?;
    if (raw.len() as u64) > MAX_CACHE_BYTES {
        return None;
    }
    let raw_str = String::from_utf8(raw).ok()?;
    let built = TradeStatsIndex::build_from_stats_str(&raw_str)?;
    // Free the ~1 MB raw JSON buffer BEFORE `builder.finish()` allocates the final arena!
    drop(raw_str);
    let idx = TradeStatsIndex {
        tables: built.builder.finish(),
        pseudo_life: built.pseudo_life,
        pseudo_ele_res: built.pseudo_ele_res,
        pseudo_chaos_res: built.pseudo_chaos_res,
        pseudo_attrs: built.pseudo_attrs,
        loaded_from_api: true,
    };
    Some((idx, age))
}

/// Loads `trade2_stats.json` from local disk cache without making any network requests.
/// Returns `(index, is_fresh)`.
pub fn load_cached_trade_stats() -> Option<(TradeStatsIndex, bool)> {
    let (idx, age) = load_cached_trade_stats_with_age()?;
    let fresh = age.is_some_and(|a| a < Duration::from_secs(STATS_CACHE_TTL_SECS));
    Some((idx, fresh))
}
