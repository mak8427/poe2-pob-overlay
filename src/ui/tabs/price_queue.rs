use crate::types::{
    AngeSafetyInfo, AutoFixOption, BuildBreakageReport, ComparisonResult, PriceEstimate,
};
use crate::ui::OverlayUi;
use crate::ui::format::{format_price_ex, rule, wrap_scroll_scaled};
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{
    RichTooltip, explain_ange_safety, explain_build_breakage, explain_dump_queue_button,
};
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Label, Orientation, SizeGroup, SizeGroupMode};
use std::cell::RefCell;
use std::rc::Rc;

/// Maximum session items retained in the Batch Dump-Tab Triage Queue.
pub(crate) const DUMP_QUEUE_CAP: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DumpQueueSort {
    #[default]
    SafePrice,
    Upgrade,
    CraftBase,
}

/// Session-scoped priced/compared item logged automatically for Ange Dump-Tab triage.
#[derive(Debug, Clone)]
pub(crate) struct DumpQueueEntry {
    pub candidate_raw: String,
    pub item_name: String,
    pub base_name: String,
    pub slot: String,
    pub verdict_badge: String,
    pub safe_floor_ex: f64,
    pub fair_ex: f64,
    pub divine_ex_rate: f64,
    pub is_sleeper: bool,
    pub sleeper_tag: Option<String>,
    pub craft_base_badge: Option<String>,
    pub upgrade_score: f64,
}

impl DumpQueueEntry {
    pub(crate) fn effective_safe_ex(&self) -> f64 {
        if self.safe_floor_ex.is_finite() && self.safe_floor_ex > 0.0 {
            self.safe_floor_ex
        } else if self.fair_ex.is_finite() && self.fair_ex > 0.0 {
            self.fair_ex
        } else {
            0.0
        }
    }

    pub(crate) fn is_divine_plus(&self) -> bool {
        let div = if self.divine_ex_rate.is_finite() && self.divine_ex_rate > 1.0 {
            self.divine_ex_rate
        } else {
            100.0
        };
        self.effective_safe_ex() >= div
    }
}

/// Session-scoped Batch Dump-Tab Triage Queue (deduplicated by `candidate_raw`, capped at 40).
#[derive(Debug, Default)]
pub(crate) struct PriceQueueUiState {
    pub expanded: bool,
    pub sort: DumpQueueSort,
    pub entries: Vec<DumpQueueEntry>,
}

impl PriceQueueUiState {
    pub(crate) fn collapse(&mut self) -> bool {
        if self.expanded {
            self.expanded = false;
            true
        } else {
            false
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    /// Logs or refreshes an item from a `ComparisonResult` (`show_result`).
    pub(crate) fn upsert_from_result(&mut self, res: &ComparisonResult) {
        if res.candidate_raw.trim().is_empty() || res.waystone.is_some() {
            return;
        }
        let has_usable_price = res
            .price
            .as_ref()
            .is_some_and(|p| p.loading || (p.ok && (p.fair_ex > 0.0 || p.ange_safety.is_some())));
        let has_gear_eval = res.ok && !res.slots.is_empty();
        if !has_gear_eval && !has_usable_price {
            return;
        }

        let item_name = if !res.item_header.name.trim().is_empty() {
            res.item_header.name.trim().to_string()
        } else if !res.item_meta.item_name.trim().is_empty() {
            res.item_meta.item_name.trim().to_string()
        } else if let Some(p) = &res.price
            && !p.item_name.trim().is_empty()
        {
            p.item_name.trim().to_string()
        } else {
            "Item".to_string()
        };

        let base_name = if !res.item_header.base.trim().is_empty() {
            res.item_header.base.trim().to_string()
        } else if !res.item_meta.base_name.trim().is_empty() {
            res.item_meta.base_name.trim().to_string()
        } else {
            res.price
                .as_ref()
                .map(|p| p.base_name.trim().to_string())
                .unwrap_or_default()
        };

        let best_eval = res
            .slots
            .get(res.best_slot_index.min(res.slots.len().saturating_sub(1)));

        let slot = best_eval
            .map(|e| e.slot.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| res.item_header.item_class.trim().to_string());

        let verdict_badge = if let Some(ev) = best_eval {
            if let Some(tr) = &ev.tier_report
                && !tr.label.trim().is_empty()
            {
                tr.label.trim().to_string()
            } else if !ev.badge.trim().is_empty() {
                ev.badge.trim().to_string()
            } else {
                ev.verdict.trim().to_string()
            }
        } else if res.price_only {
            "MARKET".to_string()
        } else {
            String::new()
        };

        let upgrade_score = best_eval
            .map(|ev| {
                ev.tier_report
                    .as_ref()
                    .map(|t| t.net_score)
                    .filter(|v| v.is_finite())
                    .unwrap_or(if ev.score.is_finite() {
                        ev.score
                    } else {
                        f64::NEG_INFINITY
                    })
            })
            .unwrap_or(f64::NEG_INFINITY);

        let craft_base_badge = res
            .base_craft_hint
            .as_ref()
            .filter(|h| h.worth_crafting)
            .map(|h| {
                let b = h.badge.trim();
                if b.is_empty() {
                    format!("iLv {} BASE", h.ilvl)
                } else {
                    b.to_string()
                }
            });

        let (safe_floor_ex, fair_ex, divine_ex_rate, is_sleeper, sleeper_tag) =
            extract_price_fields(res.price.as_ref());

        let entry = DumpQueueEntry {
            candidate_raw: res.candidate_raw.clone(),
            item_name,
            base_name,
            slot,
            verdict_badge,
            safe_floor_ex,
            fair_ex,
            divine_ex_rate,
            is_sleeper,
            sleeper_tag,
            craft_base_badge,
            upgrade_score,
        };

        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.candidate_raw == res.candidate_raw)
        {
            let prev = self.entries.remove(pos);
            let mut merged = entry;
            let incoming_loading = res.price.as_ref().is_some_and(|p| p.loading);
            // Preserve previously confirmed live Safe Ange valuation if the new show arrived
            // with a loading placeholder (including Stage 0 offline estimate) or unpriced miss.
            if prev.effective_safe_ex() > 0.0
                && (incoming_loading || merged.effective_safe_ex() <= 0.0)
            {
                merged.safe_floor_ex = prev.safe_floor_ex;
                merged.fair_ex = prev.fair_ex;
                merged.divine_ex_rate = prev.divine_ex_rate;
                merged.is_sleeper = merged.is_sleeper || prev.is_sleeper;
                if merged.sleeper_tag.is_none() {
                    merged.sleeper_tag = prev.sleeper_tag;
                }
            }
            self.entries.push(merged);
        } else {
            self.entries.push(entry);
            while self.entries.len() > DUMP_QUEUE_CAP {
                self.entries.remove(0);
            }
        }
    }

    /// Updates a queued entry's valuation in-place when async `PriceUpdate` finishes,
    /// or upserts a minimal market entry when a non-loading valid valuation arrives for an item
    /// that was not yet queued.
    pub(crate) fn update_price(&mut self, candidate_raw: &str, est: &PriceEstimate) -> bool {
        if candidate_raw.trim().is_empty() || !est.ok {
            return false;
        }
        let (safe_floor_ex, fair_ex, divine_ex_rate, is_sleeper, sleeper_tag) =
            extract_price_fields(Some(est));
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.candidate_raw == candidate_raw)
        {
            if est.loading && entry.effective_safe_ex() > 0.0 {
                return false;
            }
            entry.safe_floor_ex = safe_floor_ex;
            entry.fair_ex = fair_ex;
            entry.divine_ex_rate = divine_ex_rate;
            entry.is_sleeper = is_sleeper;
            entry.sleeper_tag = sleeper_tag;
            return true;
        }
        if est.loading || (safe_floor_ex <= 0.0 && fair_ex <= 0.0) {
            return false;
        }
        let item_name = if !est.item_name.trim().is_empty() {
            est.item_name.trim().to_string()
        } else if !est.base_name.trim().is_empty() {
            est.base_name.trim().to_string()
        } else {
            "Item".to_string()
        };
        let base_name = est.base_name.trim().to_string();
        self.entries.push(DumpQueueEntry {
            candidate_raw: candidate_raw.to_string(),
            item_name,
            base_name,
            slot: String::new(),
            verdict_badge: "MARKET".to_string(),
            safe_floor_ex,
            fair_ex,
            divine_ex_rate,
            is_sleeper,
            sleeper_tag,
            craft_base_badge: None,
            upgrade_score: f64::NEG_INFINITY,
        });
        while self.entries.len() > DUMP_QUEUE_CAP {
            self.entries.remove(0);
        }
        true
    }

    /// Returns queue entries sorted according to `self.sort`.
    pub(crate) fn sorted_entries(&self) -> Vec<&DumpQueueEntry> {
        let mut out: Vec<&DumpQueueEntry> = self.entries.iter().collect();
        match self.sort {
            DumpQueueSort::SafePrice => {
                out.sort_by(|a, b| {
                    b.effective_safe_ex()
                        .total_cmp(&a.effective_safe_ex())
                        .then_with(|| b.is_sleeper.cmp(&a.is_sleeper))
                        .then_with(|| b.fair_ex.total_cmp(&a.fair_ex))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
            DumpQueueSort::Upgrade => {
                out.sort_by(|a, b| {
                    b.upgrade_score
                        .is_finite()
                        .cmp(&a.upgrade_score.is_finite())
                        .then_with(|| b.upgrade_score.total_cmp(&a.upgrade_score))
                        .then_with(|| b.effective_safe_ex().total_cmp(&a.effective_safe_ex()))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
            DumpQueueSort::CraftBase => {
                out.sort_by(|a, b| {
                    b.craft_base_badge
                        .is_some()
                        .cmp(&a.craft_base_badge.is_some())
                        .then_with(|| b.is_sleeper.cmp(&a.is_sleeper))
                        .then_with(|| b.effective_safe_ex().total_cmp(&a.effective_safe_ex()))
                        .then_with(|| a.item_name.cmp(&b.item_name))
                });
            }
        }
        out
    }
}

fn extract_price_fields(price: Option<&PriceEstimate>) -> (f64, f64, f64, bool, Option<String>) {
    let Some(p) = price.filter(|p| p.ok) else {
        return (0.0, 0.0, 100.0, false, None);
    };
    let div_rate = if p.divine_ex_rate.is_finite() && p.divine_ex_rate > 1.0 {
        p.divine_ex_rate
    } else {
        100.0
    };
    let fair_ex = if p.fair_ex.is_finite() && p.fair_ex > 0.0 {
        p.fair_ex
    } else {
        0.0
    };
    let (safe_floor_ex, is_sleeper, sleeper_tag) = if let Some(ange) = &p.ange_safety {
        let floor = if ange.safe_floor_ex.is_finite() && ange.safe_floor_ex > 0.0 {
            ange.safe_floor_ex
        } else if p.quick_sell_ex.is_finite() && p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            fair_ex
        };
        let tag = ange
            .sleeper_reasons
            .iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty())
            .map(str::to_string);
        (floor, ange.is_meta_sleeper, tag)
    } else {
        let floor = if p.quick_sell_ex.is_finite() && p.quick_sell_ex > 0.0 {
            p.quick_sell_ex
        } else {
            fair_ex
        };
        (floor, false, None)
    };
    (safe_floor_ex, fair_ex, div_rate, is_sleeper, sleeper_tag)
}

/// Formats an Exalt price into `(clean_numeric_for_ange_paste, human_toast_label)`.
/// Always rounds UP (`ceil`) so 1-click Ange paste never undercuts `safe_floor_ex`.
/// Examples: `(140.0, 100.0)` -> `("1.4", "1.4 Div")`, `(141.0, 100.0)` -> `("1.5", "1.5 Div")`,
/// `(45.2, 100.0)` -> `("46", "46 Ex")`.
pub(crate) fn format_ange_copy_price(ex: f64, divine_ex_rate: f64) -> (String, String) {
    if !ex.is_finite() || ex <= 0.0 {
        return ("0".to_string(), "0 Ex".to_string());
    }
    let div = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };
    if ex >= div {
        let divs = ex / div;
        let num = if divs >= 100.0 {
            format!("{:.0}", (divs - 1e-9).ceil())
        } else {
            let tenths = (divs * 10.0 - 1e-9).ceil() / 10.0;
            if (tenths - tenths.round()).abs() < 1e-6 {
                format!("{:.0}", tenths.round())
            } else {
                format!("{tenths:.1}")
            }
        };
        let disp = format!("{num} Div");
        (num, disp)
    } else {
        let num = if ex < 1.0 {
            let hundredths = (ex * 100.0 - 1e-9).ceil() / 100.0;
            if hundredths >= 1.0 {
                "1".to_string()
            } else {
                let s = format!("{hundredths:.2}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        } else if ex < 10.0 {
            let tenths = (ex * 10.0 - 1e-9).ceil() / 10.0;
            if (tenths - tenths.round()).abs() < 1e-6 {
                format!("{:.0}", tenths.round())
            } else {
                format!("{tenths:.1}")
            }
        } else {
            format!("{:.0}", (ex - 1e-9).ceil())
        };
        let disp = format!("{num} Ex");
        (num, disp)
    }
}

/// Selects the cheapest actionable recovery fix (preferring `solves_all` fixes first when tied/valid).
pub(crate) fn cheapest_breakage_fix(fixes: &[AutoFixOption]) -> Option<&AutoFixOption> {
    fixes
        .iter()
        .filter(|f| !f.label.trim().is_empty())
        .min_by(|a, b| {
            let ca = if a.estimated_ex.is_finite() && a.estimated_ex >= 0.0 {
                a.estimated_ex
            } else {
                f64::INFINITY
            };
            let cb = if b.estimated_ex.is_finite() && b.estimated_ex >= 0.0 {
                b.estimated_ex
            } else {
                f64::INFINITY
            };
            b.solves_all
                .cmp(&a.solves_all)
                .then_with(|| ca.total_cmp(&cb))
        })
}

pub(super) fn format_breakage_header_text(brk: &BuildBreakageReport) -> String {
    let issues_txt = brk
        .issues
        .iter()
        .map(|i| i.label.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let summary_txt = if !issues_txt.is_empty() {
        issues_txt
    } else {
        brk.summary.trim().to_string()
    };
    let icon = if brk.has_hard_break { "✕" } else { "!" };
    format!("{icon} BREAKS: {summary_txt}")
}

pub(super) fn format_breakage_fix_text(fix: &AutoFixOption, div_rate: f64) -> String {
    let lbl = fix.label.trim();
    if !fix.estimated_ex.is_finite() || fix.estimated_ex < 0.0 {
        format!("↳ Fix: {lbl}")
    } else if fix.estimated_ex <= 0.05 {
        let low = lbl.to_ascii_lowercase();
        if low.contains("gold only") || low.contains("0 ex") || low.contains("(free)") {
            format!("↳ Fix: {lbl}")
        } else {
            format!("↳ Fix: {lbl} (Free)")
        }
    } else {
        format!("↳ Fix: {lbl} (~{})", format_price_ex(fix.estimated_ex, div_rate))
    }
}

pub(super) fn dump_queue_verdict_class(badge: &str, has_signal_badge: bool) -> Option<&'static str> {
    let up = badge.to_ascii_uppercase();
    let is_locked = badge.starts_with('🔒');
    let is_neg = !is_locked
        && (up.contains("DOWN")
            || up.contains("UNUSABLE")
            || up.contains("BRICK")
            || up.contains("VENDOR"));
    if has_signal_badge {
        if is_neg {
            Some("diff-neg")
        } else if is_locked {
            Some("diff-warn")
        } else if up.contains("UPGRADE") || up.contains("MASSIVE") || up.contains("MAJOR") {
            Some("diff-pos")
        } else if up.contains("SIDE") || up.contains("LOOK") || up.contains("MARKET") {
            Some("diff-warn")
        } else {
            Some("subtitle")
        }
    } else if is_locked {
        Some("locked")
    } else if is_neg {
        Some("protect")
    } else if up.contains("MASSIVE") {
        Some("locked")
    } else if up.contains("UPGRADE") || up.contains("MAJOR") {
        Some("safe")
    } else if up.contains("SIDE") || up.contains("LOOK") || up.contains("MARKET") {
        Some("warn")
    } else {
        None
    }
}

pub(super) fn build_breakage_strip(
    body: &GtkBox,
    brk: &BuildBreakageReport,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let strip = GtkBox::new(Orientation::Vertical, 1);
    strip.add_css_class("breakage-strip");
    strip.add_css_class(if brk.has_hard_break { "hard" } else { "soft" });

    let head = Label::new(Some(&format_breakage_header_text(brk)));
    head.set_xalign(0.0);
    head.set_wrap(true);
    head.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    head.set_max_width_chars(54);
    head.add_css_class("blocker");
    if brk.has_hard_break {
        head.add_css_class("hard");
    }
    strip.append(&head);

    if let Some(fix) = cheapest_breakage_fix(&brk.fixes) {
        let fl = Label::new(Some(&format_breakage_fix_text(fix, div_rate)));
        fl.set_xalign(0.0);
        fl.set_wrap(true);
        fl.set_max_width_chars(54);
        fl.add_css_class("breakage-fix-note");
        strip.append(&fl);
    }

    let brk_owned = brk.clone();
    tips.attach_dynamic(&strip, move || Some(explain_build_breakage(&brk_owned)));
    body.append(&strip);
}

pub(super) fn build_ange_safety_strip(
    container: &GtkBox,
    ange: &AngeSafetyInfo,
    div_rate: f64,
    tips: &TooltipManager,
) {
    let div_rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let strip = GtkBox::new(Orientation::Vertical, 2);
    strip.add_css_class("ange-strip");
    if ange.is_meta_sleeper {
        strip.add_css_class("sleeper");
    }

    let floor_ex = if ange.safe_floor_ex.is_finite() && ange.safe_floor_ex > 0.0 {
        ange.safe_floor_ex
    } else {
        0.0
    };
    let patient_ex = if ange.patient_list_ex.is_finite() && ange.patient_list_ex > 0.0 {
        ange.patient_list_ex.max(floor_ex)
    } else {
        floor_ex
    };

    let top = GtkBox::new(Orientation::Horizontal, 6);
    let main_txt = if floor_ex > 0.0 {
        format!(
            "Safe Ange: {} · Patient: {}",
            format_price_ex(floor_ex, div_rate),
            format_price_ex(patient_ex, div_rate),
        )
    } else if patient_ex > 0.0 {
        format!(
            "Safe Ange: Verify on Trade · Patient: {}",
            format_price_ex(patient_ex, div_rate),
        )
    } else {
        "Safe Ange: Verify on Trade".to_string()
    };
    let main_l = Label::new(Some(&main_txt));
    main_l.set_xalign(0.0);
    main_l.set_hexpand(true);
    main_l.set_wrap(true);
    main_l.set_max_width_chars(38);
    main_l.add_css_class("tbl-new");
    top.append(&main_l);

    if ange.is_meta_sleeper {
        let reason = ange
            .sleeper_reasons
            .iter()
            .map(|s| s.trim())
            .find(|s| !s.is_empty());
        let badge_txt = match reason {
            Some(r) => format!("★ SLEEPER: {r}"),
            None => "★ SLEEPER".to_string(),
        };
        let badge = Label::new(Some(&badge_txt));
        badge.add_css_class("ange-badge");
        badge.add_css_class("sleeper");
        badge.set_ellipsize(EllipsizeMode::End);
        badge.set_max_width_chars(28);
        badge.set_valign(Align::Center);
        top.append(&badge);
    }
    strip.append(&top);

    if let Some(callout) = ange
        .fixer_callout
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cl = Label::new(Some(&format!("↳ {callout}")));
        cl.set_xalign(0.0);
        cl.set_wrap(true);
        cl.set_max_width_chars(62);
        cl.add_css_class("diff-warn");
        strip.append(&cl);
    }

    let ange_owned = ange.clone();
    tips.attach_dynamic(&strip, move || {
        Some(explain_ange_safety(&ange_owned, div_rate))
    });
    container.append(&strip);
}

/// Renders the expanded In-Place Batch Dump-Tab Triage Queue inside `Price` (`~840px`, `KeyboardMode::None`).
pub(super) fn build_price_queue_view(
    body: &GtkBox,
    queue_state: Rc<RefCell<PriceQueueUiState>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let (sort_mode, count, sorted_rows): (DumpQueueSort, usize, Vec<DumpQueueEntry>) = {
        let qs = queue_state.borrow();
        (
            qs.sort,
            qs.len(),
            qs.sorted_entries().into_iter().cloned().collect(),
        )
    };

    // Top control bar: Title + Sort pills + Clear Queue + Collapse button (unified .drawer-* chrome)
    let top_bar = GtkBox::new(Orientation::Horizontal, 5);
    top_bar.add_css_class("drawer-topbar");

    let title_l = Label::new(Some(&format!("DUMP QUEUE ({count}/{DUMP_QUEUE_CAP})")));
    title_l.add_css_class("drawer-title");
    title_l.set_valign(Align::Center);
    tips.attach(&title_l, explain_dump_queue_button(count));
    top_bar.append(&title_l);

    for (mode, lbl) in [
        (DumpQueueSort::SafePrice, "Safe Price"),
        (DumpQueueSort::Upgrade, "Upgrade"),
        (DumpQueueSort::CraftBase, "Craft Base"),
    ] {
        let btn = Button::with_label(lbl);
        btn.add_css_class("drawer-subtab");
        if sort_mode == mode {
            btn.add_css_class("active");
        }
        btn.set_valign(Align::Center);
        let sort_tip = match mode {
            DumpQueueSort::SafePrice => RichTooltip::new(
                "Sort by Safe Ange Price",
                "control",
                "Orders queued items from highest [[ange_safe_floor|Safe Ange Floor]] to lowest so multi-Divine rares and [[meta_sleeper|Meta Sleepers]] stay at the top.",
            )
            .keywords(&["ange_safe_floor", "meta_sleeper"]),
            DumpQueueSort::Upgrade => RichTooltip::new(
                "Sort by PoB 2 Upgrade Score",
                "control",
                "Orders queued items by their Path of Building 2 upgrade score so equippable gear improvements rise to the top.",
            )
            .keywords(&["verdict_tiers"]),
            DumpQueueSort::CraftBase => RichTooltip::new(
                "Sort by Craftable Base Value",
                "control",
                "Puts high-[[ilvl_breakpoints|iLvl]] crafting bases and [[meta_sleeper|Meta Sleepers]] first so you do not vendor valuable bases.",
            )
            .keywords(&["ilvl_breakpoints", "meta_sleeper"]),
        };
        tips.attach(&btn, sort_tip);
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.set_price_queue_sort(mode));
        top_bar.append(&btn);
    }

    let sp = GtkBox::new(Orientation::Horizontal, 0);
    sp.set_hexpand(true);
    top_bar.append(&sp);

    let clear_btn = Button::with_label("Clear Queue");
    clear_btn.add_css_class("drawer-act-btn");
    clear_btn.set_sensitive(count > 0);
    clear_btn.set_valign(Align::Center);
    tips.attach(
        &clear_btn,
        RichTooltip::new(
            "Clear Session Dump Queue",
            "control",
            "Empties the current session triage list without affecting your item comparison history or PoB 2 build.",
        ),
    );
    {
        let ui_c = ui.clone();
        clear_btn.connect_clicked(move |_| ui_c.clear_price_queue());
    }
    top_bar.append(&clear_btn);

    let collapse_btn = Button::with_label("⤡ Compact Price");
    collapse_btn.add_css_class("drawer-collapse-btn");
    collapse_btn.set_valign(Align::Center);
    tips.attach(
        &collapse_btn,
        RichTooltip::new(
            "Collapse Dump Queue",
            "control",
            "Returns the Price tab to compact HUD width with live Trade comps, histogram, and modifier filters.",
        )
        .keywords(&["fair_value", "ange_safe_floor"]),
    );
    {
        let ui_c = ui.clone();
        collapse_btn.connect_clicked(move |_| ui_c.toggle_price_queue_expand());
    }
    top_bar.append(&collapse_btn);
    body.append(&top_bar);
    body.append(&rule());

    if sorted_rows.is_empty() {
        let empty_box = GtkBox::new(Orientation::Vertical, 2);
        empty_box.add_css_class("drawer-card");
        let el = Label::new(Some(
            "No items queued yet this session. Press Ctrl+C on rares in your dump tab to log their Safe Ange prices, Meta Sleepers, and Craft Bases here.",
        ));
        el.set_xalign(0.0);
        el.set_wrap(true);
        el.set_max_width_chars(88);
        el.add_css_class("advice-text");
        empty_box.append(&el);
        body.append(&empty_box);
        return;
    }

    // Column headers aligned with row cells via shared horizontal SizeGroups
    let sg_sig = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_price = SizeGroup::new(SizeGroupMode::Horizontal);
    let sg_copy = SizeGroup::new(SizeGroupMode::Horizontal);

    let hdr = GtkBox::new(Orientation::Horizontal, 8);
    hdr.set_margin_start(9);
    hdr.set_margin_end(5);

    let h_item = Label::new(Some("ITEM / BASE"));
    h_item.add_css_class("tbl-hdr");
    h_item.set_hexpand(true);
    h_item.set_xalign(0.0);
    hdr.append(&h_item);

    let h_sig = Label::new(Some("VERDICT / SIGNALS"));
    h_sig.add_css_class("tbl-hdr");
    h_sig.set_xalign(0.0);
    sg_sig.add_widget(&h_sig);
    hdr.append(&h_sig);

    let h_price = Label::new(Some("SAFE ANGE"));
    h_price.add_css_class("tbl-hdr");
    h_price.set_xalign(1.0);
    h_price.set_width_chars(9);
    sg_price.add_widget(&h_price);
    hdr.append(&h_price);

    let h_copy = Label::new(Some("COPY"));
    h_copy.add_css_class("tbl-hdr");
    h_copy.set_xalign(0.5);
    sg_copy.add_widget(&h_copy);
    hdr.append(&h_copy);

    body.append(&hdr);

    let rows_box = GtkBox::new(Orientation::Vertical, 3);
    for entry in sorted_rows {
        let safe_ex = entry.effective_safe_ex();
        let highlight_gold = entry.is_sleeper || entry.is_divine_plus();

        let row = GtkBox::new(Orientation::Horizontal, 8);
        row.add_css_class("drawer-row");
        row.add_css_class("queue-row");
        if highlight_gold {
            row.add_css_class("sleeper");
        }

        // 1. Item Name + Base / Slot (dedupe identical base vs item name, e.g. Dusk Ring)
        let id_col = GtkBox::new(Orientation::Vertical, 0);
        id_col.set_hexpand(true);

        let name_l = Label::new(Some(&entry.item_name));
        name_l.set_xalign(0.0);
        name_l.set_ellipsize(EllipsizeMode::End);
        name_l.set_max_width_chars(30);
        name_l.add_css_class("tbl-new");
        id_col.append(&name_l);

        let base = if entry
            .base_name
            .trim()
            .eq_ignore_ascii_case(entry.item_name.trim())
        {
            ""
        } else {
            entry.base_name.trim()
        };
        let sub_txt = match (base, entry.slot.trim()) {
            ("", "") => String::new(),
            (b, "") => b.to_string(),
            ("", s) => s.to_string(),
            (b, s) if b.eq_ignore_ascii_case(s) => b.to_string(),
            (b, s) => format!("{b} · {s}"),
        };
        if !sub_txt.is_empty() {
            let sub_l = Label::new(Some(&sub_txt));
            sub_l.set_xalign(0.0);
            sub_l.set_ellipsize(EllipsizeMode::End);
            sub_l.set_max_width_chars(34);
            sub_l.add_css_class("subtitle");
            id_col.append(&sub_l);
        }
        {
            let nm = entry.item_name.clone();
            let sub_c = sub_txt;
            let vb_c = entry.verdict_badge.clone();
            tips.attach_dynamic(&id_col, move || {
                let body_txt = match (sub_c.is_empty(), vb_c.is_empty()) {
                    (true, true) => {
                        "Logged from your clipboard this session for Merchant Tab triage."
                            .to_string()
                    }
                    (true, false) => format!(
                        "Logged from your clipboard this session · Verdict: {vb_c}."
                    ),
                    (false, true) => format!("{sub_c} — logged from your clipboard this session."),
                    (false, false) => format!("{sub_c} · Verdict: {vb_c}."),
                };
                Some(
                    RichTooltip::new(nm.clone(), "pricing", body_txt)
                        .keywords(&["ange_safe_floor", "meta_sleeper"]),
                )
            });
        }
        row.append(&id_col);

        // 2. Verdict / Sleeper / Craft-Base signals (strictly capped at max 2 bordered badges)
        let sig_box = GtkBox::new(Orientation::Horizontal, 4);
        sig_box.set_halign(Align::Start);
        sig_box.set_valign(Align::Center);
        let has_signal_badge = entry.is_sleeper || entry.craft_base_badge.is_some();
        if !entry.verdict_badge.is_empty() {
            let vb = Label::new(Some(&entry.verdict_badge));
            vb.add_css_class(if has_signal_badge {
                "queue-verdict-txt"
            } else {
                "craft-risk-tag"
            });
            if let Some(cls) = dump_queue_verdict_class(&entry.verdict_badge, has_signal_badge) {
                vb.add_css_class(cls);
            }
            vb.set_ellipsize(EllipsizeMode::End);
            vb.set_max_width_chars(18);
            sig_box.append(&vb);
        }
        if entry.is_sleeper {
            let sb = Label::new(Some("★ SLEEPER"));
            sb.add_css_class("ange-badge");
            sb.add_css_class("sleeper");
            let sleeper_tag = entry.sleeper_tag.clone();
            tips.attach_dynamic(&sb, move || {
                let detail = sleeper_tag.as_deref().unwrap_or(
                    "Cross-build high-value mod combination flagged as a [[meta_sleeper|Meta Sleeper]] — double-check pricing before listing.",
                );
                Some(
                    RichTooltip::new("Meta Sleeper Signal", "pricing", detail)
                        .badge("★ Sleeper")
                        .keywords(&["meta_sleeper", "ange_safe_floor"]),
                )
            });
            sig_box.append(&sb);
        }
        if let Some(ref cb) = entry.craft_base_badge {
            let cl = Label::new(Some(cb));
            cl.add_css_class("base-hint-badge");
            cl.add_css_class("good");
            let cb_owned = cb.clone();
            tips.attach_dynamic(&cl, move || {
                Some(
                    RichTooltip::new(
                        format!("Craft Base: {cb_owned}"),
                        "mechanic",
                        "Base meets key PoE 2 [[ilvl_breakpoints|iLvl breakpoints]] for top-tier crafting mods.",
                    )
                    .keywords(&["ilvl_breakpoints", "craft_base_caps"]),
                )
            });
            sig_box.append(&cl);
        }
        sg_sig.add_widget(&sig_box);
        row.append(&sig_box);

        // 3. Safe Ange Price
        let price_txt = if safe_ex > 0.0 {
            format_price_ex(safe_ex, entry.divine_ex_rate)
        } else {
            "—".to_string()
        };
        let price_l = Label::new(Some(&price_txt));
        price_l.set_xalign(1.0);
        price_l.set_width_chars(9);
        price_l.set_valign(Align::Center);
        price_l.add_css_class(if highlight_gold {
            "diff-pos"
        } else {
            "tbl-new"
        });
        {
            let fair_ex = entry.fair_ex;
            let div_r = entry.divine_ex_rate;
            let p_txt = price_txt;
            tips.attach_dynamic(&price_l, move || {
                Some(if safe_ex > 0.0 {
                    let fair_str = if fair_ex.is_finite() && fair_ex > 0.0 {
                        format_price_ex(fair_ex, div_r)
                    } else {
                        p_txt.clone()
                    };
                    RichTooltip::new(
                        format!("Safe Ange Floor: {p_txt}"),
                        "pricing",
                        format!(
                            "Do-not-undercut [[ange_safe_floor|Safe Ange]] floor for instant Merchant Tab listing ([[fair_value|Fair Value]]: **{fair_str}**)."
                        ),
                    )
                    .keywords(&["ange_safe_floor", "fair_value"])
                } else {
                    RichTooltip::new(
                        "Waiting on Market Price",
                        "pricing",
                        "No confirmed Exalt/Divine valuation yet for this queued item. Re-check on the compact Price tab once Trade finishes.",
                    )
                    .keywords(&["fair_value"])
                })
            });
        }
        sg_price.add_widget(&price_l);
        row.append(&price_l);

        // 4. 1-click Copy button
        let copy_btn = Button::with_label("Copy");
        copy_btn.add_css_class("copy-price-btn");
        copy_btn.set_valign(Align::Center);
        if safe_ex > 0.0 {
            let (copy_num, disp_lbl) = format_ange_copy_price(safe_ex, entry.divine_ex_rate);
            let cn_tip = copy_num.clone();
            let dl_tip = disp_lbl.clone();
            tips.attach_dynamic(&copy_btn, move || {
                Some(
                    RichTooltip::new(
                        format!("Copy {dl_tip}"),
                        "control",
                        format!(
                            "Copies **{cn_tip}** to your Wayland clipboard for instant paste into an Ange Merchant Tab buyout box."
                        ),
                    )
                    .keywords(&["ange_safe_floor", "instant_buyout"]),
                )
            });
            let ui_c = ui.clone();
            copy_btn.connect_clicked(move |_| {
                ui_c.copy_price_text(copy_num.clone(), disp_lbl.clone());
            });
        } else {
            copy_btn.set_sensitive(false);
            tips.attach_dynamic(&copy_btn, || {
                Some(
                    RichTooltip::new(
                        "Copy Unavailable",
                        "control",
                        "Waiting for a valid Safe Ange price before this listing value can be copied to your clipboard.",
                    )
                    .keywords(&["ange_safe_floor"]),
                )
            });
        }
        sg_copy.add_widget(&copy_btn);
        row.append(&copy_btn);

        rows_box.append(&row);
    }

    wrap_scroll_scaled(body, &rows_box, (scroll_max_h - 68).max(200));
}
