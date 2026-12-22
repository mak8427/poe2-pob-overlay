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
const ECONOMY_UA: &str = "poe2-pob-overlay/0.5.0 (https://github.com/mak8427/poe2-pob-overlay)";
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueItemEntry {
    pub name: String,
    pub base_type: String,
    pub price_ex: f64,
    pub trend_7d_pct: Option<f64>,
    pub quantity: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EconomySnapshot {
    pub league: String,
    pub fetched_epoch: u64,
    pub divine_ex_rate: f64,
    pub chaos_ex_rate: f64,
    /// Currency API ID (e.g. `"exalted"`, `"divine"`, `"chaos"`, `"alch"`) -> value in Exalted Orbs.
    pub rates_in_ex: HashMap<String, f64>,
    /// Lowercase exchange item name -> entry.
    pub exchange_items: HashMap<String, ExchangeItemEntry>,
    /// Lowercase unique item name -> list of entries (disambiguated by `base_type` if multiple).
    pub uniques: HashMap<String, Vec<UniqueItemEntry>>,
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
            rates_in_ex,
            exchange_items: HashMap::new(),
            uniques: HashMap::new(),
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

        // 1. Unique gear / flasks / jewels -> poe2scout unique table
        if rarity_low == "unique" {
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
            "-L",
            "--proto",
            "=http,https",
            "--proto-redir",
            "=http,https",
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

    let rate_of = |key: &str| -> Option<f64> {
        core_rates
            .and_then(|m| m.get(key))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > 0.0)
    };

    // Derive primary_to_ex, divine_ex, and chaos_ex from core.primary + core.rates
    let primary_to_ex: f64 = match primary {
        "exalted" => {
            if let Some(div_per_ex) = rate_of("divine") {
                snap.divine_ex_rate = 1.0 / div_per_ex;
            }
            if let Some(chaos_per_ex) = rate_of("chaos") {
                snap.chaos_ex_rate = 1.0 / chaos_per_ex;
            }
            1.0
        }
        "divine" => {
            let div_ex = rate_of("exalted").unwrap_or(snap.divine_ex_rate);
            snap.divine_ex_rate = div_ex;
            if let Some(chaos_per_div) = rate_of("chaos") {
                snap.chaos_ex_rate = div_ex / chaos_per_div;
            }
            div_ex
        }
        "chaos" => {
            let ch_ex = rate_of("exalted").unwrap_or(snap.chaos_ex_rate);
            snap.chaos_ex_rate = ch_ex;
            if let Some(div_per_chaos) = rate_of("divine") {
                snap.divine_ex_rate = ch_ex / div_per_chaos;
            }
            ch_ex
        }
        _ => 1.0,
    };

    snap.rates_in_ex.insert("exalted".to_string(), 1.0);
    if snap.divine_ex_rate.is_finite() && snap.divine_ex_rate > 0.0 {
        snap.rates_in_ex
            .insert("divine".to_string(), snap.divine_ex_rate);
    }
    if snap.chaos_ex_rate.is_finite() && snap.chaos_ex_rate > 0.0 {
        snap.rates_in_ex
            .insert("chaos".to_string(), snap.chaos_ex_rate);
    }

    // Build id -> display name map from both `items` and `core.items`
    let mut id_to_name: HashMap<String, String> = HashMap::new();
    if let Some(core_items) = core
        .and_then(|c| c.get("items"))
        .and_then(Value::as_array)
    {
        for it in core_items {
            if let (Some(id), Some(name)) = (
                it.get("id").and_then(Value::as_str),
                it.get("name").and_then(Value::as_str),
            ) {
                id_to_name.insert(id.to_string(), name.to_string());
            }
        }
    }
    if let Some(items) = val.get("items").and_then(Value::as_array) {
        for it in items {
            if let (Some(id), Some(name)) = (
                it.get("id").and_then(Value::as_str),
                it.get("name").and_then(Value::as_str),
            ) {
                id_to_name.insert(id.to_string(), name.to_string());
            }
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
            let volume = line
                .get("volumePrimaryValue")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                * primary_to_ex;
            let trend_7d_pct = line
                .get("sparkline")
                .and_then(|s| s.get("totalChange"))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite());

            if category.eq_ignore_ascii_case("Currency") {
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

        let key = name.trim().to_lowercase();
        let entry = UniqueItemEntry {
            name: name.trim().to_string(),
            base_type,
            price_ex,
            trend_7d_pct,
            quantity,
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
        ..Default::default()
    };

    let mut total_loaded = 0usize;
    let mut extra_unique_pages: Vec<(&'static str, u64)> = Vec::new();

    // Parse Currency first so `divine_ex_rate` and `chaos_ex_rate` are established cleanly
    for (kind, res) in &results {
        if let FetchKind::Ninja("Currency") = kind
            && let Ok(val) = res
        {
            total_loaded += parse_poe_ninja_overview(val, "Currency", &mut snap);
        }
    }

    for (kind, res) in results {
        match (kind, res) {
            (FetchKind::Ninja("Currency"), _) => {}
            (FetchKind::Ninja(cat), Ok(val)) => {
                total_loaded += parse_poe_ninja_overview(&val, cat, &mut snap);
            }
            (FetchKind::ScoutUnique(cat), Ok(val)) => {
                let (added, pages) = parse_poe2scout_uniques(&val, &mut snap);
                total_loaded += added;
                if pages > 1 {
                    extra_unique_pages.push((cat, pages.min(4)));
                }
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
                total_loaded += added;
            }
        }
    }

    if total_loaded == 0 {
        if let Some(stale) = stale_fallback {
            return Ok(stale);
        }
        return Err(anyhow!(
            "Failed to fetch live economy data for league '{league}'"
        ));
    }

    save_cached_economy(&snap);
    Ok(snap)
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
}
