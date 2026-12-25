//! Two-tier zero-friction PoE 2 1.0 player currency wallet.
//!
//! Tier 1 — Alva Liquid Budget (default for Trade League): budget cap in Exalted Orbs
//! with instant presets (`50 Ex`, `1 Div`, `3 Div`, `10 Div`, `50 Div`, `Uncapped`) or
//! auto-seeded to 25% of character wealth.
//!
//! Tier 2 — Zero-Toggle Passive `Ctrl+C` Stack Capture + Mid-Craft Ledger: silently records
//! Currency, Omen, Essence, Abyssal Bone, and Liquid/Distilled Emotion stack sizes on `Ctrl+C`
//! using idempotent SET semantics (re-hovering Currency Tab never double-counts!), persisted
//! atomically with `0600` permissions to `~/.cache/poe2-pob-overlay/wallet_<league>.json`.
//!
//! Zero Public Stash Trade2 scraping — includes `WalletSyncProvider` ready for future
//! official GGG PoE 2 `account:stashes` OAuth.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::price::economy::{parse_stack_size, sanitize_league_filename};

const MAX_WALLET_FILE_BYTES: u64 = 16 * 1024 * 1024;
static WALLET_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Budget constraint mode for craft recommendations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BudgetMode {
    #[default]
    TradeLiquid, // Alva Liquid Budget (presets: 50 Ex, 1 Div, 3 Div, 10 Div, 50 Div, Uncapped)
    SsfOwnedOnly, // Strict SSF — only actions whose orbs/omens are owned in stock!
}

/// Valuation policy for orbs/omens the player already owns in stock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WalletValuationMode {
    #[default]
    OpportunityCost, // Trade default: owned orbs priced at market value, consumed first
    OwnedFree,       // Sunk cost: owned orbs treated as 0 Ex
}

/// Per-league crafting wallet state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WalletState {
    pub league: String,
    pub mode: BudgetMode,
    pub valuation: WalletValuationMode,
    /// `None` = Uncapped; default `Some(300.0)` (or seeded from 25% of character wealth).
    pub budget_ex: Option<f64>,
    /// Canonical lowercase currency/omen/essence/bone/emotion names -> stack size.
    pub owned: HashMap<String, u32>,
    pub updated_epoch: u64,
}

impl Default for WalletState {
    fn default() -> Self {
        Self {
            league: "Standard".to_string(),
            mode: BudgetMode::TradeLiquid,
            valuation: WalletValuationMode::OpportunityCost,
            budget_ex: Some(300.0),
            owned: HashMap::new(),
            updated_epoch: 0,
        }
    }
}

/// Extension point ready for future official GGG PoE 2 `account:stashes` OAuth sync
/// (zero runtime overhead while unconfigured).
pub trait WalletSyncProvider: Send + Sync {
    fn provider_name(&self) -> &'static str;
    fn is_configured(&self) -> bool;
    fn sync_into(&self, wallet: &mut WalletState) -> Result<usize>;
}

impl WalletState {
    pub fn new(league: impl Into<String>) -> Self {
        Self {
            league: league.into(),
            ..Default::default()
        }
    }

    /// Seeds liquid budget from 25% of character effective wealth (minimum 50 Ex).
    pub fn seed_budget_from_wealth(&mut self, effective_wealth_ex: f64) {
        if effective_wealth_ex.is_finite() && effective_wealth_ex > 0.0 {
            let seeded = (effective_wealth_ex * 0.25).max(50.0).round();
            self.budget_ex = Some(seeded);
            self.updated_epoch = now_epoch_secs();
        }
    }

    /// Standard Alva Liquid Budget quick presets for the HUD.
    pub fn budget_presets(divine_ex_rate: f64) -> Vec<(&'static str, Option<f64>)> {
        let div = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
            divine_ex_rate
        } else {
            100.0
        };
        vec![
            ("50 Ex", Some(50.0)),
            ("1 Div", Some(div.round())),
            ("3 Div", Some((3.0 * div).round())),
            ("10 Div", Some((10.0 * div).round())),
            ("50 Div", Some((50.0 * div).round())),
            ("Uncapped", None),
        ]
    }

    /// Returns the player's recorded stack size for `name` (case-insensitive).
    pub fn owned_qty(&self, name: &str) -> u32 {
        let canon = canonicalize_currency_name(name);
        self.owned.get(&canon).copied().unwrap_or(0)
    }

    /// Passive zero-toggle `Ctrl+C` stack capture for PoE 2 crafting currencies.
    ///
    /// Recognizes `Stackable Currency`, `Omen`, `Essence`, `Abyssal Bone`, `Liquid Emotion`,
    /// and `Distilled` clipboard blocks, parsing `Stack Size: X/Y` (including comma-separated
    /// thousands like `1,250/5,000`) and treating single unstacked omens/essences/bones as `1`.
    ///
    /// Uses **idempotent SET semantics** (`owned[canon] = stack_size`) so re-hovering your
    /// Currency Tab never double-counts. Returns `Some((display_name, stack_size))` only
    /// when the recorded stock actually changed.
    pub fn capture_from_clipboard(&mut self, raw_text: &str) -> Option<(String, u32)> {
        let (display_name, qty) = parse_wallet_clipboard_item(raw_text)?;
        let canon = canonicalize_currency_name(&display_name);
        if canon.is_empty() || canon == "gold" {
            return None;
        }
        if self.owned.get(&canon).copied() == Some(qty) {
            return None;
        }
        self.owned.insert(canon, qty);
        self.updated_epoch = now_epoch_secs();
        Some((display_name, qty))
    }

    /// Manual delta adjustment or mid-craft `−1 Used` ledger deduction.
    /// Clamps at `0` (removing empty stacks) and returns the new stack count.
    pub fn add_to_stack(&mut self, name: &str, delta: i32) -> u32 {
        let canon = canonicalize_currency_name(name);
        if canon.is_empty() {
            return 0;
        }
        let cur = self.owned.get(&canon).copied().unwrap_or(0);
        let next = (cur as i64 + delta as i64).clamp(0, u32::MAX as i64) as u32;
        if next == 0 {
            self.owned.remove(&canon);
        } else {
            self.owned.insert(canon, next);
        }
        if next != cur {
            self.updated_epoch = now_epoch_secs();
        }
        next
    }

    /// Checks whether the wallet owns all `(display_name, count)` materials.
    /// Returns `(owned_all, missing_labels)`.
    pub fn check_materials(&self, materials: &[(String, u32)]) -> (bool, Vec<String>) {
        // Aggregate duplicate materials first (e.g. if an action ever uses 2 of the same orb).
        let mut needed: HashMap<String, (String, u32)> = HashMap::new();
        for (display, qty) in materials {
            if *qty == 0 {
                continue;
            }
            let canon = canonicalize_currency_name(display);
            let entry = needed
                .entry(canon)
                .or_insert_with(|| (display.clone(), 0));
            entry.1 = entry.1.saturating_add(*qty);
        }

        let mut missing = Vec::new();
        for (canon, (display, req)) in needed {
            let have = self.owned.get(&canon).copied().unwrap_or(0);
            if have < req {
                let short = req - have;
                if short > 1 {
                    missing.push(format!("{short}x {display}"));
                } else {
                    missing.push(display);
                }
            }
        }
        missing.sort();
        (missing.is_empty(), missing)
    }

    /// Computes effective Exalt cost for a list of `(display_name, qty, unit_price_ex)`:
    /// - `OpportunityCost`: full market price of every orb/omen.
    /// - `OwnedFree`: owned units cost `0 Ex`; only unowned shortfall pays market price.
    pub fn effective_cost_ex(&self, materials: &[(String, u32, f64)]) -> f64 {
        let mut used_from_stock: HashMap<String, u32> = HashMap::new();
        let mut total = 0.0f64;

        for (display, qty, unit_ex) in materials {
            if *qty == 0 || !unit_ex.is_finite() || *unit_ex <= 0.0 {
                continue;
            }
            match self.valuation {
                WalletValuationMode::OpportunityCost => {
                    total += (*qty as f64) * (*unit_ex);
                }
                WalletValuationMode::OwnedFree => {
                    let canon = canonicalize_currency_name(display);
                    let stock = self.owned.get(&canon).copied().unwrap_or(0);
                    let already_allocated = used_from_stock.get(&canon).copied().unwrap_or(0);
                    let avail = stock.saturating_sub(already_allocated);
                    let free_units = avail.min(*qty);
                    let paid_units = qty.saturating_sub(free_units);
                    *used_from_stock.entry(canon).or_insert(0) += free_units;
                    total += (paid_units as f64) * (*unit_ex);
                }
            }
        }
        total
    }

    /// Returns `true` if the action is permitted under the active `BudgetMode` and `budget_ex`.
    pub fn permits_action(&self, owned_all: bool, effective_cost_ex: f64) -> bool {
        match self.mode {
            BudgetMode::SsfOwnedOnly => owned_all,
            BudgetMode::TradeLiquid => match self.budget_ex {
                None => true,
                Some(cap) if cap.is_finite() => effective_cost_ex <= cap + 1e-6,
                Some(_) => true,
            },
        }
    }

    /// Disk persistence path: `~/.cache/poe2-pob-overlay/wallet_<sanitized_league>.json`.
    pub fn path_for_league(league: &str) -> PathBuf {
        crate::config::cache_dir().join(format!(
            "wallet_{}.json",
            sanitize_league_filename(league)
        ))
    }

    /// Atomically persists the wallet to disk (tmp + `0600` fd perms + rename; `0700` dir on Unix).
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)
                    .with_context(|| format!("failed to create wallet dir {}", parent.display()))?;
            }
            #[cfg(not(unix))]
            {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create wallet dir {}", parent.display()))?;
            }
        }
        let body = serde_json::to_string_pretty(self).context("failed to serialize wallet JSON")?;
        let seq = WALLET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("wallet.json"),
            std::process::id(),
            seq
        );
        let tmp_path = path.with_file_name(tmp_name);

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp_path)
            .with_context(|| format!("failed to create tmp wallet {}", tmp_path.display()))?;

        // Enforce 0600 explicitly on the open fd regardless of process umask (avoids path TOCTOU).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) = file.set_permissions(fs::Permissions::from_mode(0o600)) {
                drop(file);
                let _ = fs::remove_file(&tmp_path);
                return Err(err).context("failed setting 0600 permissions on wallet tmp file");
            }
        }

        if let Err(err) = file
            .write_all(body.as_bytes())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(err).context("failed writing wallet tmp file");
        }
        drop(file);

        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).context("failed renaming wallet tmp file");
        }
        Ok(())
    }

    /// Saves to `~/.cache/poe2-pob-overlay/wallet_<sanitized_league>.json`.
    pub fn save(&self) -> Result<PathBuf> {
        let path = Self::path_for_league(&self.league);
        self.save_to_path(&path)?;
        Ok(path)
    }

    /// Loads a wallet from `path`, returning `None` if missing, oversized, invalid UTF-8,
    /// or invalid JSON. Distinguishes `NotFound` from corruption: corrupt/oversized/non-UTF-8
    /// files are logged and moved to `<path>.corrupt.<epoch>.bak` so subsequent saves never
    /// silently destroy them.
    pub fn load_from_path(path: &Path) -> Option<Self> {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => {
                eprintln!("Warning: failed reading wallet {}: {e}", path.display());
                return None;
            }
        };
        let meta_len = file.metadata().ok().map(|m| m.len());
        if meta_len.is_some_and(|len| len > MAX_WALLET_FILE_BYTES) {
            backup_corrupt_wallet_file(path, "file exceeds 16 MiB size cap");
            return None;
        }
        let cap = meta_len
            .map(|len| (len as usize).min(MAX_WALLET_FILE_BYTES as usize).saturating_add(1))
            .unwrap_or(0);
        let mut raw_bytes = Vec::with_capacity(cap);
        if let Err(e) = file
            .take(MAX_WALLET_FILE_BYTES.saturating_add(1))
            .read_to_end(&mut raw_bytes)
        {
            eprintln!("Warning: failed reading wallet {}: {e}", path.display());
            return None;
        }
        if (raw_bytes.len() as u64) > MAX_WALLET_FILE_BYTES {
            backup_corrupt_wallet_file(path, "file exceeds 16 MiB size cap");
            return None;
        }
        let raw = match String::from_utf8(raw_bytes) {
            Ok(s) => s,
            Err(e) => {
                backup_corrupt_wallet_file(path, &format!("invalid UTF-8: {e}"));
                return None;
            }
        };
        let mut parsed: Self = match serde_json::from_str(&raw) {
            Ok(w) => w,
            Err(e) => {
                backup_corrupt_wallet_file(path, &format!("invalid JSON: {e}"));
                return None;
            }
        };
        parsed.budget_ex = parsed.budget_ex.filter(|b| b.is_finite() && *b >= 0.0);
        // Normalize keys on load in case a user hand-edited the JSON.
        let mut normalized = HashMap::with_capacity(parsed.owned.len());
        for (k, v) in parsed.owned.drain() {
            if v > 0 {
                let canon = canonicalize_currency_name(&k);
                if !canon.is_empty() {
                    normalized.insert(canon, v);
                }
            }
        }
        parsed.owned = normalized;
        Some(parsed)
    }

    /// Loads a wallet from `path`, forcing `loaded.league` to match `league`.
    pub(crate) fn load_from_path_for_league(path: &Path, league: &str) -> Option<Self> {
        let mut loaded = Self::load_from_path(path)?;
        loaded.league = league.to_string();
        Some(loaded)
    }

    /// Loads the persisted wallet for `league`, or initializes a fresh default wallet,
    /// forcing `league` to match the requested league so future saves target the right file.
    pub fn load_or_default(league: &str) -> Self {
        let path = Self::path_for_league(league);
        Self::load_from_path_for_league(&path, league).unwrap_or_else(|| Self::new(league))
    }
}

/// Canonicalizes a currency/omen/essence/bone/emotion name into lowercase lookup form
/// matching `EconomySnapshot::exchange_items`.
pub fn canonicalize_currency_name(name: &str) -> String {
    let trimmed = name.trim();
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_space = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            prev_space = false;
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Parses a PoE 2 clipboard block if and only if it represents a crafting currency,
/// Omen, Essence, Abyssal Bone, Socketable Rune/Soul Core/Augment, Liquid/Distilled Emotion,
/// Catalyst, Bloodmark/Bloodvial, Verisium Alloy, or Forgemark.
fn parse_wallet_clipboard_item(raw_text: &str) -> Option<(String, u32)> {
    let normalized = raw_text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let header = normalized.split("--------").next()?.trim();
    if header.is_empty() {
        return None;
    }

    let mut item_class = "";
    let mut rarity = "";
    let mut title_lines: Vec<&str> = Vec::new();

    for raw_line in header.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('{') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Item Class:") {
            item_class = rest.trim();
        } else if let Some(rest) = line.strip_prefix("Rarity:") {
            rarity = rest.trim();
        } else {
            title_lines.push(line);
        }
    }

    let display_name = title_lines.first()?.trim();
    if display_name.is_empty() {
        return None;
    }

    // Strictly require `Rarity: Currency` — rejects Relic, Gem, Quest, Divination Card,
    // Normal, Magic, Rare, Unique, and missing-rarity clipboard blocks unconditionally.
    let is_currency_rarity = rarity.eq_ignore_ascii_case("currency");
    if !is_currency_rarity {
        return None;
    }

    let class_low = item_class.to_ascii_lowercase();
    let name_low = display_name.to_ascii_lowercase();

    // Explicitly reject non-crafting Stackable Currency & map/trial/vendor currencies.
    let is_non_crafting = name_low.contains("splinter")
        || name_low.contains("artifact")
        || name_low.contains("shard")
        || name_low.contains("scroll of wisdom")
        || name_low.contains("exotic coinage")
        || name_low == "gold"
        || name_low.split_whitespace().any(|w| w == "gold")
        || name_low.contains("waystone")
        || name_low.contains("tablet")
        || name_low.contains("coin")
        || class_low.contains("waystone")
        || class_low.contains("tablet")
        || class_low.contains("coin");
    if is_non_crafting {
        return None;
    }

    let class_matches = class_low.contains("stackable currency")
        || class_low.contains("omen")
        || class_low.contains("essence")
        || class_low.contains("abyssal bone")
        || class_low.contains("liquid emotion")
        || class_low.contains("distilled")
        || class_low.contains("delirium")
        || class_low.contains("catalyst")
        || class_low.contains("socketable")
        || class_low.contains("rune")
        || class_low.contains("soul core")
        || class_low.contains("augment")
        || class_low.contains("bloodmark")
        || class_low.contains("bloodvial")
        || class_low.contains("verisium")
        || class_low.contains("alloy")
        || class_low.contains("forgemark");

    let name_matches = name_low.starts_with("omen of ")
        || name_low.contains("essence of ")
        || name_low.ends_with(" jawbone")
        || name_low.ends_with(" collarbone")
        || name_low.ends_with(" rib")
        || name_low.contains("cranium")
        || name_low.contains("vertebrae")
        || name_low.contains("liquid ")
        || name_low.starts_with("distilled ")
        || name_low.contains(" orb")
        || name_low.starts_with("orb of ")
        || name_low.split_whitespace().any(|w| w == "rune")
        || name_low.contains("soul core");

    if !class_matches && !name_matches {
        return None;
    }

    let qty = parse_stack_size(&normalized)
        .map(|v| v.min(u32::MAX as u64) as u32)
        .unwrap_or(1);

    Some((display_name.to_string(), qty.max(1)))
}

fn backup_corrupt_wallet_file(path: &Path, reason: &str) {
    let epoch = now_epoch_secs();
    let mut bak_os = path.as_os_str().to_os_string();
    bak_os.push(format!(".corrupt.{epoch}.bak"));
    let bak_path = PathBuf::from(bak_os);
    eprintln!(
        "Warning: corrupt wallet at {} ({reason}); backing up to {}",
        path.display(),
        bak_path.display()
    );
    if let Err(rename_err) = fs::rename(path, &bak_path) {
        eprintln!(
            "Warning: failed backing up corrupt wallet {} -> {}: {rename_err}",
            path.display(),
            bak_path.display()
        );
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_capture_parses_commas_single_omens_and_is_idempotent() {
        let mut wallet = WalletState::new("Conquerors of Wraeclast");

        // 1. Comma-formatted Currency Tab stack
        let exalt_clip = "Item Class: Stackable Currency\nRarity: Currency\nExalted Orb\n--------\nStack Size: 1,250/5,000\n--------\nAugments a Rare item with a new random modifier\n";
        let cap1 = wallet.capture_from_clipboard(exalt_clip);
        assert_eq!(cap1, Some(("Exalted Orb".to_string(), 1250)));
        assert_eq!(wallet.owned_qty("exalted orb"), 1250);

        // Re-hovering the exact same stack MUST NOT double-count and returns None (unchanged)
        assert_eq!(wallet.capture_from_clipboard(exalt_clip), None);
        assert_eq!(wallet.owned_qty("Exalted Orb"), 1250);

        // Updated stack overwrites (SET semantics)
        let exalt_clip2 = exalt_clip.replace("1,250/5,000", "1,248/5,000");
        assert_eq!(
            wallet.capture_from_clipboard(&exalt_clip2),
            Some(("Exalted Orb".to_string(), 1248))
        );
        assert_eq!(wallet.owned_qty("exalted orb"), 1248);

        // 2. Single unstacked Omen (no Stack Size line -> 1)
        let omen_clip = "Item Class: Omen\nRarity: Currency\nOmen of Sinistral Exaltation\n--------\nWhile this item is active in your Inventory, your next Exalted Orb will add only Prefix modifiers\n";
        assert_eq!(
            wallet.capture_from_clipboard(omen_clip),
            Some(("Omen of Sinistral Exaltation".to_string(), 1))
        );
        assert_eq!(wallet.owned_qty("omen of sinistral exaltation"), 1);

        // 3. Single unstacked Abyssal Bone & stacked Essence & Liquid Emotion
        let bone_clip = "Item Class: Abyssal Bone\nRarity: Currency\nPreserved Rib\n--------\nDesecrates an Armour item\n";
        assert_eq!(
            wallet.capture_from_clipboard(bone_clip),
            Some(("Preserved Rib".to_string(), 1))
        );

        let ess_clip = "Item Class: Stackable Currency\nRarity: Currency\nGreater Essence of the Body\n--------\nStack Size: 7/20\n";
        assert_eq!(
            wallet.capture_from_clipboard(ess_clip),
            Some(("Greater Essence of the Body".to_string(), 7))
        );

        let emo_clip = "Item Class: Liquid Emotion\nRarity: Currency\nConcentrated Liquid Fear\n--------\nStack Size: 3/20\n";
        assert_eq!(
            wallet.capture_from_clipboard(emo_clip),
            Some(("Concentrated Liquid Fear".to_string(), 3))
        );

        // 4. Regular Rare gear item MUST be ignored
        let gear_clip = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n+90 to maximum Life\n";
        assert_eq!(wallet.capture_from_clipboard(gear_clip), None);

        // 5. Manual -1 Used deduction
        assert_eq!(wallet.add_to_stack("Preserved Rib", -1), 0);
        assert_eq!(wallet.owned_qty("preserved rib"), 0);
        assert_eq!(wallet.add_to_stack("Preserved Rib", -5), 0); // never underflows
        assert_eq!(wallet.add_to_stack("Exalted Orb", -10), 1238);
    }

    #[test]
    fn valuation_modes_and_ssf_filter() {
        let mut wallet = WalletState::new("Conquerors");
        wallet.add_to_stack("Greater Exalted Orb", 3);
        wallet.budget_ex = Some(50.0);

        let mats = vec![
            ("Greater Exalted Orb".to_string(), 1u32, 7.0),
            ("Omen of Sinistral Exaltation".to_string(), 1u32, 15.0),
        ];
        let mat_counts = vec![
            ("Greater Exalted Orb".to_string(), 1u32),
            ("Omen of Sinistral Exaltation".to_string(), 1u32),
        ];

        // Opportunity cost charges full 22 Ex even though Greater Exalt is owned.
        wallet.valuation = WalletValuationMode::OpportunityCost;
        assert!((wallet.effective_cost_ex(&mats) - 22.0).abs() < 1e-9);

        // OwnedFree charges only the unowned Omen (15 Ex).
        wallet.valuation = WalletValuationMode::OwnedFree;
        assert!((wallet.effective_cost_ex(&mats) - 15.0).abs() < 1e-9);

        let (owned_all, missing) = wallet.check_materials(&mat_counts);
        assert!(!owned_all);
        assert_eq!(missing, vec!["Omen of Sinistral Exaltation".to_string()]);

        // TradeLiquid permits (15 <= 50), SSF blocks (missing Omen).
        wallet.mode = BudgetMode::TradeLiquid;
        assert!(wallet.permits_action(owned_all, 15.0));
        wallet.mode = BudgetMode::SsfOwnedOnly;
        assert!(!wallet.permits_action(owned_all, 15.0));

        // Once Omen is owned, SSF allows it and OwnedFree cost drops to 0 Ex!
        wallet.add_to_stack("Omen of Sinistral Exaltation", 1);
        let (owned_all2, missing2) = wallet.check_materials(&mat_counts);
        assert!(owned_all2);
        assert!(missing2.is_empty());
        assert!((wallet.effective_cost_ex(&mats) - 0.0).abs() < 1e-9);
        assert!(wallet.permits_action(owned_all2, 0.0));
    }

    #[test]
    fn atomic_disk_save_load_and_permissions() {
        let mut wallet = WalletState::new("Conquerors of Wraeclast");
        wallet.mode = BudgetMode::SsfOwnedOnly;
        wallet.valuation = WalletValuationMode::OwnedFree;
        wallet.budget_ex = Some(500.0);
        wallet.add_to_stack("Greater Exalted Orb", 14);
        wallet.add_to_stack("Omen of Whittling", 2);

        let tmp = std::env::temp_dir().join(format!(
            "poe2_wallet_atomic_test_{}.json",
            std::process::id()
        ));
        wallet.save_to_path(&tmp).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "wallet file must have 0600 permissions");
        }

        let loaded = WalletState::load_from_path(&tmp).unwrap();
        assert_eq!(loaded.league, "Conquerors of Wraeclast");
        assert_eq!(loaded.mode, BudgetMode::SsfOwnedOnly);
        assert_eq!(loaded.valuation, WalletValuationMode::OwnedFree);
        assert_eq!(loaded.budget_ex, Some(500.0));
        assert_eq!(loaded.owned_qty("greater exalted orb"), 14);
        assert_eq!(loaded.owned_qty("omen of whittling"), 2);

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn rejects_rare_abyss_jewel_from_wallet_capture() {
        let mut wallet = WalletState::new("Standard");
        let jewel = "\
Item Class: Abyss Jewels
Rarity: Rare
Grim Eye
Searching Eye Jewel
--------
Item Level: 82
--------
+30 to maximum Life
";
        assert!(wallet.capture_from_clipboard(jewel).is_none());
        assert!(wallet.owned.is_empty());
    }

    #[test]
    fn passive_capture_handles_bom_poe2_1_0_materials_and_rejects_non_crafting_and_non_currency() {
        let mut wallet = WalletState::new("Conquerors of Wraeclast");

        // Leading UTF-8 BOM must be stripped cleanly
        let bom_clip = "\u{feff}Item Class: Stackable Currency\nRarity: Currency\nChaos Orb\n--------\nStack Size: 18/20\n";
        assert_eq!(
            wallet.capture_from_clipboard(bom_clip),
            Some(("Chaos Orb".to_string(), 18))
        );

        // PoE 2 1.0 crafting classes & names: Socketable Runes, Soul Cores, Cranium/Vertebrae,
        // Augments, Delirium, Bloodmark/Bloodvial, Verisium Alloy, Forgemark
        for (clip, expected_name, expected_qty) in [
            (
                "Item Class: Socketable\nRarity: Currency\nGreater Iron Rune\n--------\nStack Size: 5/10\n",
                "Greater Iron Rune",
                5,
            ),
            (
                "Item Class: Socketable\nRarity: Currency\nSoul Core of Tacati\n--------\nStack Size: 2/10\n",
                "Soul Core of Tacati",
                2,
            ),
            (
                "Item Class: Abyssal Bone\nRarity: Currency\nPreserved Cranium\n",
                "Preserved Cranium",
                1,
            ),
            (
                "Item Class: Abyssal Bone\nRarity: Currency\nAncient Vertebrae\n",
                "Ancient Vertebrae",
                1,
            ),
            (
                "Item Class: Augment\nRarity: Currency\nFarrul's Rune of the Chase\n",
                "Farrul's Rune of the Chase",
                1,
            ),
            (
                "Item Class: Verisium\nRarity: Currency\nVerisium Alloy\n--------\nStack Size: 4/20\n",
                "Verisium Alloy",
                4,
            ),
            (
                "Item Class: Bloodmark\nRarity: Currency\nCrimson Bloodmark\n",
                "Crimson Bloodmark",
                1,
            ),
            (
                "Item Class: Bloodvial\nRarity: Currency\nSanguine Bloodvial\n",
                "Sanguine Bloodvial",
                1,
            ),
            (
                "Item Class: Forgemarks\nRarity: Currency\nForgemark of Precision\n",
                "Forgemark of Precision",
                1,
            ),
        ] {
            assert_eq!(
                wallet.capture_from_clipboard(clip),
                Some((expected_name.to_string(), expected_qty)),
                "expected crafting capture for {expected_name}"
            );
        }

        // Non-currency rarities MUST be rejected even with currency-like classes
        for bad_rarity in [
            "Item Class: Relics\nRarity: Relic\nOmen Relic\n",
            "Item Class: Skill Gems\nRarity: Gem\nSpark\n",
            "Item Class: Quest Items\nRarity: Quest\nVerisium Ore\n",
            "Item Class: Divination Cards\nRarity: Divination Card\nThe Exalted Orb\n",
            "Item Class: Abyssal Socketables\nRarity: Normal\nAbyss Eye\n",
            "Item Class: Abyssal Socketables\nRarity: Magic\nAbyss Eye\n",
            "Item Class: Belts\nRarity: Unique\nHeadhunter\nHeavy Belt\n",
        ] {
            assert_eq!(
                wallet.capture_from_clipboard(bad_rarity),
                None,
                "non-currency rarity must be rejected: {bad_rarity}"
            );
        }

        // Non-crafting Stackable Currency MUST be rejected
        for non_craft in [
            "Item Class: Stackable Currency\nRarity: Currency\nBreach Splinter\n--------\nStack Size: 45/300\n",
            "Item Class: Stackable Currency\nRarity: Currency\nSun Artifact\n--------\nStack Size: 120/1000\n",
            "Item Class: Stackable Currency\nRarity: Currency\nRegal Shard\n--------\nStack Size: 8/10\n",
            "Item Class: Stackable Currency\nRarity: Currency\nScroll of Wisdom\n--------\nStack Size: 40/40\n",
            "Item Class: Stackable Currency\nRarity: Currency\nExotic Coinage\n--------\nStack Size: 3/100\n",
            "Item Class: Stackable Currency\nRarity: Currency\nGold\n--------\nStack Size: 50000/1000000\n",
            "Item Class: Stackable Currency\nRarity: Currency\nWaystone (Tier 15)\n",
            "Item Class: Stackable Currency\nRarity: Currency\nBreach Precursor Tablet\n",
            "Item Class: Trial Coins\nRarity: Currency\nDjinn Barya\n",
        ] {
            assert_eq!(
                wallet.capture_from_clipboard(non_craft),
                None,
                "non-crafting stackable currency must be rejected: {non_craft}"
            );
        }
    }

    #[test]
    fn corrupt_wallet_is_backed_up_budget_is_sanitized_and_dir_is_0700() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "poe2_wallet_hardening_{}_{nanos}",
            std::process::id()
        ));
        let path = dir.join("wallet_test.json");

        // 1. Missing file returns None without creating any .bak file
        assert!(WalletState::load_from_path(&path).is_none());
        assert!(!dir.exists());

        // 2. Saving creates parent dir with 0700 and file with 0600 on Unix
        let mut w = WalletState::new("Wrong League");
        w.budget_ex = Some(250.0);
        w.save_to_path(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dmode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            let fmode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dmode, 0o700, "wallet parent dir must have 0700 permissions");
            assert_eq!(fmode, 0o600, "wallet file must have 0600 permissions");
        }

        // 3. Negative budget_ex is sanitized to None on load, while explicit 0.0 Ex is preserved,
        //    and load_from_path_for_league forces `league` to the requested league.
        fs::write(
            &path,
            r#"{"league":"Old","mode":"TradeLiquid","valuation":"OpportunityCost","budget_ex":-50.0,"owned":{"Exalted Orb":5},"updated_epoch":1}"#,
        )
        .unwrap();
        let loaded = WalletState::load_from_path_for_league(&path, "Conquerors of Wraeclast")
            .expect("valid JSON with bad budget loads");
        assert_eq!(loaded.league, "Conquerors of Wraeclast");
        assert_eq!(loaded.budget_ex, None);
        assert_eq!(loaded.owned_qty("exalted orb"), 5);

        fs::write(
            &path,
            r#"{"league":"Old","mode":"TradeLiquid","valuation":"OpportunityCost","budget_ex":0.0,"owned":{},"updated_epoch":1}"#,
        )
        .unwrap();
        let loaded_zero = WalletState::load_from_path(&path).expect("zero budget loads");
        assert_eq!(loaded_zero.budget_ex, Some(0.0));

        // 4. Corrupt JSON is renamed to `<path>.corrupt.<epoch>.bak` and returns None
        fs::write(&path, "{not valid json!!!").unwrap();
        assert!(WalletState::load_from_path(&path).is_none());
        assert!(
            !path.exists(),
            "corrupt wallet file must be moved aside to .corrupt.<epoch>.bak"
        );
        let bak_count = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("wallet_test.json.corrupt.") && n.ends_with(".bak"))
            })
            .count();
        assert_eq!(bak_count, 1, "expected exactly one .corrupt.<epoch>.bak backup");

        // 5. Invalid non-UTF-8 bytes are ALSO backed up to `.corrupt.<epoch>.bak`
        let utf8_path = dir.join("wallet_utf8.json");
        fs::write(&utf8_path, [0xffu8, 0xfe, 0xfd, b'{']).unwrap();
        assert!(WalletState::load_from_path(&utf8_path).is_none());
        assert!(
            !utf8_path.exists(),
            "non-UTF-8 corrupt wallet file must be moved aside to .corrupt.<epoch>.bak"
        );
        let utf8_baks = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("wallet_utf8.json.corrupt.") && n.ends_with(".bak"))
            })
            .count();
        assert_eq!(utf8_baks, 1, "expected .corrupt.<epoch>.bak for invalid UTF-8 wallet");

        let _ = fs::remove_dir_all(&dir);
    }
}
