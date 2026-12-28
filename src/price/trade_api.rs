use crate::affix::{is_downside_mod, is_property_line};
use crate::config::cache_dir;
pub(crate) use crate::item_text::strip_bracket_markup;
use crate::item_text::{
    clean_mod_line, first_signed_num as first_signed_number, strip_ascii_suffix_ci,
    strip_bracket_markup_into,
};
use crate::platform::{AtomicWriteOptions, atomic_write_file_with};
use crate::price::economy::percent_encode_component;
use crate::price::estimator::{
    ItemFeatures, MarketListing, format_age_hours, format_price_ex,
};
use crate::types::{ItemHeader, PriceFilterSpec, PriceQueryOptions};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const STATS_CACHE_TTL_SECS: u64 = 24 * 3600;

/// Structured error type for GGG Trade2 live search, rate-limiting, and fetch operations.
#[derive(Debug)]
pub enum TradeApiError {
    Cancelled,
    RateLimited { retry_after_secs: u64 },
    UnsupportedTarget { label: String },
    MissingTargetIdentity,
    Transport(std::io::Error),
    CurlFailed { stderr: String },
    MalformedHttpResponse(&'static str),
    HttpStatus { status: u16, message: Option<String> },
    Json(serde_json::Error),
    InvalidQueryId,
}

impl TradeApiError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

impl fmt::Display for TradeApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("GGG Trade request cancelled"),
            Self::RateLimited { retry_after_secs } => write!(
                f,
                "GGG Trade rate-limited (retry in {retry_after_secs}s, or use Open on Trade)"
            ),
            Self::UnsupportedTarget { label } => write!(
                f,
                "Live Trade comp search is not supported for \"{label}\" (not listed on poe.ninja). Use Open on Trade."
            ),
            Self::MissingTargetIdentity => f.write_str(
                "Cannot run live Trade search without an item name or base type. Use Open on Trade.",
            ),
            Self::Transport(source) => write!(f, "Trade API request failed: {source}"),
            Self::CurlFailed { stderr } => write!(f, "GGG Trade request failed: {stderr}"),
            Self::MalformedHttpResponse(detail) => f.write_str(detail),
            Self::HttpStatus {
                status,
                message: Some(msg),
            } => write!(
                f,
                "GGG Trade search failed (HTTP {status}: {msg}). Try Open on Trade."
            ),
            Self::HttpStatus {
                status,
                message: None,
            } => write!(
                f,
                "GGG Trade search failed (HTTP {status}). Try Open on Trade."
            ),
            Self::Json(source) => write!(f, "Unexpected response from GGG Trade search: {source}"),
            Self::InvalidQueryId => f.write_str(
                "GGG Trade returned an unrecognized search query ID. Try Open on Trade.",
            ),
        }
    }
}

impl std::error::Error for TradeApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(source) => Some(source),
            Self::Json(source) => Some(source),
            Self::Cancelled
            | Self::RateLimited { .. }
            | Self::UnsupportedTarget { .. }
            | Self::MissingTargetIdentity
            | Self::CurlFailed { .. }
            | Self::MalformedHttpResponse(_)
            | Self::HttpStatus { .. }
            | Self::InvalidQueryId => None,
        }
    }
}

impl From<std::io::Error> for TradeApiError {
    fn from(source: std::io::Error) -> Self {
        Self::Transport(source)
    }
}

impl From<serde_json::Error> for TradeApiError {
    fn from(source: serde_json::Error) -> Self {
        Self::Json(source)
    }
}
const TRADE_UA: &str = concat!(
    "poe2-pob-overlay/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/mak8427/poe2-pob-overlay)"
);
const TRADE_API_BASE: &str = "https://www.pathofexile.com/api/trade2";
const TRADE_WEB_BASE: &str = "https://www.pathofexile.com/trade2/search/poe2";

const EMPTY_REC: u32 = u32::MAX;

#[inline]
fn hash_str(s: &str) -> u64 {
    // Fast word-at-a-time 64-bit FxHash with Murmur3 finalizer (~5x faster than byte-by-byte FNV).
    const K: u64 = 0x517cc1b727220a95;
    let bytes = s.as_bytes();
    let mut h: u64 = bytes.len() as u64;
    let (chunks, rem) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_ne_bytes(*chunk);
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
    }
    if rem.len() >= 4 {
        let word = u32::from_ne_bytes([rem[0], rem[1], rem[2], rem[3]]) as u64;
        h = (h.rotate_left(5) ^ word).wrapping_mul(K);
        for &b in &rem[4..] {
            h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
        }
    } else {
        for &b in rem {
            h = (h.rotate_left(5) ^ (b as u64)).wrapping_mul(K);
        }
    }
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h
}

#[inline]
fn fast_is_property_line(trimmed: &str) -> bool {
    let Some(&b0) = trimmed.as_bytes().first() else {
        return true;
    };
    if (b0 == b'+' || b0.is_ascii_digit()) && !trimmed.ends_with(':') {
        return false;
    }
    if b0 == b'-' && !trimmed.starts_with("---") && !trimmed.contains(':') {
        return false;
    }
    is_property_line(trimmed)
}

#[inline]
fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let nb = needle_lower.as_bytes();
    let hb = haystack.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0];
    let limit = hb.len() - nb.len();
    let mut i = 0;
    while i <= limit {
        if hb[i].to_ascii_lowercase() == first && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return true;
        }
        i += 1;
    }
    false
}

#[inline]
fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        s.get(prefix.len()..)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatRec {
    id_off: u32,
    disp_off: u32,
    id_len: u16,
    disp_len: u16,
}

impl StatRec {
    #[inline]
    fn id<'a>(&self, arena: &'a str) -> &'a str {
        let off = self.id_off as usize;
        &arena[off..off + self.id_len as usize]
    }

    #[inline]
    fn display<'a>(&self, arena: &'a str) -> &'a str {
        let off = self.disp_off as usize;
        &arena[off..off + self.disp_len as usize]
    }
}

#[derive(Debug, Clone, Copy)]
struct MapSlot {
    key_off: u32,
    rec_idx: u32,
    key_len: u16,
    hash_tag: u16,
}

impl MapSlot {
    const EMPTY: Self = Self {
        key_off: 0,
        rec_idx: EMPTY_REC,
        key_len: 0,
        hash_tag: 0,
    };
}

/// Compact power-of-2 open-addressed string map whose keys live in a shared contiguous `arena`.
#[derive(Debug)]
struct CompactStrMap {
    slots: Box<[MapSlot]>,
}

impl CompactStrMap {
    fn empty() -> Self {
        Self {
            slots: Box::new([]),
        }
    }

    fn from_entries(arena: &str, entries: &[(u32, u16, u32)]) -> Self {
        if entries.is_empty() {
            return Self::empty();
        }
        let cap = ((entries.len() * 10) / 7 + 1).max(4).next_power_of_two();
        let mask = cap - 1;
        let mut slots = vec![MapSlot::EMPTY; cap];
        for &(key_off, key_len, rec_idx) in entries {
            let key = &arena[key_off as usize..key_off as usize + key_len as usize];
            let h = hash_str(key);
            let tag = (h >> 48) as u16;
            let mut idx = (h as usize) & mask;
            while slots[idx].rec_idx != EMPTY_REC {
                idx = (idx + 1) & mask;
            }
            slots[idx] = MapSlot {
                key_off,
                rec_idx,
                key_len,
                hash_tag: tag,
            };
        }
        Self {
            slots: slots.into_boxed_slice(),
        }
    }

    #[inline]
    fn get(&self, arena: &str, key: &str) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let key_bytes = key.as_bytes();
        let key_len = u16::try_from(key_bytes.len()).ok()?;
        let h = hash_str(key);
        let tag = (h >> 48) as u16;
        let mask = self.slots.len() - 1;
        let arena_bytes = arena.as_bytes();
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.slots[idx];
            if slot.rec_idx == EMPTY_REC {
                return None;
            }
            if slot.hash_tag == tag && slot.key_len == key_len {
                let off = slot.key_off as usize;
                if &arena_bytes[off..off + key_len as usize] == key_bytes {
                    return Some(slot.rec_idx);
                }
            }
            idx = (idx + 1) & mask;
        }
    }
}

/// Growable open-addressed map used only transiently during `TradeStatsIndex` construction.
struct BuildMap {
    slots: Vec<MapSlot>,
    len: usize,
}

impl BuildMap {
    fn with_capacity(expected: usize) -> Self {
        if expected == 0 {
            return Self {
                slots: Vec::new(),
                len: 0,
            };
        }
        let cap = ((expected * 10) / 7 + 1).max(8).next_power_of_two();
        Self {
            slots: vec![MapSlot::EMPTY; cap],
            len: 0,
        }
    }

    fn grow(&mut self, arena: &str) {
        let new_cap = (self.slots.len() * 2).max(16);
        let mask = new_cap - 1;
        let mut new_slots = vec![MapSlot::EMPTY; new_cap];
        for slot in &self.slots {
            if slot.rec_idx == EMPTY_REC {
                continue;
            }
            let key = &arena[slot.key_off as usize..slot.key_off as usize + slot.key_len as usize];
            let h = hash_str(key);
            let mut idx = (h as usize) & mask;
            while new_slots[idx].rec_idx != EMPTY_REC {
                idx = (idx + 1) & mask;
            }
            new_slots[idx] = *slot;
        }
        self.slots = new_slots;
    }

    #[inline]
    fn get_with_hash(&self, arena: &str, key: &str, h: u64) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let key_bytes = key.as_bytes();
        let key_len = u16::try_from(key_bytes.len()).ok()?;
        let tag = (h >> 48) as u16;
        let mask = self.slots.len() - 1;
        let arena_bytes = arena.as_bytes();
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.slots[idx];
            if slot.rec_idx == EMPTY_REC {
                return None;
            }
            if slot.hash_tag == tag && slot.key_len == key_len {
                let off = slot.key_off as usize;
                if &arena_bytes[off..off + key_len as usize] == key_bytes {
                    return Some(slot.rec_idx);
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    #[inline]
    fn get(&self, arena: &str, key: &str) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        self.get_with_hash(arena, key, hash_str(key))
    }

    #[inline]
    fn insert_with_hash(
        &mut self,
        arena: &mut String,
        key: &str,
        h: u64,
        rec_idx: u32,
        overwrite: bool,
    ) {
        let Ok(key_len) = u16::try_from(key.len()) else {
            return;
        };
        if self.slots.is_empty() || (self.len + 1) * 10 > self.slots.len() * 7 {
            self.grow(arena);
        }
        let key_bytes = key.as_bytes();
        let tag = (h >> 48) as u16;
        let mask = self.slots.len() - 1;
        let mut idx = (h as usize) & mask;
        loop {
            let slot = self.slots[idx];
            if slot.rec_idx == EMPTY_REC {
                let Ok(key_off) = u32::try_from(arena.len()) else {
                    return;
                };
                arena.push_str(key);
                self.slots[idx] = MapSlot {
                    key_off,
                    rec_idx,
                    key_len,
                    hash_tag: tag,
                };
                self.len += 1;
                return;
            }
            if slot.hash_tag == tag && slot.key_len == key_len {
                let off = slot.key_off as usize;
                if &arena.as_bytes()[off..off + key_len as usize] == key_bytes {
                    if overwrite {
                        self.slots[idx].rec_idx = rec_idx;
                    }
                    return;
                }
            }
            idx = (idx + 1) & mask;
        }
    }

    fn iter_occupied(&self) -> impl Iterator<Item = MapSlot> + '_ {
        self.slots.iter().copied().filter(|s| s.rec_idx != EMPTY_REC)
    }
}

#[inline]
fn to_unsigned_norm_cow(norm: &str) -> Cow<'_, str> {
    let trimmed = norm.trim_start_matches('+');
    if !trimmed.contains('+') {
        return Cow::Borrowed(trimmed);
    }
    let bytes = trimmed.as_bytes();
    let mut out = String::with_capacity(trimmed.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' && bytes.get(i + 1) == Some(&b'#') {
            i += 1;
            continue;
        }
        let ch = trimmed[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    Cow::Owned(out)
}

#[inline]
fn write_unsigned_norm_into(norm: &str, out: &mut String) {
    out.clear();
    let trimmed = norm.trim_start_matches('+');
    if !trimmed.contains('+') {
        out.push_str(trimmed);
        return;
    }
    let bytes = trimmed.as_bytes();
    out.reserve(trimmed.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'+' && bytes.get(i + 1) == Some(&b'#') {
            i += 1;
            continue;
        }
        let ch = trimmed[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
}

#[derive(Debug)]
struct TradeStatsTables {
    arena: Box<str>,
    records: Box<[StatRec]>,
    by_norm: CompactStrMap,
    by_unsigned_fallback: CompactStrMap,
    local_explicit_norm: CompactStrMap,
    local_explicit_unsigned_fallback: CompactStrMap,
    jewel_explicit_norm: CompactStrMap,
    jewel_explicit_unsigned_fallback: CompactStrMap,
    implicit_norm: CompactStrMap,
    implicit_unsigned_fallback: CompactStrMap,
}

impl TradeStatsTables {
    #[inline]
    fn lookup_pair(
        &self,
        norm_map: &CompactStrMap,
        uns_fallback: &CompactStrMap,
        norm: &str,
    ) -> Option<(&str, &str)> {
        let rec_idx = if let Some(idx) = norm_map.get(&self.arena, norm) {
            idx
        } else {
            let unsigned = to_unsigned_norm_cow(norm);
            if let Some(idx) = uns_fallback.get(&self.arena, unsigned.as_ref()) {
                idx
            } else if unsigned.len() != norm.len() {
                norm_map.get(&self.arena, unsigned.as_ref())?
            } else {
                return None;
            }
        };
        let rec = self.records[rec_idx as usize];
        Some((rec.id(&self.arena), rec.display(&self.arena)))
    }
}

struct TradeStatsBuilder {
    key_arena: String,
    val_arena: String,
    records: Vec<StatRec>,
    by_norm: BuildMap,
    by_unsigned: BuildMap,
    local_norm: BuildMap,
    local_unsigned: BuildMap,
    jewel_norm: BuildMap,
    jewel_unsigned: BuildMap,
    implicit_norm: BuildMap,
    implicit_unsigned: BuildMap,
    disp_buf: String,
    clean_buf: String,
    norm_buf: String,
    uns_buf: String,
    signed_buf: String,
}

impl TradeStatsBuilder {
    fn new(estimated_entries: usize) -> Self {
        let est_norm = estimated_entries.min(5000);
        Self {
            key_arena: String::with_capacity(est_norm * 48),
            val_arena: String::with_capacity(est_norm * 96),
            records: Vec::with_capacity(est_norm + 64),
            by_norm: BuildMap::with_capacity(est_norm),
            by_unsigned: BuildMap::with_capacity(est_norm),
            local_norm: BuildMap::with_capacity(16),
            local_unsigned: BuildMap::with_capacity(16),
            jewel_norm: BuildMap::with_capacity(8),
            jewel_unsigned: BuildMap::with_capacity(8),
            implicit_norm: BuildMap::with_capacity(if estimated_entries > 100 { 300 } else { 0 }),
            implicit_unsigned: BuildMap::with_capacity(if estimated_entries > 100 {
                300
            } else {
                0
            }),
            disp_buf: String::with_capacity(128),
            clean_buf: String::with_capacity(128),
            norm_buf: String::with_capacity(128),
            uns_buf: String::with_capacity(128),
            signed_buf: String::with_capacity(128),
        }
    }

    #[inline]
    fn push_record_disp(&mut self, id: &str) -> Option<u32> {
        let id_len = u16::try_from(id.len()).ok()?;
        let disp_len = u16::try_from(self.disp_buf.len()).ok()?;
        let id_off = u32::try_from(self.val_arena.len()).ok()?;
        self.val_arena.push_str(id);
        let disp_off = u32::try_from(self.val_arena.len()).ok()?;
        self.val_arena.push_str(&self.disp_buf);
        let rec_idx = u32::try_from(self.records.len()).ok()?;
        self.records.push(StatRec {
            id_off,
            disp_off,
            id_len,
            disp_len,
        });
        Some(rec_idx)
    }

    #[inline]
    fn record_is_explicit(&self, rec_idx: u32) -> bool {
        self.records[rec_idx as usize]
            .id(&self.val_arena)
            .starts_with("explicit.")
    }

    #[inline]
    fn prepare_disp_and_norm(&mut self, raw_text: &str) {
        strip_bracket_markup_into(raw_text, &mut self.disp_buf);
        // `disp_buf` has brackets already stripped; only invoke `clean_mod_line` if `(` exists.
        if !self.disp_buf.contains('(') {
            normalize_cleaned_into(&self.disp_buf, &mut self.norm_buf);
        } else {
            normalize_mod_template_into(&self.disp_buf, &mut self.clean_buf, &mut self.norm_buf);
        }
    }

    fn insert_entry(&mut self, id: &str, raw_text: &str, overwrite: bool) {
        self.prepare_disp_and_norm(raw_text);
        self.insert_entry_prepared(id, overwrite, false);
    }

    fn insert_entry_and_maybe_implicit(&mut self, id: &str, raw_text: &str, is_implicit: bool) {
        self.prepare_disp_and_norm(raw_text);
        self.insert_entry_prepared(id, false, is_implicit);
    }

    fn insert_entry_prepared(&mut self, id: &str, overwrite: bool, also_implicit: bool) {
        if self.norm_buf.is_empty() {
            return;
        }
        write_unsigned_norm_into(&self.norm_buf, &mut self.uns_buf);
        let h_norm = hash_str(&self.norm_buf);
        let h_uns = if self.uns_buf == self.norm_buf {
            h_norm
        } else {
            hash_str(&self.uns_buf)
        };

        let need_norm = overwrite
            || self
                .by_norm
                .get_with_hash(&self.key_arena, &self.norm_buf, h_norm)
                .is_none();
        let need_uns = overwrite
            || self
                .by_unsigned
                .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
                .is_none();
        let need_imp_norm = also_implicit
            && self
                .implicit_norm
                .get_with_hash(&self.key_arena, &self.norm_buf, h_norm)
                .is_none();
        let need_imp_uns = also_implicit
            && self
                .implicit_unsigned
                .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
                .is_none();

        if !need_norm && !need_uns && !need_imp_norm && !need_imp_uns {
            return;
        }
        let Some(rec_idx) = self.push_record_disp(id) else {
            return;
        };
        if need_norm {
            self.by_norm
                .insert_with_hash(&mut self.key_arena, &self.norm_buf, h_norm, rec_idx, overwrite);
        }
        if need_uns {
            self.by_unsigned.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                overwrite,
            );
        }
        if need_imp_norm {
            self.implicit_norm
                .insert_with_hash(&mut self.key_arena, &self.norm_buf, h_norm, rec_idx, false);
        }
        if need_imp_uns {
            self.implicit_unsigned.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                false,
            );
        }
    }

    fn insert_explicit_canonical(&mut self, id: &str, raw_text: &str) {
        self.prepare_disp_and_norm(raw_text);
        if self.norm_buf.is_empty() {
            return;
        }
        write_unsigned_norm_into(&self.norm_buf, &mut self.uns_buf);
        let same_as_uns = self.uns_buf == self.norm_buf;
        let h_norm = hash_str(&self.norm_buf);
        let h_uns = if same_as_uns {
            h_norm
        } else {
            hash_str(&self.uns_buf)
        };

        let replace_norm = self
            .by_norm
            .get_with_hash(&self.key_arena, &self.norm_buf, h_norm)
            .is_none_or(|existing| !self.record_is_explicit(existing));
        let replace_uns_in_norm = if same_as_uns {
            false
        } else {
            self.by_norm
                .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
                .is_some_and(|existing| !self.record_is_explicit(existing))
        };

        let (replace_signed_in_norm, h_signed) =
            if self.norm_buf.starts_with('+') && self.norm_buf[1..] == self.uns_buf {
                // `norm_buf` IS already `+{unsigned}`, already handled by `replace_norm`.
                (false, h_norm)
            } else {
                self.signed_buf.clear();
                self.signed_buf.push('+');
                self.signed_buf.push_str(&self.uns_buf);
                let hs = hash_str(&self.signed_buf);
                let rep = self
                    .by_norm
                    .get_with_hash(&self.key_arena, &self.signed_buf, hs)
                    .is_some_and(|existing| !self.record_is_explicit(existing));
                (rep, hs)
            };

        let replace_uns = self
            .by_unsigned
            .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
            .is_none_or(|existing| !self.record_is_explicit(existing));

        if !replace_norm && !replace_uns_in_norm && !replace_signed_in_norm && !replace_uns {
            return;
        }
        let Some(rec_idx) = self.push_record_disp(id) else {
            return;
        };
        if replace_norm {
            self.by_norm
                .insert_with_hash(&mut self.key_arena, &self.norm_buf, h_norm, rec_idx, true);
        }
        if replace_uns_in_norm {
            self.by_norm.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                true,
            );
        }
        if replace_signed_in_norm {
            self.by_norm.insert_with_hash(
                &mut self.key_arena,
                &self.signed_buf,
                h_signed,
                rec_idx,
                true,
            );
        }
        if replace_uns {
            self.by_unsigned.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                true,
            );
        }
    }

    fn insert_local_explicit_entry(&mut self, id: &str, raw_text: &str) {
        strip_bracket_markup_into(raw_text, &mut self.disp_buf);
        let Some(base_len) = strip_local_suffix(&self.disp_buf).map(str::len) else {
            return;
        };
        if !self.disp_buf[..base_len].contains('(') {
            normalize_cleaned_into(&self.disp_buf[..base_len], &mut self.norm_buf);
        } else {
            normalize_mod_template_into(
                &self.disp_buf[..base_len],
                &mut self.clean_buf,
                &mut self.norm_buf,
            );
        }
        if self.norm_buf.is_empty() {
            return;
        }
        write_unsigned_norm_into(&self.norm_buf, &mut self.uns_buf);
        let h_norm = hash_str(&self.norm_buf);
        let h_uns = if self.uns_buf == self.norm_buf {
            h_norm
        } else {
            hash_str(&self.uns_buf)
        };
        let need_norm = self
            .local_norm
            .get_with_hash(&self.key_arena, &self.norm_buf, h_norm)
            .is_none();
        let need_uns = self
            .local_unsigned
            .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
            .is_none();
        if !need_norm && !need_uns {
            return;
        }
        let Some(rec_idx) = self.push_record_disp(id) else {
            return;
        };
        if need_norm {
            self.local_norm
                .insert_with_hash(&mut self.key_arena, &self.norm_buf, h_norm, rec_idx, false);
        }
        if need_uns {
            self.local_unsigned.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                false,
            );
        }
    }

    fn insert_jewel_explicit_entry(&mut self, id: &str, raw_text: &str) {
        strip_bracket_markup_into(raw_text, &mut self.disp_buf);
        let Some(base_len) = strip_jewel_suffix(&self.disp_buf).map(str::len) else {
            return;
        };
        if !self.disp_buf[..base_len].contains('(') {
            normalize_cleaned_into(&self.disp_buf[..base_len], &mut self.norm_buf);
        } else {
            normalize_mod_template_into(
                &self.disp_buf[..base_len],
                &mut self.clean_buf,
                &mut self.norm_buf,
            );
        }
        if self.norm_buf.is_empty() {
            return;
        }
        write_unsigned_norm_into(&self.norm_buf, &mut self.uns_buf);
        let h_norm = hash_str(&self.norm_buf);
        let h_uns = if self.uns_buf == self.norm_buf {
            h_norm
        } else {
            hash_str(&self.uns_buf)
        };
        let need_norm = self
            .jewel_norm
            .get_with_hash(&self.key_arena, &self.norm_buf, h_norm)
            .is_none();
        let need_uns = self
            .jewel_unsigned
            .get_with_hash(&self.key_arena, &self.uns_buf, h_uns)
            .is_none();
        if !need_norm && !need_uns {
            return;
        }
        let Some(rec_idx) = self.push_record_disp(id) else {
            return;
        };
        if need_norm {
            self.jewel_norm
                .insert_with_hash(&mut self.key_arena, &self.norm_buf, h_norm, rec_idx, false);
        }
        if need_uns {
            self.jewel_unsigned.insert_with_hash(
                &mut self.key_arena,
                &self.uns_buf,
                h_uns,
                rec_idx,
                false,
            );
        }
    }

    fn finish(self) -> Arc<TradeStatsTables> {
        // Deduplicate unsigned maps against their paired norm maps: only store entries where
        // `norm_map.get(k) != Some(rec_idx)`, cutting ~93% of unsigned table entries & keys!
        let collect_filtered_uns =
            |norm_map: &BuildMap, uns_map: &BuildMap, key_arena: &str| -> Vec<MapSlot> {
                let mut out = Vec::new();
                for slot in uns_map.iter_occupied() {
                    let key = &key_arena
                        [slot.key_off as usize..slot.key_off as usize + slot.key_len as usize];
                    if norm_map.get(key_arena, key) != Some(slot.rec_idx) {
                        out.push(slot);
                    }
                }
                out
            };

        let by_norm_slots: Vec<MapSlot> = self.by_norm.iter_occupied().collect();
        let by_uns_slots = collect_filtered_uns(&self.by_norm, &self.by_unsigned, &self.key_arena);
        let local_norm_slots: Vec<MapSlot> = self.local_norm.iter_occupied().collect();
        let local_uns_slots =
            collect_filtered_uns(&self.local_norm, &self.local_unsigned, &self.key_arena);
        let jewel_norm_slots: Vec<MapSlot> = self.jewel_norm.iter_occupied().collect();
        let jewel_uns_slots =
            collect_filtered_uns(&self.jewel_norm, &self.jewel_unsigned, &self.key_arena);
        let imp_norm_slots: Vec<MapSlot> = self.implicit_norm.iter_occupied().collect();
        let imp_uns_slots =
            collect_filtered_uns(&self.implicit_norm, &self.implicit_unsigned, &self.key_arena);

        // Compute exact reachable records & exact final arena byte count for zero slack!
        let mut remap = vec![EMPTY_REC; self.records.len()];
        let mut live_rec_count = 0usize;
        let mut total_bytes = 0usize;

        let all_lists: [&[MapSlot]; 8] = [
            &by_norm_slots,
            &by_uns_slots,
            &local_norm_slots,
            &local_uns_slots,
            &jewel_norm_slots,
            &jewel_uns_slots,
            &imp_norm_slots,
            &imp_uns_slots,
        ];
        for list in all_lists {
            for slot in list {
                total_bytes += slot.key_len as usize;
                let old_idx = slot.rec_idx as usize;
                if remap[old_idx] == EMPTY_REC {
                    remap[old_idx] = live_rec_count as u32;
                    live_rec_count += 1;
                    let rec = self.records[old_idx];
                    total_bytes += rec.id_len as usize + rec.disp_len as usize;
                }
            }
        }

        let mut arena = String::with_capacity(total_bytes);
        let mut final_records = vec![
            StatRec {
                id_off: 0,
                disp_off: 0,
                id_len: 0,
                disp_len: 0,
            };
            live_rec_count
        ];

        for (old_idx, &new_idx) in remap.iter().enumerate() {
            if new_idx == EMPTY_REC {
                continue;
            }
            let old = self.records[old_idx];
            let id_off = arena.len() as u32;
            arena.push_str(old.id(&self.val_arena));
            let disp_off = arena.len() as u32;
            arena.push_str(old.display(&self.val_arena));
            final_records[new_idx as usize] = StatRec {
                id_off,
                disp_off,
                id_len: old.id_len,
                disp_len: old.disp_len,
            };
        }

        let mut pack_map = |slots: &[MapSlot]| -> CompactStrMap {
            let mut entries = Vec::with_capacity(slots.len());
            for slot in slots {
                let key = &self.key_arena
                    [slot.key_off as usize..slot.key_off as usize + slot.key_len as usize];
                let key_off = arena.len() as u32;
                arena.push_str(key);
                entries.push((key_off, slot.key_len, remap[slot.rec_idx as usize]));
            }
            CompactStrMap::from_entries(&arena, &entries)
        };

        let by_norm = pack_map(&by_norm_slots);
        let by_unsigned_fallback = pack_map(&by_uns_slots);
        let local_explicit_norm = pack_map(&local_norm_slots);
        let local_explicit_unsigned_fallback = pack_map(&local_uns_slots);
        let jewel_explicit_norm = pack_map(&jewel_norm_slots);
        let jewel_explicit_unsigned_fallback = pack_map(&jewel_uns_slots);
        let implicit_norm = pack_map(&imp_norm_slots);
        let implicit_unsigned_fallback = pack_map(&imp_uns_slots);

        Arc::new(TradeStatsTables {
            arena: arena.into_boxed_str(),
            records: final_records.into_boxed_slice(),
            by_norm,
            by_unsigned_fallback,
            local_explicit_norm,
            local_explicit_unsigned_fallback,
            jewel_explicit_norm,
            jewel_explicit_unsigned_fallback,
            implicit_norm,
            implicit_unsigned_fallback,
        })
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

        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            d: D2,
        ) -> Result<Self::Value, D2::Error> {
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
    ("explicit.stat_2582079000", "Has # Charm Slot"),
    ("explicit.stat_1030153674", "Recover #% of maximum Mana on Kill"),
    ("explicit.stat_3984865854", "#% increased Spirit"),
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

const BUILTIN_JEWEL_EXPLICIT_STATS: &[(&str, &str)] = &[(
    "explicit.stat_1604736568",
    "Recover #% of maximum Mana on Kill (Jewel)",
)];

fn strip_local_suffix(s: &str) -> Option<&str> {
    strip_ascii_suffix_ci(s.trim_end(), "(local)").map(str::trim_end)
}

fn strip_jewel_suffix(s: &str) -> Option<&str> {
    strip_ascii_suffix_ci(s.trim_end(), "(jewel)").map(str::trim_end)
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
        || category.starts_with("flask.")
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
) -> Result<(), TradeApiError> {
    if is_unique_rarity(&hdr.rarity) {
        if hdr.name.trim().is_empty() && features.base_type.trim().is_empty() {
            return Err(TradeApiError::MissingTargetIdentity);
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
        normalize_mod_template_into(&builder.disp_buf, &mut builder.clean_buf, &mut builder.norm_buf);
        if builder.norm_buf.is_empty() {
            continue;
        }
        write_unsigned_norm_into(&builder.norm_buf, &mut builder.uns_buf);
        if builder.by_norm.get(&builder.key_arena, &builder.norm_buf).is_none()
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
    pub(crate) fn from_stats_str(raw: &str) -> Option<Self> {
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
    fn lookup_norm_for_category_ref(&self, norm: &str, category: &str) -> Option<(&str, &str)> {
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
            return Some(("explicit.stat_2375316951", "#% increased Critical Hit Chance"));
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
        self.tables
            .lookup_pair(&self.tables.by_norm, &self.tables.by_unsigned_fallback, norm)
    }

    #[inline]
    fn lookup_implicit_norm_ref(&self, norm: &str) -> Option<(&str, &str)> {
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
    #[cfg(test)]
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
fn clean_mod_line_cow<'a>(line: &'a str, buf: &'a mut String) -> &'a str {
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
fn normalize_cleaned_into(cleaned: &str, out: &mut String) {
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

fn normalize_mod_template_into(line: &str, clean_buf: &mut String, out: &mut String) {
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
                && let (Ok(a), Ok(b)) = (left[lstart..].parse::<f64>(), right[..rend].parse::<f64>())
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
fn extract_mod_filter_value_cleaned(cleaned: &str, low: &str) -> Option<f64> {
    if let Some(mid) = extract_numeric_to_range_midpoint(low) {
        return Some(mid);
    }
    first_signed_number(cleaned)
}

fn trade_stats_cache_path() -> PathBuf {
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
    use super::economy::MAX_CACHE_BYTES;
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
fn is_ignored_cleaned_mod(cleaned: &str) -> bool {
    strip_ascii_prefix_ci(cleaned, "bonded:").is_some()
        || strip_ascii_prefix_ci(cleaned, "grants skill:").is_some()
}

struct ParsedExplicitMod<'a> {
    low: String,
    is_downside: bool,
    val: Option<f64>,
    stat: Option<(&'a str, &'a str)>,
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

    // One universal selectivity budget across ALL items (campaign & endgame):
    // up to 3 top native stats in strict AND hits the 10–60 comp sweet spot on POST #1
    // without brittle level-specific filter count or roll-ratio overrides.
    const MAX_AUTO_ENABLED: usize = 3;
    const MAX_TOTAL_FILTERS: usize = 16;

    let ratio = if opts.min_roll_ratio.is_finite() {
        opts.min_roll_ratio.clamp(0.30, 1.0)
    } else {
        0.85
    };
    let mut filters: Vec<PriceFilterSpec> = Vec::with_capacity(8);
    let mut anchor_count = 0usize;
    let mut enabled_count = 0usize;

    #[inline]
    fn has_filter_id(list: &[PriceFilterSpec], id: &str) -> bool {
        list.iter().any(|f| f.id == id)
    }

    #[inline]
    fn push_filter(list: &mut Vec<PriceFilterSpec>, spec: PriceFilterSpec) -> bool {
        if list.len() < MAX_TOTAL_FILTERS
            && !spec.id.is_empty()
            && !has_filter_id(list, &spec.id)
        {
            list.push(spec);
            true
        } else {
            false
        }
    }

    let cat = features.category.as_str();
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

    // Single-pass extraction + pre-parsing of explicit & implicit mod lines:
    // avoids redundant section Vecs, repeated lowercasing, repeated `clean_mod_line`,
    // and duplicate `stats_idx` lookups across Sections 1, 2, and 3.
    let mut clean_buf = String::with_capacity(96);
    let mut norm_buf = String::with_capacity(96);
    let mut explicit_mods: Vec<ParsedExplicitMod<'_>> = Vec::with_capacity(8);
    let mut implicit_lines: Vec<String> = Vec::new();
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
            if strip_ascii_suffix_ci(l, "(implicit)").is_some() {
                let cleaned = clean_mod_line_cow(l, &mut clean_buf);
                if !cleaned.is_empty() && !is_ignored_cleaned_mod(cleaned) {
                    implicit_lines.push(cleaned.to_string());
                }
                continue;
            }
            if strip_ascii_suffix_ci(l, "(rune)").is_some()
                || strip_ascii_suffix_ci(l, "(enchant)").is_some()
            {
                continue;
            }
            let cleaned = clean_mod_line_cow(l, &mut clean_buf);
            if cleaned.is_empty() || is_ignored_cleaned_mod(cleaned) {
                continue;
            }

            let low = cleaned.to_lowercase();
            let is_downside = is_downside_mod(&low);

            let val = if !is_downside {
                extract_mod_filter_value_cleaned(cleaned, &low)
                    .filter(|v| v.is_finite() && *v > 0.0)
            } else {
                None
            };
            // Resolve BOTH numeric AND non-numeric boolean stats (`Upgrades Radius to Large`,
            // `Loads an additional bolt`, `Attacks Chain an additional time`, `Cannot be Frozen`,
            // `Corrupted Blood cannot be inflicted on you`, etc.).
            let stat = if !is_downside {
                normalize_cleaned_into(cleaned, &mut norm_buf);
                stats_idx.lookup_norm_for_category_ref(&norm_buf, cat)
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
                normalize_cleaned_into(cleaned, &mut norm_buf);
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
                    !prev.is_downside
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
                low,
                is_downside,
                val,
                stat,
            });
        }
        if !seen_first_non_empty && sec_has_line {
            seen_first_non_empty = true;
        }
    }

    let explicit_move_speed = explicit_ms_sum.max(0.0);
    let explicit_spirit = explicit_spirit_sum.max(0.0);

    // -------------------------------------------------------------------------
    // 1. Smart Default Anchors (`enabled: true`, `is_anchor: true`, max 2)
    // -------------------------------------------------------------------------
    if is_martial_weapon {
        if features.pdps >= 50.0
            && features.pdps >= features.edps * 0.5
            && anchor_count < 2
            && push_filter(
                &mut filters,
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
        if features.edps >= 50.0
            && features.edps >= features.pdps * 0.5
            && anchor_count < 2
            && push_filter(
                &mut filters,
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
        let es_min = if is_chest { 200.0 } else { 120.0 };
        let ar_ev_min = if is_chest { 400.0 } else { 220.0 };
        // Pick the single strongest defense anchor on armour pieces
        if features.es >= es_min && features.es * 2.0 >= features.armour.max(features.evasion) {
            if push_filter(
                &mut filters,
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

    // High-ES Boots & Gloves (e.g. >= 180 ES endgame bases) also anchor Energy Shield
    if (is_boots || is_gloves)
        && features.es >= 180.0
        && features.es * 2.0 >= features.armour.max(features.evasion)
        && anchor_count < 2
        && push_filter(
            &mut filters,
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
        enabled_count += 1;
    }

    // Boots Movement Speed anchor uses explicit-only MS (never rune/implicit MS!)
    if is_boots
        && explicit_move_speed >= 10.0
        && anchor_count < 2
        && let Some((ms_id, _)) =
            stats_idx.lookup_norm_for_category_ref("#% increased movement speed", cat)
        && !has_filter_id(&filters, ms_id)
    {
        let min_ms = (explicit_move_speed * ratio).floor().max(10.0);
        if push_filter(
            &mut filters,
            PriceFilterSpec {
                id: ms_id.to_string(),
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
    // Allow +Skills even when hybrid phys+ele martial weapons already used both DPS anchors.
    let skill_anchor_cap = if is_martial_weapon { 3 } else { 2 };
    if anchor_count < skill_anchor_cap {
        for m in &explicit_mods {
            if !m.is_downside
                && m.low.contains("to level of all")
                && (m.low.contains("skill") || m.low.contains("gem"))
                && let Some(val) = m.val
                && val >= 1.0
                && let Some((stat_id, label)) = m.stat
                && !has_filter_id(&filters, stat_id)
            {
                let min_s = if val <= 2.0 {
                    val
                } else {
                    (val * ratio).ceil().clamp(1.0, val)
                };
                if push_filter(
                    &mut filters,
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
                    enabled_count += 1;
                    if anchor_count >= skill_anchor_cap {
                        break;
                    }
                }
            }
        }
    }

    // Spirit anchor on Body Armour / Amulet uses explicit-only Spirit (never implicit/rune Spirit!).
    // (`equipment_filters.filters.spirit` only exists on Sceptres.)
    if (is_chest || cat == "accessory.amulet")
        && explicit_spirit >= 20.0
        && anchor_count < 2
        && let Some((sp_id, _)) = stats_idx.lookup_norm_for_category_ref("+# to spirit", cat)
        && !has_filter_id(&filters, sp_id)
        && push_filter(
            &mut filters,
            PriceFilterSpec {
                id: sp_id.to_string(),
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
    // 2. High-Signal Enabled Flex Group (`enabled: true`, total enabled <= 3)
    //    On offensive slots (Weapons, Quivers, Focus, Jewels), defer generic
    //    `pseudo_attrs` / `pseudo_ele_res` until AFTER primary offensive explicit mods
    //    so Spell/Attack Damage, Cast/Attack Speed, Crit, Gain as Extra, Mana on Kill,
    //    and Time-Lost Radius mods are never starved by `+28 Int` or `+26% Fire Res`!
    // -------------------------------------------------------------------------
    let is_offensive_slot = is_martial_weapon
        || matches!(cat, "weapon.wand" | "weapon.staff" | "weapon.sceptre" | "armour.quiver" | "armour.focus")
        || is_jewel;
    let mut covered_life = false;
    let mut covered_ele_res = false;
    let mut covered_chaos_res = false;
    let mut covered_attrs = false;

    if !is_offensive_slot
        && enabled_count < MAX_AUTO_ENABLED
        && features.life >= 30.0
        && let Some(ref id) = stats_idx.pseudo_life
        && push_filter(
            &mut filters,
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

    if !is_offensive_slot
        && enabled_count < MAX_AUTO_ENABLED
        && features.total_ele_res >= 25.0
        && let Some(ref id) = stats_idx.pseudo_ele_res
        && push_filter(
            &mut filters,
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

    if !is_offensive_slot
        && enabled_count < MAX_AUTO_ENABLED
        && features.chaos_res >= 12.0
        && let Some(ref id) = stats_idx.pseudo_chaos_res
        && push_filter(
            &mut filters,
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

    if !is_offensive_slot
        && enabled_count < MAX_AUTO_ENABLED
        && features.total_attrs >= 25.0
        && let Some(ref id) = stats_idx.pseudo_attrs
        && push_filter(
            &mut filters,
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

    // Score remaining high-priority explicit mods (including non-numeric boolean chase mods!)
    // to fill up to `MAX_AUTO_ENABLED`
    if enabled_count < MAX_AUTO_ENABLED {
        let has_weapon_dps_anchor = is_martial_weapon
            && (has_filter_id(&filters, "equip.pdps") || has_filter_id(&filters, "equip.edps"));
        let mut scored_mods: Vec<(i32, &str, &str, Option<f64>)> =
            Vec::with_capacity(explicit_mods.len());
        for m in &explicit_mods {
            if m.is_downside {
                continue;
            }
            let low = m.low.as_str();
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
            if has_weapon_dps_anchor
                && (low.contains("increased physical damage")
                    || (low.starts_with("adds ") && low.contains("damage")))
            {
                continue;
            }

            let Some((stat_id, label)) = m.stat else {
                continue;
            };
            if has_filter_id(&filters, stat_id) {
                continue;
            }

            let score = explicit_mod_market_priority(low);
            if score >= 50 {
                scored_mods.push((score, stat_id, label, m.val));
            }
        }

        scored_mods.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_score, stat_id, label, val_opt) in scored_mods {
            if enabled_count >= MAX_AUTO_ENABLED {
                break;
            }
            if has_filter_id(&filters, stat_id) {
                continue;
            }
            let (item_value, min_value) = match val_opt {
                Some(v) => (v, Some(scaled_filter_min(v, ratio))),
                None => (0.0, None),
            };
            if push_filter(
                &mut filters,
                PriceFilterSpec {
                    id: stat_id.to_string(),
                    label: label.to_string(),
                    item_value,
                    min_value,
                    enabled: true,
                    is_anchor: false,
                },
            ) {
                enabled_count += 1;
            }
        }
    }

    // For offensive slots that still have spare slots after scoring primary damage/speed/crit
    // mods, allow high-value Life / Ele Res / Chaos Res / Attrs pseudos to fill remaining slots.
    if is_offensive_slot && enabled_count < MAX_AUTO_ENABLED {
        for (val, thresh, floor_min, id_opt, label) in [
            (features.life, 30.0, 15.0, &stats_idx.pseudo_life, "Total Maximum Life"),
            (
                features.total_ele_res,
                25.0,
                15.0,
                &stats_idx.pseudo_ele_res,
                "Total Elemental Resistance",
            ),
            (
                features.chaos_res,
                12.0,
                8.0,
                &stats_idx.pseudo_chaos_res,
                "Total Chaos Resistance",
            ),
            (
                features.total_attrs,
                25.0,
                15.0,
                &stats_idx.pseudo_attrs,
                "Total Attributes",
            ),
        ] {
            if enabled_count >= MAX_AUTO_ENABLED {
                break;
            }
            if val >= thresh
                && let Some(id) = id_opt
                && !has_filter_id(&filters, id)
                && push_filter(
                    &mut filters,
                    PriceFilterSpec {
                        id: id.clone(),
                        label: label.to_string(),
                        item_value: val.round(),
                        min_value: Some((val * ratio).floor().max(floor_min)),
                        enabled: true,
                        is_anchor: false,
                    },
                )
            {
                enabled_count += 1;
            }
        }
    }

    // Natural Campaign vs. Endgame Equipability Cap (`req_filters.filters.lvl.max`):
    // Separates campaign gear from Lv 65+ endgame mapping dump tabs using the item's true
    // progression tier `max(req_lvl, ilvl)` with a generous campaign window (`(tier + 15).clamp(40, 62)`)
    // so Lv 17–32 campaign drops are NEVER trapped inside tiny 1–2 Div twink micro-brackets,
    // while Lv 65–82 endgame gear stays completely excluded.
    let tier_lvl = features.req_lvl.max(features.ilvl);
    let is_campaign_gear = !is_jewel
        && is_live_comp_equipment_category(cat)
        && tier_lvl >= 1
        && features.req_lvl < 60
        && features.ilvl < 65;
    if is_campaign_gear && !has_filter_id(&filters, "req.lvl_max") {
        let cap = (tier_lvl + 15).clamp(40, 62) as f64;
        let display_lvl = if features.req_lvl > 0 {
            features.req_lvl
        } else {
            tier_lvl
        };
        push_filter(
            &mut filters,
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

    // -------------------------------------------------------------------------
    // 3. ALL Remaining Equipment Stats & Selectable Modifiers (`enabled: false`)
    //    Ordered cleanly: enabled anchors/mods first, then unchecked equipment stats,
    //    then unchecked explicit/implicit/pseudo modifiers (capped at 16 total).
    // -------------------------------------------------------------------------
    if is_martial_weapon {
        if features.pdps > 0.0 && !has_filter_id(&filters, "equip.pdps") {
            let v = features.pdps.round();
            push_filter(
                &mut filters,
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
        if features.edps > 0.0 && !has_filter_id(&filters, "equip.edps") {
            let v = features.edps.round();
            push_filter(
                &mut filters,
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

    if is_sceptre && features.spirit > 0.0 && !has_filter_id(&filters, "equip.spirit") {
        let v = features.spirit.round();
        push_filter(
            &mut filters,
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
        if features.armour > 0.0 && !has_filter_id(&filters, "equip.ar") {
            let v = features.armour.round();
            push_filter(
                &mut filters,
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
        if features.evasion > 0.0 && !has_filter_id(&filters, "equip.ev") {
            let v = features.evasion.round();
            push_filter(
                &mut filters,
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
        if features.es > 0.0 && !has_filter_id(&filters, "equip.es") {
            let v = features.es.round();
            push_filter(
                &mut filters,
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
        if features.block > 0.0 && !has_filter_id(&filters, "equip.block") {
            let v = features.block.round();
            push_filter(
                &mut filters,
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

    if !is_jewel && !is_campaign_gear && features.req_lvl > 0 && !has_filter_id(&filters, "req.lvl_max")
    {
        push_filter(
            &mut filters,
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

    if features.ilvl >= 1 && !has_filter_id(&filters, "type.ilvl") {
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
            &mut filters,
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
    for m in &explicit_mods {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if m.is_downside {
            continue;
        }
        let Some((stat_id, label)) = m.stat else {
            continue;
        };
        if has_filter_id(&filters, stat_id) {
            continue;
        }
        let (item_value, min_value) = match m.val {
            Some(val) => (val, Some(scaled_filter_min(val, ratio))),
            None => (0.0, None),
        };
        push_filter(
            &mut filters,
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
    for line in &implicit_lines {
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        let low = line.to_lowercase();
        if is_downside_mod(&low) {
            continue;
        }
        let Some(val) = extract_mod_filter_value_cleaned(line, &low) else {
            continue;
        };
        if !val.is_finite() || val <= 0.0 {
            continue;
        }
        normalize_cleaned_into(line, &mut norm_buf);
        let Some((stat_id, raw_label)) = stats_idx.lookup_implicit_norm_ref(&norm_buf) else {
            continue;
        };
        if has_filter_id(&filters, stat_id) {
            continue;
        }
        let label = if strip_ascii_suffix_ci(raw_label, "(implicit)").is_some() {
            raw_label.to_string()
        } else {
            format!("{raw_label} (implicit)")
        };
        let is_chase_charm_slots = low.contains("charm slot") && val >= 2.0;
        let min_v = if is_chase_charm_slots {
            val.floor()
        } else {
            scaled_filter_min(val, ratio)
        };
        let auto_enable = is_chase_charm_slots && enabled_count < MAX_AUTO_ENABLED;
        if auto_enable {
            enabled_count += 1;
        }
        push_filter(
            &mut filters,
            PriceFilterSpec {
                id: stat_id.to_string(),
                label,
                item_value: val,
                min_value: Some(min_v),
                enabled: auto_enable,
                is_anchor: auto_enable,
            },
        );
        if auto_enable && filters.len() > 1 {
            let promoted = filters.pop().unwrap();
            filters.insert(0, promoted);
        }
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
        if filters.len() >= MAX_TOTAL_FILTERS {
            break;
        }
        if val > 0.0
            && let Some(id) = id_opt
            && !has_filter_id(&filters, id)
        {
            let v = val.round();
            push_filter(
                &mut filters,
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

    // For high-iLv Normal crafting bases (no explicit mods), auto-enable `type.ilvl` breakpoint
    // instead of falling back to an unrelated `req.lvl_max`!
    let is_normal_base = hdr.rarity.eq_ignore_ascii_case("normal");
    if is_normal_base
        && features.ilvl >= 75
        && enabled_count == 0
        && let Some(pos) = filters.iter().position(|f| f.id == "type.ilvl")
    {
        filters[pos].enabled = true;
        enabled_count += 1;
        if pos > 0 {
            let promoted = filters.remove(pos);
            filters.insert(0, promoted);
        }
    }

    // If a leveling/niche rare had no endgame anchor or high-signal mod (`enabled_count == 0`),
    // promote the single first real equipment/explicit/implicit/pseudo stat — NEVER metadata
    // (`type.ilvl`, `misc.ilvl`, `req.lvl_max`) so Normal crafting bases & low-mod endgame rares
    // never turn into Lv 12 wildcard searches!
    if enabled_count == 0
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

#[cfg(test)]
fn extract_clipboard_mod_lines(raw_text: &str, hdr: &ItemHeader) -> Vec<String> {
    let mut lines = Vec::new();
    let mut clean_buf = String::with_capacity(96);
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
            if strip_ascii_suffix_ci(l, "(implicit)").is_some()
                || strip_ascii_suffix_ci(l, "(rune)").is_some()
                || strip_ascii_suffix_ci(l, "(enchant)").is_some()
            {
                continue;
            }
            let cleaned = clean_mod_line_cow(l, &mut clean_buf);
            if !cleaned.is_empty() && !is_ignored_cleaned_mod(cleaned) {
                lines.push(cleaned.to_string());
            }
        }
        if !seen_first_non_empty && sec_has_line {
            seen_first_non_empty = true;
        }
    }
    lines
}

/// Strips PoE 2 base-type qualifier prefixes (`Superior`, `Exceptional`, `Synthesised`,
/// `Corrupted`) from Normal or Unidentified Unique `query.type` strings.
fn strip_item_base_prefixes(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        let next = strip_ascii_prefix_ci(s, "superior ")
            .or_else(|| strip_ascii_prefix_ci(s, "exceptional "))
            .or_else(|| strip_ascii_prefix_ci(s, "synthesised "))
            .or_else(|| strip_ascii_prefix_ci(s, "corrupted "));
        match next {
            Some(rest) => s = rest.trim_start(),
            None => return s,
        }
    }
}

/// Builds a rate-limit-friendly GGG Trade2 JSON search payload with strict-first iterative steps:
/// - Always uses `status: "available"` (Instant Buyout + In-Person) unless `opts.instant_only` (`"securable"`).
/// - Always sets `trade_filters.filters.collapse = {"option": "true"}`.
/// - NEVER emits `type: "weight"`.
/// - `relax_step == 0`: **Strict `AND`** for ALL enabled filters (truthful exact match, like Exiled Exchange 2).
/// - `relax_step == 1`: **Strict `AND`** for ALL enabled filters, softening roll minimums by `0.85×` and dropping `same_base`.
/// - `relax_step == 2`: **Anchor `AND` + Flex `COUNT(min: n - 1)`**, softening roll minimums by `0.80×` and dropping `same_base`.
/// - `relax_step >= 3`: Pre-relaxed `build_step2_filters` (`0.70×` core anchors / category + `iLvl - 10`) in `AND`.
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
            let base_raw = if !features.base_type.is_empty() {
                features.base_type.as_str()
            } else {
                hdr.name.as_str()
            };
            let base = strip_item_base_prefixes(base_raw);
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
            let stripped = strip_item_base_prefixes(raw);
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
        // - Normal items after stripping leading `"Superior "` / `"Exceptional "` / `"Synthesised "` / `"Corrupted "`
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
            let stripped = strip_item_base_prefixes(raw_base);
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
    } else if hdr.rarity.eq_ignore_ascii_case("normal") && is_live_comp_equipment_category(&features.category) {
        // Crafting bases (`Rarity: Normal`, e.g. iLv 82 Stellar Amulet) must match Normal bases
        // on the exact base type rather than mixing with random Rares.
        type_f.insert("rarity".to_string(), json!({ "option": "normal" }));
        if !query_obj.contains_key("type") {
            let raw_base = if !hdr.base.trim().is_empty() {
                hdr.base.trim()
            } else {
                features.base_type.trim()
            };
            let stripped = strip_item_base_prefixes(raw_base);
            if !stripped.is_empty() {
                query_obj.insert("type".to_string(), json!(stripped));
            }
        }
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

    // Misc filters (true `features.corrupted` when matching corrupted, plus unidentified,
    // mirrored, sanctified, and optional enabled `misc.*`).
    let mut misc_f = Map::new();
    if opts.match_corrupted {
        misc_f.insert(
            "corrupted".to_string(),
            json!({ "option": if features.corrupted { "true" } else { "false" } }),
        );
    }
    if features.unidentified {
        misc_f.insert("identified".to_string(), json!({ "option": "false" }));
    }
    if features.mirrored {
        misc_f.insert("mirrored".to_string(), json!({ "option": "true" }));
    }
    if features.sanctified {
        misc_f.insert("sanctified".to_string(), json!({ "option": "true" }));
    }

    // Separate enabled filters into type_filters, equipment_filters, misc_filters, AND stats,
    // and (at `relax_step == 2` only, when `custom_filters` is None) COUNT(n - 1) flexible stats.
    // Step 0 & Step 1 ALWAYS use strict `AND` for every checked filter (matching Exiled Exchange 2
    // truthfulness); Step 1 softens roll minimums by 0.85x, Step 2 softens by 0.80x and allows
    // dropping 1 flex mod, and Step 3+ uses pre-relaxed `build_step2_filters` minimums directly.
    let relax_mult = match relax_step {
        1 => 0.82,
        2 => 0.78,
        _ => 1.0,
    };
    let use_count_for_flex = relax_step == 2 && opts.custom_filters.is_none();
    let mut equip_f = Map::new();
    let mut req_f = Map::new();
    let mut and_stats: Vec<Value> = Vec::new();
    let mut count_stats: Vec<Value> = Vec::new();

    let mut stat_max_caps: HashMap<String, f64> = HashMap::new();
    for spec in filters.iter().filter(|f| f.enabled) {
        if let Some(base_id) = spec.id.strip_suffix("#max")
            && let Some(cap_v) = spec.min_value
        {
            stat_max_caps.insert(base_id.to_string(), cap_v);
        }
    }

    for spec in filters.iter().filter(|f| f.enabled) {
        if spec.id.ends_with("#max") {
            continue;
        }
        if spec.id == "req.lvl_max" {
            if let Some(max_v) = spec.min_value {
                let adj = match relax_step {
                    1 if max_v < 64.0 => (max_v + 8.0).min(64.0),
                    2 if max_v < 65.0 => (max_v + 10.0).min(65.0),
                    _ => max_v,
                }
                .round()
                .max(1.0) as i64;
                req_f.insert("lvl".to_string(), json!({ "max": adj }));
            }
            continue;
        }
        if let Some(equip_key) = spec.id.strip_prefix("equip.") {
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0);
                val_obj.insert("min".to_string(), json!(adj));
            }
            equip_f.insert(equip_key.to_string(), Value::Object(val_obj));
            continue;
        }
        // Optional upper-bound Item Level cap (`type.ilvl_max`) used by Craft Profit probes so
        // leveling gear (e.g. iLv 15–29) never compares against iLv 82 endgame crafts.
        if spec.id == "type.ilvl_max" {
            if let Some(max_v) = spec.min_value {
                let adj = max_v.round().max(1.0) as i64;
                let entry = type_f
                    .entry("ilvl".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("max".to_string(), json!(adj));
                }
            }
            continue;
        }
        // Official GGG `/api/trade2/data/filters` places `ilvl` inside `type_filters.filters.ilvl`
        // (support both canonical `"type.ilvl"` and legacy `"misc.ilvl"`).
        if spec.id == "type.ilvl" || spec.id == "misc.ilvl" {
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                let entry = type_f
                    .entry("ilvl".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert("min".to_string(), json!(adj));
                }
            }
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
            if misc_key == "fractured_item" {
                misc_f.insert(
                    "fractured_item".to_string(),
                    json!({ "option": "true" }),
                );
                continue;
            }
            let mut val_obj = Map::new();
            if let Some(min_v) = spec.min_value {
                let adj = (min_v * relax_mult).floor().max(1.0) as i64;
                val_obj.insert("min".to_string(), json!(adj));
            }
            misc_f.insert(misc_key.to_string(), Value::Object(val_obj));
            continue;
        }

        let mut stat_val = Map::with_capacity(2);
        if let Some(min_v) = spec.min_value {
            let adj = if relax_step == 1 || relax_step == 2 {
                if contains_ascii_ci(&spec.label, "level of all") {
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
        if let Some(&max_v) = stat_max_caps.get(&spec.id) {
            stat_val.insert("max".to_string(), json!(max_v));
        }

        let mut entry_map = Map::with_capacity(2);
        entry_map.insert("id".to_string(), Value::String(spec.id.clone()));
        entry_map.insert("value".to_string(), Value::Object(stat_val));
        let entry = Value::Object(entry_map);

        if !use_count_for_flex || spec.is_anchor {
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
    if !req_f.is_empty() {
        filters_obj.insert("req_filters".to_string(), json!({ "filters": req_f }));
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
        let k = n.saturating_sub(1).max(1);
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
    !id.starts_with("equip.")
        && !id.starts_with("type.")
        && !id.starts_with("misc.")
        && !id.starts_with("req.")
}

fn relax_single_min_value(spec: &PriceFilterSpec, mult: f64) -> Option<f64> {
    spec.min_value.map(|min_v| {
        if spec.id == "req.lvl_max" {
            // Upper bound: relaxation widens allowed character level UPWARD while staying
            // below endgame Lv 65+ gear whenever possible — strictly aligned with `build_trade_query`!
            let bump = if mult >= 0.80 {
                8.0
            } else {
                10.0
            };
            let cap = if mult >= 0.80 { 64.0 } else { 65.0 };
            if min_v < cap {
                (min_v + bump).min(cap).round()
            } else {
                min_v.round()
            }
        } else if spec.id.starts_with("equip.")
            || spec.id.starts_with("type.")
            || spec.id.starts_with("misc.")
        {
            (min_v * mult).floor().max(1.0)
        } else if contains_ascii_ci(&spec.label, "level of all") {
            (min_v - 1.0).max(1.0)
        } else if min_v >= 5.0 {
            (min_v * mult).floor().max(1.0)
        } else {
            ((min_v * mult) * 10.0).floor().max(1.0) / 10.0
        }
    })
}

fn relaxed_filter_specs_with_mult(filters: &[PriceFilterSpec], mult: f64) -> Vec<PriceFilterSpec> {
    filters
        .iter()
        .map(|spec| {
            let mut copy = spec.clone();
            if copy.enabled {
                copy.min_value = relax_single_min_value(&copy, mult);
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
        .filter(|(_, f)| f.enabled && f.is_anchor && f.id != "req.lvl_max")
        .map(|(i, _)| i)
        .collect();
    let req_lvl_idx = base_filters
        .iter()
        .position(|f| f.enabled && f.id == "req.lvl_max");
    let enabled_flex: Vec<usize> = base_filters
        .iter()
        .enumerate()
        .filter(|(_, f)| f.enabled && !f.is_anchor && f.id != "req.lvl_max")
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
            (keep, "Auto-relaxed to core item stats".to_string())
        } else if enabled_anchors.len() >= 2 && enabled_flex.is_empty() {
            let keep = HashSet::from([enabled_anchors[0]]);
            (keep, "Auto-relaxed to top item stat".to_string())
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
            // a `COUNT(min: 1)` OR-group -> fall through to category + `type.ilvl` while STILL
            // preserving any campaign `req.lvl_max` cap so leveling gear never leaks Lv 82 endgame!
            for (idx, spec) in next.iter_mut().enumerate() {
                if Some(idx) == req_lvl_idx {
                    spec.enabled = true;
                    spec.min_value = relax_single_min_value(spec, 0.70);
                } else {
                    spec.enabled = false;
                }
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

    let mut keep_indices = keep_indices;
    if let Some(ri) = req_lvl_idx {
        keep_indices.insert(ri);
    }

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

/// Encodes a full Trade2 JSON payload (`{"query": ..., "sort": {"price": "asc"}}`) into a
/// direct `?q=` browser URL so PoE 2 Trade loads the exact filters, status, collapse, and sort
/// order even when GGG's stateless `H4sI...` token omits `sort` or when offline/rate-limited.
pub fn build_trade_query_web_url(
    league: &str,
    payload: &Value,
    fallback_query_id: Option<&str>,
) -> String {
    let clean_league = if league.trim().is_empty() {
        "Standard"
    } else {
        league.trim()
    };
    let enc_league = percent_encode_component(clean_league);
    if let Ok(compact) = serde_json::to_string(payload) {
        let enc_q = percent_encode_component(&compact);
        let url = format!("{TRADE_WEB_BASE}/{enc_league}?q={enc_q}");
        if url.len() <= 16_000 {
            return url;
        }
    }
    build_trade_web_url(clean_league, fallback_query_id)
}

/// Builds a direct `?q=` PoE 2 Trade search URL from an item header, features, filters, and
/// query options without issuing any HTTP request (used for offline/rate-limited fallbacks and
/// live draft edits in the Price tab's `Trade` button).
pub fn build_trade_item_search_url(
    hdr: &ItemHeader,
    features: &ItemFeatures,
    filters: &[PriceFilterSpec],
    opts: &PriceQueryOptions,
    league: &str,
) -> String {
    let payload = build_trade_query(hdr, features, filters, opts, 0);
    build_trade_query_web_url(league, &payload, None)
}

/// Builds a direct `?q=` PoE 2 Trade search URL for an economy-priced item (Unique, Currency,
/// Rune, Soul Core, Essence, Omen, Fragment, Gem, Tablet) so `Trade` opens that item directly
/// instead of a blank search page.
pub fn build_trade_economy_item_url(
    league: &str,
    item_name: &str,
    base_name: &str,
    is_unique: bool,
) -> String {
    let mut query_obj = Map::new();
    query_obj.insert("status".to_string(), json!({ "option": "available" }));
    if is_unique {
        let name = item_name.trim();
        let base = strip_item_base_prefixes(base_name.trim());
        if !name.is_empty() && !name.eq_ignore_ascii_case(base) {
            query_obj.insert("name".to_string(), json!(name));
        }
        if !base.is_empty() {
            query_obj.insert("type".to_string(), json!(base));
        }
        query_obj.insert(
            "filters".to_string(),
            json!({
                "type_filters": {
                    "filters": {
                        "rarity": { "option": "unique" }
                    }
                }
            }),
        );
    } else {
        let target = if !item_name.trim().is_empty() {
            item_name.trim()
        } else {
            base_name.trim()
        };
        let clean = strip_item_base_prefixes(target);
        if !clean.is_empty() {
            query_obj.insert("type".to_string(), json!(clean));
        }
    }
    query_obj.insert("stats".to_string(), json!([{ "type": "and", "filters": [] }]));
    let payload = json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    });
    build_trade_query_web_url(league, &payload, None)
}

fn is_official_trade2_price_option(currency: &str) -> bool {
    matches!(
        currency,
        "aug"
            | "transmute"
            | "exalted"
            | "regal"
            | "chaos"
            | "vaal"
            | "alch"
            | "divine"
            | "annul"
            | "mirror"
    )
}

/// Builds a targeted `?q=` PoE 2 Trade URL that isolates a single comparable listing by seller
/// account, exact base type (plus Unique name when unique), item level, corruption state, and
/// listed price so clicking `↗` opens that exact item on the Trade site.
#[allow(clippy::too_many_arguments)]
pub fn build_trade_listing_web_url(
    league: &str,
    account_name: &str,
    base_type: &str,
    unique_name: Option<&str>,
    ilvl: i64,
    corrupted: bool,
    price_amount: f64,
    price_currency: &str,
) -> Option<String> {
    let acct = account_name.trim();
    if acct.is_empty() || league.trim().is_empty() {
        return None;
    }
    let mut query_obj = Map::new();
    // Use `status: "any"` so the user can still inspect the listing even if the seller went AFK/offline.
    query_obj.insert("status".to_string(), json!({ "option": "any" }));

    let clean_base = strip_item_base_prefixes(base_type.trim());
    if let Some(uname) = unique_name.map(str::trim).filter(|s| !s.is_empty())
        && !uname.eq_ignore_ascii_case(clean_base)
    {
        query_obj.insert("name".to_string(), json!(uname));
    }
    if !clean_base.is_empty() {
        query_obj.insert("type".to_string(), json!(clean_base));
    }

    let mut trade_f = Map::new();
    trade_f.insert("account".to_string(), json!({ "input": acct }));
    if is_official_trade2_price_option(price_currency)
        && price_amount.is_finite()
        && price_amount > 0.0
    {
        let rounded = if (price_amount - price_amount.round()).abs() < 1e-6 {
            json!(price_amount.round() as i64)
        } else {
            json!((price_amount * 100.0).round() / 100.0)
        };
        trade_f.insert(
            "price".to_string(),
            json!({
                "option": price_currency,
                "min": rounded,
                "max": rounded
            }),
        );
    }

    let mut filters_obj = Map::new();
    filters_obj.insert("trade_filters".to_string(), json!({ "filters": trade_f }));
    if ilvl > 0 {
        filters_obj.insert(
            "type_filters".to_string(),
            json!({
                "filters": {
                    "ilvl": { "min": ilvl, "max": ilvl }
                }
            }),
        );
    }
    filters_obj.insert(
        "misc_filters".to_string(),
        json!({
            "filters": {
                "corrupted": { "option": if corrupted { "true" } else { "false" } }
            }
        }),
    );

    query_obj.insert("filters".to_string(), Value::Object(filters_obj));
    query_obj.insert("stats".to_string(), json!([{ "type": "and", "filters": [] }]));
    let payload = json!({
        "query": Value::Object(query_obj),
        "sort": { "price": "asc" }
    });
    Some(build_trade_query_web_url(league, &payload, None))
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
    in_flight: usize,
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
            in_flight: 0,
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
    #[allow(dead_code)]
    pub fn check_allowed(&mut self, bucket: &str) -> Result<(), TradeApiError> {
        self.check_allowed_at(bucket, Instant::now())
    }

    pub(crate) fn check_allowed_at(
        &mut self,
        bucket: &str,
        now: Instant,
    ) -> Result<(), TradeApiError> {
        let st = self.bucket_mut(bucket);
        st.prune(now);

        if let Some(until) = st.cooldown_until {
            if until > now {
                let wait = until.saturating_duration_since(now).as_secs().max(1);
                return Err(TradeApiError::RateLimited {
                    retry_after_secs: wait,
                });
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
            // Return the exact remaining sliding-window wait dynamically WITHOUT stamping a
            // sticky `cooldown_until` (which would block recovery even after server headers
            // confirm headroom or oldest hits expire).
            let wait = wait_dur.as_secs().max(1);
            return Err(TradeApiError::RateLimited {
                retry_after_secs: wait,
            });
        }

        Ok(())
    }

    #[allow(dead_code)]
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

    pub(crate) fn begin_in_flight_at(&mut self, bucket: &str, now: Instant) {
        self.record_request_at(bucket, now);
        let st = self.bucket_mut(bucket);
        st.in_flight = st.in_flight.saturating_add(1);
    }

    pub(crate) fn finish_in_flight(&mut self, bucket: &str) {
        let st = self.bucket_mut(bucket);
        st.in_flight = st.in_flight.saturating_sub(1);
    }

    pub(crate) fn remaining_cooldown_secs_at(&self, bucket: &str, now: Instant) -> Option<u64> {
        self.buckets
            .get(bucket)
            .and_then(|st| st.cooldown_until)
            .filter(|&until| until > now)
            .map(|until| until.saturating_duration_since(now).as_secs().max(1))
    }

    pub(crate) fn has_burst_headroom_at(
        &mut self,
        bucket: &str,
        needed: usize,
        now: Instant,
    ) -> bool {
        let st = self.bucket_mut(bucket);
        st.prune(now);
        if st.cooldown_until.is_some_and(|u| u > now) {
            return false;
        }
        st.windows.values().all(|win| {
            let safe_limit = win.max_hits.saturating_sub(2).max(1) as usize;
            win.hits.len().saturating_add(needed) <= safe_limit
        })
    }

    /// Updates bucket rules, observed usage, and cooldown state from HTTP response headers.
    #[allow(dead_code)]
    pub fn update_from_headers(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
    ) {
        self.update_from_headers_at(bucket, status, headers, Instant::now());
    }

    #[allow(dead_code)]
    pub(crate) fn update_from_headers_at(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
        now: Instant,
    ) {
        let fallback_start = now.checked_sub(Duration::from_secs(2)).unwrap_or(now);
        self.update_from_headers_with_start(bucket, status, headers, fallback_start, now);
    }

    pub(crate) fn update_from_headers_with_start(
        &mut self,
        bucket: &str,
        status: u16,
        headers: &[(String, String)],
        started_at: Instant,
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
                    }
                    // On `200 OK` (`active_penalty == 0`), NEVER slam a blunt `(period / 2)`
                    // 30–45s hard cooldown! Syncing `win.hits` right below lets `check_allowed_at`
                    // pace accurately from the oldest tracked request's exact window expiry.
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
                    // Push extra hits ONLY when the server reports strictly more hits than
                    // locally tracked (e.g. external client sharing IP). Keep `min_floor`
                    // strictly as the pop floor so out-of-order parallel responses never inject
                    // phantom hits while still preventing lagging responses from popping hits
                    // belonging to concurrent in-flight requests.
                    let min_floor = target_hits.saturating_add(st.in_flight).min(hit_cap);
                    if target_hits > win.hits.len() {
                        let missing = target_hits - win.hits.len();
                        if period_secs >= 120 && missing > 1 {
                            // Spread unknown external hits smoothly across the past half-window
                            // so long multi-minute windows decay gradually instead of freezing
                            // at `period_secs` all at once.
                            let span_ms = (period_secs.saturating_mul(500)).max(1);
                            for idx_m in 0..missing {
                                let back_ms = span_ms
                                    .saturating_mul((missing - idx_m) as u64)
                                    / (missing as u64 + 1);
                                let ts = now
                                    .checked_sub(Duration::from_millis(back_ms))
                                    .unwrap_or(now);
                                win.hits.push_back(ts);
                            }
                            win.hits.make_contiguous().sort();
                        } else {
                            for _ in 0..missing {
                                win.hits.push_back(now);
                            }
                        }
                    } else if min_floor < win.hits.len() {
                        let recent_guard = Duration::from_secs(2);
                        while win.hits.len() > min_floor {
                            if win.hits.front().is_some_and(|t| {
                                *t >= started_at
                                    || now.saturating_duration_since(*t) < recent_guard
                            }) {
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

struct InFlightGuard<'a> {
    limiter: &'a Mutex<TradeRateLimiter>,
    bucket: &'a str,
    active: bool,
}

impl<'a> InFlightGuard<'a> {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut lim = self.limiter.lock().unwrap_or_else(|e| e.into_inner());
            lim.finish_in_flight(self.bucket);
        }
    }
}

fn trade_http_request(
    limiter: &Mutex<TradeRateLimiter>,
    bucket: &str,
    method: &str,
    url: &str,
    json_body: Option<&str>,
) -> Result<HttpResponse, TradeApiError> {
    trade_http_request_cancellable(limiter, bucket, method, url, json_body, None)
}

fn trade_http_request_cancellable(
    limiter: &Mutex<TradeRateLimiter>,
    bucket: &str,
    method: &str,
    url: &str,
    json_body: Option<&str>,
    is_cancelled: Option<&(dyn Fn() -> bool + Sync)>,
) -> Result<HttpResponse, TradeApiError> {
    if is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }
    let started_at = Instant::now();
    {
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.check_allowed_at(bucket, started_at)?;
        lim.begin_in_flight_at(bucket, started_at);
    }
    let mut in_flight_guard = InFlightGuard {
        limiter,
        bucket,
        active: true,
    };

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
        .stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .arg("--")
        .arg(url);

    let mut child = cmd.spawn().map_err(TradeApiError::Transport)?;
    if let Some(payload) = json_body
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(payload.as_bytes());
    }

    let (status_res, stdout_bytes, stderr_bytes, cancelled) = if let Some(cancel_fn) = is_cancelled {
        let mut child_out = child.stdout.take();
        let mut child_err = child.stderr.take();
        std::thread::scope(|s| {
            let t_out = s.spawn(move || {
                let mut buf = Vec::with_capacity(8192);
                if let Some(ref mut r) = child_out {
                    let _ = r.read_to_end(&mut buf);
                }
                buf
            });
            let t_err = s.spawn(move || {
                let mut buf = Vec::new();
                if let Some(ref mut r) = child_err {
                    let _ = r.read_to_end(&mut buf);
                }
                buf
            });
            let mut was_cancelled = false;
            let st_res = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Ok(st),
                    Ok(None) => {
                        if cancel_fn() {
                            was_cancelled = true;
                            let _ = child.kill();
                            let _ = child.wait();
                            break Err(TradeApiError::Cancelled);
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(e) => break Err(TradeApiError::Transport(e)),
                }
            };
            let out_b = t_out.join().unwrap_or_default();
            let err_b = t_err.join().unwrap_or_default();
            (st_res, out_b, err_b, was_cancelled)
        })
    } else {
        match child.wait_with_output() {
            Ok(o) => (Ok(o.status), o.stdout, o.stderr, false),
            Err(e) => (
                Err(TradeApiError::Transport(e)),
                Vec::new(),
                Vec::new(),
                false,
            ),
        }
    };

    if cancelled {
        return Err(TradeApiError::Cancelled);
    }
    let exit_status = status_res?;
    if !exit_status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        return Err(TradeApiError::CurlFailed {
            stderr: stderr.trim().to_string(),
        });
    }

    let parsed = parse_curl_http_response(&stdout_bytes)?;
    let cooldown_429_secs = {
        let now = Instant::now();
        let mut lim = limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.finish_in_flight(bucket);
        in_flight_guard.disarm();
        lim.update_from_headers_with_start(
            bucket,
            parsed.status,
            &parsed.headers,
            started_at,
            now,
        );
        if parsed.status == 429 {
            Some(lim.remaining_cooldown_secs_at(bucket, now).unwrap_or(15))
        } else {
            None
        }
    };

    if let Some(retry) = cooldown_429_secs {
        return Err(TradeApiError::RateLimited {
            retry_after_secs: retry,
        });
    }

    Ok(parsed)
}

/// Parses raw `curl -sS -D -` output containing one or more HTTP header blocks followed by body.
pub(crate) fn parse_curl_http_response(raw: &[u8]) -> Result<HttpResponse, TradeApiError> {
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
            return Err(TradeApiError::MalformedHttpResponse(
                "Malformed HTTP response from GGG Trade API",
            ));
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
        return Err(TradeApiError::MalformedHttpResponse(
            "Unable to read HTTP status from GGG Trade API",
        ));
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
        && let Some(idx) = TradeStatsIndex::from_stats_str(&resp.body)
    {
        let _ = atomic_write_file_with(
            &trade_stats_cache_path(),
            resp.body.as_bytes(),
            AtomicWriteOptions::CACHE,
        );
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
    pub is_cancelled: Option<&'a (dyn Fn() -> bool + Sync)>,
}

pub struct LiveTradeComps {
    pub total_matches: u64,
    pub listings: Vec<MarketListing>,
    pub trade_url: String,
    pub relaxation_note: Option<String>,
    pub active_filters: Vec<PriceFilterSpec>,
}

#[derive(Deserialize)]
struct TradeSearchRespDto {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    result: Vec<String>,
    #[serde(default)]
    total: Option<u64>,
}

fn parse_trade_search_body(body: &str) -> Result<(String, Vec<String>, u64), serde_json::Error> {
    let dto: TradeSearchRespDto = serde_json::from_str(body)?;
    let query_id = dto
        .id
        .filter(|s| is_valid_trade_query_id(s))
        .unwrap_or_default();
    let ids: Vec<String> = dto
        .result
        .into_iter()
        .filter(|s| is_valid_trade_listing_id(s))
        .collect();
    let total_matches = dto.total.unwrap_or(ids.len() as u64);
    Ok((query_id, ids, total_matches))
}

#[cfg(test)]
fn parse_trade_search_response(val: &Value) -> (String, Vec<String>, u64) {
    let query_id = val
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_trade_query_id(s))
        .unwrap_or("")
        .to_string();
    let ids: Vec<String> = val
        .get("result")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| is_valid_trade_listing_id(s))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let total_matches = val
        .get("total")
        .and_then(Value::as_u64)
        .unwrap_or(ids.len() as u64);
    (query_id, ids, total_matches)
}

fn validate_trade_search_query_id(
    total_matches: u64,
    query_id: &str,
) -> Result<(), TradeApiError> {
    if total_matches > 0 && query_id.is_empty() {
        return Err(TradeApiError::InvalidQueryId);
    }
    Ok(())
}

/// Runs a rate-limit-safe GGG Trade2 search + 2-step progressive automatic relaxation (when
/// `< 5` / `< 3` results and no strict `custom_filters`) + stratified 2-batch `/fetch` (up to 20 listings).
#[allow(dead_code)]
pub fn fetch_live_comps(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
) -> Result<LiveTradeComps, TradeApiError> {
    fetch_live_comps_with_prefilters(raw_text, hdr, target_features, opts, ctx, None)
}

pub(crate) fn fetch_live_comps_with_prefilters(
    raw_text: &str,
    hdr: &ItemHeader,
    target_features: &ItemFeatures,
    opts: &PriceQueryOptions,
    ctx: &TradeSearchContext<'_>,
    prebuilt_default_filters: Option<Vec<PriceFilterSpec>>,
) -> Result<LiveTradeComps, TradeApiError> {
    validate_live_trade_target(hdr, target_features)?;

    let base_filters = match &opts.custom_filters {
        Some(custom) => custom.clone(),
        None => match prebuilt_default_filters {
            Some(cached) => cached,
            None => build_default_filters(raw_text, hdr, target_features, ctx.stats_idx, opts),
        },
    };
    let mut active_filters = base_filters.clone();

    let enc_league = percent_encode_component(ctx.league);
    let search_url = format!("{TRADE_API_BASE}/search/poe2/{enc_league}");

    let payload_0 = build_trade_query(hdr, target_features, &active_filters, opts, 0);
    let mut final_payload = payload_0.clone();
    let payload_0_str = serde_json::to_string(&payload_0)?;

    let resp_0 = trade_http_request_cancellable(
        ctx.limiter,
        "search",
        "POST",
        &search_url,
        Some(&payload_0_str),
        ctx.is_cancelled,
    )?;
    if resp_0.status != 200 {
        let ggg_msg = serde_json::from_str::<Value>(&resp_0.body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
        return Err(TradeApiError::HttpStatus {
            status: resp_0.status,
            message: ggg_msg,
        });
    }

    let (mut query_id, mut ids, mut total_matches) = parse_trade_search_body(&resp_0.body)?;
    let mut relaxation_note: Option<String> = None;

    let has_search_headroom = |min_spare: usize| {
        let mut lim = ctx.limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("search", min_spare, Instant::now())
    };

    // Single-hop rate-limit-safe fallback:
    // Step 0 (Strict AND, 1 POST) succeeds for >90% of items without wasting extra search quota.
    // Only when starved (< 3 matches) AND burst headroom has >= 2 spare tokens, fire AT MOST ONE
    // smart fallback POST so rapid inventory checks never trip GGG HTTP 429 cooldowns.
    if opts.custom_filters.is_none()
        && ids.len() < 3
        && !is_unique_rarity(&hdr.rarity)
        && (opts.same_base || base_filters.iter().any(|f| f.enabled))
        && has_search_headroom(2)
    {
        let initial_count = ids.len();
        let enabled_stat_flex_count = base_filters
            .iter()
            .filter(|f| f.enabled && !f.is_anchor && is_stat_filter_id(&f.id))
            .count();

        let (step_filters, step_code, note_prefix) = if initial_count >= 1 {
            (
                relaxed_filter_specs_with_mult(&base_filters, 0.82),
                1u8,
                "Auto-relaxed roll floors".to_string(),
            )
        } else if enabled_stat_flex_count >= 2 {
            (
                relaxed_filter_specs_with_mult(&base_filters, 0.78),
                2u8,
                format!(
                    "Auto-relaxed to match {}/{} flex mods",
                    enabled_stat_flex_count - 1,
                    enabled_stat_flex_count
                ),
            )
        } else {
            let (s3_filters, s3_label) = build_step2_filters(&base_filters, target_features);
            (s3_filters, 3u8, s3_label)
        };

        let query_filters = if step_code == 3 {
            &step_filters
        } else {
            &base_filters
        };
        let payload_rel = build_trade_query(hdr, target_features, query_filters, opts, step_code);
        if let Ok(payload_rel_str) = serde_json::to_string(&payload_rel)
            && !ctx.is_cancelled.is_some_and(|f| f())
            && let Ok(resp_rel) = trade_http_request_cancellable(
                ctx.limiter,
                "search",
                "POST",
                &search_url,
                Some(&payload_rel_str),
                ctx.is_cancelled,
            )
            && resp_rel.status == 200
            && let Ok((qid_r, ids_r, total_r)) = parse_trade_search_body(&resp_rel.body)
            && ids_r.len() > initial_count
            && (!qid_r.is_empty() || query_id.is_empty())
        {
            query_id = qid_r;
            total_matches = total_r;
            relaxation_note = Some(format!(
                "{note_prefix} ({initial_count} to {} matches)",
                ids_r.len()
            ));
            active_filters = step_filters;
            ids = ids_r;
            final_payload = payload_rel;
        }
    }

    validate_trade_search_query_id(total_matches, &query_id)?;
    let trade_url = build_trade_query_web_url(ctx.league, &final_payload, Some(&query_id));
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
    // Dispatch Batch 1 & Batch 2 concurrently in `std::thread::scope` whenever rate-limit
    // headroom allows (`>= 2` tokens), halving `/fetch` latency without risking 429s!
    let batches = select_stratified_batches(&ids);
    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    let fetch_urls: Vec<String> = batches
        .iter()
        .filter(|b| !b.is_empty())
        .map(|b| format!("{TRADE_API_BASE}/fetch/{}?query={query_id}&realm=poe2", b.join(",")))
        .collect();

    let can_parallel_fetch = fetch_urls.len() == 2 && {
        let mut lim = ctx.limiter.lock().unwrap_or_else(|e| e.into_inner());
        lim.has_burst_headroom_at("fetch", 2, Instant::now())
    };

    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }

    let responses: Vec<Result<HttpResponse, TradeApiError>> = if can_parallel_fetch {
        let lim = ctx.limiter;
        let cancel_opt = ctx.is_cancelled;
        let url0 = fetch_urls[0].as_str();
        let url1 = fetch_urls[1].as_str();
        std::thread::scope(|scope| {
            let h1 = scope.spawn(move || {
                trade_http_request_cancellable(lim, "fetch", "GET", url1, None, cancel_opt)
            });
            let r0 = trade_http_request_cancellable(lim, "fetch", "GET", url0, None, cancel_opt);
            let r1 = h1.join().unwrap_or_else(|_| {
                Err(TradeApiError::CurlFailed {
                    stderr: "GGG Trade fetch interrupted unexpectedly".to_string(),
                })
            });
            vec![r0, r1]
        })
    } else {
        let mut out = Vec::with_capacity(fetch_urls.len());
        for url in &fetch_urls {
            if ctx.is_cancelled.is_some_and(|f| f()) {
                return Err(TradeApiError::Cancelled);
            }
            let res = trade_http_request_cancellable(
                ctx.limiter,
                "fetch",
                "GET",
                url,
                None,
                ctx.is_cancelled,
            );
            let stop = !matches!(&res, Ok(r) if r.status == 200);
            out.push(res);
            if stop {
                break;
            }
        }
        out
    };
    if ctx.is_cancelled.is_some_and(|f| f()) {
        return Err(TradeApiError::Cancelled);
    }

    let mut listings: Vec<MarketListing> = Vec::with_capacity(20);
    let mut any_ok = false;
    let mut first_err: Option<TradeApiError> = None;
    for res in responses {
        match res {
            Ok(resp) if resp.status == 200 => {
                any_ok = true;
                parse_trade_fetch_body_into_in_league(
                    &resp.body,
                    &target_features.category,
                    ctx.rates_in_ex,
                    ctx.divine_ex,
                    now_epoch,
                    Some(ctx.league),
                    &mut listings,
                );
            }
            Ok(resp) => {
                if first_err.is_none() {
                    first_err = Some(TradeApiError::HttpStatus {
                        status: resp.status,
                        message: None,
                    });
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if !any_ok
        && let Some(err) = first_err
    {
        return Err(err);
    }

    Ok(LiveTradeComps {
        total_matches,
        listings,
        trade_url,
        relaxation_note,
        active_filters,
    })
}

// =============================================================================
// Typed Streaming DTOs for `/fetch` Response Parsing (Zero `serde_json::Value` DOM!)
// =============================================================================

#[derive(Deserialize)]
struct TradeFetchResponseDto {
    #[serde(default, deserialize_with = "crate::price::model_v3::de_vec_or_null")]
    result: Vec<TradeFetchEntryDto>,
}

#[derive(Deserialize)]
struct TradeFetchEntryDto {
    #[serde(
        default,
        deserialize_with = "crate::price::model_v3::de_opt_map_or_php_empty"
    )]
    listing: Option<TradeFetchListingDto>,
    #[serde(
        default,
        deserialize_with = "crate::price::model_v3::de_opt_map_or_php_empty"
    )]
    item: Option<crate::price::model_v3::TradeFetchItemDto>,
}

#[derive(Deserialize)]
struct TradeFetchPriceDto {
    #[serde(default)]
    amount: Option<f64>,
    #[serde(default)]
    currency: Option<String>,
}

#[derive(Default)]
struct TradeFetchOnlineDto {
    is_online: bool,
    is_afk: bool,
}

impl<'de> Deserialize<'de> for TradeFetchOnlineDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OnlineVis;
        impl<'de> serde::de::Visitor<'de> for OnlineVis {
            type Value = TradeFetchOnlineDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("null, bool, [], or online status object")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto::default())
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto {
                    is_online: v,
                    is_afk: false,
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchOnlineDto {
                    is_online: true,
                    is_afk: false,
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut is_afk = false;
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    if k.as_ref() == "status" {
                        if let Some(st) =
                            map.next_value::<crate::price::model_v3::OptLossyString>()?.0
                            && (st.eq_ignore_ascii_case("afk") || st.eq_ignore_ascii_case("dnd"))
                        {
                            is_afk = true;
                        }
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(TradeFetchOnlineDto {
                    is_online: true,
                    is_afk,
                })
            }
        }
        deserializer.deserialize_any(OnlineVis)
    }
}

#[derive(Default, Deserialize)]
struct TradeFetchAccountDto {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    online: Option<TradeFetchOnlineDto>,
}

#[derive(Deserialize)]
struct TradeFetchListingDto {
    #[serde(default)]
    indexed: Option<String>,
    #[serde(default)]
    fee: Option<u64>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default, deserialize_with = "crate::price::model_v3::de_bool_or_null")]
    instant_buyout: bool,
    #[serde(
        default,
        deserialize_with = "crate::price::model_v3::de_opt_map_or_php_empty"
    )]
    price: Option<TradeFetchPriceDto>,
    #[serde(
        default,
        deserialize_with = "crate::price::model_v3::de_opt_map_or_php_empty"
    )]
    account: Option<TradeFetchAccountDto>,
}

fn parse_trade_fetch_entry_dto(
    entry: &TradeFetchEntryDto,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
) -> Option<MarketListing> {
    let listing = entry.listing.as_ref()?;
    let item = entry.item.as_ref()?;

    let price_obj = listing.price.as_ref()?;
    let amount = price_obj.amount?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let currency_raw = price_obj
        .currency
        .as_deref()
        .unwrap_or("exalted")
        .trim();
    let mut cur_stack = [0u8; 32];
    let cur_owned: String;
    let currency: &str =
        if currency_raw.bytes().all(|b| !b.is_ascii_uppercase()) && currency_raw.is_ascii() {
            currency_raw
        } else if currency_raw.is_ascii() && currency_raw.len() <= cur_stack.len() {
            for (dst, &src) in cur_stack.iter_mut().zip(currency_raw.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            std::str::from_utf8(&cur_stack[..currency_raw.len()]).unwrap_or(currency_raw)
        } else {
            cur_owned = currency_raw.to_lowercase();
            &cur_owned
        };

    let unit_ex = currency_to_exalted(currency, rates_in_ex, divine_ex)?;
    let price_ex = amount * unit_ex;
    if !price_ex.is_finite() || price_ex <= 0.0 {
        return None;
    }
    let price_display = format_raw_trade_price(amount, currency, price_ex, divine_ex);

    let has_gold_fee = listing.fee.is_some_and(|f| f > 0);
    let is_securable_method = listing
        .method
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("securable") || m.eq_ignore_ascii_case("instant"));
    let is_instant = has_gold_fee || is_securable_method || listing.instant_buyout;

    let account = listing.account.as_ref();
    let account_name = account.and_then(|a| a.name.as_deref()).unwrap_or("");
    let seller_hash = if account_name.is_empty() {
        String::new()
    } else {
        sha256_hex_prefix16(account_name.as_bytes())
    };

    let (is_online, is_afk) = account
        .and_then(|a| a.online.as_ref())
        .map_or((false, false), |o| (o.is_online, o.is_afk));

    let age_hours = listing
        .indexed
        .as_deref()
        .and_then(parse_iso8601_utc_epoch)
        .map_or(1.0, |idx_ep| {
            ((now_epoch_secs - idx_ep).max(0) as f64) / 3600.0
        });
    let age_label = format_age_hours(age_hours);

    let features = ItemFeatures::from_trade_item_dto(item, fallback_category);
    let summary = features.summarize();
    let unique_name = if features.is_unique {
        item.name.as_deref()
    } else {
        None
    };
    let raw_base = item
        .base_type
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&features.base_type);
    let listing_url = league.and_then(|lg| {
        build_trade_listing_web_url(
            lg,
            account_name,
            raw_base,
            unique_name,
            features.ilvl,
            features.corrupted,
            amount,
            currency,
        )
    });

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
        listing_url,
    })
}

#[cfg(test)]
pub(crate) fn parse_trade_fetch_body_into(
    body: &str,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    out: &mut Vec<MarketListing>,
) {
    parse_trade_fetch_body_into_in_league(
        body,
        fallback_category,
        rates_in_ex,
        divine_ex,
        now_epoch_secs,
        None,
        out,
    );
}

pub(crate) fn parse_trade_fetch_body_into_in_league(
    body: &str,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
    out: &mut Vec<MarketListing>,
) {
    if let Ok(dto) = serde_json::from_str::<TradeFetchResponseDto>(body) {
        for entry in dto.result {
            if let Some(m) = parse_trade_fetch_entry_dto(
                &entry,
                fallback_category,
                rates_in_ex,
                divine_ex,
                now_epoch_secs,
                league,
            ) {
                out.push(m);
            }
        }
    } else if let Ok(v) = serde_json::from_str::<Value>(body)
        && let Some(arr) = v.get("result").and_then(Value::as_array)
    {
        for entry in arr {
            if let Some(m) = parse_trade_listing_in_league(
                entry,
                fallback_category,
                rates_in_ex,
                divine_ex,
                now_epoch_secs,
                league,
            ) {
                out.push(m);
            }
        }
    }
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

/// Converts a single GGG Trade2 `/fetch` result entry into a normalized [`MarketListing`].
#[allow(dead_code)]
pub fn parse_trade_listing(
    entry: &Value,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
) -> Option<MarketListing> {
    parse_trade_listing_in_league(
        entry,
        fallback_category,
        rates_in_ex,
        divine_ex,
        now_epoch_secs,
        None,
    )
}

fn parse_trade_listing_in_league(
    entry: &Value,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
) -> Option<MarketListing> {
    let listing = entry.get("listing")?;
    let item = entry.get("item")?;

    let price_obj = listing.get("price")?;
    let amount = price_obj.get("amount").and_then(Value::as_f64)?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let currency_raw = price_obj
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("exalted")
        .trim();
    let mut cur_stack = [0u8; 32];
    let cur_owned: String;
    let currency: &str = if currency_raw.bytes().all(|b| !b.is_ascii_uppercase()) && currency_raw.is_ascii() {
        currency_raw
    } else if currency_raw.is_ascii() && currency_raw.len() <= cur_stack.len() {
        for (dst, &src) in cur_stack.iter_mut().zip(currency_raw.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&cur_stack[..currency_raw.len()]).unwrap_or(currency_raw)
    } else {
        cur_owned = currency_raw.to_lowercase();
        &cur_owned
    };

    let unit_ex = currency_to_exalted(currency, rates_in_ex, divine_ex)?;
    let price_ex = amount * unit_ex;
    if !price_ex.is_finite() || price_ex <= 0.0 {
        return None;
    }
    let price_display = format_raw_trade_price(amount, currency, price_ex, divine_ex);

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
        sha256_hex_prefix16(account_name.as_bytes())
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
    let unique_name = if features.is_unique {
        item.get("name").and_then(Value::as_str)
    } else {
        None
    };
    let raw_base = item
        .get("baseType")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&features.base_type);
    let listing_url = league.and_then(|lg| {
        build_trade_listing_web_url(
            lg,
            account_name,
            raw_base,
            unique_name,
            features.ilvl,
            features.corrupted,
            amount,
            currency,
        )
    });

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
        listing_url,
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
        "alch" | "alchemy" => Some(
            rates_in_ex
                .get("alch")
                .or_else(|| rates_in_ex.get("alchemy"))
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(1.0),
        ),
        "regal" => Some(0.5),
        "vaal" => Some(1.5),
        "annul" | "annulment" => Some(
            rates_in_ex
                .get("annul")
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(div * 0.15),
        ),
        "chance" => Some(2.0),
        "transmute" => Some(0.15),
        "aug" | "augment" => Some(0.15),
        "wisdom" => Some(0.05),
        "scrap" | "whetstone" => Some(0.25),
        "artificers" | "artificer" => Some(0.5),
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

    let month_u32 = u32::try_from(month).ok()?;
    let day_u32 = u32::try_from(day).ok()?;
    let days = crate::platform::time::days_from_civil(year, month_u32, day_u32);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs)
}

pub(crate) fn sha256_digest(input: &[u8]) -> [u32; 8] {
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

    let compress = |h: &mut [u32; 8], chunk: &[u8; 64]| {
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

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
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
    };

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let (full_chunks, rem) = input.as_chunks::<64>();
    for chunk in full_chunks {
        compress(&mut h, chunk);
    }

    // Zero-allocation stack padding for the final 1 or 2 blocks
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_tail = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail - 8..total_tail].copy_from_slice(&bit_len.to_be_bytes());
    for chunk in tail[..total_tail].as_chunks::<64>().0 {
        compress(&mut h, chunk);
    }
    h
}

fn encode_u32_hex(words: &[u32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(words.len() * 8);
    for &w in words {
        for shift in (0..8).rev() {
            let nibble = ((w >> (shift * 4)) & 0x0f) as usize;
            out.push(HEX[nibble] as char);
        }
    }
    out
}

fn sha256_hex_prefix16(input: &[u8]) -> String {
    let h = sha256_digest(input);
    encode_u32_hex(&h[..2])
}

/// Pure-Rust FIPS 180-4 SHA-256 returning a 64-char lowercase hex digest.
pub fn sha256_hex(input: &[u8]) -> String {
    let h = sha256_digest(input);
    encode_u32_hex(&h)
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
        assert!(matches!(err, TradeApiError::RateLimited { .. }));
        assert!(err.to_string().contains("rate-limited"));

        // HTTP 429 with Retry-After sets cooldown on fetch bucket
        lim.update_from_headers_at(
            "fetch",
            429,
            &[("retry-after".to_string(), "12".to_string())],
            t0,
        );
        let err_429 = lim.check_allowed_at("fetch", t0).unwrap_err();
        assert!(matches!(err_429, TradeApiError::RateLimited { .. }));
        assert!(err_429.to_string().contains("retry in"));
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
        assert!(matches!(err, TradeApiError::InvalidQueryId));
        assert!(err.to_string().contains("unrecognized search query ID"));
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

        // Default query strictly ignores disabled filters (no equipment_filters, no misc_filters),
        // and auto-enables `req_filters.filters.lvl.max` for campaign gear so endgame Lv 65+ items
        // cannot pollute campaign shield pricing!
        let q0 = build_trade_query(&hdr, &feat, &filters, &opts, 0);
        assert!(q0["query"]["filters"].get("equipment_filters").is_none());
        assert!(q0["query"]["filters"].get("misc_filters").is_none());
        assert!(
            q0["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"]
                .as_i64()
                .is_some_and(|v| (40..=62).contains(&v)),
            "campaign shield must cap req_filters.filters.lvl.max in 40..=62: {q0}"
        );
        assert_eq!(
            q0["query"]["filters"]["type_filters"]["filters"]["rarity"]["option"],
            json!("nonunique")
        );

        // Enabling equip.ar + equip.block + type.ilvl emits them into exact Trade2 filter blocks
        // (Universal 85% default roll ratio: 153*0.85=130, 26*0.85=22)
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
            json!(130.0)
        );
        assert_eq!(
            q_custom["query"]["filters"]["equipment_filters"]["filters"]["block"]["min"],
            json!(22.0)
        );
        assert_eq!(
            q_custom["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(30)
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

        // Step 3 fallback on a 1-mod leveling shield falls back cleanly to category + type.ilvl
        let (step2_filters, step2_note) = build_step2_filters(&filters, &feat);
        assert!(step2_note.contains("iLvl"), "step2_note={step2_note}");
        let q2 = build_trade_query(&hdr, &feat, &step2_filters, &opts, 3);
        assert_eq!(
            q2["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(22)
        );
        assert!(q2["query"]["filters"].get("misc_filters").is_none());
        assert_eq!(
            q2["query"]["filters"]["type_filters"]["filters"]["category"]["option"],
            json!("armour.shield")
        );

        // Endgame 5-mod boots auto-enable top 4 high-signal filters (MS + Life + Ele Res + Chaos Res)
        // in strict AND on Step 0, and Auto-Tighten promotes Energy Shield + iLvl 82 when flooded!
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
            "endgame boots must auto-enable concise top 3 filters in strict AND"
        );

        let (eb_step2, eb_note) = build_step2_filters(&eb_filters, &eb_feat);
        assert!(eb_note.contains("core item stats"), "eb_note={eb_note}");
        let eb_s2_enabled: Vec<&PriceFilterSpec> =
            eb_step2.iter().filter(|f| f.enabled).collect();
        assert_eq!(
            eb_s2_enabled.len(),
            1,
            "step 3 fallback drops flex group down to anchor only"
        );
        assert!(eb_s2_enabled[0].is_anchor);

        // Campaign gear (Requires Level 28, iLvl 30) caps `req_filters.filters.lvl.max = 45`
        // (`(max(28, 30) + 15).clamp(40, 62)`): blocks Lv 65+ endgame dump gear without trapping
        // campaign items inside a tiny Lv 1–25 twink niche!
        let lv28_boots = "\
Item Class: Boots
Rarity: Magic
Hale Studded Boots of the Squall
--------
Evasion Rating: 102
--------
Requirements:
Level: 28
Dex: 39
--------
Item Level: 30
--------
+17 to maximum Life
+15% to Lightning Resistance
";
        let lv_hdr = parse_item_header(lv28_boots);
        let lv_feat = ItemFeatures::from_clipboard(lv28_boots);
        assert_eq!(lv_feat.req_lvl, 28);
        let lv_filters = build_default_filters(lv28_boots, &lv_hdr, &lv_feat, &idx, &opts);
        let lv_req = lv_filters
            .iter()
            .find(|f| f.id == "req.lvl_max")
            .expect("lv28 boots must have req.lvl_max");
        assert!(lv_req.enabled);
        assert_eq!(lv_req.min_value, Some(45.0));
        let lv_q0 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 0);
        assert_eq!(
            lv_q0["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
            json!(45)
        );
        let lv_q1 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 1);
        assert_eq!(
            lv_q1["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
            json!(53)
        );
        let lv_q2 = build_trade_query(&lv_hdr, &lv_feat, &lv_filters, &opts, 2);
        assert_eq!(
            lv_q2["query"]["filters"]["req_filters"]["filters"]["lvl"]["max"],
            json!(55)
        );

        // Regression test for Armageddon Salvation (Lv 17, iLvl 32 with two socketed Resist Runes):
        // removable `(rune)` resists MUST NOT inflate `features.total_ele_res` (native is only 11%),
        // and `req.lvl_max` uses `max(17, 32) + 15 = 47` instead of a tiny Lv 25 twink niche!
        let runed_chest = "\
Item Class: Body Armours
Rarity: Rare
Armageddon Salvation
Vagabond Armour
--------
Quality: +9% (augmented)
Armour: 111 (augmented)
Evasion Rating: 95 (augmented)
--------
Requires: Level 17, 17 Str, 17 Dex
--------
Sockets: S S
--------
Item Level: 32
--------
+10% to Fire Resistance (rune)
+10% to Lightning Resistance (rune)
--------
23% increased Armour and Evasion
+85 to maximum Life
+11% to Fire Resistance
1.1 Life Regeneration per second
+11 to Strength
";
        let rc_hdr = parse_item_header(runed_chest);
        let rc_feat = ItemFeatures::from_clipboard(runed_chest);
        assert_eq!(
            rc_feat.total_ele_res, 11.0,
            "socketed (rune) resists must NEVER inflate native total_ele_res"
        );
        let rc_filters = build_default_filters(runed_chest, &rc_hdr, &rc_feat, &idx, &opts);
        assert!(
            !rc_filters
                .iter()
                .any(|f| f.enabled && f.label.contains("Elemental Resistance")),
            "11% native fire res must NOT auto-enable Total Elemental Resistance: {rc_filters:?}"
        );
        let rc_req = rc_filters
            .iter()
            .find(|f| f.id == "req.lvl_max")
            .expect("campaign armour has req.lvl_max");
        assert!(rc_req.enabled);
        assert_eq!(rc_req.min_value, Some(47.0));
        // Endgame item (Requires Level 68) keeps req.lvl_max selectable (disabled) so endgame
        // mapping searches aren't artificially restricted.
        let lv68_boots = "\
Item Class: Boots
Rarity: Rare
Endgame Stride
Expert Silk Slippers
--------
Energy Shield: 140 (augmented)
--------
Requires: Level 68, 120 Int
--------
Item Level: 82
--------
30% increased Movement Speed
+92 to maximum Life
";
        let e68_hdr = parse_item_header(lv68_boots);
        let e68_feat = ItemFeatures::from_clipboard(lv68_boots);
        assert_eq!(e68_feat.req_lvl, 68);
        let e68_filters = build_default_filters(lv68_boots, &e68_hdr, &e68_feat, &idx, &opts);
        let e68_req = e68_filters
            .iter()
            .find(|f| f.id == "req.lvl_max")
            .expect("lv68 boots expose selectable req.lvl_max");
        assert!(!e68_req.enabled);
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
        assert!(
            a_feat.spirit.abs() < 1e-6,
            "removable (rune) Spirit must not pollute native ItemFeatures::spirit, got {}",
            a_feat.spirit
        );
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
        assert!(
            (rb_feat.move_speed - 25.0).abs() < 1e-6,
            "removable (rune) MS must not inflate native ItemFeatures::move_speed, got {}",
            rb_feat.move_speed
        );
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

        // Step 0 & Step 1 auto discovery MUST use strict `AND` (no premature COUNT OR-dilution!);
        // only Step 2 relaxation introduces `COUNT(n - 1)` for flex mods!
        let q_auto_s0 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 0);
        let s0_groups = q_auto_s0["query"]["stats"].as_array().expect("s0 stats");
        assert_eq!(s0_groups.len(), 1);
        assert_eq!(s0_groups[0]["type"], "and");
        assert!(
            !s0_groups.iter().any(|g| g["type"] == "count"),
            "Step 0 must match ALL enabled mods strictly via AND"
        );

        let q_auto_s1 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 1);
        let s1_groups = q_auto_s1["query"]["stats"].as_array().expect("s1 stats");
        assert_eq!(s1_groups.len(), 1);
        assert_eq!(s1_groups[0]["type"], "and");

        let q_auto_s2 = build_trade_query(&r_hdr, &r_feat, &auto_filters, &auto_opts, 2);
        let s2_groups = q_auto_s2["query"]["stats"].as_array().expect("s2 stats");
        assert!(
            s2_groups.iter().any(|g| g["type"] == "count" && g["value"]["min"] == json!(2)),
            "Step 2 relaxation should emit COUNT(min: 2 of 3) for flex mods: {s2_groups:?}"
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
            json!(82)
        );
        assert!(q_custom["query"]["filters"].get("misc_filters").is_none());

        // Legacy `misc.ilvl` also routes to `type_filters.filters.ilvl`
        let q_legacy = build_trade_query(&r_hdr, &r_feat, &legacy_ilvl_filters, &custom_opts, 0);
        assert_eq!(
            q_legacy["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"],
            json!(82)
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
            json!("normal")
        );

        let unid_rare = "Item Class: Boots\nRarity: Rare\nExpert Silk Slippers\n--------\nUnidentified\n";
        let ur_hdr = parse_item_header(unid_rare);
        let ur_feat = ItemFeatures::from_clipboard(unid_rare);
        let q_unid_rare = build_trade_query(&ur_hdr, &ur_feat, &[], &same_base_opts, 0);
        assert!(
            q_unid_rare["query"].get("type").is_none(),
            "Rare with empty hdr.base must not emit query.type"
        );
        assert_eq!(
            q_unid_rare["query"]["filters"]["misc_filters"]["filters"]["identified"]["option"],
            json!("false")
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
            is_cancelled: None,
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
                matches!(err, TradeApiError::UnsupportedTarget { .. }),
                "expected UnsupportedTarget for {clip}, got {err:?}"
            );
            assert!(
                err.to_string().contains("not supported"),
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

    #[test]
    fn from_stats_str_matches_from_stats_json_identically() {
        let payload = json!({
            "result": [
                {
                    "id": "rune",
                    "entries": [
                        { "id": "rune.stat_3981240776", "text": "+# to Spirit" }
                    ]
                },
                {
                    "id": "implicit",
                    "entries": [
                        { "id": "implicit.stat_3981240776", "text": "+# to Spirit" },
                        { "id": "implicit.stat_opt", "text": "Allocates #", "option": { "options": [{"id": 1}] } }
                    ]
                },
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_3981240776", "text": "# to Spirit" },
                        { "id": "explicit.stat_dup_spirit", "text": "# to Spirit" },
                        { "id": "explicit.stat_3299347043", "text": "+# to maximum [Life|Life]" },
                        { "id": "explicit.stat_3484657501", "text": "+# to Armour (Local)" },
                        { "id": "explicit.stat_809229260", "text": "+# to Armour" },
                        { "id": "explicit.stat_null_opt", "text": "#% increased Thorns Damage", "option": null }
                    ]
                },
                {
                    "id": "pseudo",
                    "entries": [
                        { "id": "pseudo.pseudo_total_life", "text": "+# total maximum Life" },
                        { "id": "pseudo.pseudo_total_elemental_resistance", "text": "+#% total Elemental Resistance" },
                        { "id": "pseudo.pseudo_total_chaos_resistance", "text": "+#% total Chaos Resistance" },
                        { "id": "pseudo.pseudo_total_attributes", "text": "+# total Attributes" }
                    ]
                }
            ]
        });
        let raw = serde_json::to_string(&payload).unwrap();
        let idx_str = TradeStatsIndex::from_stats_str(&raw).expect("from_stats_str");
        let idx_val = TradeStatsIndex::from_stats_json(&payload).expect("from_stats_json");

        assert_eq!(idx_str.pseudo_life, idx_val.pseudo_life);
        assert_eq!(idx_str.pseudo_ele_res, idx_val.pseudo_ele_res);
        assert_eq!(idx_str.pseudo_chaos_res, idx_val.pseudo_chaos_res);
        assert_eq!(idx_str.pseudo_attrs, idx_val.pseudo_attrs);

        for (line, cat) in [
            ("+30 to Spirit", "armour.chest"),
            ("30 to Spirit", "accessory.amulet"),
            ("+92 to maximum Life", "armour.boots"),
            ("+78 to Armour", "armour.shield"),
            ("+78 to Armour", "accessory.ring"),
            ("Allocates 1", "accessory.amulet"),
            ("15% increased Thorns Damage", "armour.shield"),
        ] {
            assert_eq!(
                idx_str.lookup_mod_for_category(line, cat),
                idx_val.lookup_mod_for_category(line, cat),
                "mismatch for ({line}, {cat})"
            );
            assert_eq!(
                idx_str.lookup_implicit_mod(line),
                idx_val.lookup_implicit_mod(line),
                "implicit mismatch for {line}"
            );
        }
    }

    #[test]
    fn rate_limiter_slow_rtt_in_flight_does_not_erase_concurrent_hits() {
        let t0 = Instant::now();
        let mut lim = TradeRateLimiter::default();
        // Bucket "search" has rule 5:10:60 (safe_limit = 3).
        // Threads A, B, C launch concurrently at t=0.0s, 0.2s, 0.4s.
        lim.begin_in_flight_at("search", t0);
        lim.begin_in_flight_at("search", t0 + Duration::from_millis(200));
        lim.begin_in_flight_at("search", t0 + Duration::from_millis(400));
        assert_eq!(lim.buckets["search"].in_flight, 3);
        assert_eq!(lim.buckets["search"].windows[&(RateScope::Ip, 10)].hits.len(), 3);

        // At t=2.5s (> 2s RTT!), Thread A returns server state `1:10:0` (captured before B & C).
        lim.finish_in_flight("search");
        assert_eq!(lim.buckets["search"].in_flight, 2);
        lim.update_from_headers_with_start(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
            ],
            t0,
            t0 + Duration::from_millis(2500),
        );

        // Active hits from A, B, C MUST all be preserved (len == 3) so Thread D at t=2.6s is blocked!
        assert_eq!(
            lim.buckets["search"].windows[&(RateScope::Ip, 10)].hits.len(),
            3,
            "slow >2s RTT response must not erase concurrent active hits"
        );
        assert!(
            lim.check_allowed_at("search", t0 + Duration::from_millis(2600)).is_err(),
            "4th request inside 10s safe_limit=3 window must be blocked"
        );

        // Even if B & C already finished (`in_flight == 0`), a delayed response for `started_at = t0`
        // must STILL never pop hits recorded at or after `t0`!
        lim.finish_in_flight("search");
        lim.finish_in_flight("search");
        assert_eq!(lim.buckets["search"].in_flight, 0);
        lim.update_from_headers_with_start(
            "search",
            200,
            &[
                ("X-Rate-Limit-Ip".to_string(), "5:10:60".to_string()),
                ("X-Rate-Limit-Ip-State".to_string(), "1:10:0".to_string()),
            ],
            t0,
            t0 + Duration::from_millis(3000),
        );
        assert_eq!(
            lim.buckets["search"].windows[&(RateScope::Ip, 10)].hits.len(),
            3
        );

        // RAII InFlightGuard decrements `in_flight` even on early error return.
        let lim_mtx = Mutex::new(TradeRateLimiter::default());
        {
            let mut g_lim = lim_mtx.lock().unwrap();
            g_lim.begin_in_flight_at("fetch", t0);
            assert_eq!(g_lim.buckets["fetch"].in_flight, 1);
        }
        {
            let _guard = InFlightGuard {
                limiter: &lim_mtx,
                bucket: "fetch",
                active: true,
            };
        }
        assert_eq!(lim_mtx.lock().unwrap().buckets["fetch"].in_flight, 0);
    }

    #[test]
    fn r06_03_04_05_07_to_14_and_typed_fetch_dto_parity() {
        // R06-03: Category-aware stat ID overrides + (Jewel) explicit suffix indexing
        let stats_payload = json!({
            "result": [
                {
                    "id": "explicit",
                    "entries": [
                        { "id": "explicit.stat_587431675", "text": "#% increased Critical Hit Chance" },
                        { "id": "explicit.stat_2375316951", "text": "#% increased Critical Hit Chance" },
                        { "id": "explicit.stat_2886964002", "text": "#% more Spell Damage" },
                        { "id": "explicit.stat_586295982", "text": "#% more Spell Damage" },
                        { "id": "explicit.stat_3217704906", "text": "#% more Spell Damage" },
                        { "id": "explicit.stat_3984865854", "text": "#% increased Spirit" },
                        { "id": "explicit.stat_1416406066", "text": "#% increased Spirit" },
                        { "id": "explicit.stat_1030153674", "text": "Recover #% of maximum Mana on Kill" },
                        { "id": "explicit.stat_1604736568", "text": "Recover #% of maximum Mana on Kill (Jewel)" },
                        { "id": "explicit.stat_2582079000", "text": "Has # Charm Slot" },
                        { "id": "explicit.stat_554899692", "text": "# Charm Slot (Global)" },
                        { "id": "explicit.stat_interior_plus", "text": "Skills which Reserve Life have +#% Efficiency" },
                        { "id": "explicit.stat_thorns", "text": "# to # Physical Thorns damage" },
                        { "id": "explicit.stat_2250533757", "text": "#% increased Movement Speed" },
                        { "id": "explicit.stat_ms_cond", "text": "#% increased Movement Speed if you haven't been Hit Recently" },
                        { "id": "explicit.stat_3981240776", "text": "+# to Spirit" },
                        { "id": "explicit.stat_spirit_cond", "text": "+# to Spirit while on Low Life" }
                    ]
                }
            ]
        });
        let idx = TradeStatsIndex::from_stats_str(&serde_json::to_string(&stats_payload).unwrap())
            .expect("stats parse");
        let id_of = |line: &str, cat: &str| {
            idx.lookup_mod_for_category(line, cat).map(|(id, _)| id)
        };
        assert_eq!(
            id_of("25% increased Critical Hit Chance", "weapon.bow").as_deref(),
            Some("explicit.stat_2375316951")
        );
        assert_eq!(
            id_of("25% increased Critical Hit Chance", "accessory.ring").as_deref(),
            Some("explicit.stat_587431675")
        );
        assert_eq!(
            id_of("30% more Spell Damage", "weapon.wand").as_deref(),
            Some("explicit.stat_586295982")
        );
        assert_eq!(
            id_of("30% more Spell Damage", "armour.focus").as_deref(),
            Some("explicit.stat_3217704906")
        );
        assert_eq!(
            id_of("20% increased Spirit", "armour.chest").as_deref(),
            Some("explicit.stat_1416406066")
        );
        assert_eq!(
            id_of("20% increased Spirit", "weapon.sceptre").as_deref(),
            Some("explicit.stat_3984865854")
        );
        assert_eq!(
            id_of("Recover 2% of maximum Mana on Kill", "jewel").as_deref(),
            Some("explicit.stat_1604736568")
        );
        assert_eq!(
            id_of("Recover 2% of maximum Mana on Kill", "accessory.ring").as_deref(),
            Some("explicit.stat_1030153674")
        );

        // R06-04: (forgemarked) stripped cleanly; R06-07: interior `+#`, `(Global)`, `Charm Slots` plural
        assert_eq!(
            id_of("+25% increased Critical Hit Chance (forgemarked)", "weapon.bow").as_deref(),
            Some("explicit.stat_2375316951")
        );
        assert_eq!(
            id_of("Has 2 Charm Slots", "accessory.belt").as_deref(),
            Some("explicit.stat_2582079000")
        );
        assert_eq!(
            id_of("Skills which Reserve Life have 15% Efficiency", "accessory.ring").as_deref(),
            Some("explicit.stat_interior_plus")
        );

        // R06-05: Prefix stripping on Normal and Unidentified Unique query.type
        let opts = PriceQueryOptions::default();
        let opts_same_base = PriceQueryOptions {
            same_base: true,
            ..Default::default()
        };
        let norm_sup = "Item Class: Bows\nRarity: Normal\nSuperior Gemini Bow\n--------\nQuality: +12%\n--------\nItem Level: 82\n";
        let q_norm = build_trade_query(
            &parse_item_header(norm_sup),
            &ItemFeatures::from_clipboard_light(norm_sup),
            &[],
            &opts_same_base,
            0,
        );
        assert_eq!(q_norm["query"]["type"], json!("Gemini Bow"));

        let unid_uniq = "Item Class: Belts\nRarity: Unique\nCorrupted Heavy Belt\n--------\nUnidentified\n--------\nCorrupted\n";
        let q_unid = build_trade_query(
            &parse_item_header(unid_uniq),
            &ItemFeatures::from_clipboard_light(unid_uniq),
            &[],
            &opts,
            0,
        );
        assert_eq!(q_unid["query"]["type"], json!("Heavy Belt"));

        // R06-08/09/10: Generic `A to B` midpoint, Alt+Ctrl+C duplicate stat aggregation,
        // and unconditional-only explicit_ms_sum / explicit_spirit_sum
        let adv_boots = "\
Item Class: Boots
Rarity: Rare
Test Step
Silk Slippers
--------
Item Level: 82
--------
{ Prefix Modifier \"A\" }
10 to 20 Physical Thorns damage
{ Prefix Modifier \"B\" }
+15(10-20) to Spirit
{ Prefix Modifier \"C\" }
+25(20-30) to Spirit
{ Suffix Modifier \"D\" }
+40 to Spirit while on Low Life
20% increased Movement Speed if you haven't been Hit Recently";
        let adv_hdr = parse_item_header(adv_boots);
        let adv_feat = ItemFeatures::from_clipboard_light(adv_boots);
        let filters = build_default_filters(adv_boots, &adv_hdr, &adv_feat, &idx, &opts);
        let thorns = filters.iter().find(|f| f.id == "explicit.stat_thorns");
        assert!(
            thorns.is_some_and(|f| (f.item_value - 15.0).abs() < 1e-6),
            "expected midpoint 15.0 for `10 to 20 Physical Thorns damage`, got {thorns:?}"
        );
        let spirit_filters: Vec<_> = filters
            .iter()
            .filter(|f| f.id == "explicit.stat_3981240776")
            .collect();
        assert_eq!(spirit_filters.len(), 1, "duplicate Alt+Ctrl+C stat_ids must aggregate");
        assert!(
            (spirit_filters[0].item_value - 40.0).abs() < 1e-6,
            "aggregated +15 and +25 Spirit must equal 40.0, got {}",
            spirit_filters[0].item_value
        );

        // R06-14 & P04-02: TradeRateLimiter remaining_cooldown_secs_at & has_burst_headroom_at
        let t0 = Instant::now();
        let mut lim = TradeRateLimiter::default();
        assert!(lim.has_burst_headroom_at("fetch", 2, t0));
        lim.update_from_headers_with_start(
            "fetch",
            429,
            &[("Retry-After".to_string(), "18".to_string())],
            t0,
            t0,
        );
        assert_eq!(lim.remaining_cooldown_secs_at("fetch", t0), Some(19));
        assert!(!lim.has_burst_headroom_at("fetch", 2, t0));

        // P04-07: Typed fetch DTO matches untyped parse_trade_listing identically
        let entry_val = json!({
            "id": "abc123",
            "listing": {
                "method": "instant",
                "indexed": "2026-12-20T12:00:00Z",
                "account": { "name": "SellerOne", "online": { "status": "online" } },
                "price": { "amount": 2.5, "currency": "divine" }
            },
            "item": {
                "name": "Dusk Stride",
                "baseType": "Silk Slippers",
                "ilvl": 82,
                "frameType": 2,
                "identified": true,
                "properties": [{ "name": "Energy Shield", "values": [["145", 1]] }],
                "explicitMods": ["30% increased Movement Speed", "+92 to maximum Life"],
                "extended": { "category": "armour", "subcategories": ["boots"] }
            }
        });
        let fetch_body = serde_json::to_string(&json!({ "result": [entry_val] })).unwrap();
        let rates_map = HashMap::from([("divine".to_string(), 300.0), ("exalted".to_string(), 1.0)]);
        let now_s = 1_797_771_600i64;
        let via_val = parse_trade_listing(&entry_val, "armour.boots", &rates_map, 300.0, now_s)
            .expect("parse_trade_listing");
        let mut via_dto = Vec::new();
        parse_trade_fetch_body_into(&fetch_body, "armour.boots", &rates_map, 300.0, now_s, &mut via_dto);
        assert_eq!(via_dto.len(), 1);
        assert!((via_dto[0].price_ex - via_val.price_ex).abs() < 1e-9);
        assert_eq!(via_dto[0].is_instant, via_val.is_instant);
        assert_eq!(via_dto[0].seller_hash, via_val.seller_hash);
        assert_eq!(
            via_dto[0].features.v3_pred.as_ref().unwrap().nat_q50_ln.to_bits(),
            via_val.features.v3_pred.as_ref().unwrap().nat_q50_ln.to_bits()
        );
    }

    #[test]
    fn p05_01_02_fetch_dto_php_quirks_fallback_and_out_of_order_rate_limit() {
        let rates_map = HashMap::from([("divine".to_string(), 300.0), ("exalted".to_string(), 1.0)]);
        let now_s = 1_797_771_600i64;

        // 1A: Exotic valid GGG/PHP shapes (object category, PHP [] on extended/online, explicit nulls,
        // numeric property values) deserialize directly via the fast typed DTO without dropping!
        let php_body = serde_json::to_string(&json!({
            "result": [
                null,
                {
                    "id": "php_quirk_1",
                    "listing": {
                        "method": "instant",
                        "instant_buyout": null,
                        "indexed": "2026-12-20T12:00:00Z",
                        "account": { "name": "PhpSeller", "online": [] },
                        "price": { "amount": 2, "currency": "divine" }
                    },
                    "item": {
                        "name": "Dusk Stride",
                        "baseType": "Silk Slippers",
                        "ilvl": 82,
                        "frameType": 2,
                        "identified": true,
                        "corrupted": null,
                        "fractured": null,
                        "category": { "armour": ["boots"] },
                        "extended": [],
                        "sockets": [null, { "type": "S", "attr": false }],
                        "properties": [
                            { "name": "Energy Shield", "values": [[145, 1]] },
                            { "name": null, "values": [42, null] }
                        ],
                        "explicitMods": [null, "30% increased Movement Speed", "+92 to maximum Life"]
                    }
                }
            ]
        }))
        .unwrap();
        assert!(
            serde_json::from_str::<TradeFetchResponseDto>(&php_body).is_ok(),
            "typed TradeFetchResponseDto must directly handle object category, PHP [], null, and numeric property values"
        );
        let mut php_out = Vec::new();
        parse_trade_fetch_body_into(&php_body, "", &rates_map, 300.0, now_s, &mut php_out);
        assert_eq!(php_out.len(), 1);
        assert_eq!(php_out[0].features.category, "armour.boots");
        assert!((php_out[0].features.es - 145.0).abs() < 1e-6);
        assert!((php_out[0].features.move_speed - 30.0).abs() < 1e-6);
        assert!((php_out[0].features.life - 92.0).abs() < 1e-6);
        assert_eq!(php_out[0].features.sockets, 1);
        assert!(php_out[0].is_online && !php_out[0].is_afk);
        assert!((php_out[0].price_ex - 600.0).abs() < 1e-6);

        // 1B: If one listing in a batch has an unexpected scalar type that breaks the typed DTO,
        // `parse_trade_fetch_body_into` falls back to serde_json::Value + parse_trade_listing
        // instead of silently dropping the entire batch!
        let fallback_body = serde_json::to_string(&json!({
            "result": [
                {
                    "id": "weird_fee",
                    "listing": {
                        "fee": "not_a_u64",
                        "indexed": "2026-12-20T12:00:00Z",
                        "account": { "name": "SellerA", "online": { "status": "online" } },
                        "price": { "amount": 50, "currency": "exalted" }
                    },
                    "item": {
                        "baseType": "Silk Slippers",
                        "ilvl": 80,
                        "frameType": 2,
                        "identified": true,
                        "explicitMods": ["25% increased Movement Speed"]
                    }
                },
                {
                    "id": "normal_2",
                    "listing": {
                        "method": "instant",
                        "indexed": "2026-12-20T12:00:00Z",
                        "account": { "name": "SellerB", "online": { "status": "online" } },
                        "price": { "amount": 1, "currency": "divine" }
                    },
                    "item": {
                        "baseType": "Silk Slippers",
                        "ilvl": 82,
                        "frameType": 2,
                        "identified": true,
                        "explicitMods": ["30% increased Movement Speed"]
                    }
                }
            ]
        }))
        .unwrap();
        assert!(
            serde_json::from_str::<TradeFetchResponseDto>(&fallback_body).is_err(),
            "test fixture must exercise the Value fallback branch"
        );
        let mut fb_out = Vec::new();
        parse_trade_fetch_body_into(
            &fallback_body,
            "armour.boots",
            &rates_map,
            300.0,
            now_s,
            &mut fb_out,
        );
        assert_eq!(
            fb_out.len(),
            2,
            "Value fallback must preserve all valid listings in the batch"
        );
        assert!((fb_out[0].price_ex - 50.0).abs() < 1e-6);
        assert!((fb_out[1].price_ex - 300.0).abs() < 1e-6);

        // 2: Out-of-order parallel /fetch responses must NOT inject phantom hits!
        // Batch 1 & Batch 2 start in parallel (hits=2, in_flight=2). Batch 2 finishes first
        // reporting server state 2:5:0 while Batch 1 is still in flight (in_flight=1).
        // `win.hits.len()` MUST stay 2 (NOT 3)!
        let t0 = Instant::now();
        let mut lim = TradeRateLimiter::default();
        let prime_hdrs = vec![
            ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "0:5:0".to_string()),
        ];
        lim.update_from_headers_with_start("fetch", 200, &prime_hdrs, t0, t0);

        let t_b1_start = t0 + Duration::from_secs(10);
        let t_b2_start = t_b1_start + Duration::from_millis(5);
        lim.begin_in_flight_at("fetch", t_b1_start);
        lim.begin_in_flight_at("fetch", t_b2_start);

        let t_b2_done = t_b2_start + Duration::from_millis(120);
        lim.finish_in_flight("fetch");
        let b2_hdrs = vec![
            ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "2:5:0".to_string()),
        ];
        lim.update_from_headers_with_start("fetch", 200, &b2_hdrs, t_b2_start, t_b2_done);
        let hits_after_b2 = lim.buckets["fetch"].windows[&(RateScope::Ip, 5)].hits.len();
        assert_eq!(
            hits_after_b2, 2,
            "Batch 2 finishing before Batch 1 must leave win.hits.len() == 2 (not 3)"
        );

        let t_b1_done = t_b2_done + Duration::from_millis(80);
        lim.finish_in_flight("fetch");
        let b1_hdrs = vec![
            ("X-Rate-Limit-Ip".to_string(), "10:5:60".to_string()),
            ("X-Rate-Limit-Ip-State".to_string(), "1:5:0".to_string()),
        ];
        lim.update_from_headers_with_start("fetch", 200, &b1_hdrs, t_b1_start, t_b1_done);
        let hits_after_b1 = lim.buckets["fetch"].windows[&(RateScope::Ip, 5)].hits.len();
        assert_eq!(
            hits_after_b1, 2,
            "Batch 1 arriving out-of-order after Batch 2 must preserve win.hits.len() == 2"
        );
    }

    #[test]
    fn trade_query_and_listing_urls_encode_exact_search_and_seller() {
        let payload = json!({
            "query": {
                "status": { "option": "available" },
                "stats": [{ "type": "and", "filters": [] }]
            },
            "sort": { "price": "asc" }
        });
        let q_url = build_trade_query_web_url("Conquerors of Wraeclast", &payload, Some("H4sIabc="));
        assert!(
            q_url.starts_with("https://www.pathofexile.com/trade2/search/poe2/Conquerors%20of%20Wraeclast?q=%7B"),
            "expected ?q= JSON URL, got {q_url}"
        );
        assert!(crate::cli::is_safe_open_url(&q_url));

        // Rare listing URL omits `name` (only Unique names are accepted by GGG Trade2) and locks seller+type+ilvl+price
        let rare_url = build_trade_listing_web_url(
            "Conquerors of Wraeclast",
            "ExileSeller#1234",
            "Superior Waxed Jacket",
            None,
            32,
            true,
            1.0,
            "divine",
        )
        .expect("rare listing URL");
        assert!(crate::cli::is_safe_open_url(&rare_url));
        let (_, q_enc) = rare_url.split_once("?q=").unwrap();
        let mut dec_bytes = Vec::with_capacity(q_enc.len());
        let qb = q_enc.as_bytes();
        let mut qi = 0;
        while qi < qb.len() {
            if qb[qi] == b'%' && qi + 2 < qb.len() {
                let hex = std::str::from_utf8(&qb[qi + 1..qi + 3]).unwrap();
                dec_bytes.push(u8::from_str_radix(hex, 16).unwrap());
                qi += 3;
            } else {
                dec_bytes.push(qb[qi]);
                qi += 1;
            }
        }
        let decoded = String::from_utf8(dec_bytes).unwrap();
        let parsed: Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(parsed["query"]["status"]["option"], "any");
        assert_eq!(parsed["query"]["type"], "Waxed Jacket");
        assert!(parsed["query"].get("name").is_none());
        assert_eq!(parsed["query"]["filters"]["trade_filters"]["filters"]["account"]["input"], "ExileSeller#1234");
        assert_eq!(parsed["query"]["filters"]["trade_filters"]["filters"]["price"]["option"], "divine");
        assert_eq!(parsed["query"]["filters"]["trade_filters"]["filters"]["price"]["min"], 1);
        assert_eq!(parsed["query"]["filters"]["type_filters"]["filters"]["ilvl"]["min"], 32);
        assert_eq!(parsed["query"]["filters"]["misc_filters"]["filters"]["corrupted"]["option"], "true");

        // Unique listing URL preserves Unique `name` + `type`
        let uniq_url = build_trade_listing_web_url(
            "Standard",
            "Seller#9",
            "Heavy Belt",
            Some("Headhunter"),
            80,
            false,
            50.0,
            "divine",
        )
        .expect("unique listing URL");
        assert!(crate::cli::is_safe_open_url(&uniq_url));
        assert!(uniq_url.contains("Headhunter"));

        // `H4sI...=` padded query IDs pass is_safe_open_url too
        assert!(crate::cli::is_safe_open_url(
            "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA3WPwYrDMA=="
        ));
    }

    #[test]
    fn trade_api_error_is_cancelled_display_and_sources() {
        use std::error::Error as _;

        let cancelled = TradeApiError::Cancelled;
        assert!(cancelled.is_cancelled());
        assert!(cancelled.source().is_none());

        let limited = TradeApiError::RateLimited {
            retry_after_secs: 15,
        };
        assert!(!limited.is_cancelled());
        assert_eq!(
            limited.to_string(),
            "GGG Trade rate-limited (retry in 15s, or use Open on Trade)"
        );

        let transport = TradeApiError::from(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "curl missing",
        ));
        assert!(!transport.is_cancelled());
        assert!(transport.source().is_some());

        let json_err = TradeApiError::from(serde_json::from_str::<Value>("{bad").unwrap_err());
        assert!(matches!(json_err, TradeApiError::Json(_)));
        assert!(json_err.source().is_some());
    }
}
