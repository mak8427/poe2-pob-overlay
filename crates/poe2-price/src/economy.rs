use poe2_core::config::cache_dir;
use poe2_core::item_text::parse_stack_size;
use poe2_core::platform::time::now_epoch_secs;
use poe2_core::platform::{AtomicWriteOptions, atomic_write_file_with};
use poe2_core::text::contains_ascii_ci;
use poe2_core::types::{PriceSource, ReforgeEvInfo};
pub use poe2_core::url::percent_encode_component;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(test)]
use std::time::UNIX_EPOCH;
use std::time::{Duration, SystemTime};

/// Structured error type for economy API fetches, league detection, and offline price benchmarks.
#[derive(Debug)]
pub enum EconomyError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Json {
        context: String,
        source: serde_json::Error,
    },
    Http {
        status: Option<u16>,
        detail: String,
    },
    CurlSpawn(std::io::Error),
    InvalidData(String),
}

impl fmt::Display for EconomyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "economy I/O error at {}: {source}", path.display())
            }
            Self::Json { context, source } => {
                if context.is_empty() {
                    write!(f, "invalid economy JSON: {source}")
                } else {
                    write!(f, "invalid economy JSON from {context}: {source}")
                }
            }
            Self::Http {
                status: Some(code),
                detail,
            } => write!(f, "HTTP {code} for {detail}"),
            Self::Http {
                status: None,
                detail,
            } => f.write_str(detail),
            Self::CurlSpawn(source) => {
                write!(f, "failed to spawn curl for economy API: {source}")
            }
            Self::InvalidData(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for EconomyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Json { source, .. } => Some(source),
            Self::CurlSpawn(source) => Some(source),
            Self::Http { .. } | Self::InvalidData(_) => None,
        }
    }
}

impl From<serde_json::Error> for EconomyError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json {
            context: String::new(),
            source,
        }
    }
}

const ECONOMY_TTL_SECS: u64 = 15 * 60;
pub(crate) const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;
const ECONOMY_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mak8427/poe2-pob-overlay)"
);

const POE_NINJA_CATEGORIES: &[&str] = &[
    "Currency",
    "Fragments",
    "Runes",
    "Essences",
    "SoulCores",
    "Idols",
    "Ritual",
    "Delirium",
    "Breach",
    "Expedition",
    "UncutGems",
    "LineageSupportGems",
    "Abyss",
    "Verisium",
    "Forgemarks",
];

const POE2SCOUT_UNIQUE_CATEGORIES: &[&str] = &["accessory", "armour", "weapon", "flask", "jewel"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeItemEntry {
    pub name: String,
    pub price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub volume: f64,
    pub category: String,
    /// Legacy CDN artwork URL field retained for struct-literal compatibility; never populated
    /// during ingestion or deserialization (`skip_serializing_if = "Option::is_none"`).
    #[serde(
        default,
        deserialize_with = "deserialize_ignored_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueItemEntry {
    pub name: String,
    pub base_type: String,
    pub price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub quantity: u64,
    /// Legacy CDN artwork URL field retained for struct-literal compatibility; never populated
    /// during ingestion or deserialization (`skip_serializing_if = "Option::is_none"`).
    #[serde(
        default,
        deserialize_with = "deserialize_ignored_option_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub image_url: Option<String>,
}

fn deserialize_ignored_option_string<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let _ = serde::de::IgnoredAny::deserialize(deserializer)?;
    Ok(None)
}

/// Compact storage for unique variants sharing a lowercase name: stores the >99% single-variant
/// uniques inline with zero separate `Vec` heap allocation, spilling to `Box<[UniqueItemEntry]>`
/// only when multiple base types share a name.
#[derive(Debug, Clone)]
pub enum UniqueBucket {
    Single(UniqueItemEntry),
    Multi(Box<[UniqueItemEntry]>),
}

impl UniqueBucket {
    #[inline]
    pub fn as_slice(&self) -> &[UniqueItemEntry] {
        match self {
            UniqueBucket::Single(entry) => std::slice::from_ref(entry),
            UniqueBucket::Multi(entries) => entries,
        }
    }

    fn upsert(&mut self, entry: UniqueItemEntry) {
        match self {
            UniqueBucket::Single(existing) => {
                if existing.base_type.eq_ignore_ascii_case(&entry.base_type) {
                    *existing = entry;
                } else {
                    let prev = existing.clone();
                    *self = UniqueBucket::Multi(vec![prev, entry].into_boxed_slice());
                }
            }
            UniqueBucket::Multi(entries) => {
                if let Some(existing) = entries
                    .iter_mut()
                    .find(|e| e.base_type.eq_ignore_ascii_case(&entry.base_type))
                {
                    *existing = entry;
                } else {
                    let mut v = Vec::with_capacity(entries.len() + 1);
                    v.extend(entries.iter().cloned());
                    v.push(entry);
                    *self = UniqueBucket::Multi(v.into_boxed_slice());
                }
            }
        }
    }
}

impl From<UniqueItemEntry> for UniqueBucket {
    fn from(entry: UniqueItemEntry) -> Self {
        UniqueBucket::Single(entry)
    }
}

impl From<Vec<UniqueItemEntry>> for UniqueBucket {
    fn from(mut entries: Vec<UniqueItemEntry>) -> Self {
        if entries.len() == 1 {
            UniqueBucket::Single(entries.pop().unwrap())
        } else {
            UniqueBucket::Multi(entries.into_boxed_slice())
        }
    }
}

/// Compact unique item map backed by [`UniqueBucket`] (eliminates per-unique `Vec` allocations
/// while preserving `insert(key, vec![...])`, `get(key)`, `Index<&str>`, and array JSON wire format).
#[derive(Debug, Clone, Default)]
pub struct UniqueMap(HashMap<String, UniqueBucket>);

impl UniqueMap {
    pub fn new() -> Self {
        Self(HashMap::new())
    }

    pub fn insert(
        &mut self,
        key: String,
        entries: impl Into<UniqueBucket>,
    ) -> Option<UniqueBucket> {
        self.0.insert(key, entries.into())
    }

    pub fn upsert(&mut self, key: String, entry: UniqueItemEntry) {
        match self.0.get_mut(&key) {
            Some(bucket) => bucket.upsert(entry),
            None => {
                self.0.insert(key, UniqueBucket::Single(entry));
            }
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&[UniqueItemEntry]> {
        self.0.get(key).map(UniqueBucket::as_slice)
    }

    pub fn bucket(&self, key: &str) -> Option<&UniqueBucket> {
        self.0.get(key)
    }

    #[inline]
    pub fn contains_key(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn reserve(&mut self, additional: usize) {
        self.0.reserve(additional);
    }

    pub fn shrink_to_fit(&mut self) {
        self.0.shrink_to_fit();
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &[UniqueItemEntry])> {
        self.0.iter().map(|(k, b)| (k, b.as_slice()))
    }

    fn merge_missing_from(&mut self, other: &UniqueMap) {
        for (k, bucket) in &other.0 {
            self.0.entry(k.clone()).or_insert_with(|| bucket.clone());
        }
    }
}

impl std::ops::Index<&str> for UniqueMap {
    type Output = [UniqueItemEntry];

    fn index(&self, key: &str) -> &Self::Output {
        self.0[key].as_slice()
    }
}

impl Serialize for UniqueMap {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, bucket) in &self.0 {
            map.serialize_entry(k, bucket.as_slice())?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for UniqueMap {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct BucketDe(UniqueBucket);

        impl<'de> Deserialize<'de> for BucketDe {
            #[inline]
            fn deserialize<D2: serde::Deserializer<'de>>(
                d: D2,
            ) -> std::result::Result<Self, D2::Error> {
                struct SeqVis;
                impl<'de> serde::de::Visitor<'de> for SeqVis {
                    type Value = BucketDe;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("a sequence of unique entries")
                    }
                    #[inline]
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> std::result::Result<Self::Value, A::Error> {
                        let Some(first) = seq.next_element::<UniqueItemEntry>()? else {
                            return Ok(BucketDe(UniqueBucket::Multi(Box::new([]))));
                        };
                        let Some(second) = seq.next_element::<UniqueItemEntry>()? else {
                            return Ok(BucketDe(UniqueBucket::Single(first)));
                        };
                        let mut v =
                            Vec::with_capacity(seq.size_hint().unwrap_or(0).saturating_add(2));
                        v.push(first);
                        v.push(second);
                        while let Some(elem) = seq.next_element::<UniqueItemEntry>()? {
                            v.push(elem);
                        }
                        Ok(BucketDe(UniqueBucket::Multi(v.into_boxed_slice())))
                    }
                }
                d.deserialize_seq(SeqVis)
            }
        }

        struct MapVis;
        impl<'de> serde::de::Visitor<'de> for MapVis {
            type Value = UniqueMap;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a map of unique item lists")
            }
            #[inline]
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut out = HashMap::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((k, BucketDe(bucket))) = map.next_entry::<String, BucketDe>()? {
                    out.insert(k, bucket);
                }
                out.shrink_to_fit();
                Ok(UniqueMap(out))
            }
        }

        deserializer.deserialize_map(MapVis)
    }
}

/// Built-in public poe.ninja CDN artwork for the core trade currencies, used whenever the cached
/// economy snapshot predates the `currency_icons` field (or the API omits an image).
pub const KNOWN_CURRENCY_ICONS: &[(&str, &str)] = &[
    (
        "divine",
        "https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues.webp",
    ),
    (
        "exalted",
        "https://assets.poe.ninja/poe2/items/stackablecurrency/currencyaddmodtorare.webp",
    ),
    (
        "chaos",
        "https://assets.poe.ninja/poe2/items/stackablecurrency/currencyrerollrare.webp",
    ),
    (
        "mirror",
        "https://assets.poe.ninja/poe2/items/stackablecurrency/currencyduplicate.webp",
    ),
];

fn default_true() -> bool {
    true
}

/// Runs `f` with a lowercased view of `s`, using a stack buffer for ASCII strings `<= 128` bytes
/// (zero heap allocations on the lookup hot path).
#[inline]
fn with_lowercase<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() {
        if s.bytes().all(|b| !b.is_ascii_uppercase()) {
            return f(s);
        }
        if s.len() <= 128 {
            let mut buf = [0u8; 128];
            for (dst, &src) in buf.iter_mut().zip(s.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            // SAFETY-free: input was valid ASCII and `to_ascii_lowercase` preserves ASCII.
            let lower = std::str::from_utf8(&buf[..s.len()]).unwrap_or(s);
            return f(lower);
        }
    }
    let owned = s.to_lowercase();
    f(&owned)
}

#[inline]
fn is_non_gear_item_class(item_class: &str) -> bool {
    if matches!(
        item_class.trim(),
        "Rings"
            | "Amulets"
            | "Belts"
            | "Boots"
            | "Gloves"
            | "Helmets"
            | "Body Armours"
            | "Shields"
            | "Bucklers"
            | "Foci"
            | "Quivers"
            | "Wands"
            | "Sceptres"
            | "Staves"
            | "Quarterstaves"
            | "Bows"
            | "Crossbows"
            | "Spears"
            | "Flails"
            | "Claws"
            | "Daggers"
            | "One Hand Swords"
            | "Two Hand Swords"
            | "One Hand Axes"
            | "Two Hand Axes"
            | "One Hand Maces"
            | "Two Hand Maces"
            | "Talismans"
            | "Jewels"
            | "Life Flasks"
            | "Mana Flasks"
            | "Charms"
    ) {
        return false;
    }
    contains_ascii_ci(item_class, "currency")
        || contains_ascii_ci(item_class, "gem")
        || contains_ascii_ci(item_class, "fragment")
        || contains_ascii_ci(item_class, "rune")
        || contains_ascii_ci(item_class, "soul core")
        || contains_ascii_ci(item_class, "socketable")
        || contains_ascii_ci(item_class, "essence")
        || contains_ascii_ci(item_class, "omen")
        || contains_ascii_ci(item_class, "idol")
        || contains_ascii_ci(item_class, "distilled")
        || contains_ascii_ci(item_class, "catalyst")
        || contains_ascii_ci(item_class, "splinter")
        || contains_ascii_ci(item_class, "tablet")
        || contains_ascii_ci(item_class, "breach")
        || contains_ascii_ci(item_class, "expedition")
        || contains_ascii_ci(item_class, "delirium")
        || contains_ascii_ci(item_class, "abyss")
        || contains_ascii_ci(item_class, "relic")
        || contains_ascii_ci(item_class, "misc map")
        || contains_ascii_ci(item_class, "liquid emotion")
        || contains_ascii_ci(item_class, "waystone")
        || contains_ascii_ci(item_class, "forgemark")
        || contains_ascii_ci(item_class, "bloodmark")
        || contains_ascii_ci(item_class, "verisium")
        || contains_ascii_ci(item_class, "alloy")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EconomySnapshot {
    pub league: String,
    pub fetched_epoch: u64,
    pub divine_ex_rate: f64,
    pub chaos_ex_rate: f64,
    /// `true` when `divine_ex_rate` and `chaos_ex_rate` came from live or cached `poe.ninja`
    /// Currency data rather than fabricated `100.0 / 3.0` offline defaults.
    #[serde(default = "default_true")]
    pub currency_rates_live: bool,
    /// Currency API ID (e.g. `"exalted"`, `"divine"`, `"chaos"`, `"alch"`) -> value in Exalted Orbs.
    pub rates_in_ex: HashMap<String, f64>,
    /// Lowercase exchange item name -> entry.
    pub exchange_items: HashMap<String, ExchangeItemEntry>,
    /// Lowercase unique item name -> compact unique bucket (disambiguated by `base_type` if multiple).
    #[serde(default)]
    pub uniques: UniqueMap,
    /// Currency API ID (e.g. `"divine"`) -> public poe.ninja CDN artwork URL.
    #[serde(default)]
    pub currency_icons: HashMap<String, String>,
}

impl Default for EconomySnapshot {
    fn default() -> Self {
        let mut rates_in_ex = HashMap::new();
        rates_in_ex.insert("exalted".to_string(), 1.0);
        rates_in_ex.insert("divine".to_string(), 100.0);
        rates_in_ex.insert("chaos".to_string(), 3.0);
        Self {
            league: "Standard".to_string(),
            fetched_epoch: 0,
            divine_ex_rate: 100.0,
            chaos_ex_rate: 3.0,
            currency_rates_live: false,
            rates_in_ex,
            exchange_items: HashMap::new(),
            uniques: UniqueMap::new(),
            currency_icons: HashMap::new(),
        }
    }
}

/// Result of a `<1 ms` local economy lookup.
#[derive(Debug, Clone)]
pub struct EconomyHit {
    pub source: PriceSource,
    pub unit_price_ex: f64,
    pub total_price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub volume_or_qty: f64,
    pub stack_size: Option<u64>,
    pub is_unique: bool,
}

impl EconomySnapshot {
    /// Public CDN artwork URL for a currency API ID (`"divine"`, `"exalted"`, …): the snapshot's
    /// own poe.ninja image when present, else the built-in [`KNOWN_CURRENCY_ICONS`] fallback.
    pub fn currency_icon_url(&self, id: &str) -> Option<String> {
        let trimmed = id.trim();
        with_lowercase(trimmed, |id_low| {
            self.currency_icons
                .get(id_low)
                .and_then(|u| normalize_icon_url(u))
                .or_else(|| known_currency_icon_url(id_low).map(str::to_string))
        })
    }

    pub fn is_fresh(&self) -> bool {
        let now = now_epoch_secs();
        self.currency_rates_live
            && !self.exchange_items.is_empty()
            && self.fetched_epoch > 0
            && self.fetched_epoch <= now.saturating_add(60)
            && now.saturating_sub(self.fetched_epoch) < ECONOMY_TTL_SECS
    }

    pub fn shrink_to_fit(&mut self) {
        self.rates_in_ex.shrink_to_fit();
        self.exchange_items.shrink_to_fit();
        self.uniques.shrink_to_fit();
        self.currency_icons.shrink_to_fit();
    }

    /// Returns a small currency-rate override map with `"divine"` pinned to `divine_ex`
    /// whenever `!self.currency_rates_live`, so cold/outage fallback `100.0` entries inside
    /// `rates_in_ex` never override the caller's live/reference Divine-to-Exalt rate.
    pub(crate) fn fallback_rates_override(&self, divine_ex: f64) -> Option<HashMap<String, f64>> {
        if self.currency_rates_live || !divine_ex.is_finite() || divine_ex <= 0.0 {
            return None;
        }
        let mut m = self.rates_in_ex.clone();
        m.insert("exalted".to_string(), 1.0);
        m.insert("divine".to_string(), divine_ex);
        if self.chaos_ex_rate.is_finite() && self.chaos_ex_rate > 0.0 {
            m.entry("chaos".to_string()).or_insert(self.chaos_ex_rate);
        }
        Some(m)
    }

    /// `<1 ms` case-insensitive item lookup in the cached economy snapshot (zero heap allocations
    /// for all ASCII item names and rare gear misses).
    pub fn lookup_item(
        &self,
        item_name: &str,
        base_name: &str,
        rarity: &str,
        item_class: &str,
    ) -> Option<EconomyHit> {
        let rarity_t = rarity.trim();

        // 1. Unique (and foil Relic) gear / flasks / jewels -> poe2scout unique table
        if rarity_t.eq_ignore_ascii_case("unique") || rarity_t.eq_ignore_ascii_case("relic") {
            let name_t = item_name.trim();
            let base_t = base_name.trim();
            return with_lowercase(name_t, |name_low| {
                let entries = self.uniques.get(name_low)?;
                let picked = if !base_t.is_empty() {
                    entries
                        .iter()
                        .find(|e| e.base_type.eq_ignore_ascii_case(base_t))
                        .or_else(|| entries.first())
                } else {
                    entries.first()
                };
                let u = picked?;
                if u.price_ex.is_finite() && u.price_ex > 0.0 {
                    Some(EconomyHit {
                        source: PriceSource::Poe2Scout,
                        unit_price_ex: u.price_ex,
                        total_price_ex: u.price_ex,
                        trend_7d_pct: u.trend_7d_pct,
                        volume_or_qty: u.quantity as f64,
                        stack_size: None,
                        is_unique: true,
                    })
                } else {
                    None
                }
            });
        }

        // Fast-exit rare/magic equipment BEFORE allocating or hashing item names!
        if (rarity_t.eq_ignore_ascii_case("rare") || rarity_t.eq_ignore_ascii_case("magic"))
            && !is_non_gear_item_class(item_class)
        {
            return None;
        }

        // 2. Direct lookup by item name or base name in exchange items
        let name_t = item_name.trim();
        let entry =
            with_lowercase(name_t, |name_low| self.exchange_items.get(name_low)).or_else(|| {
                let base_t = base_name.trim();
                if !base_t.is_empty() {
                    with_lowercase(base_t, |base_low| self.exchange_items.get(base_low))
                } else {
                    None
                }
            })?;

        if entry.price_ex.is_finite() && entry.price_ex > 0.0 {
            return Some(EconomyHit {
                source: PriceSource::PoeNinja,
                unit_price_ex: entry.price_ex,
                total_price_ex: entry.price_ex,
                trend_7d_pct: entry.trend_7d_pct,
                volume_or_qty: entry.volume,
                stack_size: None,
                is_unique: false,
            });
        }

        None
    }

    /// `<1 ms` case-insensitive item lookup with clipboard stack-size multiplication and uncut gem
    /// level matching.
    pub fn lookup_item_with_text(
        &self,
        item_name: &str,
        base_name: &str,
        rarity: &str,
        item_class: &str,
        raw_text: &str,
    ) -> Option<EconomyHit> {
        let name_t = item_name.trim();
        let mut hit = if contains_ascii_ci(name_t, "uncut")
            && !contains_ascii_ci(name_t, "(level ")
            && let Some(gem_lvl) = parse_gem_level(raw_text)
        {
            // Format `"<name> (Level N)"` on stack when <= 128 bytes to avoid heap alloc.
            struct StackStr<const N: usize> {
                buf: [u8; N],
                len: usize,
            }
            impl<const N: usize> std::fmt::Write for StackStr<N> {
                fn write_str(&mut self, s: &str) -> std::fmt::Result {
                    let b = s.as_bytes();
                    if self.len + b.len() > N {
                        return Err(std::fmt::Error);
                    }
                    self.buf[self.len..self.len + b.len()].copy_from_slice(b);
                    self.len += b.len();
                    Ok(())
                }
            }
            let mut st = StackStr::<128> {
                buf: [0u8; 128],
                len: 0,
            };
            let leveled_hit = if write!(st, "{name_t} (Level {gem_lvl})").is_ok() {
                let leveled = std::str::from_utf8(&st.buf[..st.len]).unwrap_or("");
                self.lookup_item(leveled, base_name, rarity, item_class)
            } else {
                let leveled = format!("{name_t} (Level {gem_lvl})");
                self.lookup_item(&leveled, base_name, rarity, item_class)
            };
            leveled_hit.or_else(|| self.lookup_item(name_t, base_name, rarity, item_class))
        } else {
            self.lookup_item(name_t, base_name, rarity, item_class)
        }?;

        if let Some(qty) = parse_stack_size(raw_text)
            && qty > 1
        {
            hit.total_price_ex = hit.unit_price_ex * (qty as f64);
            hit.stack_size = Some(qty);
        }
        Some(hit)
    }

    /// `<0.1 ms` pure-math Reforging Bench 3-to-1 upgrade EV calculator using only
    /// already-cached prices (zero HTTP I/O).
    ///
    /// Supported deterministic PoE 2 1.0 ladders:
    /// - Standard Liquid Emotions / legacy Distilled Emotions (10-step Ire → Isolation ladder;
    ///   excludes Ancient Liquid Emotions which are not deterministic 3:1 upgrades)
    /// - Runes (`Lesser <X> Rune` → `<X> Rune` → `Greater <X> Rune`; excludes Greater → Perfect)
    /// - Uncorrupted Waystones (`Waystone (Tier N)` → `Waystone (Tier N+1)` for `N = 1..=15`)
    ///
    /// Note: PoE 2's Reforging Bench does NOT deterministically upgrade same-type Essences, so
    /// Essences are intentionally excluded.
    pub fn compute_reforge_3to1_ev(&self, item_name: &str) -> Option<ReforgeEvInfo> {
        let trimmed = item_name.trim();
        if trimmed.is_empty() || self.exchange_items.is_empty() {
            return None;
        }

        // Resolve (input_entry, output_entry) from already-cached `exchange_items` without
        // heap-allocating for ASCII names <= 128 bytes.
        let (input_entry, output_entry) =
            with_lowercase(trimmed, |low| self.resolve_reforge_pair(low))?;
        let input_ex = input_entry.price_ex;
        let output_ex = output_entry.price_ex;
        if !input_ex.is_finite() || input_ex <= 0.0 || !output_ex.is_finite() || output_ex <= 0.0 {
            return None;
        }

        let cost_ex = 3.0 * input_ex;
        let profit_ex = output_ex - cost_ex;
        let roi_pct = (profit_ex / cost_ex) * 100.0;
        if !profit_ex.is_finite() || !roi_pct.is_finite() {
            return None;
        }
        let profitable = profit_ex > 0.2 && roi_pct >= 5.0;

        Some(ReforgeEvInfo {
            input_name: input_entry.name.clone(),
            output_name: output_entry.name.clone(),
            input_ex,
            output_ex,
            profit_ex,
            roi_pct,
            profitable,
        })
    }

    fn resolve_reforge_pair(&self, low: &str) -> Option<(&ExchangeItemEntry, &ExchangeItemEntry)> {
        // 1. Liquid Emotions (PoE 2 1.0 live keys + legacy Distilled Emotion aliases)
        const LIQUID_LADDER: &[(&str, &str)] = &[
            ("diluted liquid ire", "distilled ire"),
            ("diluted liquid guilt", "distilled guilt"),
            ("diluted liquid greed", "distilled greed"),
            ("liquid paranoia", "distilled paranoia"),
            ("liquid envy", "distilled envy"),
            ("liquid disgust", "distilled disgust"),
            ("liquid despair", "distilled despair"),
            ("concentrated liquid fear", "distilled fear"),
            ("concentrated liquid suffering", "distilled suffering"),
            ("concentrated liquid isolation", "distilled isolation"),
        ];
        if let Some(idx) = LIQUID_LADDER
            .iter()
            .position(|&(modern, legacy)| low == modern || low == legacy)
        {
            let (cur_mod, cur_leg) = LIQUID_LADDER[idx];
            let &(next_mod, next_leg) = LIQUID_LADDER.get(idx + 1)?;
            let prefer_legacy = low == cur_leg;
            let inp = if prefer_legacy {
                self.exchange_items
                    .get(cur_leg)
                    .or_else(|| self.exchange_items.get(cur_mod))
            } else {
                self.exchange_items
                    .get(cur_mod)
                    .or_else(|| self.exchange_items.get(cur_leg))
            }?;
            let out = if prefer_legacy {
                self.exchange_items
                    .get(next_leg)
                    .or_else(|| self.exchange_items.get(next_mod))
            } else {
                self.exchange_items
                    .get(next_mod)
                    .or_else(|| self.exchange_items.get(next_leg))
            }?;
            return Some((inp, out));
        }

        // 2. Runes ladder:
        //    - Legacy: `Lesser <X> Rune -> <X> Rune -> Greater <X> Rune`
        //    - PoE 2 1.0: `Lesser Rune of <Name> -> Rune of <Name> -> Greater Rune of <Name>`
        // (Greater -> Perfect is intentionally excluded in PoE 2 1.0;
        // Essences and Ancient Liquid Emotions are NOT deterministic same-type 3:1 upgrades.)
        if low.ends_with(" rune")
            || low.starts_with("rune of ")
            || low.starts_with("lesser rune of ")
        {
            if let Some(rest) = low.strip_prefix("lesser ") {
                if !rest.is_empty() && rest != "rune" {
                    return Some((
                        self.exchange_items.get(low)?,
                        self.exchange_items.get(rest)?,
                    ));
                }
                return None;
            }
            if low.starts_with("greater ") || low.starts_with("perfect ") {
                return None;
            }
            let inp = self.exchange_items.get(low)?;
            const PREFIX: &[u8] = b"greater ";
            let out = if PREFIX.len() + low.len() <= 128 {
                let mut buf = [0u8; 128];
                buf[..PREFIX.len()].copy_from_slice(PREFIX);
                buf[PREFIX.len()..PREFIX.len() + low.len()].copy_from_slice(low.as_bytes());
                let next_key = std::str::from_utf8(&buf[..PREFIX.len() + low.len()]).unwrap_or("");
                self.exchange_items.get(next_key)?
            } else {
                let next_key = format!("greater {low}");
                self.exchange_items.get(&next_key)?
            };
            return Some((inp, out));
        }

        // 4. Waystones ladder: Waystone (Tier N) -> Waystone (Tier N+1) for N = 1..=15
        if let Some(inner) = low
            .strip_prefix("waystone (tier ")
            .and_then(|s| s.strip_suffix(')'))
            && let Ok(tier) = inner.trim().parse::<u8>()
            && (1..=15).contains(&tier)
        {
            let inp = self.exchange_items.get(low)?;
            let mut buf = [0u8; 32];
            let mut cur = std::io::Cursor::new(&mut buf[..]);
            let out = if std::io::Write::write_fmt(
                &mut cur,
                format_args!("waystone (tier {})", tier + 1),
            )
            .is_ok()
            {
                let written = cur.position() as usize;
                let next_key = std::str::from_utf8(&buf[..written]).unwrap_or("");
                self.exchange_items.get(next_key)?
            } else {
                let next_key = format!("waystone (tier {})", tier + 1);
                self.exchange_items.get(&next_key)?
            };
            return Some((inp, out));
        }

        None
    }
}

/// Built-in fallback CDN artwork URL for a core currency API ID.
pub fn known_currency_icon_url(id: &str) -> Option<&'static str> {
    KNOWN_CURRENCY_ICONS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(id.trim()))
        .map(|(_, u)| *u)
}

/// Accepts only absolute `https://` artwork URLs of sane length (host allow-listing happens in
/// the UI icon cache, which is the only consumer that downloads anything).
pub fn normalize_icon_url(raw: &str) -> Option<String> {
    let u = raw.trim();
    (u.starts_with("https://") && u.len() <= 512 && !u.chars().any(char::is_whitespace))
        .then(|| u.to_string())
}

#[derive(Deserialize)]
struct EconomyIconsOnly {
    #[serde(default)]
    currency_icons: HashMap<String, String>,
}

fn read_bounded_cache_bytes(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if meta.len() > MAX_CACHE_BYTES {
        return None;
    }
    let cap = (meta.len() as usize)
        .min(MAX_CACHE_BYTES as usize)
        .saturating_add(1);
    let mut raw = Vec::with_capacity(cap);
    file.take(MAX_CACHE_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .ok()?;
    if (raw.len() as u64) > MAX_CACHE_BYTES {
        return None;
    }
    Some(raw)
}

fn load_cached_currency_icons_from_file(path: &Path) -> Option<HashMap<String, String>> {
    let raw = read_bounded_cache_bytes(path)?;
    let raw_str = String::from_utf8(raw).ok()?;
    let parsed = serde_json::from_str::<EconomyIconsOnly>(&raw_str).ok()?;
    Some(parsed.currency_icons)
}

/// Locally known currency artwork URLs (`id -> url`) for the core trade currencies
/// (`divine`, `exalted`, `chaos`, `mirror`), read from the newest cached economy snapshot on disk
/// (no network I/O, parsing only `currency_icons` without materializing full item tables) and
/// completed with the built-in [`KNOWN_CURRENCY_ICONS`] fallbacks.
pub fn cached_currency_icon_urls() -> HashMap<String, String> {
    let icons = load_cached_detected_league()
        .and_then(|league| load_cached_currency_icons_from_file(&economy_cache_path(&league)))
        .or_else(|| newest_cached_currency_icons(&cache_dir()));
    currency_icon_urls_from_map(icons.as_ref())
}

fn currency_icon_urls_from_map(icons: Option<&HashMap<String, String>>) -> HashMap<String, String> {
    KNOWN_CURRENCY_ICONS
        .iter()
        .map(|(id, fallback)| {
            let url = icons
                .and_then(|m| m.get(*id))
                .and_then(|u| normalize_icon_url(u))
                .unwrap_or_else(|| (*fallback).to_string());
            ((*id).to_string(), url)
        })
        .collect()
}

#[cfg(test)]
fn currency_icon_urls_from(snap: Option<&EconomySnapshot>) -> HashMap<String, String> {
    KNOWN_CURRENCY_ICONS
        .iter()
        .map(|(id, fallback)| {
            let url = snap
                .and_then(|s| s.currency_icon_url(id))
                .unwrap_or_else(|| (*fallback).to_string());
            ((*id).to_string(), url)
        })
        .collect()
}

fn newest_cached_currency_icons(dir: &Path) -> Option<HashMap<String, String>> {
    let mut candidates: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("economy_") && n.ends_with(".json"))
        })
        .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    candidates
        .into_iter()
        .find_map(|(_, p)| load_cached_currency_icons_from_file(&p))
}

/// Newest `economy_*.json` snapshot in `dir` that still deserializes (bounded by `MAX_CACHE_BYTES`).
#[cfg(test)]
fn newest_cached_economy(dir: &Path) -> Option<EconomySnapshot> {
    let mut candidates: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("economy_") && n.ends_with(".json"))
        })
        .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
        .collect();
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    candidates.into_iter().find_map(|(_, p)| {
        let bytes = read_bounded_cache_bytes(&p)?;
        let raw_str = String::from_utf8(bytes).ok()?;
        serde_json::from_str::<EconomySnapshot>(&raw_str).ok()
    })
}

fn parse_gem_level(raw_text: &str) -> Option<u32> {
    for raw in raw_text.lines() {
        let l = raw.trim();
        if let Some(rest) = l
            .strip_prefix("Gem Level:")
            .or_else(|| l.strip_prefix("Level:"))
        {
            let mut acc: u32 = 0;
            let mut any_digit = false;
            let mut overflow = false;
            for b in rest.trim().bytes() {
                if b.is_ascii_digit() {
                    any_digit = true;
                    match acc
                        .checked_mul(10)
                        .and_then(|v| v.checked_add((b - b'0') as u32))
                    {
                        Some(next) => acc = next,
                        None => {
                            overflow = true;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
            if any_digit && !overflow && (1..=30).contains(&acc) {
                return Some(acc);
            }
        }
    }
    None
}

pub fn sanitize_league_filename(league: &str) -> String {
    const MAX_LEN: usize = 64;
    let mut out = String::with_capacity(league.len().min(MAX_LEN));
    for ch in league.trim().chars() {
        if out.len() >= MAX_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "standard".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn economy_cache_path(league: &str) -> PathBuf {
    cache_dir().join(format!("economy_{}.json", sanitize_league_filename(league)))
}

/// Loads a cached economy snapshot from disk (returning `(snapshot, is_fresh)`),
/// bounding reads to `MAX_CACHE_BYTES` (16 MiB), validating `snap.league` matches `league`,
/// and sanitizing invalid/non-positive currency rates.
pub fn load_cached_economy(league: &str) -> Option<(EconomySnapshot, bool)> {
    let path = economy_cache_path(league);
    load_cached_economy_from_path_for_league(&path, Some(league))
}

#[cfg(test)]
fn load_cached_economy_from_path(path: &Path) -> Option<(EconomySnapshot, bool)> {
    load_cached_economy_from_path_for_league(path, None)
}

fn load_cached_economy_from_path_for_league(
    path: &Path,
    expected_league: Option<&str>,
) -> Option<(EconomySnapshot, bool)> {
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok();
    if meta.as_ref().is_some_and(|m| m.len() > MAX_CACHE_BYTES) {
        return None;
    }
    let fresh_by_mtime = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|mt| SystemTime::now().duration_since(mt).ok())
        .is_some_and(|age| age < Duration::from_secs(ECONOMY_TTL_SECS));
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
    // Single-pass SIMD UTF-8 validation -> `serde_json::from_str` fast `StrRead` path (zero copy!)
    let raw_str = String::from_utf8(raw).ok()?;
    let mut snap = serde_json::from_str::<EconomySnapshot>(&raw_str).ok()?;
    if let Some(req_league) = expected_league
        && !snap.league.trim().eq_ignore_ascii_case(req_league.trim())
    {
        return None;
    }
    let rates_valid = snap.divine_ex_rate.is_finite()
        && snap.divine_ex_rate > 0.0
        && snap.chaos_ex_rate.is_finite()
        && snap.chaos_ex_rate > 0.0;
    if !rates_valid {
        snap.currency_rates_live = false;
        if !snap.divine_ex_rate.is_finite() || snap.divine_ex_rate <= 0.0 {
            snap.divine_ex_rate = 100.0;
        }
        if !snap.chaos_ex_rate.is_finite() || snap.chaos_ex_rate <= 0.0 {
            snap.chaos_ex_rate = 3.0;
        }
    }
    // Prune non-finite or non-positive currency rates before restoring core currency anchors.
    snap.rates_in_ex.retain(|_, v| v.is_finite() && *v > 0.0);
    snap.rates_in_ex.insert("exalted".to_string(), 1.0);
    snap.rates_in_ex
        .entry("divine".to_string())
        .or_insert(snap.divine_ex_rate);
    snap.rates_in_ex
        .entry("chaos".to_string())
        .or_insert(snap.chaos_ex_rate);
    // Keep only the 4 core currency icons in memory.
    snap.currency_icons.retain(|k, _| {
        KNOWN_CURRENCY_ICONS
            .iter()
            .any(|(known, _)| known.eq_ignore_ascii_case(k))
    });
    snap.shrink_to_fit();
    let is_fresh = snap.is_fresh() && fresh_by_mtime;
    Some((snap, is_fresh))
}

fn save_cached_economy(snap: &EconomySnapshot) {
    if !snap.currency_rates_live || snap.exchange_items.is_empty() {
        return;
    }
    let path = economy_cache_path(&snap.league);
    if let Ok(json) = serde_json::to_string(snap) {
        let _ = atomic_write_file_with(&path, json.as_bytes(), AtomicWriteOptions::CACHE);
    }
}

const MAX_ECONOMY_HTTP_BYTES: u64 = 10 * 1024 * 1024;
const MAX_ECONOMY_STDERR_BYTES: u64 = 64 * 1024;

fn curl_get_bytes(url: &str) -> Result<Vec<u8>, EconomyError> {
    let mut child = Command::new("curl")
        .args([
            "-q",
            "-sS",
            "-g",
            "-L",
            "--max-redirs",
            "3",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "8",
            "--max-filesize",
            "10485760",
            "-A",
            ECONOMY_UA,
            "-w",
            "\n%{http_code}",
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(EconomyError::CurlSpawn)?;

    let max_stdout = MAX_ECONOMY_HTTP_BYTES.saturating_add(32);
    let child_out = child.stdout.take();
    let child_err = child.stderr.take();

    let (status_res, stdout, stderr, stdout_exceeded) = std::thread::scope(|scope| {
        let err_handle = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(r) = child_err {
                let _ = r.take(MAX_ECONOMY_STDERR_BYTES + 1).read_to_end(&mut buf);
            }
            buf
        });

        let mut out_buf = Vec::new();
        if let Some(r) = child_out {
            let _ = r.take(max_stdout + 1).read_to_end(&mut out_buf);
        }
        let exceeded = (out_buf.len() as u64) > max_stdout;
        if exceeded {
            let _ = child.kill();
        }
        let st_res = child.wait();
        let err_buf = err_handle.join().unwrap_or_default();
        (st_res, out_buf, err_buf, exceeded)
    });

    if stdout_exceeded {
        return Err(EconomyError::Http {
            status: None,
            detail: format!("response exceeded {MAX_ECONOMY_HTTP_BYTES} byte limit for {url}"),
        });
    }
    let status = status_res.map_err(EconomyError::CurlSpawn)?;
    if !status.success() {
        return Err(EconomyError::Http {
            status: None,
            detail: format!(
                "curl error for {url}: {}",
                String::from_utf8_lossy(&stderr).trim()
            ),
        });
    }
    let split_pos = stdout
        .iter()
        .rposition(|&b| b == b'\n')
        .ok_or_else(|| EconomyError::Http {
            status: None,
            detail: format!("unexpected curl output for {url}"),
        })?;
    let code_str = std::str::from_utf8(&stdout[split_pos + 1..])
        .unwrap_or("")
        .trim();
    let code: u16 = code_str.parse().unwrap_or(0);
    if code != 200 {
        return Err(EconomyError::Http {
            status: Some(code),
            detail: url.to_string(),
        });
    }
    let mut body = stdout;
    body.truncate(split_pos);
    Ok(body)
}

fn curl_get_json(url: &str) -> Result<Value, EconomyError> {
    let body = curl_get_bytes(url)?;
    serde_json::from_slice::<Value>(&body).map_err(|source| EconomyError::Json {
        context: url.to_string(),
        source,
    })
}

/// Reads the last auto-detected current PoE 2 league from disk cache without network I/O.
pub fn load_cached_detected_league() -> Option<String> {
    let league_cache = cache_dir().join("economy_current_league.txt");
    let saved = fs::read_to_string(&league_cache).ok()?;
    let trimmed = saved.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Auto-detects the active non-HC PoE 2 league from `api.poe2scout.com/poe2/Leagues`.
pub fn detect_current_league() -> Result<String, EconomyError> {
    let league_cache = cache_dir().join("economy_current_league.txt");
    if let Ok(meta) = fs::metadata(&league_cache)
        && let Ok(mt) = meta.modified()
        && let Ok(age) = SystemTime::now().duration_since(mt)
        && age < Duration::from_secs(ECONOMY_TTL_SECS)
        && let Some(saved) = load_cached_detected_league()
    {
        return Ok(saved);
    }

    let picked = if let Ok(val) = curl_get_json("https://api.poe2scout.com/poe2/Leagues")
        && let Some(name) = pick_current_league_from_json(&val)
    {
        name
    } else if let Ok(ggg_val) = curl_get_json("https://www.pathofexile.com/api/trade2/data/leagues")
        && let Some(name) = pick_current_league_from_ggg_json(&ggg_val)
    {
        name
    } else {
        return Err(EconomyError::InvalidData(
            "no leagues returned by poe2scout or GGG Trade2".to_string(),
        ));
    };
    let _ = atomic_write_file_with(&league_cache, picked.as_bytes(), AtomicWriteOptions::CACHE);
    Ok(picked)
}

fn pick_current_league_from_ggg_json(val: &Value) -> Option<String> {
    let arr = val.get("result")?.as_array()?;
    let is_hc_or_ssf = |name: &str| {
        let low = name.to_lowercase();
        low.starts_with("hc ")
            || low.contains("hardcore")
            || low.contains("ssf")
            || low.contains("ruthless")
            || low == "standard"
    };
    // Prefer active Softcore PoE 2 challenge league (`realm == "poe2"`)
    for entry in arr {
        let realm_ok = entry
            .get("realm")
            .and_then(Value::as_str)
            .is_none_or(|r| r.eq_ignore_ascii_case("poe2"));
        if realm_ok
            && let Some(id) = entry.get("id").and_then(Value::as_str)
            && !id.is_empty()
            && !is_hc_or_ssf(id)
        {
            return Some(id.to_string());
        }
    }
    arr.iter()
        .find(|e| {
            e.get("realm")
                .and_then(Value::as_str)
                .is_none_or(|r| r.eq_ignore_ascii_case("poe2"))
        })
        .and_then(|e| e.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn pick_current_league_from_json(val: &Value) -> Option<String> {
    let arr = val.as_array()?;
    let is_hc_or_ssf = |name: &str| {
        let low = name.to_lowercase();
        low.starts_with("hc ")
            || low.contains("hardcore")
            || low.contains("ssf")
            || low.contains("ruthless")
    };

    // Prefer IsCurrent == true and Softcore Trade
    for entry in arr {
        if entry.get("IsCurrent").and_then(Value::as_bool) == Some(true)
            && let Some(name) = entry.get("Value").and_then(Value::as_str)
            && !name.is_empty()
            && !is_hc_or_ssf(name)
        {
            return Some(name.to_string());
        }
    }
    // Fallback: any IsCurrent == true
    for entry in arr {
        if entry.get("IsCurrent").and_then(Value::as_bool) == Some(true)
            && let Some(name) = entry.get("Value").and_then(Value::as_str)
            && !name.is_empty()
        {
            return Some(name.to_string());
        }
    }
    arr.first()
        .and_then(|e| e.get("Value"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Parses a single `poe.ninja` PoE 2 exchange overview payload, handling `core.primary` being
/// `"exalted"`, `"divine"`, or `"chaos"`.
pub fn parse_poe_ninja_overview(val: &Value, category: &str, snap: &mut EconomySnapshot) -> usize {
    let core = val.get("core");
    let primary = core
        .and_then(|c| c.get("primary"))
        .and_then(Value::as_str)
        .unwrap_or("exalted");
    let core_rates = core.and_then(|c| c.get("rates")).and_then(Value::as_object);

    let is_currency_cat = category.eq_ignore_ascii_case("Currency");
    let valid_pos = |v: f64| v.is_finite() && v > 0.0;
    let safe_div = |num: f64, den: f64| -> Option<f64> {
        if valid_pos(num) && valid_pos(den) {
            let q = num / den;
            valid_pos(q).then_some(q)
        } else {
            None
        }
    };

    let rate_of = |key: &str| -> Option<f64> {
        core_rates
            .and_then(|m| m.get(key))
            .and_then(Value::as_f64)
            .filter(|v| valid_pos(*v))
    };

    // Derive primary_to_ex, divine_ex, and chaos_ex from core.primary + core.rates
    // with strict finiteness checks; only overwrite snap.divine_ex_rate / snap.chaos_ex_rate
    // when parsing the authoritative "Currency" category (or when currently unset/invalid).
    let (derived_div_ex, derived_chaos_ex, primary_to_ex): (Option<f64>, Option<f64>, f64) =
        match primary {
            "exalted" => (
                rate_of("divine").and_then(|r| safe_div(1.0, r)),
                rate_of("chaos").and_then(|r| safe_div(1.0, r)),
                1.0,
            ),
            "divine" => {
                let div_ex = rate_of("exalted")
                    .or_else(|| valid_pos(snap.divine_ex_rate).then_some(snap.divine_ex_rate));
                let ch_ex = div_ex.and_then(|d| rate_of("chaos").and_then(|c| safe_div(d, c)));
                // Never fabricate a 100 Ex/Div rate when Currency failed to load — return 0.0
                // so caller skips poisoned ingestion instead of introducing 3.5x price errors!
                (div_ex, ch_ex, div_ex.unwrap_or(0.0))
            }
            "chaos" => {
                let ch_ex = rate_of("exalted")
                    .or_else(|| valid_pos(snap.chaos_ex_rate).then_some(snap.chaos_ex_rate));
                let div_ex = ch_ex.and_then(|c| rate_of("divine").and_then(|d| safe_div(c, d)));
                (div_ex, ch_ex, ch_ex.unwrap_or(0.0))
            }
            _ => (None, None, 1.0),
        };

    if !valid_pos(primary_to_ex) {
        return 0;
    }

    if let Some(d) = derived_div_ex
        && (is_currency_cat || !valid_pos(snap.divine_ex_rate))
    {
        snap.divine_ex_rate = d;
    }
    if let Some(c) = derived_chaos_ex
        && (is_currency_cat || !valid_pos(snap.chaos_ex_rate))
    {
        snap.chaos_ex_rate = c;
    }

    snap.rates_in_ex.insert("exalted".to_string(), 1.0);
    if valid_pos(snap.divine_ex_rate) {
        snap.rates_in_ex
            .insert("divine".to_string(), snap.divine_ex_rate);
    }
    if valid_pos(snap.chaos_ex_rate) {
        snap.rates_in_ex
            .insert("chaos".to_string(), snap.chaos_ex_rate);
    }

    // Build borrowed `id -> (display_name, optional_icon_url)` map directly from `val` (zero clones!)
    let core_items = core.and_then(|c| c.get("items")).and_then(Value::as_array);
    let items = val.get("items").and_then(Value::as_array);
    let est_items = core_items.map_or(0, Vec::len) + items.map_or(0, Vec::len);
    let mut id_meta: HashMap<&str, (Option<&str>, Option<&str>)> =
        HashMap::with_capacity(est_items);
    for it in core_items.into_iter().chain(items).flatten() {
        let Some(id) = it.get("id").and_then(Value::as_str) else {
            continue;
        };
        let slot = id_meta.entry(id).or_insert((None, None));
        if let Some(name) = it.get("name").and_then(Value::as_str) {
            slot.0 = Some(name);
        }
        if let Some(raw_img) = it.get("image").and_then(Value::as_str) {
            let u = raw_img.trim();
            if u.starts_with("https://") && u.len() <= 512 && !u.chars().any(char::is_whitespace) {
                slot.1 = Some(u);
            }
        }
    }
    for (&id, &(_, img_opt)) in &id_meta {
        if let Some(img) = img_opt
            && KNOWN_CURRENCY_ICONS.iter().any(|(k, _)| *k == id)
        {
            snap.currency_icons.insert(id.to_string(), img.to_string());
        }
    }

    // Ensure core currencies themselves are present in `exchange_items` strictly for Currency
    // (never synthesize unverified Currency items while ingesting non-Currency categories).
    if is_currency_cat {
        for (core_id, ex_val) in [
            ("exalted", 1.0),
            ("divine", snap.divine_ex_rate),
            ("chaos", snap.chaos_ex_rate),
        ] {
            if let Some(&(Some(name), _)) = id_meta.get(core_id)
                && ex_val.is_finite()
                && ex_val > 0.0
            {
                snap.exchange_items
                    .entry(name.to_lowercase())
                    .or_insert_with(|| ExchangeItemEntry {
                        name: name.to_string(),
                        price_ex: ex_val,
                        trend_7d_pct: None,
                        volume: 1000.0,
                        category: "Currency".to_string(),
                        image_url: None,
                    });
            }
        }
    }

    let mut count = 0usize;
    if let Some(lines) = val.get("lines").and_then(Value::as_array) {
        snap.exchange_items.reserve(lines.len());
        for line in lines {
            let Some(id) = line.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(prim_val) = line.get("primaryValue").and_then(Value::as_f64) else {
                continue;
            };
            if !prim_val.is_finite() || prim_val <= 0.0 {
                continue;
            }
            let price_ex = prim_val * primary_to_ex;
            if !valid_pos(price_ex) {
                continue;
            }
            let raw_vol = line
                .get("volumePrimaryValue")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * primary_to_ex;
            let volume = if raw_vol.is_finite() && raw_vol >= 0.0 {
                raw_vol
            } else {
                0.0
            };
            let trend_7d_pct = line
                .get("sparkline")
                .and_then(|s| s.get("totalChange"))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite());

            if is_currency_cat {
                snap.rates_in_ex.insert(id.to_string(), price_ex);
                if id == "divine" {
                    snap.divine_ex_rate = price_ex;
                } else if id == "chaos" {
                    snap.chaos_ex_rate = price_ex;
                }
            }

            if let Some(&(Some(name), _)) = id_meta.get(id) {
                snap.exchange_items.insert(
                    name.to_lowercase(),
                    ExchangeItemEntry {
                        name: name.to_string(),
                        price_ex,
                        trend_7d_pct,
                        volume,
                        category: category.to_string(),
                        image_url: None,
                    },
                );
                count += 1;
            }
        }
    }
    count
}

/// Parses a `poe2scout` `/Uniques/ByCategory` response page into `snap.uniques`.
pub fn parse_poe2scout_uniques(val: &Value, snap: &mut EconomySnapshot) -> (usize, u64) {
    let pages = val.get("Pages").and_then(Value::as_u64).unwrap_or(1);
    let mut added = 0usize;
    let Some(items) = val.get("Items").and_then(Value::as_array) else {
        return (0, pages);
    };
    snap.uniques.reserve(items.len());

    for item in items {
        let Some(name_raw) = item.get("Name").and_then(Value::as_str) else {
            continue;
        };
        let name = name_raw.trim();
        if name.is_empty() {
            continue;
        }
        let price_ex = item
            .get("CurrentPrice")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if !price_ex.is_finite() || price_ex <= 0.0 {
            continue;
        }
        let base_type = item
            .get("Type")
            .and_then(Value::as_str)
            .or_else(|| {
                item.get("ItemMetadata")
                    .and_then(|m| m.get("base_type"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("")
            .to_string();
        let quantity = item
            .get("CurrentQuantity")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let trend_7d_pct = compute_price_log_trend(item.get("PriceLogs"));

        let entry = UniqueItemEntry {
            name: name.to_string(),
            base_type,
            price_ex,
            trend_7d_pct,
            quantity,
            image_url: None,
        };
        snap.uniques.upsert(name.to_lowercase(), entry);
        added += 1;
    }
    (added, pages)
}

fn compute_price_log_trend(logs: Option<&Value>) -> Option<f64> {
    let arr = logs?.as_array()?;
    let mut pts: Vec<(&str, usize, f64)> = Vec::with_capacity(arr.len());
    for (idx, e) in arr.iter().enumerate() {
        if let Some(p) = e.get("Price").and_then(Value::as_f64)
            && p.is_finite()
            && p > 0.0
        {
            let ts = e
                .get("Time")
                .or_else(|| e.get("time"))
                .and_then(Value::as_str)
                .unwrap_or("");
            pts.push((ts, idx, p));
        }
    }
    if pts.len() < 2 {
        return None;
    }
    // Sort chronologically when ISO-8601 timestamps are present; otherwise assume API order
    // is newest-first (preserve historical behavior).
    let (oldest, newest) = if pts.iter().all(|(ts, _, _)| !ts.is_empty()) {
        pts.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
        (pts.first()?.2, pts.last()?.2)
    } else {
        (pts.last()?.2, pts.first()?.2)
    };
    if oldest <= 0.0 {
        return None;
    }
    let pct = ((newest - oldest) / oldest) * 100.0;
    if pct.is_finite() {
        Some((pct * 10.0).round() / 10.0)
    } else {
        None
    }
}

// =============================================================================
// Typed Streaming DTOs for Live Economy Refresh (Zero `serde_json::Value` DOM!)
// =============================================================================

#[derive(Deserialize)]
struct NinjaCoreItemDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    image: Option<String>,
}

#[derive(Deserialize)]
struct NinjaCoreDto {
    #[serde(default)]
    primary: Option<String>,
    #[serde(default)]
    rates: HashMap<String, f64>,
    #[serde(default)]
    items: Vec<NinjaCoreItemDto>,
}

#[derive(Deserialize)]
struct NinjaSparklineDto {
    #[serde(default, rename = "totalChange")]
    total_change: Option<f64>,
}

#[derive(Deserialize)]
struct NinjaLineDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default, rename = "primaryValue")]
    primary_value: Option<f64>,
    #[serde(default, rename = "volumePrimaryValue")]
    volume_primary_value: Option<f64>,
    #[serde(default)]
    sparkline: Option<NinjaSparklineDto>,
}

#[derive(Deserialize)]
struct NinjaOverviewDto {
    #[serde(default)]
    core: Option<NinjaCoreDto>,
    #[serde(default)]
    items: Vec<NinjaCoreItemDto>,
    #[serde(default)]
    lines: Vec<NinjaLineDto>,
}

#[derive(Deserialize)]
struct ScoutPriceLogDto {
    #[serde(default, rename = "Price")]
    price: Option<f64>,
    #[serde(default, rename = "Time", alias = "time")]
    time: Option<String>,
}

#[derive(Deserialize)]
struct ScoutMetaDto {
    #[serde(default)]
    base_type: Option<String>,
}

#[derive(Deserialize)]
struct ScoutUniqueItemDto {
    #[serde(default, rename = "Name")]
    name: Option<String>,
    #[serde(default, rename = "Type")]
    item_type: Option<String>,
    #[serde(default, rename = "ItemMetadata")]
    item_metadata: Option<ScoutMetaDto>,
    #[serde(default, rename = "CurrentPrice")]
    current_price: Option<f64>,
    #[serde(default, rename = "CurrentQuantity")]
    current_quantity: Option<u64>,
    #[serde(default, rename = "PriceLogs")]
    price_logs: Option<Vec<Option<ScoutPriceLogDto>>>,
}

#[derive(Deserialize)]
struct ScoutUniquesDto {
    #[serde(default, rename = "Pages")]
    pages: Option<u64>,
    #[serde(default, rename = "Items")]
    items: Vec<ScoutUniqueItemDto>,
}

fn ingest_ninja_dto(dto: &NinjaOverviewDto, category: &str, snap: &mut EconomySnapshot) -> usize {
    let primary = dto
        .core
        .as_ref()
        .and_then(|c| c.primary.as_deref())
        .unwrap_or("exalted");
    let core_rates = dto.core.as_ref().map(|c| &c.rates);

    let is_currency_cat = category.eq_ignore_ascii_case("Currency");
    let valid_pos = |v: f64| v.is_finite() && v > 0.0;
    let safe_div = |num: f64, den: f64| -> Option<f64> {
        if valid_pos(num) && valid_pos(den) {
            let q = num / den;
            valid_pos(q).then_some(q)
        } else {
            None
        }
    };
    let rate_of = |key: &str| -> Option<f64> {
        core_rates
            .and_then(|m| m.get(key))
            .copied()
            .filter(|v| valid_pos(*v))
    };

    let (derived_div_ex, derived_chaos_ex, primary_to_ex): (Option<f64>, Option<f64>, f64) =
        match primary {
            "exalted" => (
                rate_of("divine").and_then(|r| safe_div(1.0, r)),
                rate_of("chaos").and_then(|r| safe_div(1.0, r)),
                1.0,
            ),
            "divine" => {
                let div_ex = rate_of("exalted")
                    .or_else(|| valid_pos(snap.divine_ex_rate).then_some(snap.divine_ex_rate));
                let ch_ex = div_ex.and_then(|d| rate_of("chaos").and_then(|c| safe_div(d, c)));
                (div_ex, ch_ex, div_ex.unwrap_or(0.0))
            }
            "chaos" => {
                let ch_ex = rate_of("exalted")
                    .or_else(|| valid_pos(snap.chaos_ex_rate).then_some(snap.chaos_ex_rate));
                let div_ex = ch_ex.and_then(|c| rate_of("divine").and_then(|d| safe_div(c, d)));
                (div_ex, ch_ex, ch_ex.unwrap_or(0.0))
            }
            _ => (None, None, 1.0),
        };

    if !valid_pos(primary_to_ex) {
        return 0;
    }

    if let Some(d) = derived_div_ex
        && (is_currency_cat || !valid_pos(snap.divine_ex_rate))
    {
        snap.divine_ex_rate = d;
    }
    if let Some(c) = derived_chaos_ex
        && (is_currency_cat || !valid_pos(snap.chaos_ex_rate))
    {
        snap.chaos_ex_rate = c;
    }

    snap.rates_in_ex.insert("exalted".to_string(), 1.0);
    if valid_pos(snap.divine_ex_rate) {
        snap.rates_in_ex
            .insert("divine".to_string(), snap.divine_ex_rate);
    }
    if valid_pos(snap.chaos_ex_rate) {
        snap.rates_in_ex
            .insert("chaos".to_string(), snap.chaos_ex_rate);
    }

    let core_items = dto.core.as_ref().map(|c| c.items.as_slice()).unwrap_or(&[]);
    let mut id_meta: HashMap<&str, (Option<&str>, Option<&str>)> =
        HashMap::with_capacity(core_items.len() + dto.items.len());
    for it in core_items.iter().chain(dto.items.iter()) {
        let Some(id) = it.id.as_deref() else {
            continue;
        };
        let slot = id_meta.entry(id).or_insert((None, None));
        if let Some(name) = it.name.as_deref() {
            slot.0 = Some(name);
        }
        if let Some(raw_img) = it.image.as_deref() {
            let u = raw_img.trim();
            if u.starts_with("https://") && u.len() <= 512 && !u.chars().any(char::is_whitespace) {
                slot.1 = Some(u);
            }
        }
    }
    for (&id, &(_, img_opt)) in &id_meta {
        if let Some(img) = img_opt
            && KNOWN_CURRENCY_ICONS.iter().any(|(k, _)| *k == id)
        {
            snap.currency_icons.insert(id.to_string(), img.to_string());
        }
    }
    if is_currency_cat {
        for (core_id, ex_val) in [
            ("exalted", 1.0),
            ("divine", snap.divine_ex_rate),
            ("chaos", snap.chaos_ex_rate),
        ] {
            if let Some(&(Some(name), _)) = id_meta.get(core_id)
                && ex_val.is_finite()
                && ex_val > 0.0
            {
                snap.exchange_items
                    .entry(name.to_lowercase())
                    .or_insert_with(|| ExchangeItemEntry {
                        name: name.to_string(),
                        price_ex: ex_val,
                        trend_7d_pct: None,
                        volume: 1000.0,
                        category: "Currency".to_string(),
                        image_url: None,
                    });
            }
        }
    }

    snap.exchange_items.reserve(dto.lines.len());
    let mut count = 0usize;
    for line in &dto.lines {
        let Some(id) = line.id.as_deref() else {
            continue;
        };
        let Some(prim_val) = line.primary_value else {
            continue;
        };
        if !prim_val.is_finite() || prim_val <= 0.0 {
            continue;
        }
        let price_ex = prim_val * primary_to_ex;
        if !valid_pos(price_ex) {
            continue;
        }
        let raw_vol = line.volume_primary_value.unwrap_or(0.0) * primary_to_ex;
        let volume = if raw_vol.is_finite() && raw_vol >= 0.0 {
            raw_vol
        } else {
            0.0
        };
        let trend_7d_pct = line
            .sparkline
            .as_ref()
            .and_then(|s| s.total_change)
            .filter(|v| v.is_finite());

        if is_currency_cat {
            snap.rates_in_ex.insert(id.to_string(), price_ex);
            if id == "divine" {
                snap.divine_ex_rate = price_ex;
            } else if id == "chaos" {
                snap.chaos_ex_rate = price_ex;
            }
        }
        if let Some(&(Some(name), _)) = id_meta.get(id) {
            snap.exchange_items.insert(
                name.to_lowercase(),
                ExchangeItemEntry {
                    name: name.to_string(),
                    price_ex,
                    trend_7d_pct,
                    volume,
                    category: category.to_string(),
                    image_url: None,
                },
            );
            count += 1;
        }
    }
    count
}

fn ingest_scout_dto(dto: &ScoutUniquesDto, snap: &mut EconomySnapshot) -> (usize, u64) {
    let pages = dto.pages.unwrap_or(1);
    snap.uniques.reserve(dto.items.len());
    let mut added = 0usize;
    for item in &dto.items {
        let Some(name_raw) = item.name.as_deref() else {
            continue;
        };
        let name = name_raw.trim();
        if name.is_empty() {
            continue;
        }
        let price_ex = item.current_price.unwrap_or(0.0);
        if !price_ex.is_finite() || price_ex <= 0.0 {
            continue;
        }
        let base_type = item
            .item_type
            .as_deref()
            .or_else(|| {
                item.item_metadata
                    .as_ref()
                    .and_then(|m| m.base_type.as_deref())
            })
            .unwrap_or("")
            .to_string();
        let quantity = item.current_quantity.unwrap_or(0);
        let trend_7d_pct = item.price_logs.as_deref().and_then(|arr| {
            let mut pts: Vec<(&str, usize, f64)> = Vec::with_capacity(arr.len());
            for (idx, log) in arr.iter().flatten().enumerate() {
                if let Some(p) = log.price
                    && p.is_finite()
                    && p > 0.0
                {
                    let ts = log.time.as_deref().unwrap_or("");
                    pts.push((ts, idx, p));
                }
            }
            if pts.len() < 2 {
                return None;
            }
            let (oldest, newest) = if pts.iter().all(|(ts, _, _)| !ts.is_empty()) {
                pts.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
                (pts.first()?.2, pts.last()?.2)
            } else {
                (pts.last()?.2, pts.first()?.2)
            };
            if oldest <= 0.0 {
                return None;
            }
            let pct = ((newest - oldest) / oldest) * 100.0;
            pct.is_finite().then(|| (pct * 10.0).round() / 10.0)
        });
        let entry = UniqueItemEntry {
            name: name.to_string(),
            base_type,
            price_ex,
            trend_7d_pct,
            quantity,
            image_url: None,
        };
        snap.uniques.upsert(name.to_lowercase(), entry);
        added += 1;
    }
    (added, pages)
}

enum FetchedPayload {
    Ninja(NinjaOverviewDto),
    Scout(ScoutUniquesDto),
}

/// Fetches a fresh economy snapshot for `league` from `poe.ninja` + `poe2scout` (using small
/// parallel worker threads) and persists it atomically to disk.
/// Falls back to stale disk cache if all live fetches fail.
pub fn fetch_or_load_economy(
    league: &str,
    force_refresh: bool,
) -> Result<EconomySnapshot, EconomyError> {
    let stale_fallback = if let Some((cached, fresh)) = load_cached_economy(league) {
        if fresh && !force_refresh {
            return Ok(cached);
        }
        Some(cached)
    } else {
        None
    };

    let enc_league = percent_encode_component(league);

    // Build parallel fetch task list: poe.ninja categories + poe2scout unique categories
    #[derive(Clone, Copy)]
    enum FetchKind {
        Ninja(&'static str),
        ScoutUnique(&'static str),
    }
    let mut tasks: Vec<(FetchKind, String)> =
        Vec::with_capacity(POE_NINJA_CATEGORIES.len() + POE2SCOUT_UNIQUE_CATEGORIES.len());
    for &cat in POE_NINJA_CATEGORIES {
        tasks.push((
            FetchKind::Ninja(cat),
            format!(
                "https://poe.ninja/poe2/api/economy/exchange/current/overview?league={enc_league}&type={cat}"
            ),
        ));
    }
    for &cat in POE2SCOUT_UNIQUE_CATEGORIES {
        tasks.push((
            FetchKind::ScoutUnique(cat),
            format!(
                "https://api.poe2scout.com/poe2/Leagues/{enc_league}/Uniques/ByCategory?category={cat}&perPage=250"
            ),
        ));
    }

    // Fetch & deserialize directly into compact typed DTOs across up to 6 scoped threads
    let chunk_size = tasks.len().div_ceil(6).max(1);
    let results: Vec<(FetchKind, Result<FetchedPayload, EconomyError>)> =
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for chunk in tasks.chunks(chunk_size) {
                handles.push(scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(kind, url)| {
                            let parsed = curl_get_bytes(url).and_then(|bytes| match *kind {
                                FetchKind::Ninja(_) => {
                                    serde_json::from_slice::<NinjaOverviewDto>(&bytes)
                                        .map(FetchedPayload::Ninja)
                                        .map_err(|source| EconomyError::Json {
                                            context: url.clone(),
                                            source,
                                        })
                                }
                                FetchKind::ScoutUnique(_) => {
                                    serde_json::from_slice::<ScoutUniquesDto>(&bytes)
                                        .map(FetchedPayload::Scout)
                                        .map_err(|source| EconomyError::Json {
                                            context: url.clone(),
                                            source,
                                        })
                                }
                            });
                            (*kind, parsed)
                        })
                        .collect::<Vec<_>>()
                }));
            }
            let mut all = Vec::with_capacity(tasks.len());
            for h in handles {
                if let Ok(part) = h.join() {
                    all.extend(part);
                }
            }
            all
        });

    let mut snap = EconomySnapshot {
        league: league.to_string(),
        fetched_epoch: now_epoch_secs(),
        divine_ex_rate: 0.0,
        chaos_ex_rate: 0.0,
        currency_rates_live: false,
        rates_in_ex: HashMap::from([("exalted".to_string(), 1.0)]),
        exchange_items: HashMap::new(),
        uniques: UniqueMap::new(),
        currency_icons: HashMap::new(),
    };

    let mut ninja_loaded = 0usize;
    let mut scout_loaded = 0usize;
    let mut currency_loaded = false;
    let mut refreshed_ninja_cats: std::collections::HashSet<&'static str> =
        std::collections::HashSet::new();
    let mut scout_failures = 0usize;
    let mut extra_unique_pages: Vec<(&'static str, u64)> = Vec::new();

    // Parse Currency first so `divine_ex_rate` and `chaos_ex_rate` are established cleanly
    for (kind, res) in &results {
        if let (FetchKind::Ninja("Currency"), Ok(FetchedPayload::Ninja(dto))) = (kind, res) {
            let added = ingest_ninja_dto(dto, "Currency", &mut snap);
            ninja_loaded += added;
            if added > 0 || (snap.divine_ex_rate.is_finite() && snap.divine_ex_rate > 0.0) {
                currency_loaded = true;
                refreshed_ninja_cats.insert("Currency");
            }
        }
    }

    // Seed missing divine/chaos rates from a live stale_fallback BEFORE ingesting non-Currency
    // categories so divine-/chaos-primary non-Currency categories never fall back to 100/3.
    seed_missing_rates_from_stale(&mut snap, stale_fallback.as_ref());

    for (kind, res) in results {
        match (kind, res) {
            (FetchKind::Ninja("Currency"), _) => {}
            (FetchKind::Ninja(cat), Ok(FetchedPayload::Ninja(dto))) => {
                let added = ingest_ninja_dto(&dto, cat, &mut snap);
                ninja_loaded += added;
                if added > 0 {
                    refreshed_ninja_cats.insert(cat);
                }
            }
            (FetchKind::ScoutUnique(cat), Ok(FetchedPayload::Scout(dto))) => {
                let (added, pages) = ingest_scout_dto(&dto, &mut snap);
                scout_loaded += added;
                if pages > 1 {
                    extra_unique_pages.push((cat, pages.min(4)));
                }
            }
            (FetchKind::ScoutUnique(_), Err(_)) => {
                scout_failures += 1;
            }
            _ => {}
        }
    }

    // Fetch overflow pages (e.g. if armour uniques exceed 250) in parallel via `std::thread::scope`.
    if !extra_unique_pages.is_empty() {
        let mut overflow_urls: Vec<String> = Vec::new();
        for (cat, max_page) in extra_unique_pages {
            for page in 2..=max_page {
                overflow_urls.push(format!(
                    "https://api.poe2scout.com/poe2/Leagues/{enc_league}/Uniques/ByCategory?category={cat}&perPage=250&page={page}"
                ));
            }
        }
        let ov_chunk = overflow_urls.len().div_ceil(6).max(1);
        let overflow_results: Vec<Result<ScoutUniquesDto, EconomyError>> =
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in overflow_urls.chunks(ov_chunk) {
                    handles.push(scope.spawn(move || {
                        chunk
                            .iter()
                            .map(|url| {
                                let bytes = curl_get_bytes(url)?;
                                serde_json::from_slice::<ScoutUniquesDto>(&bytes).map_err(
                                    |source| EconomyError::Json {
                                        context: url.clone(),
                                        source,
                                    },
                                )
                            })
                            .collect::<Vec<_>>()
                    }));
                }
                let mut all = Vec::with_capacity(overflow_urls.len());
                for h in handles {
                    if let Ok(part) = h.join() {
                        all.extend(part);
                    } else {
                        all.push(Err(EconomyError::InvalidData(
                            "overflow unique fetch thread panicked".to_string(),
                        )));
                    }
                }
                all
            });
        for res in overflow_results {
            if let Ok(dto) = res {
                let (added, _) = ingest_scout_dto(&dto, &mut snap);
                scout_loaded += added;
            } else {
                scout_failures += 1;
            }
        }
    }

    if ninja_loaded == 0 && scout_loaded == 0 {
        if let Some(stale) = stale_fallback {
            return Ok(stale);
        }
        return Err(EconomyError::InvalidData(format!(
            "Failed to fetch live economy data for league '{league}'"
        )));
    }

    // Merge partial upstream outages with stale_fallback per data source so a poe.ninja
    // or poe2scout hiccup never wipes the healthy cached table, and finalize rate liveness.
    let should_persist = finalize_snapshot_rates_and_merge(
        &mut snap,
        stale_fallback.as_ref(),
        currency_loaded,
        ninja_loaded,
        &refreshed_ninja_cats,
        scout_loaded,
        scout_failures,
    );

    snap.shrink_to_fit();
    if should_persist {
        save_cached_economy(&snap);
    }
    Ok(snap)
}

fn seed_missing_rates_from_stale(
    snap: &mut EconomySnapshot,
    stale_fallback: Option<&EconomySnapshot>,
) {
    let Some(stale) = stale_fallback else {
        return;
    };
    if !stale.currency_rates_live {
        return;
    }
    if (!snap.divine_ex_rate.is_finite() || snap.divine_ex_rate <= 0.0)
        && stale.divine_ex_rate.is_finite()
        && stale.divine_ex_rate > 0.0
    {
        snap.divine_ex_rate = stale.divine_ex_rate;
        snap.rates_in_ex
            .insert("divine".to_string(), stale.divine_ex_rate);
    }
    if (!snap.chaos_ex_rate.is_finite() || snap.chaos_ex_rate <= 0.0)
        && stale.chaos_ex_rate.is_finite()
        && stale.chaos_ex_rate > 0.0
    {
        snap.chaos_ex_rate = stale.chaos_ex_rate;
        snap.rates_in_ex
            .insert("chaos".to_string(), stale.chaos_ex_rate);
    }
}

fn finalize_snapshot_rates_and_merge(
    snap: &mut EconomySnapshot,
    stale_fallback: Option<&EconomySnapshot>,
    currency_loaded: bool,
    ninja_loaded: usize,
    refreshed_ninja_cats: &std::collections::HashSet<&'static str>,
    scout_loaded: usize,
    scout_failures: usize,
) -> bool {
    if let Some(stale) = stale_fallback {
        merge_partial_stale_fallback(
            snap,
            stale,
            currency_loaded,
            ninja_loaded,
            refreshed_ninja_cats,
            scout_loaded,
            scout_failures,
        );
    }

    let has_valid_rates_before_fallback = snap.divine_ex_rate.is_finite()
        && snap.divine_ex_rate > 0.0
        && snap.chaos_ex_rate.is_finite()
        && snap.chaos_ex_rate > 0.0;
    let stale_had_live_rates = stale_fallback.is_some_and(|s| s.currency_rates_live);
    snap.currency_rates_live =
        (currency_loaded || stale_had_live_rates) && has_valid_rates_before_fallback;

    // Ensure valid final fallback rates if Currency & stale cache were both unavailable
    if !snap.divine_ex_rate.is_finite() || snap.divine_ex_rate <= 0.0 {
        snap.divine_ex_rate = 100.0;
    }
    if !snap.chaos_ex_rate.is_finite() || snap.chaos_ex_rate <= 0.0 {
        snap.chaos_ex_rate = 3.0;
    }
    snap.rates_in_ex.insert("exalted".to_string(), 1.0);
    snap.rates_in_ex
        .entry("divine".to_string())
        .or_insert(snap.divine_ex_rate);
    snap.rates_in_ex
        .entry("chaos".to_string())
        .or_insert(snap.chaos_ex_rate);

    if !snap.currency_rates_live || snap.exchange_items.is_empty() {
        snap.fetched_epoch = 0;
        false
    } else if !currency_loaded || ninja_loaded == 0 {
        // Never re-stamp days-old fallback currency rates as fresh during a poe.ninja outage.
        snap.fetched_epoch = stale_fallback.map_or(0, |s| s.fetched_epoch);
        false
    } else {
        true
    }
}

fn merge_partial_stale_fallback(
    snap: &mut EconomySnapshot,
    stale: &EconomySnapshot,
    currency_loaded: bool,
    ninja_loaded: usize,
    refreshed_ninja_cats: &std::collections::HashSet<&'static str>,
    scout_loaded: usize,
    scout_failures: usize,
) {
    // 1. Independently recover missing divine/chaos rates from a live stale fallback even when
    //    Currency partially loaded, and restore missing `rates_in_ex` entries when `!currency_loaded`.
    if stale.currency_rates_live {
        if (!snap.divine_ex_rate.is_finite() || snap.divine_ex_rate <= 0.0)
            && stale.divine_ex_rate.is_finite()
            && stale.divine_ex_rate > 0.0
        {
            snap.divine_ex_rate = stale.divine_ex_rate;
        }
        if (!snap.chaos_ex_rate.is_finite() || snap.chaos_ex_rate <= 0.0)
            && stale.chaos_ex_rate.is_finite()
            && stale.chaos_ex_rate > 0.0
        {
            snap.chaos_ex_rate = stale.chaos_ex_rate;
        }
        if !currency_loaded {
            for (k, &v) in &stale.rates_in_ex {
                if v.is_finite() && v > 0.0 {
                    snap.rates_in_ex.entry(k.clone()).or_insert(v);
                }
            }
        }
    }

    // 2. Preserve exchange items for any poe.ninja category that failed (or all if poe.ninja was down)
    if ninja_loaded == 0 {
        snap.exchange_items = stale.exchange_items.clone();
        snap.currency_icons = stale.currency_icons.clone();
    } else {
        for (k, entry) in &stale.exchange_items {
            let already_refreshed = refreshed_ninja_cats.contains(entry.category.as_str())
                || refreshed_ninja_cats
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(&entry.category));
            if !already_refreshed {
                snap.exchange_items
                    .entry(k.clone())
                    .or_insert_with(|| entry.clone());
            }
        }
        for (k, url) in &stale.currency_icons {
            snap.currency_icons
                .entry(k.clone())
                .or_insert_with(|| url.clone());
        }
    }

    // 3. Preserve poe2scout uniques if poe2scout was down or had partial category failures
    if scout_loaded == 0 {
        snap.uniques = stale.uniques.clone();
    } else if scout_failures > 0 {
        snap.uniques.merge_missing_from(&stale.uniques);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_stack_size_including_commas() {
        let clip = "Item Class: Stackable Currency\nRarity: Currency\nChaos Orb\n--------\nStack Size: 14/20\n";
        assert_eq!(parse_stack_size(clip), Some(14));

        let big = "Stack Size: 1,250/5,000\n";
        assert_eq!(parse_stack_size(big), Some(1250));
        assert_eq!(parse_stack_size("No stack here"), None);
    }

    #[test]
    fn poe_ninja_divine_primary_converts_accurately_to_exalted() {
        let payload = json!({
            "core": {
                "primary": "divine",
                "secondary": "chaos",
                "rates": { "exalted": 300.0, "chaos": 30.0 },
                "items": [
                    { "id": "divine", "name": "Divine Orb" },
                    { "id": "exalted", "name": "Exalted Orb" },
                    { "id": "chaos", "name": "Chaos Orb" }
                ]
            },
            "items": [
                { "id": "alch", "name": "Orb of Alchemy" }
            ],
            "lines": [
                {
                    "id": "alch",
                    "primaryValue": 0.01,
                    "volumePrimaryValue": 100.0,
                    "sparkline": { "totalChange": -12.5 }
                }
            ]
        });

        let mut snap = EconomySnapshot::default();
        parse_poe_ninja_overview(&payload, "Currency", &mut snap);
        assert!((snap.divine_ex_rate - 300.0).abs() < 1e-6);
        assert!((snap.chaos_ex_rate - 10.0).abs() < 1e-6);

        let hit = snap
            .lookup_item_with_text(
                "Orb of Alchemy",
                "",
                "Currency",
                "Stackable Currency",
                "Stack Size: 10/20",
            )
            .expect("should match Orb of Alchemy");
        assert!((hit.unit_price_ex - 3.0).abs() < 1e-6);
        assert!((hit.total_price_ex - 30.0).abs() < 1e-6);
        assert_eq!(hit.stack_size, Some(10));
        assert_eq!(hit.trend_7d_pct, Some(-12.5));

        let div_hit = snap
            .lookup_item("divine orb", "", "Currency", "Stackable Currency")
            .expect("core Divine Orb should be indexed");
        assert!((div_hit.unit_price_ex - 300.0).abs() < 1e-6);
    }

    #[test]
    fn poe2scout_uniques_lookup_and_trend_work() {
        let payload = json!({
            "CurrentPage": 1,
            "Pages": 1,
            "Total": 1,
            "Items": [
                {
                    "Name": "Headhunter",
                    "Type": "Heavy Belt",
                    "CurrentPrice": 12000.0,
                    "CurrentQuantity": 42,
                    "PriceLogs": [
                        null,
                        { "Price": 12000.0, "Quantity": 42 },
                        { "Price": 10000.0, "Quantity": 35 }
                    ]
                }
            ]
        });
        let mut snap = EconomySnapshot::default();
        let (added, pages) = parse_poe2scout_uniques(&payload, &mut snap);
        assert_eq!(added, 1);
        assert_eq!(pages, 1);

        let hit = snap
            .lookup_item("headhunter", "Heavy Belt", "Unique", "Belts")
            .expect("should match unique Headhunter");
        assert_eq!(hit.source, PriceSource::Poe2Scout);
        assert!((hit.unit_price_ex - 12000.0).abs() < 1e-6);
        assert_eq!(hit.trend_7d_pct, Some(20.0));

        // Rare belt should NOT hit currency or unique economy tables
        assert!(
            snap.lookup_item("Storm Coil", "Heavy Belt", "Rare", "Belts")
                .is_none()
        );
    }

    #[test]
    fn picks_current_softcore_league() {
        let leagues = json!([
            { "Value": "Dawn of the Hunt", "IsCurrent": false },
            { "Value": "HC Conquerors of Wraeclast", "IsCurrent": true },
            { "Value": "Conquerors of Wraeclast", "IsCurrent": true }
        ]);
        assert_eq!(
            pick_current_league_from_json(&leagues).as_deref(),
            Some("Conquerors of Wraeclast")
        );
    }

    #[test]
    fn poe_ninja_images_are_captured_per_item_and_currency() {
        let payload = json!({
            "core": {
                "primary": "exalted",
                "rates": { "divine": 0.0025, "chaos": 0.5 },
                "items": [
                    { "id": "exalted", "name": "Exalted Orb",
                      "image": "https://assets.poe.ninja/poe2/items/stackablecurrency/currencyaddmodtorare.webp" },
                    { "id": "divine", "name": "Divine Orb",
                      "image": "https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues-new.webp" },
                    { "id": "chaos", "name": "Chaos Orb", "image": "  " }
                ]
            },
            "items": [
                { "id": "mirror", "name": "Mirror of Kalandra",
                  "image": "https://assets.poe.ninja/poe2/items/stackablecurrency/currencyduplicate.webp" },
                { "id": "alch", "name": "Orb of Alchemy", "image": "http://insecure.example/alch.webp" }
            ],
            "lines": [
                { "id": "mirror", "primaryValue": 90000.0 },
                { "id": "alch", "primaryValue": 0.4 }
            ]
        });
        let mut snap = EconomySnapshot::default();
        parse_poe_ninja_overview(&payload, "Currency", &mut snap);

        let mirror = snap
            .exchange_items
            .get("mirror of kalandra")
            .expect("mirror");
        // Unused per-item `image_url` is intentionally omitted to cut snapshot RAM & disk JSON.
        assert!(mirror.image_url.is_none());
        // Non-HTTPS images are dropped, never stored.
        assert!(snap.exchange_items["orb of alchemy"].image_url.is_none());
        assert!(!snap.currency_icons.contains_key("alch"));
        // Core currency icons are still captured in `currency_icons`; blank image falls back.
        assert_eq!(
            snap.currency_icon_url("mirror").as_deref(),
            Some("https://assets.poe.ninja/poe2/items/stackablecurrency/currencyduplicate.webp")
        );
        assert_eq!(
            snap.currency_icon_url("Divine").as_deref(),
            Some(
                "https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues-new.webp"
            )
        );
        assert_eq!(
            snap.currency_icon_url("chaos").as_deref(),
            known_currency_icon_url("chaos")
        );
        assert!(snap.currency_icon_url("alch").is_none());

        let urls = currency_icon_urls_from(Some(&snap));
        assert_eq!(urls.len(), 4);
        assert!(urls["divine"].ends_with("currencymodvalues-new.webp"));
        assert!(urls["exalted"].ends_with("currencyaddmodtorare.webp"));
        let fallback = currency_icon_urls_from(None);
        for (id, url) in KNOWN_CURRENCY_ICONS {
            assert_eq!(fallback[*id], *url);
            assert!(url.starts_with("https://assets.poe.ninja/poe2/items/"));
        }
    }

    #[test]
    fn poe2scout_icon_url_is_parsed() {
        let payload = json!({
            "Pages": 1,
            "Items": [{
                "Name": "Ingenuity",
                "Type": "Utility Belt",
                "CurrentPrice": 600.0,
                "CurrentQuantity": 7,
                "IconUrl": "https://web.poecdn.com/gen/image/WzI1LDE0/abc123/Ingenuity.png"
            }, {
                "Name": "Bones of Ullr",
                "Type": "Silk Slippers",
                "CurrentPrice": 5.0
            }]
        });
        let mut snap = EconomySnapshot::default();
        let (added, _) = parse_poe2scout_uniques(&payload, &mut snap);
        assert_eq!(added, 2);
        // Unused per-unique `image_url` is not populated (saves ~104 KB RAM + 43% disk JSON).
        assert!(snap.uniques["ingenuity"][0].image_url.is_none());
        assert!(snap.uniques["bones of ullr"][0].image_url.is_none());
        let serialized = serde_json::to_string(&snap).unwrap();
        assert!(
            !serialized.contains("image_url"),
            "skip_serializing_if must omit None image_url from disk JSON"
        );
    }

    #[test]
    fn legacy_cached_snapshot_without_icon_fields_still_deserializes() {
        // Shape written by v0.5.0 (no `image_url`, no `currency_icons`).
        let legacy = r#"{
            "league": "Conquerors of Wraeclast",
            "fetched_epoch": 1766000000,
            "divine_ex_rate": 400.0,
            "chaos_ex_rate": 2.0,
            "rates_in_ex": { "exalted": 1.0, "divine": 400.0 },
            "exchange_items": {
                "divine orb": { "name": "Divine Orb", "price_ex": 400.0, "trend_7d_pct": null,
                                "volume": 1000.0, "category": "Currency" }
            },
            "uniques": {
                "headhunter": [{ "name": "Headhunter", "base_type": "Heavy Belt", "price_ex": 9000.0,
                                 "trend_7d_pct": 3.0, "quantity": 4 }]
            }
        }"#;
        let snap: EconomySnapshot = serde_json::from_str(legacy).expect("legacy cache");
        assert!(
            snap.currency_rates_live,
            "legacy snapshots default currency_rates_live=true"
        );
        assert!(snap.currency_icons.is_empty());
        assert!(snap.exchange_items["divine orb"].image_url.is_none());
        assert!(snap.uniques["headhunter"][0].image_url.is_none());
        assert_eq!(
            snap.currency_icon_url("divine").as_deref(),
            known_currency_icon_url("divine")
        );

        // Round-trip keeps the new fields.
        let mut snap = snap;
        snap.currency_icons
            .insert("divine".into(), "https://assets.poe.ninja/x.webp".into());
        let back: EconomySnapshot =
            serde_json::from_str(&serde_json::to_string(&snap).expect("ser")).expect("de");
        assert_eq!(
            back.currency_icons["divine"],
            "https://assets.poe.ninja/x.webp"
        );
    }

    #[test]
    fn newest_cached_economy_picks_latest_valid_file() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("poe2-econ-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        assert!(newest_cached_economy(&dir).is_none());
        let mut snap = EconomySnapshot {
            league: "Test".into(),
            ..Default::default()
        };
        snap.currency_icons
            .insert("exalted".into(), "https://assets.poe.ninja/ex.webp".into());
        fs::write(
            dir.join("economy_test.json"),
            serde_json::to_string(&snap).expect("ser"),
        )
        .expect("write");
        fs::write(dir.join("economy_current_league.txt"), "Test").expect("write");
        let got = newest_cached_economy(&dir).expect("snapshot");
        assert_eq!(got.league, "Test");
        assert_eq!(
            currency_icon_urls_from(Some(&got))["exalted"],
            "https://assets.poe.ninja/ex.webp"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_currency_category_does_not_clobber_rates_and_rejects_non_finite_reciprocals() {
        let mut snap = EconomySnapshot {
            divine_ex_rate: 310.0,
            chaos_ex_rate: 11.0,
            ..Default::default()
        };
        let runes = json!({
            "core": {
                "primary": "exalted",
                "rates": { "divine": 1e-320, "chaos": 0.5 },
                "items": []
            },
            "items": [{ "id": "iron-rune", "name": "Iron Rune" }],
            "lines": [{ "id": "iron-rune", "primaryValue": 2.5 }]
        });
        let added = parse_poe_ninja_overview(&runes, "Runes", &mut snap);
        assert_eq!(added, 1);
        assert!((snap.divine_ex_rate - 310.0).abs() < 1e-9);
        assert!((snap.chaos_ex_rate - 11.0).abs() < 1e-9);
        assert!(snap.divine_ex_rate.is_finite());
    }

    #[test]
    fn partial_outage_merge_preserves_healthy_source_tables() {
        let mut stale = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: 1000,
            divine_ex_rate: 280.0,
            chaos_ex_rate: 9.5,
            currency_rates_live: true,
            ..Default::default()
        };
        stale.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 280.0,
                trend_7d_pct: None,
                volume: 500.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        stale.uniques.insert(
            "headhunter".into(),
            vec![UniqueItemEntry {
                name: "Headhunter".into(),
                base_type: "Heavy Belt".into(),
                price_ex: 12_000.0,
                trend_7d_pct: None,
                quantity: 20,
                image_url: None,
            }],
        );

        // Simulate poe.ninja healthy (Currency refreshed) while poe2scout is completely down
        let mut snap_ninja_only = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: 2000,
            divine_ex_rate: 300.0,
            chaos_ex_rate: 10.0,
            ..Default::default()
        };
        snap_ninja_only.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 300.0,
                trend_7d_pct: None,
                volume: 600.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        let refreshed = std::collections::HashSet::from(["Currency"]);
        finalize_snapshot_rates_and_merge(
            &mut snap_ninja_only,
            Some(&stale),
            true,
            1,
            &refreshed,
            0,
            5,
        );
        assert!(snap_ninja_only.currency_rates_live);
        assert!((snap_ninja_only.divine_ex_rate - 300.0).abs() < 1e-9);
        assert!(snap_ninja_only.uniques.contains_key("headhunter"));

        // Simulate poe.ninja Currency outage with NO stale fallback -> fabricated 100/3 marked NOT live
        let mut snap_no_currency = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: 3000,
            divine_ex_rate: 0.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: false,
            rates_in_ex: HashMap::from([("exalted".into(), 1.0)]),
            ..Default::default()
        };
        let empty_refreshed = std::collections::HashSet::new();
        finalize_snapshot_rates_and_merge(
            &mut snap_no_currency,
            None,
            false,
            0,
            &empty_refreshed,
            10,
            0,
        );
        assert!(!snap_no_currency.currency_rates_live);
        assert!((snap_no_currency.divine_ex_rate - 100.0).abs() < 1e-9);
        assert!((snap_no_currency.chaos_ex_rate - 3.0).abs() < 1e-9);

        // Second consecutive poe.ninja outage with non-live stale fallback MUST stay non-live
        let mut snap_still_no_currency = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: 4000,
            divine_ex_rate: 0.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: false,
            rates_in_ex: HashMap::from([("exalted".into(), 1.0)]),
            ..Default::default()
        };
        finalize_snapshot_rates_and_merge(
            &mut snap_still_no_currency,
            Some(&snap_no_currency),
            false,
            0,
            &empty_refreshed,
            10,
            0,
        );
        assert!(!snap_still_no_currency.currency_rates_live);

        // poe.ninja outage WITH a live stale fallback preserves real rates and stays live
        let mut snap_from_live_stale = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: 5000,
            divine_ex_rate: 0.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: false,
            rates_in_ex: HashMap::from([("exalted".into(), 1.0)]),
            ..Default::default()
        };
        finalize_snapshot_rates_and_merge(
            &mut snap_from_live_stale,
            Some(&stale),
            false,
            0,
            &empty_refreshed,
            10,
            0,
        );
        assert!(snap_from_live_stale.currency_rates_live);
        assert!((snap_from_live_stale.divine_ex_rate - 280.0).abs() < 1e-9);
        assert!((snap_from_live_stale.chaos_ex_rate - 9.5).abs() < 1e-9);
    }

    #[test]
    fn lookup_item_recognizes_relic_rarity_alongside_unique() {
        let mut snap = EconomySnapshot::default();
        snap.uniques.insert(
            "headhunter".to_string(),
            vec![UniqueItemEntry {
                name: "Headhunter".to_string(),
                base_type: "Heavy Belt".to_string(),
                price_ex: 12000.0,
                trend_7d_pct: Some(4.2),
                quantity: 55,
                image_url: None,
            }],
        );
        snap.exchange_items.insert(
            "urn relic".to_string(),
            ExchangeItemEntry {
                name: "Urn Relic".to_string(),
                price_ex: 15.0,
                trend_7d_pct: None,
                volume: 40.0,
                category: "Relics".to_string(),
                image_url: None,
            },
        );

        let hit = snap
            .lookup_item("Headhunter", "Heavy Belt", "Relic", "Belts")
            .expect("foil Relic unique should resolve in uniques table");
        assert!(hit.is_unique);
        assert_eq!(hit.source, PriceSource::Poe2Scout);
        assert!((hit.unit_price_ex - 12000.0).abs() < 1e-6);

        // Missing foil Relic unique must NOT fall through to exchange_items.
        assert!(
            snap.lookup_item("Urn Relic", "", "Relic", "Belts")
                .is_none()
        );

        // Non-unique Sanctum Relic (`Item Class: Relics`, `Rarity: Magic`) still checks exchange_items.
        let sanctum = snap
            .lookup_item("Bountiful Urn Relic", "Urn Relic", "Magic", "Relics")
            .expect("magic Sanctum Relic can resolve via exchange_items");
        assert!(!sanctum.is_unique);
        assert!((sanctum.unit_price_ex - 15.0).abs() < 1e-6);
    }

    #[test]
    fn typed_dto_ingestion_matches_value_parsers() {
        let ninja_payload = json!({
            "core": {
                "primary": "divine",
                "rates": { "exalted": 300.0, "chaos": 30.0 },
                "items": [
                    { "id": "divine", "name": "Divine Orb", "image": "https://assets.poe.ninja/div.webp" },
                    { "id": "exalted", "name": "Exalted Orb" },
                    { "id": "chaos", "name": "Chaos Orb" }
                ]
            },
            "items": [{ "id": "alch", "name": "Orb of Alchemy", "image": "https://assets.poe.ninja/alch.webp" }],
            "lines": [{ "id": "alch", "primaryValue": 0.01, "volumePrimaryValue": 100.0, "sparkline": { "totalChange": -5.5 } }]
        });
        let scout_payload = json!({
            "Pages": 2,
            "Items": [{
                "Name": "Headhunter",
                "Type": "Heavy Belt",
                "CurrentPrice": 12000.0,
                "CurrentQuantity": 42,
                "IconUrl": "https://web.poecdn.com/gen/image/hh.png",
                "PriceLogs": [null, { "Price": 12000.0 }, { "Price": 10000.0 }]
            }]
        });

        let mut snap_val = EconomySnapshot::default();
        let n_val = parse_poe_ninja_overview(&ninja_payload, "Currency", &mut snap_val);
        let (s_val, p_val) = parse_poe2scout_uniques(&scout_payload, &mut snap_val);

        let ninja_dto: NinjaOverviewDto =
            serde_json::from_str(&serde_json::to_string(&ninja_payload).unwrap()).unwrap();
        let scout_dto: ScoutUniquesDto =
            serde_json::from_str(&serde_json::to_string(&scout_payload).unwrap()).unwrap();
        let mut snap_dto = EconomySnapshot::default();
        let n_dto = ingest_ninja_dto(&ninja_dto, "Currency", &mut snap_dto);
        let (s_dto, p_dto) = ingest_scout_dto(&scout_dto, &mut snap_dto);

        assert_eq!(n_val, n_dto);
        assert_eq!((s_val, p_val), (s_dto, p_dto));
        assert!((snap_val.divine_ex_rate - snap_dto.divine_ex_rate).abs() < 1e-9);
        assert!((snap_val.chaos_ex_rate - snap_dto.chaos_ex_rate).abs() < 1e-9);
        assert_eq!(snap_val.currency_icons, snap_dto.currency_icons);
        assert_eq!(
            snap_val.exchange_items["orb of alchemy"].price_ex,
            snap_dto.exchange_items["orb of alchemy"].price_ex
        );
        assert_eq!(
            snap_val.uniques["headhunter"][0].trend_7d_pct,
            snap_dto.uniques["headhunter"][0].trend_7d_pct
        );
        assert!(matches!(
            snap_dto.uniques.bucket("headhunter"),
            Some(UniqueBucket::Single(_))
        ));
    }

    #[test]
    fn compute_reforge_3to1_ev_covers_liquid_emotions_essences_runes_waystones_and_filters_noise() {
        let mut snap = EconomySnapshot::default();
        let mut add = |name: &str, price_ex: f64, category: &str| {
            snap.exchange_items.insert(
                name.to_lowercase(),
                ExchangeItemEntry {
                    name: name.to_string(),
                    price_ex,
                    trend_7d_pct: None,
                    volume: 100.0,
                    category: category.to_string(),
                    image_url: None,
                },
            );
        };

        // Liquid Emotions (real PoE 2 1.0 names)
        add("Diluted Liquid Greed", 2.0, "Delirium");
        add("Liquid Paranoia", 8.2, "Delirium"); // 3*2.0=6.0 -> +2.2 Ex (+36.7% ROI) => profitable!
        add("Liquid Envy", 7.4, "Delirium");
        add("Liquid Disgust", 25.4, "Delirium"); // 3*7.4=22.2 -> +3.2 Ex (+14.4% ROI) => profitable!
        add("Concentrated Liquid Suffering", 715.0, "Delirium");
        add("Concentrated Liquid Isolation", 2405.0, "Delirium"); // +260 Ex (+12.1% ROI) => profitable!
        add("Ancient Diluted Liquid Ire", 1.0, "Delirium");
        add("Ancient Diluted Liquid Guilt", 4.0, "Delirium"); // +1.0 Ex (+33.3% ROI) => profitable!

        // Essences (Lesser -> Normal -> Greater; Greater -> Perfect must NOT trigger)
        add("Lesser Essence of Haste", 2.5, "Essences");
        add("Essence of Haste", 9.0, "Essences"); // 3*2.5=7.5 -> +1.5 Ex (+20% ROI) => profitable!
        add("Greater Essence of Haste", 10.0, "Essences"); // 3*9.0=27.0 -> -17.0 Ex => NOT profitable
        add("Perfect Essence of Haste", 40.0, "Essences"); // must NOT be targeted from Greater!

        // Runes (Lesser -> Normal -> Greater; Greater -> Perfect must NOT trigger)
        add("Lesser Iron Rune", 5.0, "Runes");
        add("Iron Rune", 18.0, "Runes"); // 3*5.0=15.0 -> +3.0 Ex (+20% ROI) => profitable!
        add("Greater Iron Rune", 2.5, "Runes"); // 3*18.0=54.0 -> -51.5 Ex => NOT profitable
        add("Perfect Iron Rune", 450.0, "Runes"); // must NOT be targeted from Greater!

        // Tiny sub-0.2 Ex noise & <5% ROI noise
        add("Lesser Mind Rune", 0.30, "Runes");
        add("Mind Rune", 1.05, "Runes"); // cost=0.90, profit=0.15 Ex (<= 0.2) => NOT profitable!
        add("Lesser Stone Rune", 10.0, "Runes");
        add("Stone Rune", 31.0, "Runes"); // cost=30.0, profit=1.0 Ex, ROI=3.33% (< 5%) => NOT profitable!

        // Waystones (Tier 14 -> Tier 15 profitable; Tier 16 has no upgrade)
        add("Waystone (Tier 14)", 1.0, "Waystones");
        add("Waystone (Tier 15)", 4.5, "Waystones"); // 3*1.0=3.0 -> +1.5 Ex (+50% ROI) => profitable!
        add("Waystone (Tier 16)", 20.0, "Waystones");

        // 1. Profitable Liquid Emotion (1.0 key + legacy "Distilled Greed" alias!)
        let greed = snap
            .compute_reforge_3to1_ev("Diluted Liquid Greed")
            .expect("Diluted Liquid Greed -> Liquid Paranoia");
        assert_eq!(greed.input_name, "Diluted Liquid Greed");
        assert_eq!(greed.output_name, "Liquid Paranoia");
        assert!((greed.profit_ex - 2.2).abs() < 1e-6);
        assert!((greed.roi_pct - (2.2 / 6.0 * 100.0)).abs() < 1e-6);
        assert!(greed.profitable);

        let greed_legacy = snap
            .compute_reforge_3to1_ev("Distilled Greed")
            .expect("legacy Distilled Greed alias resolves against 1.0 keys");
        assert_eq!(greed_legacy.output_name, "Liquid Paranoia");
        assert!(greed_legacy.profitable);

        // Top-tier Isolation has no next rung
        assert!(
            snap.compute_reforge_3to1_ev("Concentrated Liquid Isolation")
                .is_none()
        );
        assert!(
            snap.compute_reforge_3to1_ev("Distilled Isolation")
                .is_none()
        );

        // Ancient Liquid Emotions & Essences are NOT deterministic same-type 3:1 upgrades
        assert!(
            snap.compute_reforge_3to1_ev("Ancient Diluted Liquid Ire")
                .is_none(),
            "Ancient Liquid Emotions must NOT produce deterministic 3:1 EV"
        );
        assert!(
            snap.compute_reforge_3to1_ev("Lesser Essence of Haste")
                .is_none(),
            "Lesser Essence must NOT produce deterministic same-type 3:1 EV"
        );
        assert!(
            snap.compute_reforge_3to1_ev("Essence of Haste").is_none(),
            "Normal Essence must NOT produce deterministic same-type 3:1 EV"
        );
        assert!(
            snap.compute_reforge_3to1_ev("Greater Essence of Haste")
                .is_none(),
            "Greater Essence must NOT reforge to Perfect Essence"
        );

        // 2. Runes: Lesser -> Normal profitable, Normal -> Greater unprofitable, Greater -> None
        let less_rune = snap
            .compute_reforge_3to1_ev("Lesser Iron Rune")
            .expect("Lesser Iron Rune -> Iron Rune");
        assert_eq!(less_rune.output_name, "Iron Rune");
        assert!((less_rune.profit_ex - 3.0).abs() < 1e-6);
        assert!(less_rune.profitable);

        let norm_rune = snap
            .compute_reforge_3to1_ev("Iron Rune")
            .expect("Iron Rune -> Greater Iron Rune");
        assert_eq!(norm_rune.output_name, "Greater Iron Rune");
        assert!(!norm_rune.profitable);

        assert!(
            snap.compute_reforge_3to1_ev("Greater Iron Rune").is_none(),
            "Greater Rune must NOT reforge to Perfect Rune"
        );

        // 4. Noise thresholds: profit <= 0.2 Ex or ROI < 5% must be profitable=false
        let tiny_profit = snap
            .compute_reforge_3to1_ev("Lesser Mind Rune")
            .expect("Lesser Mind Rune -> Mind Rune");
        assert!((tiny_profit.profit_ex - 0.15).abs() < 1e-6);
        assert!(tiny_profit.roi_pct > 15.0);
        assert!(
            !tiny_profit.profitable,
            "sub-0.2 Ex profit must be filtered"
        );

        let tiny_roi = snap
            .compute_reforge_3to1_ev("Lesser Stone Rune")
            .expect("Lesser Stone Rune -> Stone Rune");
        assert!((tiny_roi.profit_ex - 1.0).abs() < 1e-6);
        assert!(tiny_roi.roi_pct < 5.0);
        assert!(!tiny_roi.profitable, "sub-5% ROI must be filtered");

        // 5. Waystones: Tier 14 -> Tier 15 profitable; Tier 16 -> None
        let ws14 = snap
            .compute_reforge_3to1_ev("Waystone (Tier 14)")
            .expect("Tier 14 -> Tier 15");
        assert_eq!(ws14.output_name, "Waystone (Tier 15)");
        assert!((ws14.profit_ex - 1.5).abs() < 1e-6);
        assert!(ws14.profitable);
        assert!(snap.compute_reforge_3to1_ev("Waystone (Tier 16)").is_none());

        // 6. Unknown items / gear return None
        assert!(snap.compute_reforge_3to1_ev("Divine Orb").is_none());
        assert!(snap.compute_reforge_3to1_ev("Storm Coil").is_none());
        assert!(snap.compute_reforge_3to1_ev("").is_none());

        // 7. PoE 2 1.0 categories include Verisium and Forgemarks
        assert!(POE_NINJA_CATEGORIES.contains(&"Verisium"));
        assert!(POE_NINJA_CATEGORIES.contains(&"Forgemarks"));
    }

    #[test]
    fn sanitize_league_filename_caps_length_at_64_and_trims_separators() {
        let huge = format!("____{}____", "A".repeat(120));
        let sanitized = sanitize_league_filename(&huge);
        assert_eq!(sanitized.len(), 64);
        assert!(sanitized.bytes().all(|b| b == b'a'));

        // Trailing separator right at char 64 must be trimmed cleanly
        let edge = format!("{} beta", "x".repeat(63));
        let edge_out = sanitize_league_filename(&edge);
        assert_eq!(edge_out.len(), 63);
        assert!(!edge_out.ends_with('_'));

        assert_eq!(sanitize_league_filename("   ---   "), "standard");
        assert_eq!(
            sanitize_league_filename("Conquerors of Wraeclast"),
            "conquerors_of_wraeclast"
        );
    }

    #[test]
    fn future_fetched_epoch_is_not_fresh_and_load_sanitizes_rates_and_compacts_uniques() {
        let now = now_epoch_secs();
        let mut future_snap = EconomySnapshot {
            league: "Future".into(),
            fetched_epoch: now + 3600,
            currency_rates_live: true,
            ..Default::default()
        };
        future_snap.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 300.0,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        assert!(
            !future_snap.is_fresh(),
            "future fetched_epoch (> now + 60s) must never be considered fresh"
        );

        let mut slight_skew = EconomySnapshot {
            league: "Skew".into(),
            fetched_epoch: now + 30,
            currency_rates_live: true,
            ..Default::default()
        };
        assert!(
            !slight_skew.is_fresh(),
            "empty exchange_items snapshot must NOT be considered fresh"
        );
        slight_skew.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 300.0,
                trend_7d_pct: None,
                volume: 100.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        assert!(slight_skew.is_fresh(), "small <=60s NTP skew stays fresh");
        slight_skew.currency_rates_live = false;
        assert!(
            !slight_skew.is_fresh(),
            "non-live currency rates snapshot must NOT be considered fresh"
        );

        // Multi-variant unique spills cleanly from Single -> Multi and roundtrips JSON array format
        let mut map = UniqueMap::new();
        map.upsert(
            "against the darkness".into(),
            UniqueItemEntry {
                name: "Against the Darkness".into(),
                base_type: "Time-Lost Diamond".into(),
                price_ex: 120.0,
                trend_7d_pct: None,
                quantity: 10,
                image_url: None,
            },
        );
        assert!(matches!(
            map.bucket("against the darkness"),
            Some(UniqueBucket::Single(_))
        ));
        map.upsert(
            "against the darkness".into(),
            UniqueItemEntry {
                name: "Against the Darkness".into(),
                base_type: "Time-Lost Ruby".into(),
                price_ex: 240.0,
                trend_7d_pct: None,
                quantity: 5,
                image_url: None,
            },
        );
        assert!(matches!(
            map.bucket("against the darkness"),
            Some(UniqueBucket::Multi(_))
        ));
        assert_eq!(map["against the darkness"].len(), 2);

        // Disk load sanitizes non-positive rates, clears currency_rates_live, and strips legacy image_url
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "poe2_econ_sanitize_{}_{nanos}.json",
            std::process::id()
        ));
        let bad_json = format!(
            r#"{{
                "league": "Test",
                "fetched_epoch": {now},
                "divine_ex_rate": 0.0,
                "chaos_ex_rate": -5.0,
                "currency_rates_live": true,
                "rates_in_ex": {{}},
                "exchange_items": {{
                    "divine orb": {{
                        "name": "Divine Orb",
                        "price_ex": 100.0,
                        "trend_7d_pct": null,
                        "volume": 50.0,
                        "category": "Currency",
                        "image_url": "https://assets.poe.ninja/old.webp"
                    }}
                }},
                "uniques": {{
                    "headhunter": [{{
                        "name": "Headhunter",
                        "base_type": "Heavy Belt",
                        "price_ex": 5000.0,
                        "trend_7d_pct": null,
                        "quantity": 10,
                        "image_url": "https://web.poecdn.com/old.png"
                    }}]
                }},
                "currency_icons": {{
                    "divine": "https://assets.poe.ninja/div.webp",
                    "alch": "https://assets.poe.ninja/alch.webp"
                }}
            }}"#
        );
        fs::write(&p, bad_json).unwrap();
        let (loaded, _fresh) = load_cached_economy_from_path(&p).expect("loads and sanitizes");
        let _ = fs::remove_file(&p);
        assert!(!loaded.currency_rates_live);
        assert!((loaded.divine_ex_rate - 100.0).abs() < 1e-9);
        assert!((loaded.chaos_ex_rate - 3.0).abs() < 1e-9);
        assert!(loaded.exchange_items["divine orb"].image_url.is_none());
        assert!(loaded.uniques["headhunter"][0].image_url.is_none());
        assert!(matches!(
            loaded.uniques.bucket("headhunter"),
            Some(UniqueBucket::Single(_))
        ));
        assert!(loaded.currency_icons.contains_key("divine"));
        assert!(!loaded.currency_icons.contains_key("alch"));
    }

    #[test]
    fn r06_06_11_12_freshness_stale_seeding_core_cat_and_disk_validation() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        // R06-06: save_cached_economy must NOT persist non-live or empty-exchange_items snapshots
        let uniq_league = format!("r06_06_no_persist_{}_{}", std::process::id(), now);
        let cache_p = economy_cache_path(&uniq_league);
        let _ = fs::remove_file(&cache_p);
        let mut non_live = EconomySnapshot {
            league: uniq_league.clone(),
            fetched_epoch: now,
            divine_ex_rate: 300.0,
            chaos_ex_rate: 10.0,
            currency_rates_live: false,
            ..Default::default()
        };
        non_live.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 300.0,
                trend_7d_pct: None,
                volume: 50.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        save_cached_economy(&non_live);
        assert!(
            !cache_p.exists(),
            "non-live snapshot must not be written to disk"
        );

        let empty_live = EconomySnapshot {
            league: uniq_league,
            fetched_epoch: now,
            divine_ex_rate: 300.0,
            chaos_ex_rate: 10.0,
            currency_rates_live: true,
            ..Default::default()
        };
        save_cached_economy(&empty_live);
        assert!(
            !cache_p.exists(),
            "empty exchange_items snapshot must not be written to disk"
        );
        let _ = fs::remove_file(&cache_p);

        // R06-11: seed_missing_rates_from_stale before divine-primary non-Currency ingestion;
        // non-Currency category must NOT synthesize core.items Currency entries;
        // merge_partial_stale_fallback recovers missing chaos_ex_rate independently.
        let stale = EconomySnapshot {
            league: "Test".into(),
            fetched_epoch: now.saturating_sub(3600),
            divine_ex_rate: 320.0,
            chaos_ex_rate: 11.0,
            currency_rates_live: true,
            ..Default::default()
        };
        let mut snap = EconomySnapshot {
            league: "Test".into(),
            divine_ex_rate: 0.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: false,
            ..Default::default()
        };
        seed_missing_rates_from_stale(&mut snap, Some(&stale));
        assert!((snap.divine_ex_rate - 320.0).abs() < 1e-9);
        assert!((snap.chaos_ex_rate - 11.0).abs() < 1e-9);

        let delirium_payload = serde_json::json!({
            "core": {
                "primary": "divine",
                "rates": { "exalted": 320.0 },
                "items": [
                    { "id": "divine", "name": "Divine Orb" },
                    { "id": "exalted", "name": "Exalted Orb" }
                ]
            },
            "items": [
                { "id": "distilled-isolation", "name": "Distilled Isolation" }
            ],
            "lines": [
                { "id": "distilled-isolation", "primaryValue": 2.0, "volumePrimaryValue": 10.0 }
            ]
        });
        let n_del = parse_poe_ninja_overview(&delirium_payload, "Delirium", &mut snap);
        assert_eq!(n_del, 1);
        assert!(
            (snap.exchange_items["distilled isolation"].price_ex - 640.0).abs() < 1e-6,
            "seeded divine_ex_rate=320 must price 2.0 Div at 640 Ex"
        );
        assert!(
            !snap.exchange_items.contains_key("divine orb"),
            "non-Currency category must NOT synthesize core.items Currency entries"
        );

        let mut partial = EconomySnapshot {
            league: "Test".into(),
            divine_ex_rate: 315.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: true,
            ..Default::default()
        };
        let empty_cats = std::collections::HashSet::new();
        merge_partial_stale_fallback(&mut partial, &stale, true, 1, &empty_cats, 0, 0);
        assert!(
            (partial.chaos_ex_rate - 11.0).abs() < 1e-9,
            "missing chaos_ex_rate must recover independently even when currency_loaded==true"
        );

        // R06-12: Disk load validates requested league and prunes non-positive rates_in_ex
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!(
            "poe2_econ_r06_12_{}_{nanos}.json",
            std::process::id()
        ));
        let json_txt = format!(
            r#"{{
                "league": "LeagueA",
                "fetched_epoch": {now},
                "divine_ex_rate": 250.0,
                "chaos_ex_rate": 10.0,
                "currency_rates_live": true,
                "rates_in_ex": {{ "exalted": 1.0, "zero_bad": 0.0, "neg_bad": -4.0 }},
                "exchange_items": {{
                    "divine orb": {{
                        "name": "Divine Orb",
                        "price_ex": 250.0,
                        "trend_7d_pct": null,
                        "volume": 50.0,
                        "category": "Currency"
                    }}
                }},
                "uniques": {{}},
                "currency_icons": {{}}
            }}"#
        );
        fs::write(&p, json_txt).unwrap();
        assert!(
            load_cached_economy_from_path_for_league(&p, Some("LeagueB")).is_none(),
            "mismatched league cache file must be rejected"
        );
        let (ok_snap, _) = load_cached_economy_from_path_for_league(&p, Some("leaguea"))
            .expect("case-insensitive matching league must load");
        let _ = fs::remove_file(&p);
        assert!(ok_snap.rates_in_ex.contains_key("exalted"));
        assert!(!ok_snap.rates_in_ex.contains_key("zero_bad"));
        assert!(!ok_snap.rates_in_ex.contains_key("neg_bad"));
    }

    #[test]
    fn r5_6_outage_preserves_stale_epoch_and_skips_re_stamping() {
        let now = now_epoch_secs();
        let days_old_epoch = now.saturating_sub(3 * 86_400);
        let mut stale = EconomySnapshot {
            league: "Standard".into(),
            fetched_epoch: days_old_epoch,
            divine_ex_rate: 310.0,
            chaos_ex_rate: 10.5,
            currency_rates_live: true,
            ..Default::default()
        };
        stale.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 310.0,
                trend_7d_pct: None,
                volume: 800.0,
                category: "Currency".into(),
                image_url: None,
            },
        );

        // poe.ninja outage (currency_loaded=false, ninja_loaded=0) while poe2scout succeeded:
        // must preserve days-old fetched_epoch and return should_persist=false so old rates
        // are NEVER re-stamped as fresh!
        let mut snap_outage = EconomySnapshot {
            league: "Standard".into(),
            fetched_epoch: now,
            divine_ex_rate: 0.0,
            chaos_ex_rate: 0.0,
            currency_rates_live: false,
            rates_in_ex: HashMap::from([("exalted".into(), 1.0)]),
            ..Default::default()
        };
        let empty = std::collections::HashSet::new();
        let should_persist = finalize_snapshot_rates_and_merge(
            &mut snap_outage,
            Some(&stale),
            false,
            0,
            &empty,
            42,
            0,
        );
        assert!(
            !should_persist,
            "poe.ninja outage must skip save_cached_economy"
        );
        assert_eq!(
            snap_outage.fetched_epoch, days_old_epoch,
            "outage must preserve stale_fallback.fetched_epoch instead of stamping now"
        );
        assert!(!snap_outage.is_fresh());
        assert!(snap_outage.currency_rates_live);
        assert!((snap_outage.divine_ex_rate - 310.0).abs() < 1e-9);

        // When Currency + ninja DO succeed, fetched_epoch stays fresh and should_persist=true
        let mut snap_live = EconomySnapshot {
            league: "Standard".into(),
            fetched_epoch: now,
            divine_ex_rate: 330.0,
            chaos_ex_rate: 11.0,
            currency_rates_live: false,
            rates_in_ex: HashMap::from([("exalted".into(), 1.0)]),
            ..Default::default()
        };
        snap_live.exchange_items.insert(
            "divine orb".into(),
            ExchangeItemEntry {
                name: "Divine Orb".into(),
                price_ex: 330.0,
                trend_7d_pct: None,
                volume: 900.0,
                category: "Currency".into(),
                image_url: None,
            },
        );
        let refreshed = std::collections::HashSet::from(["Currency"]);
        let should_persist_live = finalize_snapshot_rates_and_merge(
            &mut snap_live,
            Some(&stale),
            true,
            1,
            &refreshed,
            42,
            0,
        );
        assert!(should_persist_live);
        assert_eq!(snap_live.fetched_epoch, now);
        assert!(snap_live.is_fresh());
    }

    #[test]
    fn r5_10_ingest_scout_dto_sorts_price_logs_chronologically_matching_value_parser() {
        // Deliberately unsorted timestamps (oldest in the middle, newest at the end) + lowercase alias
        let payload = json!({
            "Pages": 1,
            "Items": [
                {
                    "Name": "Astramentis",
                    "Type": "Stellar Amulet",
                    "CurrentPrice": 1500.0,
                    "CurrentQuantity": 12,
                    "PriceLogs": [
                        { "Price": 1200.0, "Time": "2026-04-12T00:00:00Z" },
                        { "Price": 1000.0, "Time": "2026-04-10T00:00:00Z" },
                        { "Price": 1500.0, "time": "2026-04-16T00:00:00Z" }
                    ]
                },
                {
                    "Name": "Timeless Ring",
                    "Type": "Gold Ring",
                    "CurrentPrice": 80.0,
                    "CurrentQuantity": 5,
                    "PriceLogs": [
                        { "Price": 80.0 },
                        { "Price": 100.0 }
                    ]
                }
            ]
        });

        let mut snap_val = EconomySnapshot::default();
        parse_poe2scout_uniques(&payload, &mut snap_val);

        let dto: ScoutUniquesDto =
            serde_json::from_str(&serde_json::to_string(&payload).unwrap()).unwrap();
        let mut snap_dto = EconomySnapshot::default();
        ingest_scout_dto(&dto, &mut snap_dto);

        // Oldest is 1000.0 (2026-04-10), newest is 1500.0 (2026-04-16) => +50.0%
        assert_eq!(snap_dto.uniques["astramentis"][0].trend_7d_pct, Some(50.0));
        assert_eq!(
            snap_dto.uniques["astramentis"][0].trend_7d_pct,
            snap_val.uniques["astramentis"][0].trend_7d_pct
        );
        // Without timestamps, preserves newest-first fallback: (80 - 100) / 100 = -20.0%
        assert_eq!(
            snap_dto.uniques["timeless ring"][0].trend_7d_pct,
            Some(-20.0)
        );
        assert_eq!(
            snap_dto.uniques["timeless ring"][0].trend_7d_pct,
            snap_val.uniques["timeless ring"][0].trend_7d_pct
        );
    }

    #[test]
    fn r4_8c_and_r5_2_error_context_source_and_fallback_rates_override() {
        let src_err = serde_json::from_str::<Value>("{bad json").unwrap_err();
        let err = EconomyError::Json {
            context: "https://poe.ninja/poe2/api/test".to_string(),
            source: src_err,
        };
        assert!(err.to_string().contains("https://poe.ninja/poe2/api/test"));
        assert!(std::error::Error::source(&err).is_some());

        let cold = EconomySnapshot::default();
        assert!(!cold.currency_rates_live);
        let ov = cold
            .fallback_rates_override(340.0)
            .expect("non-live snap should return divine override map");
        assert!((ov["divine"] - 340.0).abs() < 1e-9);
        assert!((ov["exalted"] - 1.0).abs() < 1e-9);

        let live = EconomySnapshot {
            currency_rates_live: true,
            ..Default::default()
        };
        assert!(
            live.fallback_rates_override(340.0).is_none(),
            "live snap should not allocate an override map"
        );
    }
}
