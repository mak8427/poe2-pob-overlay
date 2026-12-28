use super::risk_format::essence_tier_label;
use super::state::{CraftPoolFilter, MAX_POOL_ROWS};
use crate::craft::{
    AffixSlot, CraftTargetSpec, DeterministicCraftReport, ModPoolKind, PoolEntryView,
};
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

/// Aggregated mod-group entry for the Mod Pool Explorer (one row per rollable group).
#[derive(Debug, Clone)]
pub(crate) struct GroupedPoolEntry {
    pub best_mod_id: String,
    pub slot: AffixSlot,
    pub pool: ModPoolKind,
    pub group: String,
    pub affix_name: String,
    pub stat_line: String,
    pub best_tier_rank: u8,
    pub worst_tier_rank: u8,
    pub total_tiers: u8,
    pub rollable_tiers: usize,
    pub best_ilvl: u8,
    pub min_ilvl: u8,
    pub mod_tags: Vec<String>,
    pub trade_hashes: Vec<u64>,
    pub already_on_item_group: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PoolFilterCounts {
    pub all: usize,
    pub prefix: usize,
    pub suffix: usize,
    pub bloodmarked: usize,
    pub desecrated: usize,
    pub essences: usize,
}

pub(super) fn pool_kind_label(pool: ModPoolKind) -> &'static str {
    match pool {
        ModPoolKind::Bloodmarked => "bloodmarked",
        ModPoolKind::Veiled => "desecrated",
        ModPoolKind::Jewel => "jewel",
        ModPoolKind::Corrupted => "corrupted",
        ModPoolKind::Flask => "flask",
        ModPoolKind::Charm => "charm",
        ModPoolKind::AssassinCoin => "coin",
        ModPoolKind::Item | ModPoolKind::Unknown => "standard",
    }
}

pub(super) fn group_pool_entries<'a>(
    entries: impl IntoIterator<Item = &'a PoolEntryView>,
) -> Vec<GroupedPoolEntry> {
    let mut map: BTreeMap<(u8, u8, &str), Vec<&PoolEntryView>> = BTreeMap::new();
    for e in entries {
        let slot_ord = match e.slot {
            AffixSlot::Prefix => 0,
            AffixSlot::Suffix => 1,
            AffixSlot::Corrupted => 2,
            AffixSlot::Unknown => 3,
        };
        let pool_ord = match e.pool {
            ModPoolKind::Item => 0,
            ModPoolKind::Jewel => 1,
            ModPoolKind::Flask => 2,
            ModPoolKind::Charm => 3,
            ModPoolKind::AssassinCoin => 4,
            ModPoolKind::Veiled => 5,
            ModPoolKind::Bloodmarked => 6,
            ModPoolKind::Corrupted => 7,
            ModPoolKind::Unknown => 8,
        };
        let key_group = if e.group.is_empty() {
            e.mod_id.as_str()
        } else {
            e.group.as_str()
        };
        map.entry((slot_ord, pool_ord, key_group))
            .or_default()
            .push(e);
    }

    let mut out = Vec::with_capacity(map.len());
    for tiers in map.into_values() {
        let best = tiers
            .iter()
            .copied()
            .min_by(|a, b| {
                let ra = if a.tier_rank == 0 {
                    u8::MAX
                } else {
                    a.tier_rank
                };
                let rb = if b.tier_rank == 0 {
                    u8::MAX
                } else {
                    b.tier_rank
                };
                ra.cmp(&rb)
                    .then_with(|| b.required_ilvl.cmp(&a.required_ilvl))
                    .then_with(|| a.mod_id.cmp(&b.mod_id))
            })
            .expect("group has at least one entry");
        let worst_tier_rank = tiers
            .iter()
            .map(|e| e.tier_rank)
            .filter(|&r| r > 0)
            .max()
            .unwrap_or(best.tier_rank);
        let min_ilvl = tiers
            .iter()
            .map(|e| e.required_ilvl)
            .min()
            .unwrap_or(best.required_ilvl);
        let blocked = tiers.iter().any(|e| e.already_on_item_group);
        out.push(GroupedPoolEntry {
            best_mod_id: best.mod_id.clone(),
            slot: best.slot,
            pool: best.pool,
            group: best.group.clone(),
            affix_name: best.affix_name.clone(),
            stat_line: best.stat_line.clone(),
            best_tier_rank: best.tier_rank,
            worst_tier_rank,
            total_tiers: best.total_tiers,
            rollable_tiers: tiers.len(),
            best_ilvl: best.required_ilvl,
            min_ilvl,
            mod_tags: best.mod_tags.clone(),
            trade_hashes: best.trade_hashes.clone(),
            already_on_item_group: blocked,
        });
    }

    out.sort_by(|a, b| {
        a.already_on_item_group
            .cmp(&b.already_on_item_group)
            .then_with(|| b.best_ilvl.cmp(&a.best_ilvl))
            .then_with(|| a.best_tier_rank.cmp(&b.best_tier_rank))
            .then_with(|| a.stat_line.cmp(&b.stat_line))
    });
    out
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedPoolEntry {
    pub entry: GroupedPoolEntry,
    pub clean_stat: String,
    pub tier_label: String,
    pub ilvl_label: String,
    pub search_haystack: String,
}

#[derive(Debug, Clone)]
pub(crate) struct IndexedEssenceEntry {
    pub essence_idx: usize,
    pub applies_to_current_rarity: bool,
    pub clean_stat: String,
    pub tier_label: &'static str,
    pub search_haystack: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CachedPoolIndex {
    pub report_ptr: usize,
    pub counts: PoolFilterCounts,
    pub all: Vec<IndexedPoolEntry>,
    /// Pre-sorted guaranteed Essences (`usable` first, then alphabetical by essence name),
    /// with precomputed clean stat strings and lowercase search haystacks.
    pub essences: Vec<IndexedEssenceEntry>,
    /// Indices into `all` for base-rollable (`Item`/`Jewel`/`Flask`/`Charm`) pool entries,
    /// pre-sorted by `target_priority_score` descending so `suggest_extra_targets_from_index`
    /// and the Virtual Bench picker avoid rebuilding `group_pool_entries` on every click.
    pub item_priority_indices: Vec<usize>,
}

impl CachedPoolIndex {
    pub(crate) fn build(report: &Rc<DeterministicCraftReport>) -> Self {
        let grouped = group_pool_entries(
            report
                .prefix_pool
                .iter()
                .chain(report.suffix_pool.iter())
                .chain(report.bloodmarked_pool.iter()),
        );
        let mut counts = PoolFilterCounts {
            essences: report.available_essences.len(),
            ..PoolFilterCounts::default()
        };
        let mut all = Vec::with_capacity(grouped.len());
        let mut item_priority_indices = Vec::new();
        for entry in grouped {
            counts.all += 1;
            if entry.pool == ModPoolKind::Bloodmarked {
                counts.bloodmarked += 1;
            } else {
                match entry.slot {
                    AffixSlot::Prefix => counts.prefix += 1,
                    AffixSlot::Suffix => counts.suffix += 1,
                    _ => {}
                }
                if entry.pool == ModPoolKind::Veiled {
                    counts.desecrated += 1;
                }
            }
            let is_item_pool = matches!(
                entry.pool,
                ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
            );
            let clean_stat = clean_pool_stat_display(&entry.stat_line);
            let tier_label = if entry.best_tier_rank > 0 && entry.total_tiers > 0 {
                if entry.worst_tier_rank > entry.best_tier_rank {
                    format!(
                        "T{}-T{}/{}",
                        entry.best_tier_rank, entry.worst_tier_rank, entry.total_tiers
                    )
                } else {
                    format!("T{}/{}", entry.best_tier_rank, entry.total_tiers)
                }
            } else {
                format!("{}t", entry.rollable_tiers)
            };
            let ilvl_label = if entry.min_ilvl < entry.best_ilvl {
                format!("iLv {}-{}", entry.min_ilvl, entry.best_ilvl)
            } else {
                format!("iLv {}", entry.best_ilvl)
            };
            let mut hay = String::with_capacity(
                entry.stat_line.len() + entry.group.len() + entry.affix_name.len() + 32,
            );
            hay.push_str(&entry.stat_line.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.group.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.affix_name.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&entry.slot.short_label().to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(pool_kind_label(entry.pool));
            for tag in &entry.mod_tags {
                hay.push('\x1f');
                hay.push_str(&tag.to_ascii_lowercase());
            }
            let idx = all.len();
            all.push(IndexedPoolEntry {
                entry,
                clean_stat,
                tier_label,
                ilvl_label,
                search_haystack: hay,
            });
            if is_item_pool {
                item_priority_indices.push(idx);
            }
        }
        item_priority_indices
            .sort_by_key(|&i| std::cmp::Reverse(target_priority_score(&all[i].entry)));

        let mut ess_order: Vec<usize> = (0..report.available_essences.len()).collect();
        ess_order.sort_by(|&a, &b| {
            let ea = &report.available_essences[a];
            let eb = &report.available_essences[b];
            eb.applies_to_current_rarity
                .cmp(&ea.applies_to_current_rarity)
                .then_with(|| ea.essence_name.cmp(&eb.essence_name))
        });
        let mut essences = Vec::with_capacity(ess_order.len());
        for essence_idx in ess_order {
            let ess = &report.available_essences[essence_idx];
            let clean_stat = clean_pool_stat_display(&ess.guaranteed_stat);
            let tier_label = essence_tier_label(ess.tier);
            let mut hay = String::with_capacity(
                ess.essence_name.len() + ess.guaranteed_stat.len() + tier_label.len() + 16,
            );
            hay.push_str(&ess.essence_name.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&ess.guaranteed_stat.to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&ess.mod_slot.short_label().to_ascii_lowercase());
            hay.push('\x1f');
            hay.push_str(&tier_label.to_ascii_lowercase());
            essences.push(IndexedEssenceEntry {
                essence_idx,
                applies_to_current_rarity: ess.applies_to_current_rarity,
                clean_stat,
                tier_label,
                search_haystack: hay,
            });
        }

        Self {
            report_ptr: Rc::as_ptr(report) as usize,
            counts,
            all,
            essences,
            item_priority_indices,
        }
    }

    pub(crate) fn filter_indices(&self, filter: CraftPoolFilter, query: &str) -> Vec<usize> {
        if filter == CraftPoolFilter::Essences {
            return Vec::new();
        }
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        let mut out = Vec::with_capacity(self.all.len().min(MAX_POOL_ROWS));
        for (idx, item) in self.all.iter().enumerate() {
            let e = &item.entry;
            let pass_filter = match filter {
                CraftPoolFilter::All => true,
                CraftPoolFilter::Prefix => {
                    e.pool != ModPoolKind::Bloodmarked && e.slot == AffixSlot::Prefix
                }
                CraftPoolFilter::Suffix => {
                    e.pool != ModPoolKind::Bloodmarked && e.slot == AffixSlot::Suffix
                }
                CraftPoolFilter::Bloodmarked => e.pool == ModPoolKind::Bloodmarked,
                CraftPoolFilter::Desecrated => {
                    e.pool == ModPoolKind::Veiled
                        && matches!(e.slot, AffixSlot::Prefix | AffixSlot::Suffix)
                }
                CraftPoolFilter::Essences => false,
            };
            if !pass_filter {
                continue;
            }
            if !tokens.is_empty()
                && !tokens
                    .iter()
                    .all(|tok| item.search_haystack.contains(tok.as_str()))
            {
                continue;
            }
            out.push(idx);
        }
        out
    }
}

/// Converts a grouped pool entry into a clean `CraftTargetSpec` for the MDP planner.
pub(crate) fn pool_entry_to_target_spec(
    entry: &GroupedPoolEntry,
    report: &DeterministicCraftReport,
    min_tier: u8,
) -> CraftTargetSpec {
    let tier = if entry.total_tiers <= 1 {
        1
    } else {
        min_tier.clamp(1, 3)
    };
    let min_ilvl = resolve_target_min_ilvl(report, &entry.group, entry.slot, tier);
    CraftTargetSpec {
        group: entry.group.clone(),
        label: short_target_label(&entry.stat_line, &entry.group),
        affix_type: entry.slot,
        min_tier: tier,
        min_ilvl,
        essence_mod_id: None,
        trade_hashes: entry
            .trade_hashes
            .iter()
            .map(|h| format!("explicit.stat_{h}"))
            .collect(),
        min_roll_floor: None,
    }
}

pub(super) fn resolve_target_min_ilvl(
    report: &DeterministicCraftReport,
    group: &str,
    slot: AffixSlot,
    min_tier: u8,
) -> u8 {
    let primary: &[PoolEntryView] = match slot {
        AffixSlot::Prefix => &report.prefix_pool,
        AffixSlot::Suffix => &report.suffix_pool,
        _ => &report.prefix_pool,
    };
    let extra: &[PoolEntryView] = match slot {
        AffixSlot::Prefix => &[],
        _ => &report.bloodmarked_pool,
    };
    let mut min_lvl = 0u8;
    for e in primary.iter().chain(extra.iter()) {
        if e.group.eq_ignore_ascii_case(group)
            && (min_tier == 0 || e.tier_rank == 0 || e.tier_rank <= min_tier)
            && (min_lvl == 0 || e.required_ilvl < min_lvl)
        {
            min_lvl = e.required_ilvl;
        }
    }
    min_lvl
}

/// Replaces raw GGG/PoB Lua stat format placeholders (e.g. `{0:+}%` -> `+#%`, `{0}` -> `#`)
/// so Desecrated/pool/Essence descriptions read cleanly in the HUD.
pub(crate) fn clean_pool_stat_display(s: &str) -> String {
    if !s.contains('{') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel_close) = s[i + 1..].find('}')
        {
            let close = i + 1 + rel_close;
            let inner = &s[i + 1..close];
            let (idx_part, fmt_opt) = match inner.split_once(':') {
                Some((a, b)) => (a, Some(b)),
                None => (inner, None),
            };
            let valid_idx = !idx_part.is_empty() && idx_part.bytes().all(|b| b.is_ascii_digit());
            let valid_fmt = fmt_opt.is_none_or(|f| !f.contains(' ') && !f.contains('{'));
            if valid_idx && valid_fmt {
                if fmt_opt.is_some_and(|f| f.starts_with('+')) {
                    out.push_str("+#");
                } else {
                    out.push('#');
                }
                if fmt_opt.is_some_and(|f| f.contains('%')) && !s[close + 1..].starts_with('%') {
                    out.push('%');
                }
                i = close + 1;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn short_target_label(stat_line: &str, group: &str) -> String {
    let sanitized = clean_pool_stat_display(stat_line);
    let stat_line = sanitized.as_str();
    let low = stat_line.to_ascii_lowercase();
    if low.contains("movement speed") {
        return "Move Speed".to_string();
    }
    if low.contains("maximum life") && !low.contains("energy shield") {
        return "Max Life".to_string();
    }
    if low.contains("to spirit") {
        return "Spirit".to_string();
    }
    if low.contains("fire resistance") && !low.contains("all elemental") {
        return "Fire Res".to_string();
    }
    if low.contains("cold resistance") && !low.contains("all elemental") {
        return "Cold Res".to_string();
    }
    if low.contains("lightning resistance") && !low.contains("all elemental") {
        return "Light Res".to_string();
    }
    if low.contains("chaos resistance") {
        return "Chaos Res".to_string();
    }
    if low.contains("all elemental resistances") {
        return "All Ele Res".to_string();
    }
    if low.contains("to level of all") {
        if let Some(pos) = stat_line.find("all ") {
            let tail = &stat_line[pos + 4..];
            let clean = tail
                .trim_end_matches("Skills")
                .trim_end_matches("Gems")
                .trim();
            if !clean.is_empty() {
                return format!("+{clean} Lvl");
            }
        }
        return "+Skill Lvl".to_string();
    }
    let is_hybrid = stat_line.contains(" / ");
    if low.contains("increased physical damage") && !low.contains("accuracy") && !is_hybrid {
        return "Phys %".to_string();
    }
    if low.contains("increased energy shield")
        && !low.contains("evasion")
        && !low.contains("armour")
        && !is_hybrid
    {
        return "ES %".to_string();
    }
    if low.contains("increased armour") && !low.contains("evasion") && !low.contains("energy") {
        if low.contains("stun threshold") {
            return "Armour % / Stun".to_string();
        }
        if !is_hybrid {
            return "Armour %".to_string();
        }
    }
    if low.contains("increased evasion")
        && !low.contains("armour")
        && !low.contains("energy")
        && !is_hybrid
    {
        return "Evasion %".to_string();
    }
    if low.contains("to armour")
        && !low.contains("increased")
        && !low.contains("elemental")
        && !is_hybrid
    {
        return "Flat Armour".to_string();
    }
    if low.contains("attack speed") {
        return "Atk Speed".to_string();
    }
    if low.contains("cast speed") {
        return "Cast Speed".to_string();
    }
    if low.contains("critical hit chance") {
        return "Crit Chance".to_string();
    }
    if low.contains("critical damage bonus") {
        return "Crit Bonus".to_string();
    }
    if low.contains("maximum mana") {
        return "Max Mana".to_string();
    }
    if low.contains("spell damage") {
        return "Spell Dmg".to_string();
    }
    let clean = stat_line.split(" / ").next().unwrap_or(group).trim();
    let trimmed: String = clean.chars().take(24).collect();
    if trimmed.is_empty() {
        group.to_string()
    } else {
        trimmed
    }
}

fn target_priority_score(entry: &GroupedPoolEntry) -> i32 {
    let low = entry.stat_line.to_ascii_lowercase();
    let mut score = 0;
    if matches!(
        entry.pool,
        ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
    ) {
        score += 30;
    } else if entry.pool == ModPoolKind::Veiled {
        score += 5;
    } else {
        score -= 40;
    }
    if !entry.trade_hashes.is_empty() {
        score += 20;
    }
    if entry.already_on_item_group {
        score += 15;
    }
    if low.contains("to level of all")
        || low.contains("movement speed")
        || low.contains("to spirit")
    {
        score += 60;
    } else if low.contains("maximum life")
        || low.contains("increased physical damage")
        || low.contains("increased energy shield")
        || low.contains("increased armour")
        || low.contains("increased evasion")
        || low.contains("spell damage")
    {
        score += 45;
    } else if low.contains("chaos resistance")
        || low.contains("all elemental resistances")
        || low.contains("fire resistance")
        || low.contains("cold resistance")
        || low.contains("lightning resistance")
        || low.contains("attack speed")
        || low.contains("cast speed")
        || low.contains("critical")
    {
        score += 35;
    } else if low.contains("light radius")
        || low.contains("thorns")
        || low.contains("reduced attribute")
    {
        score -= 50;
    }
    score + (entry.best_ilvl as i32) / 4
}

/// Auto-seeds 2–3 high-value craft target specs from the item's rollable pool so the player can
/// click `Solve Plan` immediately.
pub(crate) fn seed_default_targets(report: &DeterministicCraftReport) -> Vec<CraftTargetSpec> {
    let mut pre = group_pool_entries(report.prefix_pool.iter().filter(|e| {
        matches!(
            e.pool,
            ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
        )
    }));
    let mut suf = group_pool_entries(report.suffix_pool.iter().filter(|e| {
        matches!(
            e.pool,
            ModPoolKind::Item | ModPoolKind::Jewel | ModPoolKind::Flask | ModPoolKind::Charm
        )
    }));
    pre.sort_by_key(|a| std::cmp::Reverse(target_priority_score(a)));
    suf.sort_by_key(|a| std::cmp::Reverse(target_priority_score(a)));

    let mut out = Vec::new();
    for entry in pre.into_iter().take(2) {
        out.push(pool_entry_to_target_spec(&entry, report, 2));
    }
    if let Some(entry) = suf.into_iter().next() {
        out.push(pool_entry_to_target_spec(&entry, report, 2));
    }
    out.truncate(3);
    out
}

pub(super) fn suggest_extra_targets_from_index<'a>(
    pool_index: &'a CachedPoolIndex,
    selected: &[CraftTargetSpec],
    limit: usize,
) -> Vec<&'a GroupedPoolEntry> {
    let mut seen_labels: HashSet<String> = selected
        .iter()
        .map(|t| t.label.trim().to_ascii_lowercase())
        .collect();
    let mut picked = Vec::with_capacity(limit);
    for &idx in &pool_index.item_priority_indices {
        let e = &pool_index.all[idx].entry;
        if selected
            .iter()
            .any(|t| t.group.eq_ignore_ascii_case(&e.group) && t.affix_type == e.slot)
        {
            continue;
        }
        let lbl_key = short_target_label(&e.stat_line, &e.group).to_ascii_lowercase();
        if seen_labels.insert(lbl_key) {
            picked.push(e);
            if picked.len() >= limit {
                break;
            }
        }
    }
    picked
}
