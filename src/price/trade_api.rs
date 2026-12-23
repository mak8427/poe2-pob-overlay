use crate::affix::{is_downside_mod, is_property_line};
use crate::config::cache_dir;
use crate::price::economy::{atomic_write_file, percent_encode_component};
use crate::price::estimator::{
    ItemFeatures, MarketListing, clean_mod_line, first_signed_number, format_age_hours,
    format_price_ex, is_ignored_special_mod, strip_ascii_suffix_ci,
};
use crate::types::{ItemHeader, PriceFilterSpec, PriceQueryOptions};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const STATS_CACHE_TTL_SECS: u64 = 24 * 3600;
const TRADE_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mak8427/poe2-pob-overlay)"
);
const TRADE_API_BASE: &str = "https://www.pathofexile.com/api/trade2";
const TRADE_WEB_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";

/// Indexed lookup table built from GGG's `/api/trade2/data/stats` payload.
#[derive(Debug, Clone)]
pub struct TradeStatsIndex {
    /// Normalized mod text (with `#` placeholders) -> `(stat_id, canonical_label)`.
    by_norm_text: HashMap<String, (String, String)>,
    /// Sign-stripped normalized mod text (`+` removed) -> `(stat_id, canonical_label)`.
    by_unsigned_text: HashMap<String, (String, String)>,
    /// Local-only explicit normalized mod text (`(Local)` stripped) -> `(explicit.stat_*, canonical_label)`.
    local_explicit_by_norm_text: HashMap<String, (String, String)>,
    /// Local-only explicit sign-stripped normalized mod text (`(Local)` stripped) -> `(explicit.stat_*, canonical_label)`.
    local_explicit_by_unsigned_text: HashMap<String, (String, String)>,
    /// Implicit-only normalized mod text -> `(implicit.stat_*, canonical_label)`.
    implicit_by_norm_text: HashMap<String, (String, String)>,
    /// Implicit-only sign-stripped normalized mod text -> `(implicit.stat_*, canonical_label)`.
    implicit_by_unsigned_text: HashMap<String, (String, String)>,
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
    ("explicit.stat_2901986750", "+#% to all Elemental Resistances"),
    ("explicit.stat_3372524247", "+#% to Fire Resistance"),
    ("explicit.stat_4220027924", "+#% to Cold Resistance"),
    ("explicit.stat_1671376347", "+#% to Lightning Resistance"),
    ("explicit.stat_2923486259", "+#% to Chaos Resistance"),
    ("explicit.stat_4080418644", "+# to Strength"),
    ("explicit.stat_3261801346", "+# to Dexterity"),
    ("explicit.stat_328541901", "+# to Intelligence"),
    ("explicit.stat_1379411836", "+# to all Attributes"),
    ("explicit.stat_3917489142", "#% increased Rarity of Items found"),
    ("explicit.stat_681332047", "#% increased Attack Speed"),
    ("explicit.stat_2891184298", "#% increased Cast Speed"),
    ("explicit.stat_587431675", "#% increased Critical Hit Chance"),
    ("explicit.stat_3556824919", "#% increased Critical Damage Bonus"),
    ("explicit.stat_124131830", "+# to Level of all Spell Skills"),
    ("explicit.stat_9187492", "+# to Level of all Melee Skills"),
    ("explicit.stat_1202301673", "+# to Level of all Projectile Skills"),
    ("explicit.stat_2162097452", "+# to Level of all Minion Skills"),
    ("explicit.stat_591105508", "+# to Level of all Fire Spell Skills"),
    ("explicit.stat_2254480358", "+# to Level of all Cold Spell Skills"),
    ("explicit.stat_1545858329", "+# to Level of all Lightning Spell Skills"),
    ("explicit.stat_4226189338", "+# to Level of all Chaos Spell Skills"),
    ("explicit.stat_1600707273", "+# to Level of all Physical Spell Skills"),
    ("explicit.stat_2974417149", "#% increased Spell Damage"),
    ("explicit.stat_1509134228", "#% increased Physical Damage"),
    ("explicit.stat_387439868", "#% increased Elemental Damage with Attacks"),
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
];

const BUILTIN_LOCAL_EXPLICIT_STATS: &[(&str, &str)] = &[
    ("explicit.stat_3484657501", "+# to Armour (Local)"),
    ("explicit.stat_1062208444", "#% increased Armour (Local)"),
    ("explicit.stat_53045048", "+# to Evasion Rating (Local)"),
    ("explicit.stat_124859000", "#% increased Evasion Rating (Local)"),
    ("explicit.stat_4052037485", "+# to maximum Energy Shield (Local)"),
    ("explicit.stat_2481353198", "#% increased Block chance (Local)"),
    ("explicit.stat_210067635", "#% increased Attack Speed (Local)"),
    ("explicit.stat_691932474", "+# to Accuracy Rating (Local)"),
];

fn strip_local_suffix(s: &str) -> Option<&str> {
    strip_ascii_suffix_ci(s.trim_end(), "(local)").map(str::trim_end)
}

/// Returns `true` for Unique and foil Relic rarities (both priced via exact unique name/base).
pub(crate) fn is_unique_rarity(rarity: &str) -> bool {
    rarity.eq_ignore_ascii_case("unique") || rarity.eq_ignore_ascii_case("relic")
}

/// Returns `true` for Trade2 equipment categories supported by live comp valuation.
pub(crate) fn is_live_comp_equipment_category(category: &str) -> bool {
    category.starts_with("armour.")
        || category.starts_with("weapon.")
        || category.starts_with("accessory.")
        || category == "jewel"
        || category == "flask"
}

fn is_equipment_nonunique_rarity(rarity: &str) -> bool {
    rarity.eq_ignore_ascii_case("normal")
        || rarity.eq_ignore_ascii_case("magic")
        || rarity.eq_ignore_ascii_case("rare")
}

/// Guards live GGG Trade2 comp searches so carved Skill Gems, Djinn Baryas, Inscribed Ultimatums,
/// Sanctum Relics, or unmapped non-equipment items missing from `poe.ninja` NEVER fall through
/// into a server-wide nameless wildcard search.
pub(crate) fn validate_live_trade_target(
    hdr: &ItemHeader,
    features: &ItemFeatures,
) -> Result<(), String> {
    if is_unique_rarity(&hdr.rarity) {
        if hdr.name.trim().is_empty() && features.base_type.trim().is_empty() {
            return Err(
                "Cannot run live Trade search without an item name or base type — use Open on Trade"
                    .to_string(),
            );
        }
        return Ok(());
    }
    if is_live_comp_equipment_category(&features.category)
        && is_equipment_nonunique_rarity(&hdr.rarity)
    {
        return Ok(());
    }
    let label = if !hdr.item_class.trim().is_empty() {
        hdr.item_class.trim()
    } else if !hdr.name.trim().is_empty() {
        hdr.name.trim()
    } else {
        "this item"
    };
    Err(format!(
        "Live Trade comp search is not supported for \"{label}\" (non-equipment item missing from poe.ninja) — use Open on Trade"
    ))
}

fn should_prefer_local_explicit(norm: &str, category: &str) -> bool {
    let cat = category.trim().to_ascii_lowercase();
    if cat.starts_with("armour.") && cat != "armour.quiver" {
        norm.contains("armour")
            || norm.contains("evasion")
            || norm.contains("energy shield")
            || norm.contains("block")
    } else if cat.starts_with("weapon.") || cat == "weapon" {
        norm.contains("attack speed") || norm.contains("accuracy")
    } else {
        false
    }
}

impl TradeStatsIndex {
    /// Built-in PoE 2 stat IDs so filter construction & offline tests always work cleanly even
    /// before `/api/trade2/data/stats` has been downloaded.
    pub fn builtin_fallback() -> Self {
        let mut idx = Self {
            by_norm_text: HashMap::new(),
            by_unsigned_text: HashMap::new(),
            local_explicit_by_norm_text: HashMap::new(),
            local_explicit_by_unsigned_text: HashMap::new(),
            implicit_by_norm_text: HashMap::new(),
            implicit_by_unsigned_text: HashMap::new(),
            pseudo_life: Some("pseudo.pseudo_total_life".to_string()),
            pseudo_ele_res: Some("pseudo.pseudo_total_elemental_resistance".to_string()),
            pseudo_chaos_res: Some("pseudo.pseudo_total_chaos_resistance".to_string()),
            pseudo_attrs: Some("pseudo.pseudo_total_attributes".to_string()),
            loaded_from_api: false,
        };

        for &(id, text) in BUILTIN_EXPLICIT_STATS {
            idx.insert_entry(id, text, false);
        }
        for &(id, text) in BUILTIN_LOCAL_EXPLICIT_STATS {
            idx.insert_local_explicit_entry(id, text);
        }
        idx
    }

    /// Parses GGG's `/api/trade2/data/stats` JSON into an indexed lookup table.
    pub fn from_stats_json(val: &Value) -> Option<Self> {
        let groups = val.get("result").and_then(Value::as_array)?;
        if groups.is_empty() {
            return None;
        }
        let mut idx = Self {
            by_norm_text: HashMap::new(),
            by_unsigned_text: HashMap::new(),
            local_explicit_by_norm_text: HashMap::new(),
            local_explicit_by_unsigned_text: HashMap::new(),
            implicit_by_norm_text: HashMap::new(),
            implicit_by_unsigned_text: HashMap::new(),
            pseudo_life: None,
            pseudo_ele_res: None,
            pseudo_chaos_res: None,
            pseudo_attrs: None,
            loaded_from_api: true,
        };

        let has_non_null_option = |entry: &Value| entry.get("option").is_some_and(|v| !v.is_null());

        // First pass: index non-explicit groups (implicit/enchant/rune/fractured) as lower priority,
        // skipping option-parameterized stats which fail `{"min": X}` queries on Trade2.
        for group in groups {
            let group_id = group.get("id").and_then(Value::as_str).unwrap_or("");
            if group_id == "explicit" || group_id == "pseudo" {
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
                        idx.insert_entry(id, text, false);
                        if group_id == "implicit" {
                            idx.insert_implicit_entry(id, text);
                        }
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
                        idx.insert_explicit_canonical(id, text);
                        if strip_local_suffix(&strip_bracket_markup(text)).is_some() {
                            idx.insert_local_explicit_entry(id, text);
                        }
                    }
                }
            }
        }

        // Fill any absent built-in stats without overriding anything already provided by the API.
        for &(id, text) in BUILTIN_EXPLICIT_STATS {
            let display = strip_bracket_markup(text);
            let norm = normalize_mod_template(&display);
            let unsigned = norm.trim_start_matches('+').to_string();
            if !idx.by_norm_text.contains_key(&norm)
                && !idx.by_unsigned_text.contains_key(&unsigned)
            {
                idx.insert_entry(id, text, false);
            }
        }
        for &(id, text) in BUILTIN_LOCAL_EXPLICIT_STATS {
            let display = strip_bracket_markup(text);
            if let Some(base_text) = strip_local_suffix(&display) {
                let norm = normalize_mod_template(base_text);
                let unsigned = norm.trim_start_matches('+').to_string();
                if !idx.local_explicit_by_norm_text.contains_key(&norm)
                    && !idx.local_explicit_by_unsigned_text.contains_key(&unsigned)
                {
                    idx.insert_local_explicit_entry(id, text);
                }
            }
        }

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
                    let text_low = strip_bracket_markup(
                        entry.get("text").and_then(Value::as_str).unwrap_or(""),
                    )
                    .to_lowercase();
                    if id == "pseudo.pseudo_total_life" {
                        idx.pseudo_life = Some(id.to_string());
                    } else if idx.pseudo_life.as_deref() != Some("pseudo.pseudo_total_life")
                        && (text_low.contains("total maximum life")
                            || text_low.contains("total to maximum life"))
                    {
                        idx.pseudo_life.get_or_insert_with(|| id.to_string());
                    } else if id == "pseudo.pseudo_total_elemental_resistance" {
                        idx.pseudo_ele_res = Some(id.to_string());
                    } else if idx.pseudo_ele_res.as_deref()
                        != Some("pseudo.pseudo_total_elemental_resistance")
                        && text_low.contains("total elemental resistance")
                    {
                        idx.pseudo_ele_res.get_or_insert_with(|| id.to_string());
                    } else if id == "pseudo.pseudo_total_chaos_resistance" {
                        idx.pseudo_chaos_res = Some(id.to_string());
                    } else if idx.pseudo_chaos_res.as_deref()
                        != Some("pseudo.pseudo_total_chaos_resistance")
                        && (text_low.contains("total chaos resistance")
                            || text_low.contains("total to chaos resistance"))
                    {
                        idx.pseudo_chaos_res.get_or_insert_with(|| id.to_string());
                    } else if id == "pseudo.pseudo_total_attributes" {
                        idx.pseudo_attrs = Some(id.to_string());
                    } else if idx.pseudo_attrs.as_deref() != Some("pseudo.pseudo_total_attributes")
                        && (text_low.contains("total attributes")
                            || text_low.contains("total to attributes")
                            || text_low.contains("total to all attributes"))
                    {
                        idx.pseudo_attrs.get_or_insert_with(|| id.to_string());
                    }
                }
            }
        }

        Some(idx)
    }

    fn insert_entry(&mut self, id: &str, raw_text: &str, overwrite: bool) {
        let display = strip_bracket_markup(raw_text);
        let norm = normalize_mod_template(&display);
        if norm.is_empty() {
            return;
        }
        let unsigned = norm.trim_start_matches('+').to_string();
        let entry = (id.to_string(), display);
        if overwrite {
            self.by_norm_text.insert(norm, entry.clone());
            self.by_unsigned_text.insert(unsigned, entry);
        } else {
            self.by_norm_text.entry(norm).or_insert_with(|| entry.clone());
            self.by_unsigned_text.entry(unsigned).or_insert(entry);
        }
    }

    fn insert_explicit_canonical(&mut self, id: &str, raw_text: &str) {
        let display = strip_bracket_markup(raw_text);
        let norm = normalize_mod_template(&display);
        if norm.is_empty() {
            return;
        }
        let unsigned = norm.trim_start_matches('+').to_string();
        let signed = format!("+{unsigned}");
        let entry = (id.to_string(), display);
        let replace_norm = self
            .by_norm_text
            .get(&norm)
            .is_none_or(|(existing_id, _)| !existing_id.starts_with("explicit."));
        if replace_norm {
            self.by_norm_text.insert(norm, entry.clone());
        }
        // Replace any stale non-`explicit.` entry (e.g. `rune.*`/`implicit.*`/`enchant.*`)
        // in `by_norm_text` for BOTH `unsigned` (`"# to spirit"`) AND `signed` (`"+# to spirit"`)
        // so signed clipboard lines like `"+30 to Spirit"` never hit a shadowed non-explicit ID.
        for key in [&unsigned, &signed] {
            if self
                .by_norm_text
                .get(key.as_str())
                .is_some_and(|(existing_id, _)| !existing_id.starts_with("explicit."))
            {
                self.by_norm_text.insert(key.clone(), entry.clone());
            }
        }
        let replace_unsigned = self
            .by_unsigned_text
            .get(&unsigned)
            .is_none_or(|(existing_id, _)| !existing_id.starts_with("explicit."));
        if replace_unsigned {
            self.by_unsigned_text.insert(unsigned, entry);
        }
    }

    fn insert_local_explicit_entry(&mut self, id: &str, raw_text: &str) {
        let display = strip_bracket_markup(raw_text);
        let Some(base_display) = strip_local_suffix(&display) else {
            return;
        };
        let norm = normalize_mod_template(base_display);
        if norm.is_empty() {
            return;
        }
        let unsigned = norm.trim_start_matches('+').to_string();
        let entry = (id.to_string(), display);
        self.local_explicit_by_norm_text
            .entry(norm)
            .or_insert_with(|| entry.clone());
        self.local_explicit_by_unsigned_text
            .entry(unsigned)
            .or_insert(entry);
    }

    fn insert_implicit_entry(&mut self, id: &str, raw_text: &str) {
        let display = strip_bracket_markup(raw_text);
        let norm = normalize_mod_template(&display);
        if norm.is_empty() {
            return;
        }
        let unsigned = norm.trim_start_matches('+').to_string();
        let entry = (id.to_string(), display);
        self.implicit_by_norm_text
            .entry(norm)
            .or_insert_with(|| entry.clone());
        self.implicit_by_unsigned_text.entry(unsigned).or_insert(entry);
    }

    /// Maps any raw PoE 2 clipboard modifier line to `(stat_id, display_template)`.
    #[cfg(test)]
    pub fn lookup_mod(&self, raw_mod_line: &str) -> Option<(String, String)> {
        let cleaned = clean_mod_line(raw_mod_line);
        let norm = normalize_mod_template(&cleaned);
        if norm.is_empty() {
            return None;
        }
        self.by_norm_text
            .get(&norm)
            .or_else(|| self.by_unsigned_text.get(norm.trim_start_matches('+')))
            .cloned()
    }

    /// Category-aware modifier lookup disambiguating `(Local)` explicit stats from global stats:
    /// - `armour.*` (excluding `armour.quiver`): prefers `(Local)` for Armour / Evasion / ES / Block.
    /// - `weapon.*`: prefers `(Local)` for Attack Speed / Accuracy Rating.
    /// - `accessory.*` / `jewel` / `armour.quiver` / other: prefers global stats.
    pub fn lookup_mod_for_category(
        &self,
        raw_mod_line: &str,
        category: &str,
    ) -> Option<(String, String)> {
        let cleaned = clean_mod_line(raw_mod_line);
        let norm = normalize_mod_template(&cleaned);
        if norm.is_empty() {
            return None;
        }
        if should_prefer_local_explicit(&norm, category)
            && let Some(local_hit) = self
                .local_explicit_by_norm_text
                .get(&norm)
                .or_else(|| {
                    self.local_explicit_by_unsigned_text
                        .get(norm.trim_start_matches('+'))
                })
        {
            return Some(local_hit.clone());
        }
        self.by_norm_text
            .get(&norm)
            .or_else(|| self.by_unsigned_text.get(norm.trim_start_matches('+')))
            .cloned()
    }

    /// Maps a PoE 2 `(implicit)` clipboard modifier line strictly to an `implicit.*` stat ID.
    pub fn lookup_implicit_mod(&self, raw_mod_line: &str) -> Option<(String, String)> {
        let cleaned = clean_mod_line(raw_mod_line);
        let norm = normalize_mod_template(&cleaned);
        if norm.is_empty() {
            return None;
        }
        self.implicit_by_norm_text
            .get(&norm)
            .or_else(|| {
                self.implicit_by_unsigned_text
                    .get(norm.trim_start_matches('+'))
            })
            .cloned()
    }
}

/// Strips PoE 2 trade stat bracket markup: `[Fire|Fire]` -> `Fire`, `[Attack]` -> `Attack`.
pub(crate) fn strip_bracket_markup(s: &str) -> String {
    if !s.contains('[') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find(']') {
            let inside = &after_open[..close];
            let display = inside.rsplit('|').next().unwrap_or(inside);
            out.push_str(display);
            rest = &after_open[close + 1..];
        } else {
            out.push('[');
            rest = after_open;
        }
    }
    out.push_str(rest);
    out
}

/// Normalizes a PoE 2 mod line by replacing numeric values with `#` and lowercasing.
pub fn normalize_mod_template(line: &str) -> String {
    let cleaned = strip_bracket_markup(&clean_mod_line(line));
    let mut out = String::with_capacity(cleaned.len());
    let bytes = cleaned.as_bytes();
    let mut i = 0;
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
        let ch = cleaned[i..].chars().next().unwrap_or(' ');
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
        prev_space = false;
        i += ch.len_utf8();
    }
    out.trim().to_string()
}

/// Extracts numeric value for a mod filter: returns midpoint `(a + b) / 2` for `"Adds A to B ..."`
/// flat damage mods, or the first numeric roll otherwise.
fn extract_mod_filter_value(line: &str) -> Option<f64> {
    let cleaned = clean_mod_line(line);
    let low = cleaned.to_lowercase();
    if low.starts_with("adds ")
        && let Some((left, right)) = low.split_once(" to ")
        && let (Some(a), Some(b)) = (first_signed_number(left), first_signed_number(right))
    {
        return Some(0.5 * (a + b));
    }
    first_signed_number(&cleaned)
}

fn trade_stats_cache_path() -> PathBuf {
    cache_dir().join("trade2_stats.json")
}

/// Loads `trade2_stats.json` from local disk cache along with its age (elapsed since mtime).
pub(crate) fn load_cached_trade_stats_with_age() -> Option<(TradeStatsIndex, Option<Duration>)> {
    let path = trade_stats_cache_path();
    let raw = fs::read_to_string(&path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    let idx = TradeStatsIndex::from_stats_json(&val)?;
    let age = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| SystemTime::now().duration_since(mt).ok());
    Some((idx, age))
}

/// Loads `trade2_stats.json` from local disk cache without making any network requests.
/// Returns `(index, is_fresh)`.
pub fn load_cached_trade_stats() -> Option<(TradeStatsIndex, bool)> {
    let (idx, age) = load_cached_trade_stats_with_age()?;
    let fresh = age.is_some_and(|a| a < Duration::from_secs(STATS_CACHE_TTL_SECS));
    Some((idx, fresh))
}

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

fn is_non_player_target_mod(low: &str) -> bool {
    low.contains("minion")
        || low.contains("allies")
        || low.contains("ally")
        || low.contains("totem")
        || low.contains("enemy")
        || low.contains("enemies")
}

/// Computes explicit-only Movement Speed from clipboard explicit mod lines (excluding `(implicit)`,
/// `(rune)`, `(enchant)`, downsides, and minion/ally lines).
fn sum_explicit_move_speed(mod_lines: &[String]) -> f64 {
    let mut total = 0.0f64;
    for line in mod_lines {
        let low = line.to_lowercase();
        if low.contains("movement speed")
            && !low.contains("penalty")
            && !is_non_player_target_mod(&low)
            && let Some(val) = first_signed_number(line)
        {
            if is_downside_mod(&low) {
                total -= val.abs();
            } else {
                total += val;
            }
        }
    }
    total.max(0.0)
}

/// Computes explicit-only flat `+Spirit` from clipboard explicit mod lines (excluding `(implicit)`,
/// `(rune)`, `(enchant)`, downsides, reservation/efficiency, and minion/ally lines).
fn sum_explicit_spirit(mod_lines: &[String]) -> f64 {
    let mut total = 0.0f64;
    for line in mod_lines {
        let low = line.to_lowercase();
        if low.contains("to spirit")
            && !low.contains("reservation")
            && !low.contains("efficiency")
            && !is_non_player_target_mod(&low)
            && let Some(val) = first_signed_number(line)
        {
            if is_downside_mod(&low) {
                total -= val.abs();
            } else {
                total += val;
            }
        }
    }
    total.max(0.0)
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
    if is_unique_rarity(&hdr.rarity) {
        return Vec::new();
    }

    const MAX_AUTO_ENABLED: usize = 3;
    const MAX_TOTAL_FILTERS: usize = 16;

    let ratio = if opts.min_roll_ratio.is_finite() {
        opts.min_roll_ratio.clamp(0.30, 1.0)
    } else {
        0.75
    };
    let mut filters: Vec<PriceFilterSpec> = Vec::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut anchor_count = 0usize;
    let mut enabled_count = 0usize;

    let push_filter = |list: &mut Vec<PriceFilterSpec>,
                       seen: &mut HashSet<String>,
                       spec: PriceFilterSpec|
     -> bool {
        if list.len() < MAX_TOTAL_FILTERS && !spec.id.is_empty() && seen.insert(spec.id.clone()) {
            list.push(spec);
            true
        } else {
            false
        }
    };

    let cat = features.category.as_str();
    let is_boots = cat == "armour.boots";
    let is_chest = cat == "armour.chest";
    let is_helm = cat == "armour.helmet";
    let is_shield_or_focus = matches!(cat, "armour.shield" | "armour.buckler" | "armour.focus");
    let is_armour_piece = cat.starts_with("armour.") && cat != "armour.quiver";
    let is_sceptre = cat == "weapon.sceptre";
    let is_caster_weapon = matches!(cat, "weapon.wand" | "weapon.staff" | "weapon.sceptre");
    let is_martial_weapon = cat.starts_with("weapon") && !is_caster_weapon;

    // Collect explicit-only and implicit mod lines upfront so explicit-only stat filters
    // (Boots Movement Speed, Body Armour / Amulet Spirit) never use total implicit+rune rolls!
    let mod_lines = extract_clipboard_mod_lines(raw_text, hdr);
    let implicit_lines = extract_clipboard_implicit_lines(raw_text, hdr);
    let explicit_move_speed = sum_explicit_move_speed(&mod_lines);
    let explicit_spirit = sum_explicit_spirit(&mod_lines);

    // -------------------------------------------------------------------------
    // 1. Smart Default Anchors (`enabled: true`, `is_anchor: true`, max 2)
    // -------------------------------------------------------------------------
    if is_martial_weapon {
        if features.pdps >= 80.0
            && features.pdps >= features.edps * 0.5
            && anchor_count < 2
            && push_filter(
                &mut filters,
                &mut used_ids,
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
            enabled_count += 1;
        }
        if features.edps >= 80.0
            && features.edps >= features.pdps * 0.5
            && anchor_count < 2
            && push_filter(
                &mut filters,
                &mut used_ids,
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
            enabled_count += 1;
        }
    }

    if is_sceptre
        && features.spirit >= 100.0
        && anchor_count < 2
        && push_filter(
            &mut filters,
            &mut used_ids,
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
        enabled_count += 1;
    }

    if (is_chest || is_helm || is_shield_or_focus) && anchor_count < 2 {
        let es_min = if is_chest { 220.0 } else { 130.0 };
        let ar_ev_min = if is_chest { 450.0 } else { 240.0 };
        // Pick the single strongest defense anchor on armour pieces
        if features.es >= es_min && features.es * 2.0 >= features.armour.max(features.evasion) {
            if push_filter(
                &mut filters,
                &mut used_ids,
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
                enabled_count += 1;
            }
        } else if features.armour >= ar_ev_min && features.armour >= features.evasion {
            if push_filter(
                &mut filters,
                &mut used_ids,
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
                enabled_count += 1;
            }
        } else if features.evasion >= ar_ev_min
            && push_filter(
                &mut filters,
                &mut used_ids,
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
            enabled_count += 1;
        }
    }

    // Boots Movement Speed anchor uses explicit-only MS (never rune/implicit MS!)
    if is_boots
        && explicit_move_speed >= 15.0
        && anchor_count < 2
        && let Some((ms_id, _)) =
            stats_idx.lookup_mod_for_category("30% increased Movement Speed", &features.category)
    {
        let min_ms = (explicit_move_speed * ratio).floor().max(10.0);
        if push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: ms_id,
                label: "Movement Speed".to_string(),
                item_value: explicit_move_speed.round(),
                min_value: Some(min_ms),
                enabled: true,
                is_anchor: true,
            },
        ) {
            anchor_count += 1;
            enabled_count += 1;
        }
    }

    // +Level of all ... Skills anchor on Weapons / Amulets / Gloves / Shields / Focus / Quivers / Helms
    if anchor_count < 2 {
        for line in &mod_lines {
            let low = line.to_lowercase();
            if low.contains("to level of all")
                && (low.contains("skill") || low.contains("gem"))
                && !is_downside_mod(&low)
                && let Some(val) = extract_mod_filter_value(line)
                && val >= 1.0
                && let Some((stat_id, label)) =
                    stats_idx.lookup_mod_for_category(line, &features.category)
            {
                let min_s = if val <= 2.0 {
                    val
                } else {
                    (val * ratio).ceil().clamp(1.0, val)
                };
                if push_filter(
                    &mut filters,
                    &mut used_ids,
                    PriceFilterSpec {
                        id: stat_id,
                        label,
                        item_value: val,
                        min_value: Some(min_s),
                        enabled: true,
                        is_anchor: true,
                    },
                ) {
                    anchor_count += 1;
                    enabled_count += 1;
                    if anchor_count >= 2 {
                        break;
                    }
                }
            }
        }
    }

    // Spirit anchor on Body Armour / Amulet uses explicit-only Spirit (never implicit/rune Spirit!).
    // (`equipment_filters.filters.spirit` only exists on Sceptres.)
    if (is_chest || cat == "accessory.amulet")
        && explicit_spirit >= 25.0
        && anchor_count < 2
        && let Some((sp_id, _)) =
            stats_idx.lookup_mod_for_category("+30 to Spirit", &features.category)
        && push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: sp_id,
                label: "+Spirit".to_string(),
                item_value: explicit_spirit.round(),
                min_value: Some((explicit_spirit * ratio).floor().max(10.0)),
                enabled: true,
                is_anchor: true,
            },
        )
    {
        anchor_count += 1;
        enabled_count += 1;
    }
    let _ = anchor_count;

    // -------------------------------------------------------------------------
    // 2. Concise High-Signal Enabled Flex Group (`enabled: true`, total enabled <= 3)
    // -------------------------------------------------------------------------
    let mut covered_life = false;
    let mut covered_ele_res = false;
    let mut covered_chaos_res = false;
    let mut covered_attrs = false;

    if enabled_count < MAX_AUTO_ENABLED
        && features.life >= 35.0
        && let Some(ref id) = stats_idx.pseudo_life
        && push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: id.clone(),
                label: "Total Maximum Life".to_string(),
                item_value: features.life.round(),
                min_value: Some((features.life * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_life = true;
        enabled_count += 1;
    }

    if enabled_count < MAX_AUTO_ENABLED
        && features.total_ele_res >= 25.0
        && let Some(ref id) = stats_idx.pseudo_ele_res
        && push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: id.clone(),
                label: "Total Elemental Resistance".to_string(),
                item_value: features.total_ele_res.round(),
                min_value: Some((features.total_ele_res * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_ele_res = true;
        enabled_count += 1;
    }

    if enabled_count < MAX_AUTO_ENABLED
        && features.chaos_res >= 12.0
        && let Some(ref id) = stats_idx.pseudo_chaos_res
        && push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: id.clone(),
                label: "Total Chaos Resistance".to_string(),
                item_value: features.chaos_res.round(),
                min_value: Some((features.chaos_res * ratio).floor().max(8.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_chaos_res = true;
        enabled_count += 1;
    }

    if enabled_count < MAX_AUTO_ENABLED
        && features.total_attrs >= 25.0
        && let Some(ref id) = stats_idx.pseudo_attrs
        && push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: id.clone(),
                label: "Total Attributes".to_string(),
                item_value: features.total_attrs.round(),
                min_value: Some((features.total_attrs * ratio).floor().max(15.0)),
                enabled: true,
                is_anchor: false,
            },
        )
    {
        covered_attrs = true;
        enabled_count += 1;
    }

    // Score remaining high-priority explicit mods to fill up to `MAX_AUTO_ENABLED` (2–3 total)
    if enabled_count < MAX_AUTO_ENABLED {
        let mut scored_mods: Vec<(i32, String, String, f64)> = Vec::new();
        for line in &mod_lines {
            let low = line.to_lowercase();
            if is_downside_mod(&low) {
                continue;
            }
            if covered_life && low.contains("to maximum life") {
                continue;
            }
            if covered_ele_res
                && low.contains("resistance")
                && !low.contains("chaos")
                && !low.contains("maximum")
            {
                continue;
            }
            if covered_chaos_res && low.contains("chaos resistance") {
                continue;
            }
            if covered_attrs
                && !low.contains("requirement")
                && (low.contains("to strength")
                    || low.contains("to dexterity")
                    || low.contains("to intelligence")
                    || low.contains("to all attributes"))
            {
                continue;
            }
            // Skip local weapon damage mods already anchored via equip.pdps / equip.edps
            if is_martial_weapon
                && (used_ids.contains("equip.pdps") || used_ids.contains("equip.edps"))
                && (low.contains("increased physical damage")
                    || (low.starts_with("adds ") && low.contains("damage")))
            {
                continue;
            }

            let Some(val) = extract_mod_filter_value(line) else {
                continue;
            };
            if !val.is_finite() || val <= 0.0 {
                continue;
            }
            let Some((stat_id, label)) = stats_idx.lookup_mod_for_category(line, &features.category)
            else {
                continue;
            };
            if used_ids.contains(&stat_id) {
                continue;
            }

            let score = explicit_mod_market_priority(&low);
            if score >= 50 {
                scored_mods.push((score, stat_id, label, val));
            }
        }

        scored_mods.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_score, stat_id, label, val) in scored_mods {
            if enabled_count >= MAX_AUTO_ENABLED {
                break;
            }
            let min_v = scaled_filter_min(val, ratio);
            if push_filter(
                &mut filters,
                &mut used_ids,
                PriceFilterSpec {
                    id: stat_id,
                    label,
                    item_value: val,
                    min_value: Some(min_v),
                    enabled: true,
                    is_anchor: false,
                },
            ) {
                enabled_count += 1;
            }
        }
    }

    // -------------------------------------------------------------------------
    // 3. ALL Remaining Equipment Stats & Selectable Modifiers (`enabled: false`)
    //    Ordered cleanly: enabled anchors/mods first, then unchecked equipment stats,
    //    then unchecked explicit/implicit/pseudo modifiers (capped at 16 total).
    // -------------------------------------------------------------------------
    if is_martial_weapon {
        if features.pdps > 0.0 {
            let v = features.pdps.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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
        if features.edps > 0.0 {
            let v = features.edps.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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

    if is_sceptre && features.spirit > 0.0 {
        let v = features.spirit.round();
        push_filter(
            &mut filters,
            &mut used_ids,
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

    if is_armour_piece {
        if features.armour > 0.0 {
            let v = features.armour.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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
        if features.evasion > 0.0 {
            let v = features.evasion.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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
        if features.es > 0.0 {
            let v = features.es.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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
        if features.block > 0.0 {
            let v = features.block.round();
            push_filter(
                &mut filters,
                &mut used_ids,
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

    if features.ilvl >= 1 {
        let v = features.ilvl as f64;
        push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: "type.ilvl".to_string(),
                label: "Item Level".to_string(),
                item_value: v,
                min_value: Some(scaled_filter_min(v, ratio)),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining parseable explicit modifiers on the item (in tooltip order)
    for line in &mod_lines {
        let low = line.to_lowercase();
        if is_downside_mod(&low) {
            continue;
        }
        let Some(val) = extract_mod_filter_value(line) else {
            continue;
        };
        if !val.is_finite() || val <= 0.0 {
            continue;
        }
        let Some((stat_id, label)) = stats_idx.lookup_mod_for_category(line, &features.category)
        else {
            continue;
        };
        let min_v = scaled_filter_min(val, ratio);
        push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: stat_id,
                label,
                item_value: val,
                min_value: Some(min_v),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining parseable implicit modifiers on the item (strictly via `implicit.*` stat IDs)
    for line in &implicit_lines {
        let low = line.to_lowercase();
        if is_downside_mod(&low) {
            continue;
        }
        let Some(val) = extract_mod_filter_value(line) else {
            continue;
        };
        if !val.is_finite() || val <= 0.0 {
            continue;
        }
        let Some((stat_id, raw_label)) = stats_idx.lookup_implicit_mod(line) else {
            continue;
        };
        let label = if raw_label.to_lowercase().ends_with("(implicit)") {
            raw_label
        } else {
            format!("{raw_label} (implicit)")
        };
        let min_v = scaled_filter_min(val, ratio);
        push_filter(
            &mut filters,
            &mut used_ids,
            PriceFilterSpec {
                id: stat_id,
                label,
                item_value: val,
                min_value: Some(min_v),
                enabled: false,
                is_anchor: false,
            },
        );
    }

    // Remaining pseudo totals present on the item (unchecked) so the user can toggle e.g.
    // Total Ele Res / Total Life / Chaos Res / Total Attrs even below auto-enable thresholds.
    for (val, id_opt, label) in [
        (features.life, &stats_idx.pseudo_life, "Total Maximum Life"),
        (
            features.total_ele_res,
            &stats_idx.pseudo_ele_res,
            "Total Elemental Resistance",
        ),
        (
            features.chaos_res,
            &stats_idx.pseudo_chaos_res,
            "Total Chaos Resistance",
        ),
        (
            features.total_attrs,
            &stats_idx.pseudo_attrs,
            "Total Attributes",
        ),
    ] {
        if val > 0.0
            && let Some(id) = id_opt
        {
            let v = val.round();
            push_filter(
                &mut filters,
                &mut used_ids,
                PriceFilterSpec {
                    id: id.clone(),
                    label: label.to_string(),
                    item_value: v,
                    min_value: Some(scaled_filter_min(v, ratio)),
                    enabled: false,
                    is_anchor: false,
                },
            );
        }
    }

    // If a leveling/niche rare had no endgame anchor or high-signal mod (`enabled_count == 0`),
    // promote the single first selectable equipment stat or explicit mod (never `type.ilvl`)
    // so default pricing starts meaningfully scoped while still auto-relaxing in Step 1/2.
    if enabled_count == 0
        && let Some(pos) = filters
            .iter()
            .position(|f| f.id != "type.ilvl" && f.id != "misc.ilvl")
    {
        filters[pos].enabled = true;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }

    filters
}

fn explicit_mod_market_priority(low: &str) -> i32 {
    if low.contains("to level of all") {
        98
    } else if low.contains("movement speed") {
        95
    } else if low.contains("to spirit") {
        92
    } else if low.contains("attack speed") || low.contains("cast speed") {
        86
    } else if low.contains("critical hit chance")
        || low.contains("critical strike chance")
        || low.contains("critical damage bonus")
    {
        84
    } else if low.contains("rarity of items found") {
        80
    } else if low.contains("spell damage")
        || low.contains("elemental damage with attacks")
        || low.contains("additional arrow")
    {
        78
    } else if low.contains("to maximum mana") {
        66
    } else if low.contains("to maximum energy shield") || low.contains("increased energy shield") {
        64
    } else if low.contains("block") {
        62
    } else if low.contains("leech") || low.contains("gain") && low.contains("as extra") {
        60
    } else if low.contains("to maximum life") || low.contains("resistance") {
        70
    } else {
        35
    }
}

fn extract_clipboard_mod_lines(raw_text: &str, hdr: &ItemHeader) -> Vec<String> {
    let mut lines = Vec::new();
    let sections: Vec<Vec<&str>> = raw_text
        .split("--------")
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .collect();

    for (sec_idx, sec) in sections.iter().enumerate() {
        if sec_idx == 0 {
            continue;
        }
        for &l in sec {
            if l.starts_with('{') || (l.starts_with('(') && l.ends_with(')')) {
                continue;
            }
            if is_property_line(l) || l == hdr.name || l == hdr.base {
                continue;
            }
            // Exclude non-explicit / special mods from explicit-only stat filters.
            let low_raw = l.to_lowercase();
            if low_raw.ends_with("(implicit)")
                || low_raw.ends_with("(rune)")
                || low_raw.ends_with("(enchant)")
                || is_ignored_special_mod(l)
            {
                continue;
            }
            let cleaned = clean_mod_line(l);
            if !cleaned.is_empty() && !is_ignored_special_mod(&cleaned) {
                lines.push(cleaned);
            }
        }
    }
    lines
}

fn extract_clipboard_implicit_lines(raw_text: &str, hdr: &ItemHeader) -> Vec<String> {
    let mut lines = Vec::new();
    let sections: Vec<Vec<&str>> = raw_text
        .split("--------")
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .collect();

    for (sec_idx, sec) in sections.iter().enumerate() {
        if sec_idx == 0 {
            continue;
        }
        for &l in sec {
            if l.starts_with('{') || (l.starts_with('(') && l.ends_with(')')) {
                continue;
            }
            if is_property_line(l) || l == hdr.name || l == hdr.base {
                continue;
            }
            let low_raw = l.to_lowercase();
            if !low_raw.ends_with("(implicit)") || is_ignored_special_mod(l) {
                continue;
            }
            let cleaned = clean_mod_line(l);
            if !cleaned.is_empty() && !is_ignored_special_mod(&cleaned) {
                lines.push(cleaned);
            }
        }
    }
    lines
}

/// Builds a rate-limit-friendly GGG Trade2 JSON search payload.
/// - Always uses `status: "available"` (Instant Buyout + In-Person) unless `opts.instant_only` (`"securable"`).
/// - Always sets `trade_filters.filters.collapse = {"option": "true"}`.
/// - NEVER emits `type: "weight"`.
/// - Supports `relax_step > 0`: drops `same_base`, lowers `min` thresholds by 20%, and lowers `COUNT` `K` by 1.
pub fn build_trade_query(
    hdr: &ItemHeader,
    features: &ItemFeatures,
    filters: &[PriceFilterSpec],
    opts: &PriceQueryOptions,
    relax_step: u8,
) -> Value {
    let status_opt = if opts.instant_only {
        "securable"
    } else {
        "available"
    };

    let mut query_obj = Map::new();
    query_obj.insert("status".to_string(), json!({ "option": status_opt }));

    let is_unique = is_unique_rarity(&hdr.rarity);
    if is_unique {
        let is_unidentified =
            hdr.base.trim().is_empty() || hdr.base.eq_ignore_ascii_case(&hdr.name);
        if is_unidentified {
            let base = if !features.base_type.is_empty() {
                features.base_type.as_str()
            } else {
                hdr.name.as_str()
            };
            if !base.is_empty() {
                query_obj.insert("type".to_string(), json!(base));
            }
        } else {
            if !hdr.name.is_empty() {
                query_obj.insert("name".to_string(), json!(hdr.name));
            }
            if !features.base_type.is_empty() && features.base_type != hdr.name {
                query_obj.insert("type".to_string(), json!(features.base_type));
            }
        }
    } else if !is_live_comp_equipment_category(&features.category) {
        // Defense-in-depth when called directly for non-equipment items (e.g. Gems, Djinn Baryas,
        // Inscribed Ultimatums, Currency): pin exact `query.type` whenever a clean non-affixed
        // item name is available instead of emitting a nameless wildcard search.
        let clean_type: Option<&str> = if hdr.rarity.eq_ignore_ascii_case("gem")
            || hdr.rarity.eq_ignore_ascii_case("currency")
        {
            let raw = if !hdr.base.trim().is_empty() {
                hdr.base.trim()
            } else {
                hdr.name.trim()
            };
            (!raw.is_empty()).then_some(raw)
        } else if hdr.rarity.eq_ignore_ascii_case("normal") {
            let raw = if !hdr.base.trim().is_empty() {
                hdr.base.trim()
            } else {
                features.base_type.trim()
            };
            let stripped = raw.strip_prefix("Superior ").unwrap_or(raw).trim();
            (!stripped.is_empty()).then_some(stripped)
        } else if hdr.rarity.eq_ignore_ascii_case("rare") {
            let base = hdr.base.trim();
            (!base.is_empty()).then_some(base)
        } else {
            None
        };
        if let Some(qt) = clean_type {
            query_obj.insert("type".to_string(), json!(qt));
        }
    } else if opts.same_base && relax_step == 0 {
        // Only emit `query.type` for clean base types:
        // - Identified Rares (`hdr.base` non-empty)
        // - Normal items after stripping leading `"Superior "`
        // NEVER emit affixed Magic names like `"Fleet Expert Silk Slippers of the Fox"`.
        let query_type: Option<&str> = if hdr.rarity.eq_ignore_ascii_case("rare") {
            let base = hdr.base.trim();
            (!base.is_empty()).then_some(base)
        } else if hdr.rarity.eq_ignore_ascii_case("normal") {
            let raw_base = if !hdr.base.trim().is_empty() {
                hdr.base.trim()
            } else {
                features.base_type.trim()
            };
            let stripped = raw_base
                .strip_prefix("Superior ")
                .unwrap_or(raw_base)
                .trim();
            (!stripped.is_empty()).then_some(stripped)
        } else {
            None
        };
        if let Some(qt) = query_type {
            query_obj.insert("type".to_string(), json!(qt));
        }
    }

    // Build filter groups
    let mut filters_obj = Map::new();

    // Type filters (category + rarity: unique vs nonunique + optional `type.ilvl`)
    let mut type_f = Map::new();
    if !features.category.is_empty() {
        type_f.insert("category".to_string(), json!({ "option": features.category }));
    }
    if is_unique {
        type_f.insert("rarity".to_string(), json!({ "option": "unique" }));
    } else if is_equipment_nonunique_rarity(&hdr.rarity) || hdr.rarity.trim().is_empty() {
        type_f.insert("rarity".to_string(), json!({ "option": "nonunique" }));
    }

    // Trade filters: ALWAYS enable server-side 1-per-account dedup (`collapse: true`)
    filters_obj.insert(
        "trade_filters".to_string(),
        json!({
            "filters": {
                "collapse": { "option": "true" }
            }
        }),
    );

    // Misc filters (true `features.corrupted` when matching corrupted, plus optional enabled `misc.*`)
    let mut misc_f = Map::new();
    if opts.match_corrupted {
        misc_f.insert(
            "corrupted".to_string(),
            json!({ "option": if features.corrupted { "true" } else { "false" } }),
        );
    }

    // Separate enabled filters into type_filters, equipment_filters, misc_filters, AND anchors,
    // and COUNT flexible filters. When `opts.custom_filters.is_some()`, ALL enabled stat filters
    // use strict `AND` (never `COUNT(n-1)` OR-queries).
    // Note: `relax_step == 1` applies 0.80 threshold relaxation on the fly; `relax_step >= 2`
    // uses `filters` min_values directly (already pre-relaxed by `build_step2_filters`).
    let relax_mult = if relax_step == 1 { 0.80 } else { 1.0 };
    let strict_custom_and = opts.custom_filters.is_some();
    let mut equip_f = Map::new();
    let mut and_stats: Vec<Value> = Vec::new();
    let mut count_stats: Vec<Value> = Vec::new();

    for spec in filters.iter().filter(|f| f.enabled) {
        if let Some(equip_key) = spec.id.strip_prefix("equip.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0);
                val_obj.insert("min".to_string(), json!(adj));
            }
            equip_f.insert(equip_key.to_string(), Value::Object(val_obj));
            continue;
        }
        // Official GGG `/api/trade2/data/filters` places `ilvl` inside `type_filters.filters.ilvl`
        // (support both canonical `"type.ilvl"` and legacy `"misc.ilvl"`).
        if spec.id == "type.ilvl" || spec.id == "misc.ilvl" {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            type_f.insert("ilvl".to_string(), Value::Object(val_obj));
            continue;
        }
        if let Some(type_key) = spec.id.strip_prefix("type.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            type_f.insert(type_key.to_string(), Value::Object(val_obj));
            continue;
        }
        if let Some(misc_key) = spec.id.strip_prefix("misc.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            misc_f.insert(misc_key.to_string(), Value::Object(val_obj));
            continue;
        }

        let mut stat_val = Map::new();
        if let Some(min_v) = spec.min_value {
            let adj = if relax_step == 1 {
                if spec.label.to_lowercase().contains("level of all") {
                    (min_v - 1.0).max(1.0)
                } else if min_v >= 5.0 {
                    (min_v * relax_mult).floor().max(1.0)
                } else {
                    ((min_v * relax_mult) * 10.0).floor().max(1.0) / 10.0
                }
            } else {
                min_v
            };
            stat_val.insert("min".to_string(), json!(adj));
        }

        let entry = json!({
            "id": spec.id,
            "value": Value::Object(stat_val)
        });

        if strict_custom_and || spec.is_anchor {
            and_stats.push(entry);
        } else {
            count_stats.push(entry);
        }
    }

    if !type_f.is_empty() {
        filters_obj.insert("type_filters".to_string(), json!({ "filters": type_f }));
    }
    if !misc_f.is_empty() {
        filters_obj.insert("misc_filters".to_string(), json!({ "filters": misc_f }));
    }
    if !equip_f.is_empty() {
        filters_obj.insert(
            "equipment_filters".to_string(),
            json!({ "filters": equip_f }),
        );
    }

    query_obj.insert("filters".to_string(), Value::Object(filters_obj));

    let mut stats_groups: Vec<Value> = Vec::new();
    if !and_stats.is_empty() {
        stats_groups.push(json!({
            "type": "and",
            "filters": and_stats
        }));
    }
    if !count_stats.is_empty() {
        let n = count_stats.len();
        let base_k = n.saturating_sub(1).max(1);
        let k = if relax_step > 0 {
            base_k.saturating_sub(1).max(1)
        } else {
            base_k
        };
        stats_groups.push(json!({
            "type": "count",
            "value": { "min": k },
            "filters": count_stats
        }));
    }
    if stats_groups.is_empty() {
        stats_groups.push(json!({
            "type": "and",
            "filters": []
        }));
    }
    query_obj.insert("stats".to_string(), Value::Array(stats_groups));

    json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    })
}

/// Validates a GGG PoE 2 Trade2 search `query_id` token (URL-safe gzip-base64 `H4sI...`
/// tokens routinely 150–600+ chars long, optionally padded with `=`). Strictly blocks path
/// traversal, query injection, whitespace, and control characters.
fn is_valid_trade_query_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 4096
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'='))
}

/// Validates a GGG PoE 2 Trade2 listing ID inside `result[]` (short hex/alphanumeric token).
fn is_valid_trade_listing_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_stat_filter_id(id: &str) -> bool {
    !id.starts_with("equip.") && !id.starts_with("type.") && !id.starts_with("misc.")
}

fn relax_single_min_value(spec: &PriceFilterSpec, mult: f64) -> Option<f64> {
    spec.min_value.map(|min_v| {
        if spec.id.starts_with("equip.")
            || spec.id.starts_with("type.")
            || spec.id.starts_with("misc.")
        {
            (min_v * mult).floor().max(1.0)
        } else if spec.label.to_lowercase().contains("level of all") {
            (min_v - 1.0).max(1.0)
        } else if min_v >= 5.0 {
            (min_v * mult).floor().max(1.0)
        } else {
            ((min_v * mult) * 10.0).floor().max(1.0) / 10.0
        }
    })
}

fn relaxed_filter_specs(filters: &[PriceFilterSpec]) -> Vec<PriceFilterSpec> {
    filters
        .iter()
        .map(|spec| {
            let mut copy = spec.clone();
            if copy.enabled {
                copy.min_value = relax_single_min_value(&copy, 0.80);
            }
            copy
        })
        .collect()
}

/// Builds the Step-2 progressively relaxed filter set from Step-0 `base_filters` whenever Step 1
/// still yields `< 3` matches, guaranteeing **monotonic relaxation** (never narrowing a Step-1
/// `COUNT(min: 1)` OR-group down to a single mandatory mod):
/// - When `!enabled_anchors.is_empty()` and flex mods exist: drops flex mods down to core anchors
///   (relaxing thresholds by 30%).
/// - When `enabled_anchors.len() >= 2` and no flex mods: relaxes to primary anchor only.
/// - When `enabled_anchors.is_empty()` and stat-flex count `<= 3` (already `COUNT(min: 1)` in
///   Step 1) or `<= 1` total filter: falls through directly to item category + `type.ilvl`
///   (`(ilvl - 10).max(1)`) so the user still gets comparable market pricing.
fn build_step2_filters(
    base_filters: &[PriceFilterSpec],
    features: &ItemFeatures,
) -> (Vec<PriceFilterSpec>, String) {
    let enabled_anchors: Vec<usize> = base_filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled && f.is_anchor)
        .map(|(i, _)| i)
        .collect();
    let enabled_flex: Vec<usize> = base_filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled && !f.is_anchor)
        .map(|(i, _)| i)
        .collect();
    let enabled_stat_flex_count = enabled_flex
        .iter()
        .filter(|&&i| is_stat_filter_id(&base_filters[i].id))
        .count();

    let mut next: Vec<PriceFilterSpec> = base_filters.to_vec();

    let (keep_indices, label): (HashSet<usize>, String) =
        if !enabled_anchors.is_empty() && !enabled_flex.is_empty() {
            // Never narrow a Step-1 COUNT(min: 1) OR-group down to a single mandatory flex mod:
            // drop flex mods down to core anchor(s) only!
            let keep: HashSet<usize> = enabled_anchors.into_iter().collect();
            (keep, "Auto-relaxed to core anchor(s)".to_string())
        } else if enabled_anchors.len() >= 2 && enabled_flex.is_empty() {
            let keep = HashSet::from([enabled_anchors[0]]);
            (keep, "Auto-relaxed to primary anchor".to_string())
        } else if enabled_anchors.is_empty()
            && enabled_stat_flex_count == 0
            && enabled_flex.len() >= 2
        {
            // All enabled flex filters are AND-ed non-stat filters (`equip.*`/`type.*`/`misc.*`):
            // dropping secondary filters down to the primary filter is strictly monotonic.
            let keep = HashSet::from([enabled_flex[0]]);
            (keep, "Auto-relaxed to primary stat".to_string())
        } else {
            // Either <= 1 filter was enabled, OR `enabled_anchors` is empty and Step 1 was already
            // a `COUNT(min: 1)` OR-group (stat-flex count <= 3) -> fall through directly to
            // category + `type.ilvl` (`(ilvl - 10).max(1)`).
            for spec in &mut next {
                spec.enabled = false;
            }
            if features.ilvl >= 1 {
                let min_ilvl = (features.ilvl - 10).max(1) as f64;
                if let Some(ilvl_spec) = next
                    .iter_mut()
                    .find(|f| f.id == "type.ilvl" || f.id == "misc.ilvl")
                {
                    ilvl_spec.id = "type.ilvl".to_string();
                    ilvl_spec.enabled = true;
                    ilvl_spec.min_value = Some(min_ilvl);
                } else {
                    next.push(PriceFilterSpec {
                        id: "type.ilvl".to_string(),
                        label: "Item Level".to_string(),
                        item_value: features.ilvl as f64,
                        min_value: Some(min_ilvl),
                        enabled: true,
                        is_anchor: false,
                    });
                }
                return (
                    next,
                    format!("Auto-relaxed to category + iLvl ≥ {:.0}", min_ilvl),
                );
            }
            return (next, "Auto-relaxed to item category".to_string());
        };

    for (idx, spec) in next.iter_mut().enumerate() {
        if keep_indices.contains(&idx) {
            spec.enabled = true;
            spec.min_value = relax_single_min_value(spec, 0.70);
        } else {
            spec.enabled = false;
        }
    }

    (next, label)
}

pub fn build_trade_web_url(league: &str, query_id: Option<&str>) -> String {
    let enc = percent_encode_component(league);
    match query_id.filter(|s| is_valid_trade_query_id(s)) {
        Some(qid) => format!("{TRADE_WEB_BASE}/{enc}/{qid}"),
        None => format!("{TRADE_WEB_BASE}/{enc}"),
    }
}

// =============================================================================
// Strict Per-(Scope, Period) Sliding-Window Rate Limiter (`search`, `fetch`, `static`)
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum RateScope {
    Ip,
    Account,
}

#[derive(Debug, Clone)]
struct WindowState {
    scope: RateScope,
    max_hits: u32,
    period_secs: u64,
    hits: VecDeque<Instant>,
}

impl WindowState {
    fn new(scope: RateScope, max_hits: u32, period_secs: u64) -> Self {
        Self {
            scope,
            max_hits,
            period_secs: period_secs.max(1),
            hits: VecDeque::new(),
        }
    }

    fn prune(&mut self, now: Instant) {
        let window = Duration::from_secs(self.period_secs);
        while let Some(&front) = self.hits.front() {
            if now.saturating_duration_since(front) >= window {
                self.hits.pop_front();
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct BucketState {
    windows: BTreeMap<(RateScope, u64), WindowState>,
    cooldown_until: Option<Instant>,
}

impl BucketState {
    fn new(default_rules: &[(u32, u64)]) -> Self {
        let mut windows = BTreeMap::new();
        for &(max_hits, period_secs) in default_rules {
            let p = period_secs.max(1);
            windows.insert(
                (RateScope::Ip, p),
                WindowState::new(RateScope::Ip, max_hits, p),
            );
        }
        Self {
            windows,
            cooldown_until: None,
        }
    }

    fn prune(&mut self, now: Instant) {
        for win in self.windows.values_mut() {
            win.prune(now);
        }
    }
}

/// Strict per-bucket, per-`(scope, period)` sliding-window rate limiter obeying GGG's
/// `X-Rate-Limit-Ip`, `X-Rate-Limit-Ip-State`, `X-Rate-Limit-Account`,
/// `X-Rate-Limit-Account-State`, and `Retry-After` headers with a `>= 2` token safety buffer.
#[derive(Debug)]
pub struct TradeRateLimiter {
    buckets: HashMap<String, BucketState>,
}

impl Default for TradeRateLimiter {
    fn default() -> Self {
        let mut buckets = HashMap::new();
        buckets.insert("search".to_string(), BucketState::new(&[(5, 10), (15, 60)]));
        buckets.insert("fetch".to_string(), BucketState::new(&[(10, 5), (30, 60)]));
        buckets.insert("static".to_string(), BucketState::new(&[(5, 10), (15, 60)]));
        Self { buckets }
    }
}

impl TradeRateLimiter {
    fn bucket_mut(&mut self, name: &str) -> &mut BucketState {
        self.buckets
            .entry(name.to_string())
            .or_insert_with(|| BucketState::new(&[(5, 10), (15, 60)]))
    }

    /// Checks whether a request in `bucket` is permitted right now.
    /// If blocked, immediately returns a friendly user-facing error WITHOUT making a request.
    pub fn check_allowed(&mut self, bucket: &str) -> Result<(), String> {
        self.check_allowed_at(bucket, Instant::now())
    }

    pub(crate) fn check_allowed_at(&mut self, bucket: &str, now: Instant) -> Result<(), String> {
        let st = self.bucket_mut(bucket);
        st.prune(now);

        if let Some(until) = st.cooldown_until {
            if until > now {
                let wait = until.saturating_duration_since(now).as_secs().max(1);
                return Err(format!(
                    "GGG Trade rate-limited — retry in {wait}s (use Open on Trade)"
                ));
            }
            st.cooldown_until = None;
        }

        // Check every per-(scope, period) sliding window with >= 2 tokens safety buffer
        let mut max_wait: Option<Duration> = None;
        for win in st.windows.values() {
            let window = Duration::from_secs(win.period_secs);
            let safe_limit = win.max_hits.saturating_sub(2).max(1) as usize;
            if win.hits.len() >= safe_limit
                && let Some(&oldest) = win.hits.front()
            {
                let wait_dur = window
                    .saturating_sub(now.saturating_duration_since(oldest))
                    .max(Duration::from_secs(1))
                    .min(Duration::from_secs(3600));
                max_wait = Some(match max_wait {
                    Some(prev) => prev.max(wait_dur),
                    None => wait_dur,
                });
            }
        }

        if let Some(wait_dur) = max_wait {
            if let Some(until) = now.checked_add(wait_dur) {
                st.cooldown_until = Some(until);
            }
            let wait = wait_dur.as_secs().max(1);
            return Err(format!(
                "GGG Trade rate-limited — retry in {wait}s (use Open on Trade)"
            ));
        }

        Ok(())
    }

    pub fn record_request(&mut self, bucket: &str) {
        self.record_request_at(bucket, Instant::now());
    }

    pub(crate) fn record_request_at(&mut self, bucket: &str, now: Instant) {
        let st = self.bucket_mut(bucket);
        for win in st.windows.values_mut() {
            win.hits.push_back(now);
            win.prune(now);
        }
    }

    /// Updates bucket rules, observed usage, and cooldown state from HTTP response headers.
    pub fn update_from_headers(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
    ) {
        self.update_from_headers_at(bucket, status, headers, Instant::now());
    }

    pub(crate) fn update_from_headers_at(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
        now: Instant,
    ) {
        let find_header = |name: &str| -> Option<&str> {
            headers
                .iter()
                .rev()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        };

        let retry_after_secs = find_header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&s| s > 0)
            .map(|s| s.min(3600));

        // Inspect X-Rate-Limit-Ip and X-Rate-Limit-Account rules & state completely independently
        // so long-window usage (e.g. 10/30 over 60s) never poisons short burst windows (1/10 over 5s).
        type WindowTuple = (u32, u64, Option<u32>);
        let mut scope_updates: Vec<(RateScope, Vec<WindowTuple>)> = Vec::new();
        let mut max_cooldown = Duration::ZERO;

        if status == 429 {
            let wait = retry_after_secs.unwrap_or(15).min(3600);
            max_cooldown = max_cooldown.max(Duration::from_secs(wait.saturating_add(1)));
        } else if let Some(ra) = retry_after_secs {
            max_cooldown = max_cooldown.max(Duration::from_secs(ra.min(3600).saturating_add(1)));
        }

        for (scope, rule_hdr_name, state_hdr_name) in [
            (RateScope::Ip, "x-rate-limit-ip", "x-rate-limit-ip-state"),
            (
                RateScope::Account,
                "x-rate-limit-account",
                "x-rate-limit-account-state",
            ),
        ] {
            let rules_hdr = find_header(rule_hdr_name)
                .map(parse_rate_tuples)
                .unwrap_or_default();
            let state_hdr = find_header(state_hdr_name)
                .map(parse_rate_tuples)
                .unwrap_or_default();

            for &(_, _, active_penalty) in &state_hdr {
                if active_penalty > 0 {
                    let pen = active_penalty.min(3600).saturating_add(1);
                    max_cooldown = max_cooldown.max(Duration::from_secs(pen));
                }
            }

            if rules_hdr.is_empty() {
                continue;
            }

            let mut entries: Vec<(u32, u64, Option<u32>)> = Vec::with_capacity(rules_hdr.len());
            for (idx, &(max_hits, raw_period, _penalty_secs)) in rules_hdr.iter().enumerate() {
                let period_secs = raw_period.max(1);
                // Match `state_hdr` strictly by `period_secs` (never fall back positionally
                // across mismatched periods!).
                let matched_state = state_hdr
                    .get(idx)
                    .filter(|&&(_, sp, _)| sp.max(1) == period_secs)
                    .or_else(|| {
                        state_hdr
                            .iter()
                            .find(|&&(_, sp, _)| sp.max(1) == period_secs)
                    });

                let cur_hits_opt = matched_state.map(|&(cur_hits, _st_period, active_penalty)| {
                    if active_penalty > 0 {
                        let pen = active_penalty.min(3600).saturating_add(1);
                        max_cooldown = max_cooldown.max(Duration::from_secs(pen));
                    } else {
                        let safe_limit = max_hits.saturating_sub(2).max(1);
                        if cur_hits >= safe_limit {
                            // Clamp computed cooldown wait duration at 3600s without colliding window keys
                            let cool = if cur_hits >= max_hits {
                                period_secs.clamp(2, 3600)
                            } else {
                                (period_secs / 2).clamp(2, 3600)
                            };
                            max_cooldown = max_cooldown.max(Duration::from_secs(cool));
                        }
                    }
                    cur_hits
                });
                entries.push((max_hits, period_secs, cur_hits_opt));
            }
            scope_updates.push((scope, entries));
        }

        let st = self.bucket_mut(bucket);
        for (scope, entries) in scope_updates {
            let mut seen_periods: HashSet<u64> = HashSet::with_capacity(entries.len());
            for (max_hits, period_secs, cur_hits_opt) in entries {
                let first_in_pass = seen_periods.insert(period_secs);
                let win = st
                    .windows
                    .entry((scope, period_secs))
                    .or_insert_with(|| WindowState::new(scope, max_hits, period_secs));
                if first_in_pass {
                    win.max_hits = max_hits;
                } else {
                    win.max_hits = win.max_hits.min(max_hits);
                }
                win.prune(now);
                if let Some(cur_hits) = cur_hits_opt {
                    let hit_cap = (win.max_hits as usize).min(4096);
                    let target_hits = (cur_hits as usize).min(hit_cap);
                    if target_hits > win.hits.len() {
                        for _ in 0..(target_hits - win.hits.len()) {
                            win.hits.push_back(now);
                        }
                    } else if target_hits < win.hits.len() {
                        // Never pop concurrent in-flight hits recorded within the last 2 seconds
                        // so Thread A's response never erases Thread B's in-flight request!
                        let recent_guard = Duration::from_secs(2);
                        while win.hits.len() > target_hits {
                            if win
                                .hits
                                .front()
                                .is_some_and(|t| now.saturating_duration_since(*t) < recent_guard)
                            {
                                break;
                            }
                            win.hits.pop_front();
                        }
                    }
                }
            }
            st.windows
                .retain(|_, w| w.scope != scope || seen_periods.contains(&w.period_secs));
        }
        st.prune(now);

        if !max_cooldown.is_zero()
            && let Some(new_until) = now.checked_add(max_cooldown)
        {
            st.cooldown_until = Some(match st.cooldown_until {
                Some(prev) if prev > new_until => prev,
                _ => new_until,
            });
        }
    }
}

fn parse_rate_tuples(raw: &str) -> Vec<(u32, u64, u64)> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let mut nums = part.trim().split(':');
        if let (Some(a), Some(b), Some(c)) = (nums.next(), nums.next(), nums.next())
            && let (Ok(hits), Ok(period), Ok(penalty)) = (
                a.trim().parse::<u32>(),
                b.trim().parse::<u64>(),
                c.trim().parse::<u64>(),
            )
            && period > 0
        {
            out.push((hits, period, penalty));
        }
    }
    out
}

// =============================================================================
// HTTP Transport (`curl -sS -D -`) + Header Parser
// =============================================================================

pub(crate) struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

fn trade_http_request(
    limiter: &Mutex<TradeRateLimiter>,
    bucket: &str,
    method: &str,
    url: &str,
    json_body: Option<&str>,
) -> Result<HttpResponse, String> {
    {
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.check_allowed(bucket)?;
        lim.record_request(bucket);
    }

    let mut cmd = Command::new("curl");
    cmd.args([
        "-sS",
        "-g",
        "-D",
        "-",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-time",
        "10",
        "--max-filesize",
        "10485760",
        "-A",
        TRADE_UA,
        "-H",
        "Accept: application/json",
    ]);

    if method == "POST" {
        cmd.args([
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    }
    cmd.arg("--").arg(url);

    let out = if let Some(payload) = json_body {
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch curl for Trade API: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload.as_bytes());
        }
        child
            .wait_with_output()
            .map_err(|e| format!("Trade API request failed: {e}"))?
    } else {
        cmd.output()
            .map_err(|e| format!("Trade API request failed: {e}"))?
    };

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("GGG Trade request failed: {}", stderr.trim()));
    }

    let parsed = parse_curl_http_response(&out.stdout)?;
    {
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.update_from_headers(bucket, parsed.status, &parsed.headers);
    }

    if parsed.status == 429 {
        let retry = parsed
            .headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
            .and_then(|(_, v)| v.trim().parse::<u64>().ok())
            .unwrap_or(15)
            .min(3600);
        return Err(format!(
            "GGG Trade rate-limited — retry in {retry}s (use Open on Trade)"
        ));
    }

    Ok(parsed)
}

/// Parses raw `curl -sS -D -` output containing one or more HTTP header blocks followed by body.
pub(crate) fn parse_curl_http_response(raw: &[u8]) -> Result<HttpResponse, String> {
    let text = String::from_utf8_lossy(raw);
    let mut rest = text.as_ref();
    let mut final_status = 0u16;
    let mut final_headers: Vec<(String, String)> = Vec::new();

    loop {
        if !rest.starts_with("HTTP/") {
            break;
        }
        let split_pos = match (rest.find("\r\n\r\n"), rest.find("\n\n")) {
            (Some(a), Some(b)) => {
                if a <= b {
                    Some((a, 4usize))
                } else {
                    Some((b, 2usize))
                }
            }
            (Some(a), None) => Some((a, 4usize)),
            (None, Some(b)) => Some((b, 2usize)),
            (None, None) => None,
        };

        let Some((hdr_end, sep_len)) = split_pos else {
            return Err("Malformed HTTP response from GGG Trade API".to_string());
        };
        let hdr_block = &rest[..hdr_end];
        rest = &rest[hdr_end + sep_len..];

        let mut lines = hdr_block.lines();
        let status_line = lines.next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);

        let mut headers = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
        final_status = code;
        final_headers = headers;

        // Continue skipping intermediate 1xx or CONNECT proxy header blocks
        if !(100..200).contains(&code) && !rest.starts_with("HTTP/") {
            break;
        }
    }

    if final_status == 0 {
        return Err("Unable to read HTTP status from GGG Trade API".to_string());
    }
    Ok(HttpResponse {
        status: final_status,
        headers: final_headers,
        body: rest.to_string(),
    })
}

/// Loads `/api/trade2/data/stats` from cache (24h TTL) or fetches it live under rate limiting.
pub fn fetch_or_load_trade_stats(limiter: &Mutex<TradeRateLimiter>) -> TradeStatsIndex {
    let stale_fallback = if let Some((idx, fresh)) = load_cached_trade_stats() {
        if fresh {
            return idx;
        }
        Some(idx)
    } else {
        None
    };

    let url = format!("{TRADE_API_BASE}/data/stats");
    if let Ok(resp) = trade_http_request(limiter, "static", "GET", &url, None)
        && resp.status == 200
        && let Ok(val) = serde_json::from_str::<Value>(&resp.body)
        && let Some(idx) = TradeStatsIndex::from_stats_json(&val)
    {
        let _ = atomic_write_file(&trade_stats_cache_path(), &resp.body);
        return idx;
    }

    stale_fallback.unwrap_or_else(TradeStatsIndex::builtin_fallback)
}

// =============================================================================
// Live Search + Auto-Relaxation + Stratified 20-Item Fetch
// =============================================================================

pub struct TradeSearchContext<'a> {
    pub league: &'a str,
    pub rates_in_ex: &'a HashMap<String, f64>,
    pub divine_ex: f64,
    pub stats_idx: &'a TradeStatsIndex,
    pub limiter: &'a Mutex<TradeRateLimiter>,
}

pub struct LiveTradeComps {
    pub total_matches: u64,
    pub listings: Vec<MarketListing>,
    pub trade_url: String,
    pub relaxation_note: Option<String>,
    pub active_filters: Vec<PriceFilterSpec>,
}

fn parse_trade_search_response(val: &Value) -> (String, Vec<String>, u64) {
    let query_id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_trade_query_id(s))
        .unwrap_or("")
        .to_string();
    let ids: Vec<String> = extract_string_array(val.get("result"))
        .into_iter()
        .filter(|s| is_valid_trade_listing_id(s))
        .collect();
    let total_matches = val
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(ids.len() as u64);
    (query_id, ids, total_matches)
}

fn validate_trade_search_query_id(total_matches: u64, query_id: &str) -> Result<(), String> {
    if total_matches > 0 && query_id.is_empty() {
        return Err(
            "GGG Trade returned an unrecognized search query ID — try Open on Trade".to_string(),
        );
    }
    Ok(())
}

/// Runs a rate-limit-safe GGG Trade2 search + 2-step progressive automatic relaxation (when
/// `< 5` / `< 3` results and no strict `custom_filters`) + stratified 2-batch `/fetch` (up to 20 listings).
pub fn fetch_live_comps(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
) -> Result<LiveTradeComps, String> {
    validate_live_trade_target(hdr, target_features)?;

    let base_filters = match &opts.custom_filters {
        Some(custom) => custom.clone(),
        None => build_default_filters(raw_text, hdr, target_features, ctx.stats_idx, opts),
    };
    let mut active_filters = base_filters.clone();

    let enc_league = percent_encode_component(ctx.league);
    let search_url = format!("{TRADE_API_BASE}/search/poe2/{enc_league}");

    let payload_0 = build_trade_query(hdr, target_features, &active_filters, opts, 0);
    let payload_0_str = serde_json::to_string(&payload_0)
        .map_err(|e| format!("Failed to serialize Trade2 query: {e}"))?;

    let resp_0 = trade_http_request(
        ctx.limiter,
        "search",
        "POST",
        &search_url,
        Some(&payload_0_str),
    )?;
    if resp_0.status != 200 {
        return Err(format!(
            "GGG Trade search failed (HTTP {}) — try Open on Trade",
            resp_0.status
        ));
    }

    let search_val_0: Value = serde_json::from_str(&resp_0.body)
        .map_err(|e| format!("Invalid JSON from GGG Trade search: {e}"))?;

    let (mut query_id, mut ids, mut total_matches) = parse_trade_search_response(&search_val_0);
    let mut relaxation_note: Option<String> = None;

    // Step 1 Automatic Relaxation when < 5 matches and user didn't lock custom filters:
    // drop `same_base`, relax enabled roll mins by 20%, and lower COUNT K by 1.
    let can_relax_step1 = opts.custom_filters.is_none()
        && ids.len() < 5
        && !is_unique_rarity(&hdr.rarity)
        && (opts.same_base || base_filters.iter().any(|f| f.enabled));

    if can_relax_step1 {
        let initial_count = ids.len();
        let payload_1 = build_trade_query(hdr, target_features, &base_filters, opts, 1);
        if let Ok(payload_1_str) = serde_json::to_string(&payload_1)
            && let Ok(resp_1) = trade_http_request(
                ctx.limiter,
                "search",
                "POST",
                &search_url,
                Some(&payload_1_str),
            )
            && resp_1.status == 200
            && let Ok(search_val_1) = serde_json::from_str::<Value>(&resp_1.body)
        {
            let (qid_1, ids_1, total_1) = parse_trade_search_response(&search_val_1);
            if ids_1.len() > initial_count && (!qid_1.is_empty() || query_id.is_empty()) {
                query_id = qid_1;
                total_matches = total_1;
                relaxation_note = Some(format!(
                    "Auto-relaxed filters ({initial_count} -> {} matches)",
                    ids_1.len()
                ));
                active_filters = relaxed_filter_specs(&base_filters);
                ids = ids_1;
            }
        }
    }

    // Step 2 Progressive Auto-Relaxation when STILL < 3 matches:
    // drop lower-priority flex mods down to anchors + top mod (or category + min_ilvl fallback).
    let can_relax_step2 = opts.custom_filters.is_none()
        && ids.len() < 3
        && !is_unique_rarity(&hdr.rarity)
        && !target_features.category.is_empty();

    if can_relax_step2 {
        let prev_count = ids.len();
        let (step2_filters, step2_label) = build_step2_filters(&base_filters, target_features);
        let payload_2 = build_trade_query(hdr, target_features, &step2_filters, opts, 2);
        if let Ok(payload_2_str) = serde_json::to_string(&payload_2)
            && let Ok(resp_2) = trade_http_request(
                ctx.limiter,
                "search",
                "POST",
                &search_url,
                Some(&payload_2_str),
            )
            && resp_2.status == 200
            && let Ok(search_val_2) = serde_json::from_str::<Value>(&resp_2.body)
        {
            let (qid_2, ids_2, total_2) = parse_trade_search_response(&search_val_2);
            if ids_2.len() > prev_count && (!qid_2.is_empty() || query_id.is_empty()) {
                query_id = qid_2;
                total_matches = total_2;
                relaxation_note = Some(format!(
                    "{step2_label} ({prev_count} -> {} matches)",
                    ids_2.len()
                ));
                active_filters = step2_filters;
                ids = ids_2;
            }
        }
    }

    validate_trade_search_query_id(total_matches, &query_id)?;
    let trade_url = build_trade_web_url(ctx.league, Some(&query_id));
    if ids.is_empty() || query_id.is_empty() {
        return Ok(LiveTradeComps {
            total_matches,
            listings: Vec::new(),
            trade_url,
            relaxation_note,
            active_filters,
        });
    }

    // Stratified fetch of up to 20 items (2 batches of 10):
    // Batch 1 = [0..min(10, n)] (floor); Batch 2 = [10..n] if n <= 20, else stratified middle of top 50!
    let batches = select_stratified_batches(&ids);
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    let mut listings: Vec<MarketListing> = Vec::with_capacity(20);
    for (batch_idx, batch) in batches.iter().enumerate() {
        if batch.is_empty() {
            continue;
        }
        let joined = batch.join(",");
        let fetch_url = format!("{TRADE_API_BASE}/fetch/{joined}?query={query_id}&realm=poe2");
        match trade_http_request(ctx.limiter, "fetch", "GET", &fetch_url, None) {
            Ok(resp) if resp.status == 200 => {
                if let Ok(val) = serde_json::from_str::<Value>(&resp.body)
                    && let Some(arr) = val.get("result").and_then(Value::as_array)
                {
                    for entry in arr {
                        if let Some(m) = parse_trade_listing(
                            entry,
                            &target_features.category,
                            ctx.rates_in_ex,
                            ctx.divine_ex,
                            now_epoch,
                        ) {
                            listings.push(m);
                        }
                    }
                }
            }
            Ok(resp) => {
                if batch_idx == 0 {
                    return Err(format!("GGG Trade fetch failed (HTTP {})", resp.status));
                }
            }
            Err(e) => {
                // If batch 2 hits rate limit after batch 1 already succeeded, return batch 1 gracefully!
                if batch_idx == 0 {
                    return Err(e);
                }
                break;
            }
        }
    }

    Ok(LiveTradeComps {
        total_matches,
        listings,
        trade_url,
        relaxation_note,
        active_filters,
    })
}

pub(crate) fn select_stratified_batches(ids: &[String]) -> Vec<Vec<String>> {
    let n = ids.len();
    if n == 0 {
        return Vec::new();
    }
    let b1 = ids[..n.min(10)].to_vec();
    if n <= 10 {
        return vec![b1];
    }
    let b2 = if n <= 20 {
        ids[10..n].to_vec()
    } else {
        let cap = n.min(50);
        let mid = ((cap - 10) / 2).max(10);
        let end = (mid + 10).min(n);
        ids[mid..end].to_vec()
    };
    vec![b1, b2]
}

fn extract_string_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Converts a single GGG Trade2 `/fetch` result entry into a normalized [`MarketListing`].
pub fn parse_trade_listing(
    entry: &Value,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
) -> Option<MarketListing> {
    let listing = entry.get("listing")?;
    let item = entry.get("item")?;

    let price_obj = listing.get("price")?;
    let amount = price_obj.get("amount").and_then(Value::as_f64)?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let currency = price_obj
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("exalted")
        .trim()
        .to_lowercase();

    let unit_ex = currency_to_exalted(&currency, rates_in_ex, divine_ex)?;
    let price_ex = amount * unit_ex;
    if !price_ex.is_finite() || price_ex <= 0.0 {
        return None;
    }
    let price_display = format_raw_trade_price(amount, &currency, price_ex, divine_ex);

    // Instant Buyout (securable / merchant gold fee) detection
    let has_gold_fee = listing
        .get("fee")
        .and_then(Value::as_u64)
        .is_some_and(|f| f > 0);
    let is_securable_method = listing
        .get("method")
        .and_then(Value::as_str)
        .is_some_and(|m| m.eq_ignore_ascii_case("securable") || m.eq_ignore_ascii_case("instant"));
    let is_instant_flag = listing
        .get("instant_buyout")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_instant = has_gold_fee || is_securable_method || is_instant_flag;

    let account = listing.get("account");
    let account_name = account
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let seller_hash = if account_name.is_empty() {
        String::new()
    } else {
        sha256_hex(account_name.as_bytes())[..16].to_string()
    };

    let online_val = account.and_then(|a| a.get("online"));
    let is_online = online_val.is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
    let is_afk = online_val
        .and_then(|v| v.get("status"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("afk") || s.eq_ignore_ascii_case("dnd"));

    let age_hours = listing
        .get("indexed")
        .and_then(Value::as_str)
        .and_then(parse_iso8601_utc_epoch)
        .map_or(1.0, |idx_ep| {
            ((now_epoch_secs - idx_ep).max(0) as f64) / 3600.0
        });
    let age_label = format_age_hours(age_hours);

    let features = ItemFeatures::from_trade_json(item, fallback_category);
    let summary = features.summarize();

    Some(MarketListing {
        price_ex,
        price_display,
        seller_hash,
        is_instant,
        is_online,
        is_afk,
        age_hours,
        age_label,
        features,
        summary,
    })
}

fn currency_to_exalted(
    currency_id: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
) -> Option<f64> {
    if let Some(&r) = rates_in_ex.get(currency_id)
        && r.is_finite()
        && r > 0.0
    {
        return Some(r);
    }
    let div = if divine_ex.is_finite() && divine_ex > 0.0 {
        divine_ex
    } else {
        100.0
    };
    match currency_id {
        "exalted" | "exalt" | "ex" => Some(1.0),
        "divine" | "div" => Some(div),
        "chaos" | "c" => Some(
            rates_in_ex
                .get("chaos")
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(3.0),
        ),
        "alch" => Some(1.0),
        "regal" => Some(0.5),
        "vaal" => Some(1.5),
        "annul" => Some(div * 0.15),
        "chance" => Some(2.0),
        "transmute" => Some(0.15),
        "aug" => Some(0.15),
        "wisdom" => Some(0.05),
        "scrap" | "whetstone" => Some(0.25),
        "artificers" => Some(0.5),
        "mirror" => Some(div * 1000.0),
        _ => None,
    }
}

fn format_raw_trade_price(amount: f64, currency: &str, price_ex: f64, divine_ex: f64) -> String {
    let unit = match currency {
        "exalted" | "exalt" | "ex" => "Ex",
        "divine" | "div" => "Div",
        "chaos" | "c" => "Chaos",
        "alch" => "Alch",
        "regal" => "Regal",
        "vaal" => "Vaal",
        "annul" => "Annul",
        "chance" => "Chance",
        "transmute" => "Transmute",
        "aug" => "Aug",
        "artificers" => "Artificer",
        "mirror" => "Mirror",
        _ => return format_price_ex(price_ex, divine_ex),
    };
    if (amount - amount.round()).abs() < 1e-6 {
        format!("{} {unit}", amount.round() as i64)
    } else {
        format!("{amount:.1} {unit}")
    }
}

// =============================================================================
// Pure-Rust ISO-8601 UTC Parser & FIPS 180-4 SHA-256 (zero extra crates!)
// =============================================================================

/// Parses an ISO-8601 UTC timestamp (e.g. `"2026-12-22T12:34:56Z"` or with fractional seconds /
/// timezone offset) into Unix epoch seconds.
pub fn parse_iso8601_utc_epoch(ts: &str) -> Option<i64> {
    let s = ts.trim();
    if !s.is_ascii() || s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') || b[13] != b':' || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    // Parse optional fractional seconds and timezone offset (`Z`, `+HH:MM`, `+HHMM`)
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot
            .bytes()
            .take_while(u8::is_ascii_digit)
            .count();
        rest = &after_dot[frac_len..];
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("z") {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 5 {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let tz_h: i64 = rest[1..3].parse().ok()?;
        let tz_m: i64 = if rest.as_bytes().get(3) == Some(&b':') && rest.len() >= 6 {
            rest[4..6].parse().ok()?
        } else {
            rest[3..5].parse().ok()?
        };
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        0
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (`1970-01-01` -> `0`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Pure-Rust FIPS 180-4 SHA-256 returning a 64-char lowercase hex digest.
pub fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, word) in w[..16].iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&ki, &wi) in K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pob::parse_item_header;

    #[test]
    fn sha256_matches_fips_test_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn iso8601_utc_parsing_is_exact() {
        assert_eq!(parse_iso8601_utc_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601_utc_epoch("1970-01-02T01:02:03Z"), Some(90_123));
        assert_eq!(
            parse_iso8601_utc_epoch("2026-12-22T12:00:00.500Z"),
            parse_iso8601_utc_epoch("2026-12-22T12:00:00Z")
        );
        assert_eq!(
            parse_iso8601_utc_epoch("2026-12-22T14:00:00+02:00"),
            parse_iso8601_utc_epoch("2026-12-22T12:00:00Z")
        );
    }

    #[test]
    fn stats_index_normalizes_and_maps_mods() {
        let sample = json!({
            "result": [
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_3299347043", "text": "+# to maximum [Life|Life]" },
                        { "id": "explicit.stat_2250533757", "text": "#% increased Movement Speed" }
                    ]
                },
                {
                    "id": "pseudo",
                    "entries": [
                        { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                        { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_json(&sample).expect("parse stats json");
        let (id, _) = idx
            .lookup_mod("+92(85-95) to maximum Life (implicit)")
            .expect("lookup life mod");
        assert_eq!(id, "explicit.stat_3299347043");
        assert_eq!(
            idx.pseudo_ele_res.as_deref(),
            Some("pseudo.pseudo_total_elemental_resistance")
        );
    }

    #[test]
    fn query_builder_never_uses_weight_and_always_collapses() {
        let clip = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+20% to Chaos Resistance
+24 to Intelligence
";
        let hdr = parse_item_header(clip);
        let feat = ItemFeatures::from_clipboard(clip);
        let idx = TradeStatsIndex::builtin_fallback();
        let opts = PriceQueryOptions {
            same_base: true,
            instant_only: false,
            match_corrupted: false,
            min_roll_ratio: 0.75,
            custom_filters: None,
        };
        let filters = build_default_filters(clip, &hdr, &feat, &idx, &opts);
        let q0 = build_trade_query(&hdr, &feat, &filters, &opts, 0);
        let q0_str = q0.to_string();

        assert!(!q0_str.contains("\"weight\""), "must NEVER emit weight group");
        assert_eq!(q0["query"]["status"]["option"], "available");
        assert_eq!(
            q0["query"]["filters"]["trade_filters"]["filters"]["collapse"]["option"],
            "true"
        );
        assert_eq!(q0["query"]["type"], "Expert Silk Slippers");

        // Relax step 1 drops same_base and loosens COUNT K
        let q1 = build_trade_query(&hdr, &feat, &filters, &opts, 1);
        assert!(q1["query"].get("type").is_none());

        // instant_only switches status to securable
        let opts_inst = PriceQueryOptions {
            instant_only: true,
            ..opts
        };
        let q_inst = build_trade_query(&hdr, &feat, &filters, &opts_inst, 0);
        assert_eq!(q_inst["query"]["status"]["option"], "securable");
    }

    #[test]
    fn rate_limiter_enforces_spare_buffer_and_429_cooldown() {
        let mut lim = TradeRateLimiter::default();
        let t0 = Instant::now();
        assert!(lim.check_allowed_at("search", t0).is_ok());

        // Server reports 3/5 hits used in 10s window -> only 2 spare left -> safe cap reached!
        lim.update_from_headers_at(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "5:10:60,15:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "3:10:0,3:60:0".to_string()),
            ],
            t0,
        );
        let err = lim.check_allowed_at("search", t0).unwrap_err();
        assert!(err.contains("rate-limited"));

        // HTTP 429 with Retry-After sets cooldown on fetch bucket
        lim.update_from_headers_at(
            "fetch",
            429,
            &[("retry-after".to_string(), "12".to_string())],
            t0,
        );
        let err_429 = lim.check_allowed_at("fetch", t0).unwrap_err();
        assert!(err_429.contains("retry in"));
        assert!(lim.check_allowed_at("fetch", t0 + Duration::from_secs(14)).is_ok());
    }

    #[test]
    fn parses_curl_headers_across_100_continue_and_listing_json() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/2 200 \r\nx-rate-limit-ip: 5:10:60\r\ncontent-type: application/json\r\n\r\n{\"ok\":true}";
        let resp = parse_curl_http_response(raw).expect("parse http response");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "{\"ok\":true}");
        assert!(resp
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-rate-limit-ip") && v == "5:10:60"));

        let entry = json!({
            "listing": {
                "indexed": "2026-12-22T10:00:00Z",
                "fee": 4500,
                "price": { "amount": 1.5, "currency": "divine", "type": "~b/o" },
                "account": {
                    "name": "ExileTrader#1234",
                    "online": { "league": "Standard", "status": "afk" }
                }
            },
            "item": {
                "baseType": "Expert Silk Slippers",
                "ilvl": 82,
                "frameType": 2,
                "explicitMods": ["30% increased Movement Speed", "+90 to maximum Life"]
            }
        });
        let now_ep = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").unwrap();
        let mut rates = HashMap::new();
        rates.insert("divine".to_string(), 200.0);
        let parsed = parse_trade_listing(&entry, "armour.boots", &rates, 200.0, now_ep)
            .expect("parse trade listing");
        assert!((parsed.price_ex - 300.0).abs() < 1e-6);
        assert_eq!(parsed.price_display, "1.5 Div");
        assert!(parsed.is_instant);
        assert!(parsed.is_online);
        assert!(parsed.is_afk);
        assert!((parsed.age_hours - 2.0).abs() < 1e-6);
        assert_eq!(parsed.seller_hash.len(), 16);

        // Low-tier currency fallback (e.g. transmute/aug) parses cleanly even without poe.ninja map
        let empty_rates = HashMap::new();
        let transmute_entry = json!({
            "listing": {
                "indexed": "2026-12-22T11:00:00Z",
                "fee": 4259,
                "price": { "amount": 1, "currency": "transmute", "type": "~b/o" },
                "account": { "name": "Leveler#1", "online": { "league": "Standard" } }
            },
            "item": {
                "baseType": "Barricade Tower Shield",
                "ilvl": 32,
                "frameType": 2,
                "explicitMods": ["+12% to Cold Resistance"]
            }
        });
        let parsed_t = parse_trade_listing(&transmute_entry, "armour.shield", &empty_rates, 100.0, now_ep)
            .expect("transmute listing must parse even without poe.ninja rates");
        assert!(parsed_t.price_ex > 0.0 && parsed_t.price_ex.is_finite());
        assert_eq!(parsed_t.price_display, "1 Transmute");
        assert!(parsed_t.is_instant);
    }

    #[test]
    fn stratified_batches_cover_floor_and_middle_of_top_50() {
        let ids: Vec<String> = (0..40).map(|i| format!("id_{i}")).collect();
        let batches = select_stratified_batches(&ids);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].len(), 10);
        assert_eq!(batches[0][0], "id_0");
        assert_eq!(batches[1].len(), 10);
        assert_eq!(batches[1][0], "id_15");
    }

    #[test]
    fn rate_limiter_inspects_account_headers_syncs_hits_and_caps_overflow() {
        let mut lim = TradeRateLimiter::default();
        let t0 = Instant::now();
        // Huge Retry-After (u64::MAX) must NOT overflow Instant::checked_add
        lim.update_from_headers_at(
            "search",
            429,
            &[("retry-after".to_string(), u64::MAX.to_string())],
            t0,
        );
        assert!(lim.check_allowed_at("search", t0).is_err());
        assert!(lim.check_allowed_at("search", t0 + Duration::from_secs(3605)).is_ok());

        // Account rate limit header is enforced even when IP header is well below limit
        let mut lim2 = TradeRateLimiter::default();
        lim2.update_from_headers_at(
            "fetch",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:5:0".to_string()),
                ("X-Rate-Limit-Account".to_string(), "15:60:120".to_string()),
                ("X-Rate-Limit-Account-State".to_string(), "14:60:0".to_string()),
            ],
            t0,
        );
        // Long 60s window saturated -> cooldown > 15s (30s) and local hits synced up to 14
        assert!(lim2.check_allowed_at("fetch", t0 + Duration::from_secs(20)).is_err());
    }

    #[test]
    fn rate_limiter_isolates_per_window_hits_for_batch_fetch_and_enforces_saturated_60s() {
        let mut lim = TradeRateLimiter::default();
        let t0 = Instant::now();

        // Batch 1 request succeeds and records 1 hit into both (Ip, 5s) and (Ip, 60s)
        assert!(lim.check_allowed_at("fetch", t0).is_ok());
        lim.record_request_at("fetch", t0);

        // Server reports 1/10 hits in 5s window and 10/30 hits in 60s window.
        // Synthesizing 9 hits into the 60s window MUST NOT poison the 5s window!
        lim.update_from_headers_at(
            "fetch",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10:5:60,30:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:5:0,10:60:0".to_string()),
            ],
            t0,
        );

        // Batch 2 immediately (10ms later) MUST be permitted!
        let t_batch2 = t0 + Duration::from_millis(10);
        assert!(
            lim.check_allowed_at("fetch", t_batch2).is_ok(),
            "batch 2 fetch must not be poisoned by 60s window hit synthesis"
        );

        // Recent concurrent in-flight hits (< 2s) are preserved, while older excess local hits
        // (>= 2s) are trimmed cleanly when server reports fewer hits for that window.
        lim.record_request_at("fetch", t_batch2);
        lim.record_request_at("fetch", t_batch2);
        lim.record_request_at("fetch", t_batch2);
        lim.update_from_headers_at(
            "fetch",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10:5:60,30:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "2:5:0,12:60:0".to_string()),
            ],
            t_batch2,
        );
        {
            let st = lim.buckets.get("fetch").expect("fetch bucket");
            // Within 2s of recording -> concurrent in-flight hits MUST NOT be dropped
            assert_eq!(st.windows[&(RateScope::Ip, 5)].hits.len(), 4);
            assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 13);
        }
        let t_trim = t_batch2 + Duration::from_secs(3);
        lim.update_from_headers_at(
            "fetch",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10:5:60,30:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "2:5:0,12:60:0".to_string()),
            ],
            t_trim,
        );
        {
            let st = lim.buckets.get("fetch").expect("fetch bucket");
            assert_eq!(st.windows[&(RateScope::Ip, 5)].hits.len(), 2);
            assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 12);
        }

        // Saturated 60s window (28/30 -> safe_limit=28) MUST STILL enforce cooldown properly!
        let t_sat = t_trim + Duration::from_millis(50);
        lim.update_from_headers_at(
            "fetch",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10:5:60,30:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:5:0,28:60:0".to_string()),
            ],
            t_sat,
        );
        assert!(lim.check_allowed_at("fetch", t_sat + Duration::from_millis(10)).is_err());
        assert!(lim.check_allowed_at("fetch", t_sat + Duration::from_secs(20)).is_err());
        assert!(lim.check_allowed_at("fetch", t_sat + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn unidentified_unique_uses_type_and_spirit_anchor_matches_chest_vs_sceptre() {
        let unid_unique = "Item Class: Belts\nRarity: Unique\nHeavy Belt\n--------\nUnidentified\n";
        let hdr = parse_item_header(unid_unique);
        let feat = ItemFeatures::from_clipboard(unid_unique);
        let q = build_trade_query(&hdr, &feat, &[], &PriceQueryOptions::default(), 0);
        assert!(q["query"].get("name").is_none());
        assert_eq!(q["query"]["type"], "Heavy Belt");
        assert_eq!(q["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"], "unique");

        // Spirit Body Armour has NO innate equipment Spirit property in PoE 2:
        // must emit a `query.stats` filter and NEVER `equipment_filters.filters.spirit`.
        let chest = "\
Item Class: Body Armours
Rarity: Rare
Spirit Shroud
Expert Hexer's Robe
--------
Energy Shield: 120
--------
Item Level: 80
--------
+10% to Fire Resistance (rune)
Bonded: +40 to maximum Life
+45 to Spirit
+90 to maximum Life
";
        let c_hdr = parse_item_header(chest);
        let c_feat = ItemFeatures::from_clipboard(chest);
        let idx = TradeStatsIndex::builtin_fallback();
        let c_filters =
            build_default_filters(chest, &c_hdr, &c_feat, &idx, &PriceQueryOptions::default());
        assert!(
            !c_filters.iter().any(|f| f.id == "equip.spirit"),
            "Body Armour must never emit equip.spirit"
        );
        assert!(
            c_filters
                .iter()
                .any(|f| f.id == "explicit.stat_3981240776" && f.is_anchor),
            "Spirit Body Armour must anchor via explicit Spirit stat filter"
        );
        let c_query = build_trade_query(&c_hdr, &c_feat, &c_filters, &PriceQueryOptions::default(), 0);
        assert!(
            c_query["query"]["filters"]
                .get("equipment_filters")
                .and_then(|ef| ef.get("filters"))
                .and_then(|f| f.get("spirit"))
                .is_none(),
            "Body Armour query must never emit equipment_filters.filters.spirit"
        );
        let chest_stats_has_spirit = c_query["query"]["stats"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("filters").and_then(Value::as_array))
            .flatten()
            .any(|f| f.get("id").and_then(Value::as_str) == Some("explicit.stat_3981240776"));
        assert!(
            chest_stats_has_spirit,
            "Body Armour query must include Spirit stat in query.stats"
        );

        // Rune / Bonded mods excluded from explicit stat filters
        let mod_lines = extract_clipboard_mod_lines(chest, &c_hdr);
        assert!(!mod_lines.iter().any(|m| m.contains("Bonded") || m.contains("Fire Resistance")));

        // Spirit Sceptre DOES have an innate Spirit equipment property -> emits `equipment_filters.filters.spirit`
        let sceptre = "\
Item Class: Sceptres
Rarity: Rare
Rattling Sceptre of Command
Rattling Sceptre
--------
Spirit: 165 (augmented)
--------
Item Level: 81
--------
+3 to Level of all Minion Skills
42% increased Spirit
";
        let s_hdr = parse_item_header(sceptre);
        let s_feat = ItemFeatures::from_clipboard(sceptre);
        let s_filters =
            build_default_filters(sceptre, &s_hdr, &s_feat, &idx, &PriceQueryOptions::default());
        assert!(s_filters.iter().any(|f| f.id == "equip.spirit" && f.is_anchor));
        let s_query = build_trade_query(&s_hdr, &s_feat, &s_filters, &PriceQueryOptions::default(), 0);
        assert!(
            s_query["query"]["filters"]["equipment_filters"]["filters"]["spirit"]["min"]
                .as_f64()
                .is_some_and(|v| v >= 100.0),
            "Spirit Sceptre must emit equipment_filters.filters.spirit"
        );
    }

    #[test]
    fn parse_curl_picks_earliest_header_separator_and_stats_preserves_canonical_pseudo() {
        let raw = b"HTTP/2 200\ncontent-type: application/json\n\n{\"msg\":\"line1\\r\\n\\r\\nline2\"}";
        let resp = parse_curl_http_response(raw).expect("parse lf headers");
        assert_eq!(resp.status, 200);
        assert!(resp.body.starts_with("{\"msg\":"));

        let stats_json = json!({
            "result": [
                {
                    "id": "pseudo",
                    "entries": [
                        { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                        { "id": "pseudo.pseudo_fake_life_copy", "text": "+# total maximum Life (other)" }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("stats");
        assert_eq!(idx.pseudo_life.as_deref(), Some("pseudo.pseudo_total_life"));
        assert!(idx.pseudo_chaos_res.is_none());
        assert!(is_valid_trade_query_id("Abc_123-XYZ"));
        assert!(is_valid_trade_listing_id("Abc_123-XYZ"));
        assert!(!is_valid_trade_query_id("../evil?x=1"));
        assert!(!is_valid_trade_listing_id("../evil?x=1"));
    }

    #[test]
    fn trade_query_id_accepts_long_poe2_gzip_base64_and_rejects_injection() {
        // Real PoE 2 Trade2 query IDs are 150–600+ char URL-safe gzip-base64 tokens (with optional '=')
        let mut long_qid = String::from("H4sIAAAAAAAAA");
        while long_qid.len() < 348 {
            long_qid.push_str("aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789_-");
        }
        long_qid.truncate(348);
        long_qid.push_str("==");
        assert_eq!(long_qid.len(), 350);
        assert!(is_valid_trade_query_id(&long_qid));
        assert!(
            !is_valid_trade_listing_id(&long_qid),
            "listing IDs stay capped at 128 chars without '='"
        );

        let url = build_trade_web_url("Conquerors of Wraeclast", Some(&long_qid));
        assert!(
            url.ends_with(&format!("/{long_qid}")),
            "long H4sI query_id must be preserved in trade_url, got: {url}"
        );

        // Parse response with 350-char H4sI query ID + normal listing IDs
        let resp = json!({
            "id": long_qid,
            "total": 10000,
            "result": ["abc123def456", "xyz_789-000"]
        });
        let (parsed_qid, parsed_ids, total) = parse_trade_search_response(&resp);
        assert_eq!(parsed_qid, long_qid);
        assert_eq!(parsed_ids.len(), 2);
        assert_eq!(total, 10000);
        assert!(validate_trade_search_query_id(total, &parsed_qid).is_ok());

        // Reject traversal / injection / control chars / >4096 chars
        for bad in [
            "",
            "../etc/passwd",
            "H4sI?foo=bar",
            "H4sI#frag",
            "H4sI&realm=poe2",
            "H4sI\nInjected",
            "H4sI with space",
            "H4sI/slash",
            &"A".repeat(4097),
        ] {
            assert!(
                !is_valid_trade_query_id(bad),
                "must reject invalid query_id: {bad:?}"
            );
        }

        // total_matches > 0 with empty/unrecognized query_id MUST return explicit Err
        let err = validate_trade_search_query_id(10_000, "").unwrap_err();
        assert!(err.contains("unrecognized search query ID"));
        assert!(validate_trade_search_query_id(0, "").is_ok());
    }

    #[test]
    fn dusk_duty_shield_exposes_full_selectable_equipment_and_mod_list_and_query_ignores_disabled() {
        let dusk_duty = "\
Item Class: Shields
Rarity: Rare
Dusk Duty
Barricade Tower Shield
--------
Block chance: 26%
Armour: 153 (augmented)
--------
Requirements:
Level: 26
Str: 45
--------
Item Level: 32
--------
+78 to Armour
9% increased Armour
+12% to Cold Resistance
+9 to Stun Threshold
";
        let hdr = parse_item_header(dusk_duty);
        let feat = ItemFeatures::from_clipboard(dusk_duty);
        let idx = TradeStatsIndex::builtin_fallback();
        let opts = PriceQueryOptions::default();
        let filters = build_default_filters(dusk_duty, &hdr, &feat, &idx, &opts);

        // Smart default: enabled filters come FIRST and stay concise (<= 3)
        let enabled_count = filters.iter().filter(|f| f.enabled).count();
        assert!(
            (1..=3).contains(&enabled_count),
            "expected 1..=3 concise default enabled filters, got {enabled_count}"
        );
        let first_disabled = filters.iter().position(|f| !f.enabled).expect("unchecked extras");
        assert!(
            filters[..first_disabled].iter().all(|f| f.enabled),
            "all enabled filters must precede unchecked filters"
        );
        assert!(
            filters[first_disabled..].iter().all(|f| !f.enabled),
            "all unchecked filters must follow enabled filters"
        );
        assert!(filters.len() <= 16);

        // Every equipment stat & modifier on Dusk Duty is selectable!
        // On a Shield (`armour.shield`), Armour explicit mods MUST resolve to their `(Local)` IDs,
        // and Item Level MUST use `"type.ilvl"` (`type_filters.filters.ilvl`).
        let ids: HashSet<&str> = filters.iter().map(|f| f.id.as_str()).collect();
        for expected_id in [
            "explicit.stat_4220027924", // +12% Cold Res
            "equip.ar",                 // Armour 153
            "equip.block",              // Block 26%
            "type.ilvl",                // Item Level 32
            "explicit.stat_3484657501", // +78 to Armour (Local)
            "explicit.stat_1062208444", // 9% increased Armour (Local)
            "explicit.stat_915769802",  // +9 to Stun Threshold
        ] {
            assert!(
                ids.contains(expected_id),
                "Dusk Duty missing selectable filter {expected_id}; got {filters:?}"
            );
        }

        // Default query strictly ignores disabled filters (no equipment_filters, no misc_filters)
        let q0 = build_trade_query(&hdr, &feat, &filters, &opts, 0);
        assert!(q0["query"]["filters"].get("equipment_filters").is_none());
        assert!(q0["query"]["filters"].get("misc_filters").is_none());
        assert_eq!(
            q0["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("nonunique")
        );

        // Enabling equip.ar + equip.block + type.ilvl emits them into exact Trade2 filter blocks
        let mut custom = filters.clone();
        for f in &mut custom {
            if matches!(f.id.as_str(), "equip.ar" | "equip.block" | "type.ilvl") {
                f.enabled = true;
            }
        }
        let q_custom = build_trade_query(
            &hdr,
            &feat,
            &custom,
            &PriceQueryOptions {
                match_corrupted: true,
                ..opts.clone()
            },
            0,
        );
        assert_eq!(
            q_custom["query"]["filters"]["equipment_filters"]["filters"]["ar"]["min"],
            json!(114.0)
        );
        assert_eq!(
            q_custom["query"]["filters"]["equipment_filters"]["filters"]["block"]["min"],
            json!(19.0)
        );
        assert_eq!(
            q_custom["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(24)
        );
        assert!(
            q_custom["query"]["filters"]["misc_filters"]["filters"]
                .get("ilvl")
                .is_none(),
            "ilvl must NEVER be emitted in misc_filters"
        );
        assert_eq!(
            q_custom["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
            json!("false")
        );

        // Step 2 relaxation on a 1-mod leveling shield falls back cleanly to category + type.ilvl
        let (step2_filters, step2_note) = build_step2_filters(&filters, &feat);
        assert!(step2_note.contains("iLvl"), "step2_note={step2_note}");
        let q2 = build_trade_query(&hdr, &feat, &step2_filters, &opts, 2);
        assert_eq!(
            q2["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(22)
        );
        assert!(q2["query"]["filters"].get("misc_filters").is_none());
        assert_eq!(
            q2["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            json!("armour.shield")
        );

        // Step 2 relaxation on a 3-filter endgame item (1 anchor + 2 stat flex -> Step 1 is
        // `anchor AND COUNT(min: 1 of 2 flex)`) monotonically drops flex mods to core anchor(s)
        // instead of narrowing the OR-group down to a single mandatory flex mod!
        let endgame_boots = "\
Item Class: Boots
Rarity: Rare
Storm Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
+35% to Fire Resistance
+40% to Cold Resistance
+20% to Chaos Resistance
";
        let eb_hdr = parse_item_header(endgame_boots);
        let eb_feat = ItemFeatures::from_clipboard(endgame_boots);
        let eb_filters = build_default_filters(endgame_boots, &eb_hdr, &eb_feat, &idx, &opts);
        let eb_enabled: Vec<&PriceFilterSpec> = eb_filters.iter().filter(|f| f.enabled).collect();
        assert_eq!(
            eb_enabled.len(),
            3,
            "endgame boots must auto-enable concise top 3 filters"
        );
        let (eb_step2, eb_note) = build_step2_filters(&eb_filters, &eb_feat);
        assert!(eb_note.contains("core anchor"), "eb_note={eb_note}");
        let eb_s2_enabled: Vec<&PriceFilterSpec> =
            eb_step2.iter().filter(|f| f.enabled).collect();
        assert_eq!(
            eb_s2_enabled.len(),
            1,
            "step 2 drops 2-mod COUNT(min:1) flex group down to anchor only"
        );
        assert!(eb_s2_enabled[0].is_anchor);
    }

    #[test]
    fn explicit_only_spirit_and_boots_movement_speed_ignore_implicit_and_rune_mods() {
        let idx = TradeStatsIndex::builtin_fallback();
        let opts = PriceQueryOptions {
            min_roll_ratio: 0.75,
            ..Default::default()
        };

        // 1. Solar Amulet: +15 Spirit (implicit) + +25 Spirit (explicit) -> total 40, explicit 25!
        let solar_amulet = "\
Item Class: Amulets
Rarity: Rare
Sun Heart
Solar Amulet
--------
Item Level: 80
--------
+15 to Spirit (implicit)
--------
+25 to Spirit
+80 to maximum Life
";
        let s_hdr = parse_item_header(solar_amulet);
        let s_feat = ItemFeatures::from_clipboard(solar_amulet);
        assert!((s_feat.spirit - 40.0).abs() < 1e-6);
        let s_filters = build_default_filters(solar_amulet, &s_hdr, &s_feat, &idx, &opts);
        let sp = s_filters
            .iter()
            .find(|f| f.id == "explicit.stat_3981240776")
            .expect("Solar Amulet should anchor explicit Spirit");
        assert!(sp.is_anchor && sp.enabled);
        assert!(
            (sp.item_value - 25.0).abs() < 1e-6,
            "explicit Spirit item_value must be 25 (not total 40), got {}",
            sp.item_value
        );
        assert_eq!(
            sp.min_value,
            Some(18.0),
            "min_value must be floor(25 * 0.75) = 18, not 30"
        );

        // 2. Azcapa-runed Body Armour: +30 Spirit (rune), 0 explicit Spirit -> NO explicit Spirit filter!
        let azcapa_chest = "\
Item Class: Body Armours
Rarity: Rare
Soul Guard
Expert Hexer's Robe
--------
Energy Shield: 300
--------
Item Level: 81
--------
+30 to Spirit (rune)
--------
+95 to maximum Life
+35% to Fire Resistance
";
        let a_hdr = parse_item_header(azcapa_chest);
        let a_feat = ItemFeatures::from_clipboard(azcapa_chest);
        assert!((a_feat.spirit - 30.0).abs() < 1e-6);
        let a_filters = build_default_filters(azcapa_chest, &a_hdr, &a_feat, &idx, &opts);
        assert!(
            !a_filters.iter().any(|f| f.id == "explicit.stat_3981240776"),
            "Azcapa-runed chest with 0 explicit Spirit must NEVER emit explicit Spirit filter"
        );

        // 3. Runed Boots: 25% explicit MS + 5% rune MS -> item_value = 25, min = 18 (NOT 30 / 22!)
        let runed_boots = "\
Item Class: Boots
Rarity: Rare
Fleet Step
Expert Silk Slippers
--------
Energy Shield: 120
--------
Item Level: 80
--------
5% increased Movement Speed (rune)
--------
25% increased Movement Speed
+80 to maximum Life
";
        let rb_hdr = parse_item_header(runed_boots);
        let rb_feat = ItemFeatures::from_clipboard(runed_boots);
        assert!((rb_feat.move_speed - 30.0).abs() < 1e-6);
        let rb_filters = build_default_filters(runed_boots, &rb_hdr, &rb_feat, &idx, &opts);
        let ms = rb_filters
            .iter()
            .find(|f| f.id == "explicit.stat_2250533757")
            .expect("Boots with 25% explicit MS should anchor explicit MS");
        assert!(ms.is_anchor && ms.enabled);
        assert!(
            (ms.item_value - 25.0).abs() < 1e-6,
            "explicit MS item_value must be 25 (not total 30), got {}",
            ms.item_value
        );
        assert_eq!(ms.min_value, Some(18.0));

        // 4. Boots with ONLY rune MS (15% rune, 0% explicit) -> NO explicit MS anchor!
        let rune_only_boots = "\
Item Class: Boots
Rarity: Rare
Heavy Step
Expert Silk Slippers
--------
Item Level: 80
--------
15% increased Movement Speed (rune)
--------
+80 to maximum Life
";
        let rob_hdr = parse_item_header(rune_only_boots);
        let rob_feat = ItemFeatures::from_clipboard(rune_only_boots);
        let rob_filters = build_default_filters(rune_only_boots, &rob_hdr, &rob_feat, &idx, &opts);
        assert!(
            !rob_filters.iter().any(|f| f.id == "explicit.stat_2250533757"),
            "Boots with 0 explicit MS must NEVER emit explicit MS filter"
        );
    }

    #[test]
    fn stats_index_skips_option_stats_and_preserves_first_canonical_explicit_id() {
        let stats_json = json!({
            "result": [
                {
                    "id": "implicit",
                    "entries": [
                        { "id": "implicit.stat_3981240776", "text": "# to Spirit" },
                        { "id": "implicit.stat_opt_only", "text": "Allocates #", "option": { "options": [{"id": 1, "text": "Beef"}] } }
                    ]
                },
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_opt_1", "text": "Allocates #", "option": { "options": [{"id": 1, "text": "Beef"}] } },
                        { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                        { "id": "explicit.stat_2704225257", "text": "# to Spirit" },
                        { "id": "explicit.stat_null_opt", "text": "#% increased Thorns Damage", "option": null }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("parse stats");

        // Option-parameterized stat MUST be skipped
        assert!(idx.lookup_mod("Allocates 1").is_none());
        // Null option is normal numeric stat -> allowed
        assert_eq!(
            idx.lookup_mod("20% increased Thorns Damage").map(|(id, _)| id),
            Some("explicit.stat_null_opt".to_string())
        );
        // First explicit ID overwrote implicit AND was NOT clobbered by second duplicate-text explicit ID!
        assert_eq!(
            idx.lookup_mod("+30 to Spirit").map(|(id, _)| id),
            Some("explicit.stat_3981240776".to_string())
        );
        // Implicit lookup still preserves the implicit stat ID separately!
        assert_eq!(
            idx.lookup_implicit_mod("+15 to Spirit (implicit)").map(|(id, _)| id),
            Some("implicit.stat_3981240776".to_string())
        );
    }

    #[test]
    fn match_corrupted_uses_true_corrupted_flag_not_mirrored_or_sanctified() {
        let mirrored_clip = "\
Item Class: Body Armours
Rarity: Rare
Mirror Plate
Expert Vaal Cuirass
--------
Armour: 620
--------
Item Level: 82
--------
+100 to maximum Life
--------
Mirrored
";
        let hdr = parse_item_header(mirrored_clip);
        let feat = ItemFeatures::from_clipboard(mirrored_clip);
        assert!(!feat.corrupted && feat.mirrored && feat.is_uncraftable());
        let q = build_trade_query(
            &hdr,
            &feat,
            &[],
            &PriceQueryOptions {
                match_corrupted: true,
                ..Default::default()
            },
            0,
        );
        assert_eq!(
            q["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"],
            json!("false"),
            "Mirrored (non-corrupted) item must query corrupted=false"
        );
    }

    #[test]
    fn rate_limiter_strict_period_matching_unclamped_keys_lifted_cap_and_recent_hit_guard() {
        let mut lim = TradeRateLimiter::default();
        let t0 = Instant::now();

        // 1. Strict period matching: mismatched state period (60s only) must NOT poison 10s rule!
        lim.update_from_headers_at(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "5:10:60,15:60:120".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "12:60:0".to_string()),
            ],
            t0,
        );
        {
            let st = lim.buckets.get("search").unwrap();
            assert_eq!(st.windows[&(RateScope::Ip, 10)].hits.len(), 0);
            assert_eq!(st.windows[&(RateScope::Ip, 60)].hits.len(), 12);
        }
        assert!(lim.check_allowed_at("search", t0).is_ok());

        // 2. Unclamped period keys: 3600s and 7200s coexist without colliding, and wait caps <= 3600s
        let mut lim_long = TradeRateLimiter::default();
        lim_long.update_from_headers_at(
            "search",
            200,
            &[
                (
                    "X-Rate-Limit-Ip".to_string(),
                    "500:3600:300,800:7200:600".to_string(),
                ),
                (
                    "X-Rate-Limit-Ip-State".to_string(),
                    "498:3600:0,600:7200:0".to_string(),
                ),
            ],
            t0,
        );
        {
            let st = lim_long.buckets.get("search").unwrap();
            assert!(st.windows.contains_key(&(RateScope::Ip, 3600)));
            assert!(st.windows.contains_key(&(RateScope::Ip, 7200)));
            // 3. Lifted cap (`max_hits.min(4096)`): 498 and 600 hits retained (NOT clamped to 256!)
            assert_eq!(st.windows[&(RateScope::Ip, 3600)].hits.len(), 498);
            assert_eq!(st.windows[&(RateScope::Ip, 7200)].hits.len(), 600);
        }
        // Cooldown wait duration is safely clamped <= 3600s
        assert!(lim_long.check_allowed_at("search", t0 + Duration::from_secs(10)).is_err());

        // 4. Huge max_hits caps safely at 4096
        let mut lim_huge = TradeRateLimiter::default();
        lim_huge.update_from_headers_at(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "10000:7200:600".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "9000:7200:0".to_string()),
            ],
            t0,
        );
        assert_eq!(
            lim_huge.buckets["search"].windows[&(RateScope::Ip, 7200)].hits.len(),
            4096
        );

        // 5. Concurrent in-flight guard (< 2s local hits never dropped by earlier thread's response)
        let mut lim_conc = TradeRateLimiter::default();
        // Old hit at t0 (3s before response) + Thread A hit at t0+2.5s + Thread B in-flight hit at t0+2.9s
        lim_conc.record_request_at("search", t0);
        lim_conc.record_request_at("search", t0 + Duration::from_millis(2500));
        lim_conc.record_request_at("search", t0 + Duration::from_millis(2900));
        // Thread A's response arrives at t0+3.0s reporting only 1 hit (before Thread B hit server)
        lim_conc.update_from_headers_at(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
            ],
            t0 + Duration::from_secs(3),
        );
        // Old t0 hit (3s old >= 2s) IS popped, while the two recent (<2s) hits are preserved!
        assert_eq!(
            lim_conc.buckets["search"].windows[&(RateScope::Ip, 10)].hits.len(),
            2
        );
    }

    #[test]
    fn builtin_explicit_stats_fix_all_six_ids_and_disambiguate_local_vs_global() {
        let builtin = TradeStatsIndex::builtin_fallback();

        // 1. All 6 fixed builtin IDs resolve accurately
        for (line, expected) in [
            ("+3 to Level of all Projectile Skills", "explicit.stat_1202301673"),
            ("+4 to Level of all Minion Skills", "explicit.stat_2162097452"),
            ("+5 to Level of all Lightning Spell Skills", "explicit.stat_1545858329"),
            ("+5 to Level of all Chaos Spell Skills", "explicit.stat_4226189338"),
            ("+5 to Level of all Physical Spell Skills", "explicit.stat_1600707273"),
            ("15% increased Attack Speed", "explicit.stat_681332047"),
        ] {
            assert_eq!(
                builtin.lookup_mod(line).map(|(id, _)| id),
                Some(expected.to_string()),
                "wrong builtin ID for {line}"
            );
        }

        // 2. Dynamic `(Local)` indexing from GGG API JSON matches builtin fallback
        let api_json = json!({
            "result": [
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_809229260", "text": "# to Armour" },
                        { "id": "explicit.stat_3484657501", "text": "# to Armour (Local)" },
                        { "id": "explicit.stat_2866361420", "text": "#% increased Armour" },
                        { "id": "explicit.stat_1062208444", "text": "#% increased Armour (Local)" },
                        { "id": "explicit.stat_2144192055", "text": "# to Evasion Rating" },
                        { "id": "explicit.stat_53045048", "text": "# to Evasion Rating (Local)" },
                        { "id": "explicit.stat_2106365538", "text": "#% increased Evasion Rating" },
                        { "id": "explicit.stat_124859000", "text": "#% increased Evasion Rating (Local)" },
                        { "id": "explicit.stat_3489782002", "text": "# to maximum Energy Shield" },
                        { "id": "explicit.stat_4052037485", "text": "# to maximum Energy Shield (Local)" },
                        { "id": "explicit.stat_4147897060", "text": "#% increased Block chance" },
                        { "id": "explicit.stat_2481353198", "text": "#% increased Block chance (Local)" },
                        { "id": "explicit.stat_681332047", "text": "#% increased Attack Speed" },
                        { "id": "explicit.stat_210067635", "text": "#% increased Attack Speed (Local)" },
                        { "id": "explicit.stat_803737631", "text": "# to Accuracy Rating" },
                        { "id": "explicit.stat_691932474", "text": "# to Accuracy Rating (Local)" }
                    ]
                }
            ]
        });
        let api_idx = TradeStatsIndex::from_stats_json(&api_json).expect("api stats json");

        for idx in [&builtin, &api_idx] {
            // Armour piece (shield/chest): Armour/Evasion/ES/Block -> (Local)
            assert_eq!(
                idx.lookup_mod_for_category("+78 to Armour", "armour.shield").map(|(id, _)| id),
                Some("explicit.stat_3484657501".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("30% increased Armour", "armour.chest").map(|(id, _)| id),
                Some("explicit.stat_1062208444".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("+120 to Evasion Rating", "armour.boots").map(|(id, _)| id),
                Some("explicit.stat_53045048".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("45% increased Evasion Rating", "armour.helmet").map(|(id, _)| id),
                Some("explicit.stat_124859000".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("+45 to maximum Energy Shield", "armour.focus").map(|(id, _)| id),
                Some("explicit.stat_4052037485".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("22% increased Block chance", "armour.shield").map(|(id, _)| id),
                Some("explicit.stat_2481353198".to_string())
            );
            // Gloves Attack Speed / Accuracy MUST stay GLOBAL (not weapon-local!)
            assert_eq!(
                idx.lookup_mod_for_category("14% increased Attack Speed", "armour.gloves").map(|(id, _)| id),
                Some("explicit.stat_681332047".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("+150 to Accuracy Rating", "armour.gloves").map(|(id, _)| id),
                Some("explicit.stat_803737631".to_string())
            );

            // Weapon: Attack Speed / Accuracy -> (Local)
            assert_eq!(
                idx.lookup_mod_for_category("18% increased Attack Speed", "weapon.bow").map(|(id, _)| id),
                Some("explicit.stat_210067635".to_string())
            );
            assert_eq!(
                idx.lookup_mod_for_category("+250 to Accuracy Rating", "weapon.onemace").map(|(id, _)| id),
                Some("explicit.stat_691932474".to_string())
            );

            // Accessories / Jewels / Quivers: ALL stay GLOBAL!
            for cat in ["accessory.ring", "accessory.amulet", "accessory.belt", "jewel", "armour.quiver"] {
                assert_eq!(
                    idx.lookup_mod_for_category("+78 to Armour", cat).map(|(id, _)| id),
                    Some("explicit.stat_809229260".to_string()),
                    "cat={cat}"
                );
                assert_eq!(
                    idx.lookup_mod_for_category("15% increased Attack Speed", cat).map(|(id, _)| id),
                    Some("explicit.stat_681332047".to_string()),
                    "cat={cat}"
                );
                assert_eq!(
                    idx.lookup_mod_for_category("+200 to Accuracy Rating", cat).map(|(id, _)| id),
                    Some("explicit.stat_803737631".to_string()),
                    "cat={cat}"
                );
                assert_eq!(
                    idx.lookup_mod_for_category("+45 to maximum Energy Shield", cat).map(|(id, _)| id),
                    Some("explicit.stat_3489782002".to_string()),
                    "cat={cat}"
                );
                assert_eq!(
                    idx.lookup_mod_for_category("20% increased Block chance", cat).map(|(id, _)| id),
                    Some("explicit.stat_4147897060".to_string()),
                    "cat={cat}"
                );
            }
        }

        // 3. End-to-end build_default_filters uses category-aware local IDs on weapon & shield
        let mace = "\
Item Class: One Hand Maces
Rarity: Rare
Skull Crusher
Expert Brigand Mace
--------
Physical Damage: 120-210 (augmented)
Attacks per Second: 1.55 (augmented)
--------
Item Level: 81
--------
18% increased Attack Speed
+220 to Accuracy Rating
";
        let m_hdr = parse_item_header(mace);
        let m_feat = ItemFeatures::from_clipboard(mace);
        let m_filters =
            build_default_filters(mace, &m_hdr, &m_feat, &api_idx, &PriceQueryOptions::default());
        assert!(
            m_filters.iter().any(|f| f.id == "explicit.stat_210067635"),
            "weapon Attack Speed filter must use local explicit.stat_210067635: {m_filters:?}"
        );
        assert!(
            m_filters.iter().any(|f| f.id == "explicit.stat_691932474"),
            "weapon Accuracy Rating filter must use local explicit.stat_691932474: {m_filters:?}"
        );

        let quiver = "\
Item Class: Quivers
Rarity: Rare
Wind Feather
Broadhead Quiver
--------
Item Level: 81
--------
+2 to Level of all Projectile Skills
12% increased Attack Speed
+180 to Accuracy Rating
";
        let q_hdr = parse_item_header(quiver);
        let q_feat = ItemFeatures::from_clipboard(quiver);
        let q_filters = build_default_filters(
            quiver,
            &q_hdr,
            &q_feat,
            &builtin,
            &PriceQueryOptions::default(),
        );
        assert!(
            q_filters.iter().any(|f| f.id == "explicit.stat_1202301673" && f.is_anchor),
            "quiver +Projectile Skills must use fixed explicit.stat_1202301673: {q_filters:?}"
        );
        assert!(
            q_filters.iter().any(|f| f.id == "explicit.stat_681332047"),
            "quiver Attack Speed must stay global explicit.stat_681332047: {q_filters:?}"
        );
        assert!(
            q_filters.iter().any(|f| f.id == "explicit.stat_803737631"),
            "quiver Accuracy Rating must stay global explicit.stat_803737631: {q_filters:?}"
        );
    }

    #[test]
    fn insert_explicit_canonical_overrides_signed_and_unsigned_stale_non_explicit_entries() {
        let stats_json = json!({
            "result": [
                {
                    "id": "rune",
                    "entries": [
                        { "id": "rune.stat_3981240776", "text": "+# to Spirit" },
                        { "id": "rune.stat_2200571612", "text": "#% of Armour also applies to Lightning Damage" }
                    ]
                },
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                        { "id": "explicit.stat_2704225257", "text": "# to Spirit" },
                        { "id": "explicit.stat_2134207902", "text": "+100% of Armour also applies to Lightning Damage" }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("parse stats");

        assert_eq!(
            idx.lookup_mod("+30 to Spirit").map(|(id, _)| id),
            Some("explicit.stat_3981240776".to_string()),
            "signed +30 to Spirit must NOT hit stale rune.stat_3981240776"
        );
        assert_eq!(
            idx.lookup_mod("30 to Spirit").map(|(id, _)| id),
            Some("explicit.stat_3981240776".to_string())
        );
        assert_eq!(
            idx.lookup_mod("50% of Armour also applies to Lightning Damage")
                .map(|(id, _)| id),
            Some("explicit.stat_2134207902".to_string()),
            "unsigned variant must NOT hit stale rune.stat_2200571612"
        );
        assert_eq!(
            idx.lookup_mod("+50% of Armour also applies to Lightning Damage")
                .map(|(id, _)| id),
            Some("explicit.stat_2134207902".to_string())
        );
    }

    #[test]
    fn query_builder_type_ilvl_custom_strict_and_step2_monotonicity_magic_same_base_and_online_false()
    {
        let idx = TradeStatsIndex::builtin_fallback();

        // 1. Custom filters -> STRICT `AND` (NEVER COUNT(n-1) OR-queries!)
        let ring = "\
Item Class: Rings
Rarity: Rare
Storm Coil
Ruby Ring
--------
Item Level: 82
--------
+80 to maximum Life
+35% to Fire Resistance
+30% to Cold Resistance
+20% to Chaos Resistance
";
        let r_hdr = parse_item_header(ring);
        let r_feat = ItemFeatures::from_clipboard(ring);
        let auto_opts = PriceQueryOptions::default();
        let auto_filters = build_default_filters(ring, &r_hdr, &r_feat, &idx, &auto_opts);

        // Auto discovery (`custom_filters: None`) uses `count` for non-anchor flex mods
        let q_auto = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 0);
        let auto_groups = q_auto["query"]["stats"].as_array().expect("stats groups");
        assert!(
            auto_groups.iter().any(|g| g["type"] == "count"),
            "auto discovery should keep COUNT group for flex mods"
        );

        // User-edited custom filters (`custom_filters: Some(...)`) MUST use strict `AND` ONLY!
        let mut custom_filters = auto_filters.clone();
        for f in &mut custom_filters {
            if f.id == "type.ilvl" {
                f.enabled = true;
            }
        }
        // Also verify legacy `"misc.ilvl"` maps cleanly into `type_filters.filters.ilvl`
        let mut legacy_ilvl_filters = custom_filters.clone();
        if let Some(ilvl_f) = legacy_ilvl_filters.iter_mut().find(|f| f.id == "type.ilvl") {
            ilvl_f.id = "misc.ilvl".to_string();
        }
        let custom_opts = PriceQueryOptions {
            custom_filters: Some(custom_filters.clone()),
            ..Default::default()
        };
        let q_custom = build_trade_query(&r_hdr, &r_feat, &custom_filters, &custom_opts, 0);
        let custom_groups = q_custom["query"]["stats"].as_array().expect("custom stats");
        assert_eq!(custom_groups.len(), 1);
        assert_eq!(custom_groups[0]["type"], "and");
        assert!(
            !custom_groups.iter().any(|g| g["type"] == "count"),
            "custom_filters MUST NEVER emit COUNT OR-queries"
        );
        assert_eq!(
            custom_groups[0]["filters"].as_array().unwrap().len(),
            3,
            "all 3 enabled stat filters must be AND-ed together"
        );
        assert_eq!(
            q_custom["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(61)
        );
        assert!(q_custom["query"]["filters"].get("misc_filters").is_none());

        // Legacy `misc.ilvl` also routes to `type_filters.filters.ilvl`
        let q_legacy = build_trade_query(&r_hdr, &r_feat, &legacy_ilvl_filters, &custom_opts, 0);
        assert_eq!(
            q_legacy["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(61)
        );
        assert!(q_legacy["query"]["filters"].get("misc_filters").is_none());

        // `relax_single_min_value` relaxes `type.ilvl` with integer floor
        let ilvl_spec = PriceFilterSpec {
            id: "type.ilvl".to_string(),
            label: "Item Level".to_string(),
            item_value: 82.0,
            min_value: Some(80.0),
            enabled: true,
            is_anchor: false,
        };
        assert_eq!(relax_single_min_value(&ilvl_spec, 0.80), Some(64.0));

        // 2. Step-2 monotonicity when `enabled_anchors.is_empty()` and 3 stat flex mods
        //    (Step 1 is already `COUNT(min: 1)` of 3 flex mods -> Step 2 MUST fall through to
        //    category + `type.ilvl`, NEVER narrow to 1 mandatory mod!)
        assert!(auto_filters.iter().filter(|f| f.enabled && f.is_anchor).count() == 0);
        assert_eq!(auto_filters.iter().filter(|f| f.enabled).count(), 3);
        let (r_step2, r_note) = build_step2_filters(&auto_filters, &r_feat);
        assert!(r_note.contains("category + iLvl"), "r_note={r_note}");
        let r_s2_enabled: Vec<&PriceFilterSpec> = r_step2.iter().filter(|f| f.enabled).collect();
        assert_eq!(r_s2_enabled.len(), 1);
        assert_eq!(r_s2_enabled[0].id, "type.ilvl");
        assert_eq!(r_s2_enabled[0].min_value, Some(72.0));

        // 3. Magic / Normal `same_base` guard + `rarity: "nonunique"`
        let magic_boots = "\
Item Class: Boots
Rarity: Magic
Fleet Expert Silk Slippers of the Fox
--------
Energy Shield: 110
--------
Item Level: 80
--------
25% increased Movement Speed
+25% to Cold Resistance
";
        let mb_hdr = parse_item_header(magic_boots);
        let mb_feat = ItemFeatures::from_clipboard(magic_boots);
        let same_base_opts = PriceQueryOptions {
            same_base: true,
            ..Default::default()
        };
        let q_magic = build_trade_query(&mb_hdr, &mb_feat, &[], &same_base_opts, 0);
        assert!(
            q_magic["query"].get("type").is_none(),
            "Magic affixed name must NEVER be emitted as query.type: {q_magic}"
        );
        assert_eq!(
            q_magic["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("nonunique")
        );

        let sup_normal = "\
Item Class: Boots
Rarity: Normal
Superior Expert Silk Slippers
--------
Quality: +14% (augmented)
Energy Shield: 98 (augmented)
--------
Item Level: 82
";
        let sn_hdr = parse_item_header(sup_normal);
        let sn_feat = ItemFeatures::from_clipboard(sup_normal);
        let q_sup = build_trade_query(&sn_hdr, &sn_feat, &[], &same_base_opts, 0);
        assert_eq!(
            q_sup["query"]["type"],
            json!("Expert Silk Slippers"),
            "Normal item must strip leading Superior prefix for query.type"
        );
        assert_eq!(
            q_sup["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("nonunique")
        );

        let unid_rare = "Item Class: Boots\nRarity: Rare\nExpert Silk Slippers\n--------\nUnidentified\n";
        let ur_hdr = parse_item_header(unid_rare);
        let ur_feat = ItemFeatures::from_clipboard(unid_rare);
        let q_unid_rare = build_trade_query(&ur_hdr, &ur_feat, &[], &same_base_opts, 0);
        assert!(
            q_unid_rare["query"].get("type").is_none(),
            "Rare with empty hdr.base must not emit query.type"
        );

        // 4. `parse_trade_listing` treats `account.online: false` as offline (`is_online == false`)
        let now_ep = parse_iso8601_utc_epoch("2026-12-22T12:00:00Z").unwrap();
        let offline_bool_entry = json!({
            "listing": {
                "indexed": "2026-12-22T11:00:00Z",
                "price": { "amount": 25, "currency": "exalted", "type": "~b/o" },
                "account": { "name": "OfflineSeller#1", "online": false }
            },
            "item": {
                "baseType": "Ruby Ring",
                "ilvl": 80,
                "frameType": 2,
                "explicitMods": ["+70 to maximum Life"]
            }
        });
        let parsed_off = parse_trade_listing(
            &offline_bool_entry,
            "accessory.ring",
            &HashMap::new(),
            100.0,
            now_ep,
        )
        .expect("parse offline bool listing");
        assert!(
            !parsed_off.is_online,
            "account.online: false MUST evaluate to is_online == false"
        );
    }

    #[test]
    fn strip_local_suffix_and_lookup_handle_multibyte_utf8() {
        // Byte `len - 7` lands mid-character on `"Übungss"` (`Ü` = 2 bytes, total 8 bytes -> idx 1).
        assert_eq!(strip_local_suffix("Übungss"), None);
        assert_eq!(strip_local_suffix("Erhöhte Rüstung"), None);
        assert_eq!(strip_local_suffix("日本語テスト"), None);
        assert_eq!(
            strip_local_suffix("Erhöhte Rüstung (Local)"),
            Some("Erhöhte Rüstung")
        );
        assert_eq!(strip_local_suffix("日本語 (LOCAL)  "), Some("日本語"));

        let stats_json = json!({
            "result": [
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_de_local", "text": "#% Erhöhte Armour (Local)" },
                        { "id": "explicit.stat_de_plain", "text": "Übungss" }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_json(&stats_json).expect("utf8 stats parse");
        assert!(idx.lookup_mod_for_category("Erhöhte Rüstung", "armour.chest").is_none());
        assert_eq!(
            idx.lookup_mod_for_category("Übungss", "armour.chest")
                .map(|(id, _)| id),
            Some("explicit.stat_de_plain".to_string())
        );
        assert_eq!(
            idx.lookup_mod_for_category("30% Erhöhte Armour", "armour.chest")
                .map(|(id, _)| id),
            Some("explicit.stat_de_local".to_string())
        );
    }

    #[test]
    fn non_equipment_wildcard_guard_and_relic_rarity_handling() {
        let idx = TradeStatsIndex::builtin_fallback();
        let limiter = Mutex::new(TradeRateLimiter::default());
        let rates = HashMap::new();
        let ctx = TradeSearchContext {
            league: "Standard",
            rates_in_ex: &rates,
            divine_ex: 100.0,
            stats_idx: &idx,
            limiter: &limiter,
        };
        let opts = PriceQueryOptions::default();

        // Carved Skill Gem, Djinn Barya, Inscribed Ultimatum, Magic Sanctum Relic, offline Currency,
        // Waystone, Precursor Tablet, and unmapped non-equipment classes MUST be rejected before HTTP.
        let blocked_samples = [
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 19\nQuality: +20%\n",
            "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n--------\nArea Level: 80\n",
            "Item Class: Inscribed Ultimatum\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 80\n",
            "Item Class: Relics\nRarity: Magic\nBountiful Urn Relic of the Seal\n--------\nItem Level: 80\n",
            "Item Class: Stackable Currency\nRarity: Currency\nDivine Orb\n--------\nStack Size: 1/20\n",
            "Item Class: Waystones\nRarity: Rare\nBlighted Path\nWaystone (Tier 15)\n",
            "Item Class: Precursor Tablets\nRarity: Magic\nBreach Precursor Tablet of Bounty\n",
            "Item Class: Expedition Logbooks\nRarity: Rare\nRotting Record\nExpedition Logbook\n",
            "Item Class: Unknown Future Class\nRarity: Rare\nMystery Name\nMystery Base\n",
        ];

        for clip in blocked_samples {
            let hdr = parse_item_header(clip);
            let feat = ItemFeatures::from_clipboard(clip);
            assert!(
                validate_live_trade_target(&hdr, &feat).is_err(),
                "must reject non-equipment / unmapped item: {clip}"
            );
            let err = match fetch_live_comps(clip, &hdr, &feat, &opts, &ctx) {
                Ok(_) => panic!("fetch_live_comps must reject without HTTP: {clip}"),
                Err(e) => e,
            };
            assert!(
                err.contains("not supported"),
                "unexpected error for {clip}: {err}"
            );
        }

        // Defense-in-depth: direct `build_trade_query` on Skill Gem / Djinn Barya / Inscribed Ultimatum
        // pins exact `query.type` and omits bogus `rarity: "nonunique"`.
        for (clip, expected_type) in [
            (
                "Item Class: Skill Gems\nRarity: Gem\nSpark\n--------\nLevel: 19\n",
                "Spark",
            ),
            (
                "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n--------\nArea Level: 80\n",
                "Djinn Barya",
            ),
            (
                "Item Class: Inscribed Ultimatum\nRarity: Currency\nInscribed Ultimatum\n--------\nArea Level: 80\n",
                "Inscribed Ultimatum",
            ),
        ] {
            let hdr = parse_item_header(clip);
            let feat = ItemFeatures::from_clipboard(clip);
            let q = build_trade_query(&hdr, &feat, &[], &opts, 0);
            assert_eq!(q["query"]["type"], json!(expected_type));
            assert!(
                q["query"]["filters"]
                    .get("type_filters")
                    .and_then(|tf| tf.get("filters"))
                    .and_then(|f| f.get("rarity"))
                    .is_none(),
                "Gem/Currency must not emit rarity=nonunique: {q}"
            );
        }

        // Foil `Rarity: Relic` unique items are recognized alongside `Rarity: Unique`.
        let foil_unique = "\
Item Class: Belts
Rarity: Relic
Headhunter
Heavy Belt
--------
Item Level: 82
--------
+45 to Strength
";
        let fu_hdr = parse_item_header(foil_unique);
        let fu_feat = ItemFeatures::from_clipboard(foil_unique);
        assert!(validate_live_trade_target(&fu_hdr, &fu_feat).is_ok());
        assert!(
            build_default_filters(foil_unique, &fu_hdr, &fu_feat, &idx, &opts).is_empty(),
            "Relic rarity must behave as Unique (no auto rare filters)"
        );
        let q_relic = build_trade_query(&fu_hdr, &fu_feat, &[], &opts, 0);
        assert_eq!(q_relic["query"]["name"], json!("Headhunter"));
        assert_eq!(q_relic["query"]["type"], json!("Heavy Belt"));
        assert_eq!(
            q_relic["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("unique")
        );

        // Unique Sanctum Relic (`Item Class: Relics`, `Rarity: Unique`) uses exact name+type search.
        let unique_relic = "Item Class: Relics\nRarity: Unique\nThe Last Flame\nIncense Relic\n";
        let ur_hdr = parse_item_header(unique_relic);
        let ur_feat = ItemFeatures::from_clipboard(unique_relic);
        assert!(validate_live_trade_target(&ur_hdr, &ur_feat).is_ok());
        let q_ur = build_trade_query(&ur_hdr, &ur_feat, &[], &opts, 0);
        assert_eq!(q_ur["query"]["name"], json!("The Last Flame"));
        assert_eq!(q_ur["query"]["type"], json!("Incense Relic"));
        assert_eq!(
            q_ur["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("unique")
        );
    }
}
