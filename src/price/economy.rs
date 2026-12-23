use crate::config::cache_dir;
use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ECONOMY_TTL_SECS: u64 = 15 * 60;
const ECONOMY_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mak8427/poe2-pob-overlay)"
);
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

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
];

const POE2SCOUT_UNIQUE_CATEGORIES: &[&str] = &["accessory", "armour", "weapon", "flask", "jewel"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeItemEntry {
    pub name: String,
    pub price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub volume: f64,
    pub category: String,
    /// Public poe.ninja CDN artwork URL (`https://assets.poe.ninja/poe2/items/…webp`), if known.
    #[serde(default)]
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueItemEntry {
    pub name: String,
    pub base_type: String,
    pub price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub quantity: u64,
    /// Public poe2scout / poecdn artwork URL (`https://web.poecdn.com/gen/image/…png`), if known.
    #[serde(default)]
    pub image_url: Option<String>,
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
    /// Lowercase unique item name -> list of entries (disambiguated by `base_type` if multiple).
    pub uniques: HashMap<String, Vec<UniqueItemEntry>>,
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
            uniques: HashMap::new(),
            currency_icons: HashMap::new(),
        }
    }
}

/// Result of a `<1 ms` local economy lookup.
#[derive(Debug, Clone)]
pub struct EconomyHit {
    pub source: &'static str,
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
        let id = id.trim().to_ascii_lowercase();
        self.currency_icons
            .get(&id)
            .and_then(|u| normalize_icon_url(u))
            .or_else(|| known_currency_icon_url(&id).map(str::to_string))
    }

    pub fn is_fresh(&self) -> bool {
        let now = now_epoch_secs();
        self.fetched_epoch > 0 && now.saturating_sub(self.fetched_epoch) < ECONOMY_TTL_SECS
    }

    /// `<1 ms` case-insensitive item lookup in the cached economy snapshot.
    pub fn lookup_item(
        &self,
        item_name: &str,
        base_name: &str,
        rarity: &str,
        item_class: &str,
    ) -> Option<EconomyHit> {
        let name_low = item_name.trim().to_lowercase();
        let base_low = base_name.trim().to_lowercase();
        let rarity_low = rarity.trim().to_lowercase();
        let class_low = item_class.trim().to_lowercase();

        // 1. Unique (and foil Relic) gear / flasks / jewels -> poe2scout unique table
        if rarity_low == "unique" || rarity_low == "relic" {
            if let Some(entries) = self.uniques.get(&name_low) {
                let picked = if !base_low.is_empty() {
                    entries
                        .iter()
                        .find(|e| e.base_type.eq_ignore_ascii_case(&base_low))
                        .or_else(|| entries.first())
                } else {
                    entries.first()
                };
                if let Some(u) = picked
                    && u.price_ex.is_finite()
                    && u.price_ex > 0.0
                {
                    return Some(EconomyHit {
                        source: "poe2scout",
                        unit_price_ex: u.price_ex,
                        total_price_ex: u.price_ex,
                        trend_7d_pct: u.trend_7d_pct,
                        volume_or_qty: u.quantity as f64,
                        stack_size: None,
                        is_unique: true,
                    });
                }
            }
            return None;
        }

        // Never price Rare/Magic gear via currency/exchange tables.
        let is_non_gear_class = class_low.contains("currency")
            || class_low.contains("gem")
            || class_low.contains("fragment")
            || class_low.contains("rune")
            || class_low.contains("soul core")
            || class_low.contains("socketable")
            || class_low.contains("essence")
            || class_low.contains("omen")
            || class_low.contains("idol")
            || class_low.contains("distilled")
            || class_low.contains("catalyst")
            || class_low.contains("splinter")
            || class_low.contains("tablet")
            || class_low.contains("breach")
            || class_low.contains("expedition")
            || class_low.contains("delirium")
            || class_low.contains("abyss")
            || class_low.contains("relic")
            || class_low.contains("misc map")
            || class_low.contains("liquid emotion");

        if (rarity_low == "rare" || rarity_low == "magic") && !is_non_gear_class {
            return None;
        }

        // 2. Direct lookup by item name or base name in exchange items
        let found = self.exchange_items.get(&name_low).or_else(|| {
            if !base_low.is_empty() {
                self.exchange_items.get(&base_low)
            } else {
                None
            }
        });

        if let Some(entry) = found
            && entry.price_ex.is_finite()
            && entry.price_ex > 0.0
        {
            return Some(EconomyHit {
                source: "poe.ninja",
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
        let name_low = item_name.trim().to_lowercase();
        let mut hit = if name_low.contains("uncut")
            && !name_low.contains("(level ")
            && let Some(gem_lvl) = parse_gem_level(raw_text)
        {
            let leveled = format!("{} (Level {gem_lvl})", item_name.trim());
            self.lookup_item(&leveled, base_name, rarity, item_class)
                .or_else(|| self.lookup_item(item_name, base_name, rarity, item_class))
        } else {
            self.lookup_item(item_name, base_name, rarity, item_class)
        }?;

        if let Some(qty) = parse_stack_size(raw_text)
            && qty > 1
        {
            hit.total_price_ex = hit.unit_price_ex * (qty as f64);
            hit.stack_size = Some(qty);
        }
        Some(hit)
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
pub(crate) fn normalize_icon_url(raw: &str) -> Option<String> {
    let u = raw.trim();
    (u.starts_with("https://") && u.len() <= 512 && !u.chars().any(char::is_whitespace))
        .then(|| u.to_string())
}

/// Locally known currency artwork URLs (`id -> url`) for the core trade currencies
/// (`divine`, `exalted`, `chaos`, `mirror`), read from the newest cached economy snapshot on disk
/// (no network I/O) and completed with the built-in [`KNOWN_CURRENCY_ICONS`] fallbacks.
pub fn cached_currency_icon_urls() -> HashMap<String, String> {
    let snap = load_cached_detected_league()
        .and_then(|league| load_cached_economy(&league))
        .map(|(s, _)| s)
        .or_else(|| newest_cached_economy(&cache_dir()));
    currency_icon_urls_from(snap.as_ref())
}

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

/// Newest `economy_*.json` snapshot in `dir` that still deserializes.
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
        serde_json::from_str::<EconomySnapshot>(&fs::read_to_string(p).ok()?).ok()
    })
}

/// Parses `Stack Size: 14/20` (or `Stack Size: 1,250/5,000`) from PoE 2 clipboard text.
pub fn parse_stack_size(raw_text: &str) -> Option<u64> {
    for raw in raw_text.lines() {
        let l = raw.trim();
        if let Some(rest) = l.strip_prefix("Stack Size:") {
            let num_part = rest.trim().split('/').next().unwrap_or("").trim();
            let digits: String = num_part.chars().filter(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    None
}

fn parse_gem_level(raw_text: &str) -> Option<u32> {
    for raw in raw_text.lines() {
        let l = raw.trim();
        if let Some(rest) = l
            .strip_prefix("Gem Level:")
            .or_else(|| l.strip_prefix("Level:"))
        {
            let digits: String = rest
                .trim()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(lvl) = digits.parse::<u32>()
                && (1..=30).contains(&lvl)
            {
                return Some(lvl);
            }
        }
    }
    None
}

pub fn sanitize_league_filename(league: &str) -> String {
    let mut out = String::with_capacity(league.len());
    for ch in league.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == ' ' || ch == '-' || ch == '_') && !out.ends_with('_') {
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

pub(crate) fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn atomic_write_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("cache.json"),
        std::process::id(),
        seq
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, content)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

pub fn economy_cache_path(league: &str) -> PathBuf {
    cache_dir().join(format!("economy_{}.json", sanitize_league_filename(league)))
}

/// Loads a cached economy snapshot from disk (returning `(snapshot, is_fresh)`).
pub fn load_cached_economy(league: &str) -> Option<(EconomySnapshot, bool)> {
    let path = economy_cache_path(league);
    let raw = fs::read_to_string(&path).ok()?;
    let snap = serde_json::from_str::<EconomySnapshot>(&raw).ok()?;
    let fresh_by_mtime = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|mt| SystemTime::now().duration_since(mt).ok())
        .is_some_and(|age| age < Duration::from_secs(ECONOMY_TTL_SECS));
    let is_fresh = snap.is_fresh() && fresh_by_mtime;
    Some((snap, is_fresh))
}

fn save_cached_economy(snap: &EconomySnapshot) {
    let path = economy_cache_path(&snap.league);
    if let Ok(json) = serde_json::to_string(snap) {
        let _ = atomic_write_file(&path, &json);
    }
}

fn curl_get_json(url: &str) -> Result<Value> {
    let out = Command::new("curl")
        .args([
            "-sS",
            "-g",
            "-L",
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
        .output()
        .context("failed to spawn curl for economy API")?;

    if !out.status.success() {
        return Err(anyhow!(
            "curl error for {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code_str) = text
        .rsplit_once('\n')
        .ok_or_else(|| anyhow!("unexpected curl output for {url}"))?;
    let code: u16 = code_str.trim().parse().unwrap_or(0);
    if code != 200 {
        return Err(anyhow!("HTTP {code} for {url}"));
    }
    serde_json::from_str::<Value>(body).with_context(|| format!("invalid JSON from {url}"))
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
pub fn detect_current_league() -> Result<String> {
    let league_cache = cache_dir().join("economy_current_league.txt");
    if let Ok(meta) = fs::metadata(&league_cache)
        && let Ok(mt) = meta.modified()
        && let Ok(age) = SystemTime::now().duration_since(mt)
        && age < Duration::from_secs(ECONOMY_TTL_SECS)
        && let Some(saved) = load_cached_detected_league()
    {
        return Ok(saved);
    }

    let val = curl_get_json("https://api.poe2scout.com/poe2/Leagues")?;
    let picked = pick_current_league_from_json(&val)
        .ok_or_else(|| anyhow!("no leagues returned by poe2scout"))?;
    let _ = atomic_write_file(&league_cache, &picked);
    Ok(picked)
}

pub(crate) fn pick_current_league_from_json(val: &Value) -> Option<String> {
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
pub(crate) fn parse_poe_ninja_overview(
    val: &Value,
    category: &str,
    snap: &mut EconomySnapshot,
) -> usize {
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
                let ch_ex = div_ex
                    .and_then(|d| rate_of("chaos").and_then(|c| safe_div(d, c)));
                (div_ex, ch_ex, div_ex.unwrap_or(100.0))
            }
            "chaos" => {
                let ch_ex = rate_of("exalted")
                    .or_else(|| valid_pos(snap.chaos_ex_rate).then_some(snap.chaos_ex_rate));
                let div_ex = ch_ex
                    .and_then(|c| rate_of("divine").and_then(|d| safe_div(c, d)));
                (div_ex, ch_ex, ch_ex.unwrap_or(3.0))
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

    // Build id -> display name (and id -> CDN artwork) maps from both `items` and `core.items`
    let mut id_to_name: HashMap<String, String> = HashMap::new();
    let mut id_to_image: HashMap<String, String> = HashMap::new();
    let core_items = core
        .and_then(|c| c.get("items"))
        .and_then(Value::as_array);
    let items = val.get("items").and_then(Value::as_array);
    for it in core_items.into_iter().chain(items).flatten() {
        let Some(id) = it.get("id").and_then(Value::as_str) else {
            continue;
        };
        if let Some(name) = it.get("name").and_then(Value::as_str) {
            id_to_name.insert(id.to_string(), name.to_string());
        }
        if let Some(img) = it
            .get("image")
            .and_then(Value::as_str)
            .and_then(normalize_icon_url)
        {
            id_to_image.insert(id.to_string(), img);
        }
    }
    for (id, img) in &id_to_image {
        let core_id = KNOWN_CURRENCY_ICONS.iter().any(|(k, _)| k == id);
        if is_currency_cat || core_id {
            snap.currency_icons.insert(id.clone(), img.clone());
        }
    }

    // Ensure core currencies themselves are present in `exchange_items`
    for (core_id, ex_val) in [
        ("exalted", 1.0),
        ("divine", snap.divine_ex_rate),
        ("chaos", snap.chaos_ex_rate),
    ] {
        if let Some(name) = id_to_name.get(core_id)
            && ex_val.is_finite()
            && ex_val > 0.0
        {
            snap.exchange_items
                .entry(name.to_lowercase())
                .or_insert_with(|| ExchangeItemEntry {
                    name: name.clone(),
                    price_ex: ex_val,
                    trend_7d_pct: None,
                    volume: 1000.0,
                    category: "Currency".to_string(),
                    image_url: id_to_image.get(core_id).cloned(),
                });
        }
    }

    let mut count = 0usize;
    if let Some(lines) = val.get("lines").and_then(Value::as_array) {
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

            if let Some(name) = id_to_name.get(id) {
                snap.exchange_items.insert(
                    name.to_lowercase(),
                    ExchangeItemEntry {
                        name: name.clone(),
                        price_ex,
                        trend_7d_pct,
                        volume,
                        category: category.to_string(),
                        image_url: id_to_image.get(id).cloned(),
                    },
                );
                count += 1;
            }
        }
    }
    count
}

/// Parses a `poe2scout` `/Uniques/ByCategory` response page into `snap.uniques`.
pub(crate) fn parse_poe2scout_uniques(val: &Value, snap: &mut EconomySnapshot) -> (usize, u64) {
    let pages = val.get("Pages").and_then(Value::as_u64).unwrap_or(1);
    let mut added = 0usize;
    let Some(items) = val.get("Items").and_then(Value::as_array) else {
        return (0, pages);
    };

    for item in items {
        let Some(name) = item.get("Name").and_then(Value::as_str) else {
            continue;
        };
        if name.trim().is_empty() {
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
        let image_url = item
            .get("IconUrl")
            .and_then(Value::as_str)
            .and_then(normalize_icon_url);

        let key = name.trim().to_lowercase();
        let entry = UniqueItemEntry {
            name: name.trim().to_string(),
            base_type,
            price_ex,
            trend_7d_pct,
            quantity,
            image_url,
        };
        let bucket = snap.uniques.entry(key).or_default();
        if let Some(existing) = bucket
            .iter_mut()
            .find(|e| e.base_type.eq_ignore_ascii_case(&entry.base_type))
        {
            *existing = entry;
        } else {
            bucket.push(entry);
        }
        added += 1;
    }
    (added, pages)
}

fn compute_price_log_trend(logs: Option<&Value>) -> Option<f64> {
    let arr = logs?.as_array()?;
    let prices: Vec<f64> = arr
        .iter()
        .filter_map(|e| e.get("Price").and_then(Value::as_f64))
        .filter(|p| p.is_finite() && *p > 0.0)
        .collect();
    if prices.len() < 2 {
        return None;
    }
    // PriceLogs from poe2scout are newest-first
    let newest = prices[0];
    let oldest = *prices.last()?;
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

/// Fetches a fresh economy snapshot for `league` from `poe.ninja` + `poe2scout` (using small
/// parallel worker threads) and persists it atomically to disk.
/// Falls back to stale disk cache if all live fetches fail.
pub fn fetch_or_load_economy(league: &str, force_refresh: bool) -> Result<EconomySnapshot> {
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

    // Fetch across up to 6 scoped threads for ~1s wall-clock latency
    let chunk_size = tasks.len().div_ceil(6).max(1);
    let results: Vec<(FetchKind, Result<Value>)> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in tasks.chunks(chunk_size) {
            handles.push(scope.spawn(move || {
                chunk
                    .iter()
                    .map(|(kind, url)| (*kind, curl_get_json(url)))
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
        uniques: HashMap::new(),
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
        if let FetchKind::Ninja("Currency") = kind
            && let Ok(val) = res
        {
            let added = parse_poe_ninja_overview(val, "Currency", &mut snap);
            ninja_loaded += added;
            if added > 0 || (snap.divine_ex_rate.is_finite() && snap.divine_ex_rate > 0.0) {
                currency_loaded = true;
                refreshed_ninja_cats.insert("Currency");
            }
        }
    }

    for (kind, res) in results {
        match (kind, res) {
            (FetchKind::Ninja("Currency"), _) => {}
            (FetchKind::Ninja(cat), Ok(val)) => {
                let added = parse_poe_ninja_overview(&val, cat, &mut snap);
                ninja_loaded += added;
                if added > 0 {
                    refreshed_ninja_cats.insert(cat);
                }
            }
            (FetchKind::ScoutUnique(cat), Ok(val)) => {
                let (added, pages) = parse_poe2scout_uniques(&val, &mut snap);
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

    // Fetch overflow pages (e.g. if armour uniques exceed 250)
    for (cat, max_page) in extra_unique_pages {
        for page in 2..=max_page {
            let url = format!(
                "https://api.poe2scout.com/poe2/Leagues/{enc_league}/Uniques/ByCategory?category={cat}&perPage=250&page={page}"
            );
            if let Ok(val) = curl_get_json(&url) {
                let (added, _) = parse_poe2scout_uniques(&val, &mut snap);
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
        return Err(anyhow!(
            "Failed to fetch live economy data for league '{league}'"
        ));
    }

    // Merge partial upstream outages with stale_fallback per data source so a poe.ninja
    // or poe2scout hiccup never wipes the healthy cached table, and finalize rate liveness.
    finalize_snapshot_rates_and_merge(
        &mut snap,
        stale_fallback.as_ref(),
        currency_loaded,
        ninja_loaded,
        &refreshed_ninja_cats,
        scout_loaded,
        scout_failures,
    );

    save_cached_economy(&snap);
    Ok(snap)
}

fn finalize_snapshot_rates_and_merge(
    snap: &mut EconomySnapshot,
    stale_fallback: Option<&EconomySnapshot>,
    currency_loaded: bool,
    ninja_loaded: usize,
    refreshed_ninja_cats: &std::collections::HashSet<&'static str>,
    scout_loaded: usize,
    scout_failures: usize,
) {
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
    // 1. Preserve currency rates if poe.ninja Currency endpoint failed (only if stale had live rates)
    if !currency_loaded && stale.currency_rates_live {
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
        for (k, &v) in &stale.rates_in_ex {
            if v.is_finite() && v > 0.0 {
                snap.rates_in_ex.entry(k.clone()).or_insert(v);
            }
        }
    }

    // 2. Preserve exchange items for any poe.ninja category that failed (or all if poe.ninja was down)
    if ninja_loaded == 0 {
        snap.exchange_items = stale.exchange_items.clone();
        snap.currency_icons = stale.currency_icons.clone();
    } else {
        for (k, entry) in &stale.exchange_items {
            if !refreshed_ninja_cats
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&entry.category))
            {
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
        for (k, entries) in &stale.uniques {
            snap.uniques
                .entry(k.clone())
                .or_insert_with(|| entries.clone());
        }
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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
        assert_eq!(hit.source, "poe2scout");
        assert!((hit.unit_price_ex - 12000.0).abs() < 1e-6);
        assert_eq!(hit.trend_7d_pct, Some(20.0));

        // Rare belt should NOT hit currency or unique economy tables
        assert!(snap.lookup_item("Storm Coil", "Heavy Belt", "Rare", "Belts").is_none());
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

        let mirror = snap.exchange_items.get("mirror of kalandra").expect("mirror");
        assert_eq!(
            mirror.image_url.as_deref(),
            Some("https://assets.poe.ninja/poe2/items/stackablecurrency/currencyduplicate.webp")
        );
        // Non-HTTPS images are dropped, never stored.
        assert!(snap.exchange_items["orb of alchemy"].image_url.is_none());
        assert!(!snap.currency_icons.contains_key("alch"));
        // Snapshot image wins over the built-in fallback; blank image falls back.
        assert_eq!(
            snap.currency_icon_url("Divine").as_deref(),
            Some("https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues-new.webp")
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
        assert_eq!(
            snap.uniques["ingenuity"][0].image_url.as_deref(),
            Some("https://web.poecdn.com/gen/image/WzI1LDE0/abc123/Ingenuity.png")
        );
        assert!(snap.uniques["bones of ullr"][0].image_url.is_none());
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
        assert!(snap.currency_rates_live, "legacy snapshots default currency_rates_live=true");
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
        assert_eq!(back.currency_icons["divine"], "https://assets.poe.ninja/x.webp");
    }

    #[test]
    fn newest_cached_economy_picks_latest_valid_file() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("poe2-econ-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        assert!(newest_cached_economy(&dir).is_none());
        let mut snap = EconomySnapshot {
            league: "Test".into(),
            ..Default::default()
        };
        snap.currency_icons
            .insert("exalted".into(), "https://assets.poe.ninja/ex.webp".into());
        fs::write(dir.join("economy_test.json"), serde_json::to_string(&snap).expect("ser"))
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
        assert_eq!(hit.source, "poe2scout");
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
}
