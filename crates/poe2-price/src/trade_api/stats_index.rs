use super::stats_map::{TradeStatsBuilder, TradeStatsTables, write_unsigned_norm_into};
use super::{STATS_CACHE_TTL_SECS, TradeApiError};
use crate::estimator::ItemFeatures;
use poe2_core::config::cache_dir;
use poe2_core::item_text::{
    MOD_TAG_SUFFIXES, clean_mod_line_fast, first_signed_num as first_signed_number,
    strip_ascii_suffix_ci, strip_bracket_markup_into,
};
use poe2_core::text::{contains_ascii_ci, strip_ascii_prefix_ci};
use poe2_core::types::ItemHeader;
use serde::Deserialize;
use serde::de::DeserializeSeed;
use serde_json::Value;
use std::borrow::Cow;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy)]
enum StatsGroupKind {
    Explicit,
    Implicit,
    Pseudo,
    Other,
}

impl StatsGroupKind {
    #[inline]
    fn from_id(gid: &str) -> Self {
        match gid {
            "explicit" => Self::Explicit,
            "implicit" => Self::Implicit,
            "pseudo" => Self::Pseudo,
            _ => Self::Other,
        }
    }
}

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

struct StatsStreamState {
    builder: TradeStatsBuilder,
    pseudo_life: Option<Box<str>>,
    pseudo_ele_res: Option<Box<str>>,
    pseudo_chaos_res: Option<Box<str>>,
    pseudo_attrs: Option<Box<str>>,
    total_entries: usize,
    has_explicit_group: bool,
    has_result_array: bool,
}

impl StatsStreamState {
    #[inline]
    fn ingest_entry(&mut self, kind: StatsGroupKind, id: Option<&str>, text: Option<&str>) {
        match kind {
            StatsGroupKind::Explicit => {
                if let (Some(id), Some(text)) = (id, text) {
                    self.builder.insert_explicit_canonical(id, text);
                    if strip_local_suffix(&self.builder.disp_buf).is_some() {
                        self.builder.insert_local_explicit_entry(id, text);
                    } else if strip_jewel_suffix(&self.builder.disp_buf).is_some() {
                        self.builder.insert_jewel_explicit_entry(id, text);
                    }
                }
            }
            StatsGroupKind::Pseudo => {
                if let Some(id) = id {
                    update_pseudo_from_entry(
                        id,
                        text.unwrap_or(""),
                        &mut self.builder.disp_buf,
                        &mut self.pseudo_life,
                        &mut self.pseudo_ele_res,
                        &mut self.pseudo_chaos_res,
                        &mut self.pseudo_attrs,
                    );
                }
            }
            StatsGroupKind::Implicit => {
                if let (Some(id), Some(text)) = (id, text) {
                    self.builder.insert_entry_and_maybe_implicit(id, text, true);
                }
            }
            StatsGroupKind::Other => {
                if let (Some(id), Some(text)) = (id, text) {
                    self.builder
                        .insert_entry_and_maybe_implicit(id, text, false);
                }
            }
        }
    }
}

struct EntriesStreamSeed<'a> {
    state: &'a mut StatsStreamState,
    kind: StatsGroupKind,
}

impl<'de> DeserializeSeed<'de> for EntriesStreamSeed<'_> {
    type Value = usize;

    fn deserialize<D: serde::Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Self::Value, D::Error> {
        struct Vis<'a> {
            state: &'a mut StatsStreamState,
            kind: StatsGroupKind,
        }
        impl<'de> serde::de::Visitor<'de> for Vis<'_> {
            type Value = usize;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sequence of stat entries")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut count = 0usize;
                while let Some(entry) = seq.next_element::<RawStatsEntry<'de>>()? {
                    count += 1;
                    self.state.total_entries += 1;
                    if matches!(self.kind, StatsGroupKind::Explicit) {
                        self.state.has_explicit_group = true;
                    }
                    if entry.has_option {
                        continue;
                    }
                    self.state
                        .ingest_entry(self.kind, entry.id.as_deref(), entry.text.as_deref());
                }
                Ok(count)
            }
        }
        deserializer.deserialize_seq(Vis {
            state: self.state,
            kind: self.kind,
        })
    }
}

struct GroupStreamSeed<'a>(&'a mut StatsStreamState);

impl<'de> DeserializeSeed<'de> for GroupStreamSeed<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        struct Vis<'a>(&'a mut StatsStreamState);
        impl<'de> serde::de::Visitor<'de> for Vis<'_> {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a stat group object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
                let mut kind: Option<StatsGroupKind> = None;
                let mut deferred: Vec<(Option<String>, Option<String>, bool)> = Vec::new();
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    match k.as_ref() {
                        "id" => {
                            let gid = map.next_value::<Option<Cow<'de, str>>>()?;
                            let resolved = StatsGroupKind::from_id(gid.as_deref().unwrap_or(""));
                            kind = Some(resolved);
                            if !deferred.is_empty() {
                                if matches!(resolved, StatsGroupKind::Explicit) {
                                    self.0.has_explicit_group = true;
                                }
                                for (id, text, has_opt) in deferred.drain(..) {
                                    if !has_opt {
                                        self.0.ingest_entry(
                                            resolved,
                                            id.as_deref(),
                                            text.as_deref(),
                                        );
                                    }
                                }
                            }
                        }
                        "entries" => {
                            if let Some(k_resolved) = kind {
                                let _ = map.next_value_seed(EntriesStreamSeed {
                                    state: self.0,
                                    kind: k_resolved,
                                })?;
                            } else {
                                // Rare JSON key ordering where `"entries"` precedes `"id"`:
                                let raw_entries: Vec<RawStatsEntry<'de>> = map.next_value()?;
                                for entry in raw_entries {
                                    self.0.total_entries += 1;
                                    deferred.push((
                                        entry.id.map(Cow::into_owned),
                                        entry.text.map(Cow::into_owned),
                                        entry.has_option,
                                    ));
                                }
                            }
                        }
                        _ => {
                            let _ = map.next_value::<serde::de::IgnoredAny>()?;
                        }
                    }
                }
                if !deferred.is_empty() {
                    let resolved = kind.unwrap_or(StatsGroupKind::Other);
                    if matches!(resolved, StatsGroupKind::Explicit) {
                        self.0.has_explicit_group = true;
                    }
                    for (id, text, has_opt) in deferred {
                        if !has_opt {
                            self.0
                                .ingest_entry(resolved, id.as_deref(), text.as_deref());
                        }
                    }
                }
                Ok(())
            }
        }
        deserializer.deserialize_map(Vis(self.0))
    }
}

struct ResultSeqSeed<'a>(&'a mut StatsStreamState);

impl<'de> DeserializeSeed<'de> for ResultSeqSeed<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        struct Vis<'a>(&'a mut StatsStreamState);
        impl<'de> serde::de::Visitor<'de> for Vis<'_> {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a sequence of stat groups")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
                self.0.has_result_array = true;
                while seq.next_element_seed(GroupStreamSeed(self.0))?.is_some() {}
                Ok(())
            }
        }
        deserializer.deserialize_seq(Vis(self.0))
    }
}

struct StatsRootSeed<'a>(&'a mut StatsStreamState);

impl<'de> DeserializeSeed<'de> for StatsRootSeed<'_> {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        struct Vis<'a>(&'a mut StatsStreamState);
        impl<'de> serde::de::Visitor<'de> for Vis<'_> {
            type Value = ();
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a GGG trade2 stats root object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    if k.as_ref() == "result" {
                        map.next_value_seed(ResultSeqSeed(self.0))?;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(())
            }
        }
        deserializer.deserialize_map(Vis(self.0))
    }
}

/// Indexed lookup table built from GGG's `/api/trade2/data/stats` payload.
/// Internal tables and resolved pseudo stat IDs live inside `Arc<TradeStatsTables>` so
/// cloning on every `Ctrl+C` is O(1) with zero heap allocations.
#[derive(Debug, Clone)]
pub struct TradeStatsIndex {
    tables: Arc<TradeStatsTables>,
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
                .by_norm
                .get(&builder.key_arena, &builder.uns_buf)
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
                    .local_norm
                    .get(&builder.key_arena, &builder.uns_buf)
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
                    .jewel_norm
                    .get(&builder.key_arena, &builder.uns_buf)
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
    pseudo_life: &mut Option<Box<str>>,
    pseudo_ele_res: &mut Option<Box<str>>,
    pseudo_chaos_res: &mut Option<Box<str>>,
    pseudo_attrs: &mut Option<Box<str>>,
) {
    strip_bracket_markup_into(raw_text, disp_buf);
    if id == "pseudo.pseudo_total_life" {
        *pseudo_life = Some(id.into());
    } else if pseudo_life.as_deref() != Some("pseudo.pseudo_total_life")
        && (contains_ascii_ci(disp_buf, "total maximum life")
            || contains_ascii_ci(disp_buf, "total to maximum life"))
    {
        pseudo_life.get_or_insert_with(|| id.into());
    } else if id == "pseudo.pseudo_total_elemental_resistance" {
        *pseudo_ele_res = Some(id.into());
    } else if pseudo_ele_res.as_deref() != Some("pseudo.pseudo_total_elemental_resistance")
        && contains_ascii_ci(disp_buf, "total elemental resistance")
    {
        pseudo_ele_res.get_or_insert_with(|| id.into());
    } else if id == "pseudo.pseudo_total_chaos_resistance" {
        *pseudo_chaos_res = Some(id.into());
    } else if pseudo_chaos_res.as_deref() != Some("pseudo.pseudo_total_chaos_resistance")
        && (contains_ascii_ci(disp_buf, "total chaos resistance")
            || contains_ascii_ci(disp_buf, "total to chaos resistance"))
    {
        pseudo_chaos_res.get_or_insert_with(|| id.into());
    } else if id == "pseudo.pseudo_total_attributes" {
        *pseudo_attrs = Some(id.into());
    } else if pseudo_attrs.as_deref() != Some("pseudo.pseudo_total_attributes")
        && (contains_ascii_ci(disp_buf, "total attributes")
            || contains_ascii_ci(disp_buf, "total to attributes")
            || contains_ascii_ci(disp_buf, "total to all attributes"))
    {
        pseudo_attrs.get_or_insert_with(|| id.into());
    }
}

struct BuiltTradeStats {
    builder: TradeStatsBuilder,
    pseudo_life: Option<Box<str>>,
    pseudo_ele_res: Option<Box<str>>,
    pseudo_chaos_res: Option<Box<str>>,
    pseudo_attrs: Option<Box<str>>,
    has_explicit_group: bool,
}

impl TradeStatsIndex {
    #[inline]
    pub fn pseudo_life(&self) -> Option<&str> {
        self.tables.pseudo_life.as_deref()
    }

    #[inline]
    pub fn pseudo_ele_res(&self) -> Option<&str> {
        self.tables.pseudo_ele_res.as_deref()
    }

    #[inline]
    pub fn pseudo_chaos_res(&self) -> Option<&str> {
        self.tables.pseudo_chaos_res.as_deref()
    }

    #[inline]
    pub fn pseudo_attrs(&self) -> Option<&str> {
        self.tables.pseudo_attrs.as_deref()
    }

    #[inline]
    pub(super) fn has_explicit_group(&self) -> bool {
        self.tables.has_explicit_group
    }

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
                    tables: builder.finish(
                        Some("pseudo.pseudo_total_life".into()),
                        Some("pseudo.pseudo_total_elemental_resistance".into()),
                        Some("pseudo.pseudo_total_chaos_resistance".into()),
                        Some("pseudo.pseudo_total_attributes".into()),
                        true,
                    ),
                    loaded_from_api: false,
                }
            })
            .clone()
    }

    /// Parses GGG's `/api/trade2/data/stats` JSON string directly via single-pass streaming
    /// `DeserializeSeed` (zero `serde_json::Value` DOM and zero intermediate group/entry `Vec`s).
    pub fn from_stats_str(raw: &str) -> Option<Self> {
        let built = Self::build_from_stats_str(raw)?;
        Some(Self {
            tables: built.builder.finish(
                built.pseudo_life,
                built.pseudo_ele_res,
                built.pseudo_chaos_res,
                built.pseudo_attrs,
                built.has_explicit_group,
            ),
            loaded_from_api: true,
        })
    }

    fn build_from_stats_str(raw: &str) -> Option<BuiltTradeStats> {
        let est = (raw.len() / 160).clamp(16, 5000);
        let mut state = StatsStreamState {
            builder: TradeStatsBuilder::new(est),
            pseudo_life: None,
            pseudo_ele_res: None,
            pseudo_chaos_res: None,
            pseudo_attrs: None,
            total_entries: 0,
            has_explicit_group: false,
            has_result_array: false,
        };
        let mut de = serde_json::Deserializer::from_str(raw);
        StatsRootSeed(&mut state).deserialize(&mut de).ok()?;
        de.end().ok()?;
        if !state.has_result_array || state.total_entries == 0 {
            return None;
        }
        fill_missing_builtin_stats(&mut state.builder);
        Some(BuiltTradeStats {
            builder: state.builder,
            pseudo_life: state.pseudo_life,
            pseudo_ele_res: state.pseudo_ele_res,
            pseudo_chaos_res: state.pseudo_chaos_res,
            pseudo_attrs: state.pseudo_attrs,
            has_explicit_group: state.has_explicit_group,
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
        if total_entries == 0 {
            return None;
        }
        let mut builder = TradeStatsBuilder::new(total_entries);
        let mut pseudo_life: Option<Box<str>> = None;
        let mut pseudo_ele_res: Option<Box<str>> = None;
        let mut pseudo_chaos_res: Option<Box<str>> = None;
        let mut pseudo_attrs: Option<Box<str>> = None;
        let mut has_explicit_group = false;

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
                if !entries.is_empty() {
                    has_explicit_group = true;
                }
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
            tables: builder.finish(
                pseudo_life,
                pseudo_ele_res,
                pseudo_chaos_res,
                pseudo_attrs,
                has_explicit_group,
            ),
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
        if unsigned == "#% increased duration" {
            if cat.eq_ignore_ascii_case("flask.charm") {
                return Some(("explicit.stat_2541588185", "#% increased Duration"));
            }
            if cat.eq_ignore_ascii_case("flask") || strip_ascii_prefix_ci(cat, "flask.").is_some() {
                return Some(("explicit.stat_1256719186", "#% increased Duration"));
            }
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
        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut n_stack = [0u8; 256];
        let mut b_heap = String::new();
        let mut c_heap = String::new();
        let mut n_heap = String::new();
        let norm = normalize_mod_template_stack(
            raw_mod_line,
            &mut b_stack,
            &mut c_stack,
            &mut n_stack,
            &mut b_heap,
            &mut c_heap,
            &mut n_heap,
        );
        if norm.is_empty() {
            return None;
        }
        self.tables
            .lookup_pair(
                &self.tables.by_norm,
                &self.tables.by_unsigned_fallback,
                norm,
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
        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut n_stack = [0u8; 256];
        let mut b_heap = String::new();
        let mut c_heap = String::new();
        let mut n_heap = String::new();
        let norm = normalize_mod_template_stack(
            raw_mod_line,
            &mut b_stack,
            &mut c_stack,
            &mut n_stack,
            &mut b_heap,
            &mut c_heap,
            &mut n_heap,
        );
        self.lookup_norm_for_category_ref(norm, category)
            .map(|(id, disp)| (id.to_string(), disp.to_string()))
    }

    /// Maps a PoE 2 `(implicit)` clipboard modifier line strictly to an `implicit.*` stat ID.
    #[allow(dead_code)]
    pub fn lookup_implicit_mod(&self, raw_mod_line: &str) -> Option<(String, String)> {
        let mut b_stack = [0u8; 256];
        let mut c_stack = [0u8; 256];
        let mut n_stack = [0u8; 256];
        let mut b_heap = String::new();
        let mut c_heap = String::new();
        let mut n_heap = String::new();
        let norm = normalize_mod_template_stack(
            raw_mod_line,
            &mut b_stack,
            &mut c_stack,
            &mut n_stack,
            &mut b_heap,
            &mut c_heap,
            &mut n_heap,
        );
        self.lookup_implicit_norm_ref(norm)
            .map(|(id, disp)| (id.to_string(), disp.to_string()))
    }
}

/// Zero-allocation mirror of `item_text::clean_mod_line` that borrows directly when no `[` or
/// inline `(` remains after stripping trailing `MOD_TAG_SUFFIXES`, and reuses `buf` via
/// stack-backed `clean_mod_line_fast` otherwise.
pub(super) fn clean_mod_line_cow<'a>(line: &'a str, buf: &'a mut String) -> &'a str {
    let trimmed = line.trim();
    if !trimmed.as_bytes().iter().any(|&b| b == b'[' || b == b'(') {
        return trimmed;
    }
    // Fast borrow path when no `[` exists and stripping trailing tags leaves no `(`:
    if !trimmed.contains('[') {
        let mut s = trimmed;
        if s.ends_with(')') {
            loop {
                let mut stripped = false;
                for tag in MOD_TAG_SUFFIXES {
                    if let Some(rest) = strip_ascii_suffix_ci(s, tag) {
                        s = rest.trim_end();
                        stripped = true;
                    }
                }
                if !stripped || !s.ends_with(')') {
                    break;
                }
            }
        }
        if !s.contains('(') {
            return s.trim();
        }
    }
    let mut b_stack = [0u8; 256];
    let mut c_stack = [0u8; 256];
    let mut b_heap = String::new();
    let mut c_heap = String::new();
    let cleaned = clean_mod_line_fast(
        trimmed,
        &mut b_stack,
        &mut c_stack,
        &mut b_heap,
        &mut c_heap,
    );
    buf.clear();
    buf.push_str(cleaned);
    buf.as_str()
}

/// Stack-backed single-pass normalization for lines `<= 256` ASCII bytes, falling back to `heap`
/// only for long or non-ASCII lines.
fn normalize_cleaned_stack<'a>(
    cleaned: &str,
    stack: &'a mut [u8; 256],
    heap: &'a mut String,
) -> &'a str {
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return "";
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() <= stack.len() && trimmed.is_ascii() {
        let mut len = 0usize;
        let mut i = 0usize;
        let mut prev_space = false;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_digit() {
                while i < bytes.len()
                    && (bytes[i].is_ascii_digit()
                        || (bytes[i] == b'.'
                            && i + 1 < bytes.len()
                            && bytes[i + 1].is_ascii_digit()))
                {
                    i += 1;
                }
                stack[len] = b'#';
                len += 1;
                prev_space = false;
                continue;
            }
            if b.is_ascii_whitespace() {
                if !prev_space && len > 0 {
                    stack[len] = b' ';
                    len += 1;
                    prev_space = true;
                }
                i += 1;
                continue;
            }
            stack[len] = b.to_ascii_lowercase();
            len += 1;
            prev_space = false;
            i += 1;
        }
        while len > 0 && stack[len - 1] == b' ' {
            len -= 1;
        }
        let mut s = std::str::from_utf8(&stack[..len]).unwrap_or("");
        if let Some(rest) = strip_ascii_suffix_ci(s, " (global)") {
            s = rest.trim_end();
        }
        if s == "has # charm slots" || s == "# charm slots" || s == "+# charm slots" {
            s = &s[..s.len() - 1];
        }
        return s;
    }
    normalize_cleaned_into(trimmed, heap);
    heap.as_str()
}

#[allow(clippy::too_many_arguments)]
fn normalize_mod_template_stack<'a>(
    line: &'a str,
    b_stack: &'a mut [u8; 256],
    c_stack: &'a mut [u8; 256],
    n_stack: &'a mut [u8; 256],
    b_heap: &'a mut String,
    c_heap: &'a mut String,
    n_heap: &'a mut String,
) -> &'a str {
    let trimmed = line.trim();
    let cleaned = if !trimmed.as_bytes().iter().any(|&b| b == b'[' || b == b'(') {
        trimmed
    } else {
        clean_mod_line_fast(trimmed, b_stack, c_stack, b_heap, c_heap)
    };
    normalize_cleaned_stack(cleaned, n_stack, n_heap)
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
    // Require a non-empty `explicit` group before accepting the disk cache (R6-10).
    if !built.has_explicit_group {
        return None;
    }
    // Free the ~1 MB raw JSON buffer BEFORE `builder.finish()` allocates the final arena!
    drop(raw_str);
    let idx = TradeStatsIndex {
        tables: built.builder.finish(
            built.pseudo_life,
            built.pseudo_ele_res,
            built.pseudo_chaos_res,
            built.pseudo_attrs,
            built.has_explicit_group,
        ),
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
