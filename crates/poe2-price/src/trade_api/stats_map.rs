use super::stats_index::{
    normalize_cleaned_into, normalize_mod_template_into, strip_jewel_suffix, strip_local_suffix,
};
use poe2_core::affix::is_property_line;
use poe2_core::item_text::strip_bracket_markup_into;
use std::borrow::Cow;
use std::sync::Arc;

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
pub(super) fn fast_is_property_line(trimmed: &str) -> bool {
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
pub(super) struct CompactStrMap {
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
pub(super) struct BuildMap {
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
    pub(super) fn get(&self, arena: &str, key: &str) -> Option<u32> {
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
        self.slots
            .iter()
            .copied()
            .filter(|s| s.rec_idx != EMPTY_REC)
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
pub(super) fn write_unsigned_norm_into(norm: &str, out: &mut String) {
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
pub(super) struct TradeStatsTables {
    arena: Box<str>,
    records: Box<[StatRec]>,
    pub(super) by_norm: CompactStrMap,
    pub(super) by_unsigned_fallback: CompactStrMap,
    pub(super) local_explicit_norm: CompactStrMap,
    pub(super) local_explicit_unsigned_fallback: CompactStrMap,
    pub(super) jewel_explicit_norm: CompactStrMap,
    pub(super) jewel_explicit_unsigned_fallback: CompactStrMap,
    pub(super) implicit_norm: CompactStrMap,
    pub(super) implicit_unsigned_fallback: CompactStrMap,
}

impl TradeStatsTables {
    #[inline]
    pub(super) fn lookup_pair(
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

pub(super) struct TradeStatsBuilder {
    pub(super) key_arena: String,
    val_arena: String,
    records: Vec<StatRec>,
    pub(super) by_norm: BuildMap,
    pub(super) by_unsigned: BuildMap,
    pub(super) local_norm: BuildMap,
    pub(super) local_unsigned: BuildMap,
    pub(super) jewel_norm: BuildMap,
    pub(super) jewel_unsigned: BuildMap,
    implicit_norm: BuildMap,
    implicit_unsigned: BuildMap,
    pub(super) disp_buf: String,
    pub(super) clean_buf: String,
    pub(super) norm_buf: String,
    pub(super) uns_buf: String,
    signed_buf: String,
}

impl TradeStatsBuilder {
    pub(super) fn new(estimated_entries: usize) -> Self {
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

    pub(super) fn insert_entry(&mut self, id: &str, raw_text: &str, overwrite: bool) {
        self.prepare_disp_and_norm(raw_text);
        self.insert_entry_prepared(id, overwrite, false);
    }

    pub(super) fn insert_entry_and_maybe_implicit(
        &mut self,
        id: &str,
        raw_text: &str,
        is_implicit: bool,
    ) {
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
            self.by_norm.insert_with_hash(
                &mut self.key_arena,
                &self.norm_buf,
                h_norm,
                rec_idx,
                overwrite,
            );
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
            self.implicit_norm.insert_with_hash(
                &mut self.key_arena,
                &self.norm_buf,
                h_norm,
                rec_idx,
                false,
            );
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

    pub(super) fn insert_explicit_canonical(&mut self, id: &str, raw_text: &str) {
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
            self.by_norm.insert_with_hash(
                &mut self.key_arena,
                &self.norm_buf,
                h_norm,
                rec_idx,
                true,
            );
        }
        if replace_uns_in_norm {
            self.by_norm
                .insert_with_hash(&mut self.key_arena, &self.uns_buf, h_uns, rec_idx, true);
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

    pub(super) fn insert_local_explicit_entry(&mut self, id: &str, raw_text: &str) {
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
            self.local_norm.insert_with_hash(
                &mut self.key_arena,
                &self.norm_buf,
                h_norm,
                rec_idx,
                false,
            );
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

    pub(super) fn insert_jewel_explicit_entry(&mut self, id: &str, raw_text: &str) {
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
            self.jewel_norm.insert_with_hash(
                &mut self.key_arena,
                &self.norm_buf,
                h_norm,
                rec_idx,
                false,
            );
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

    pub(super) fn finish(self) -> Arc<TradeStatsTables> {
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
        let imp_uns_slots = collect_filtered_uns(
            &self.implicit_norm,
            &self.implicit_unsigned,
            &self.key_arena,
        );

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
