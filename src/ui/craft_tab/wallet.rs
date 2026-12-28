use super::state::CraftUiState;
use super::{craft_section_header, wrap_craft_scroll_scaled};
use crate::craft::{BudgetMode, WalletState, WalletValuationMode, canonicalize_currency_name};
use crate::ui::OverlayUi;
use crate::ui::format::format_price_ex;
use crate::ui::tooltip::TooltipManager;
use crate::ui::tooltip_content::{RichTooltip, explain_wallet_mode};
use gtk4::glib;
use gtk4::pango::EllipsizeMode;
use gtk4::prelude::*;
use gtk4::{Align, Box as GtkBox, Button, Grid, Label, Orientation};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

fn wallet_mode_tip_key(mode: BudgetMode) -> &'static str {
    match mode {
        BudgetMode::TradeLiquid => "liquid",
        BudgetMode::SsfOwnedOnly => "owned",
    }
}

fn wallet_valuation_tip_key(val: WalletValuationMode) -> &'static str {
    match val {
        WalletValuationMode::OpportunityCost => "market",
        WalletValuationMode::OwnedFree => "sunk",
    }
}

pub(crate) fn budget_preset_matches(active: Option<f64>, preset: Option<f64>) -> bool {
    let norm = |v: Option<f64>| v.filter(|x| x.is_finite() && *x > 0.0);
    match (norm(active), norm(preset)) {
        (None, None) => true,
        (Some(a), Some(b)) => (a - b).abs() <= 1.5,
        _ => false,
    }
}

pub(crate) fn format_wallet_currency_name(canon_lower: &str) -> String {
    canon_lower
        .split_whitespace()
        .enumerate()
        .map(|(i, word)| {
            if i > 0 && matches!(word, "of" | "the" | "and" | "to") {
                word.to_string()
            } else {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn wallet_currency_importance(canon_lower: &str) -> u8 {
    if canon_lower.contains("mirror")
        || canon_lower.contains("fracturing")
        || canon_lower.contains("divine")
        || canon_lower.contains("whittling")
        || canon_lower.contains("perfect ")
        || canon_lower.contains("ancient ")
        || canon_lower.contains("concentrated liquid")
        || canon_lower.starts_with("omen of sinistral")
        || canon_lower.starts_with("omen of dextral")
        || canon_lower.starts_with("omen of greater")
        || canon_lower.starts_with("omen of abyssal")
    {
        0
    } else if canon_lower.contains("greater ")
        || canon_lower.contains("annulment")
        || canon_lower.contains("chaos orb")
        || canon_lower.contains("preserved ")
        || canon_lower.starts_with("omen of ")
        || canon_lower.contains("liquid ")
        || canon_lower.starts_with("distilled ")
    {
        1
    } else {
        2
    }
}

/// Sorts owned wallet stacks by crafting tier importance, then count descending, then name.
pub(crate) fn sort_wallet_stacks(wallet: &WalletState) -> Vec<(String, String, u32)> {
    let mut rows: Vec<(String, String, u32)> = wallet
        .owned
        .iter()
        .filter(|(_, qty)| **qty > 0)
        .map(|(canon, &qty)| (canon.clone(), format_wallet_currency_name(canon), qty))
        .collect();
    rows.sort_by(|a, b| {
        wallet_currency_importance(&a.0)
            .cmp(&wallet_currency_importance(&b.0))
            .then_with(|| b.2.cmp(&a.2))
            .then_with(|| a.1.cmp(&b.1))
    });
    rows
}

#[derive(Clone)]
struct WalletHeaderHandles {
    policy_prefix: String,
    cap_sub: glib::WeakRef<Label>,
    stacks_hdr: glib::WeakRef<Label>,
    wallet_tab_btn: Option<glib::WeakRef<Button>>,
}

impl WalletHeaderHandles {
    fn sync_tracked_count(&self, count: usize) {
        if let Some(cs) = self.cap_sub.upgrade() {
            cs.set_text(&format!("{} · {count} tracked stacks", self.policy_prefix));
        }
        if let Some(sh) = self.stacks_hdr.upgrade() {
            sh.set_text(&format!("STASH STACKS ({count})"));
        }
        if let Some(tb) = self.wallet_tab_btn.as_ref().and_then(|w| w.upgrade()) {
            tb.set_label(&format!("Wallet ({count})"));
        }
    }
}

pub(super) fn format_wallet_policy_prefix(wallet: &WalletState, div_rate: f64) -> String {
    if wallet.mode == BudgetMode::SsfOwnedOnly {
        "Mode: SSF Owned Only".to_string()
    } else {
        let budget_lbl = match wallet.budget_ex {
            Some(b) if b.is_finite() && b > 0.0 => format_price_ex(b, div_rate),
            _ => "Uncapped".to_string(),
        };
        format!("Cap: {budget_lbl}")
    }
}

/// Starter currencies shown when the Wallet has 0 tracked stacks and no active plan needs,
/// preventing an empty right-column void and allowing 1-click `+1` tracking.
const WALLET_STARTER_ORBS: [&str; 6] = [
    "Exalted Orb",
    "Chaos Orb",
    "Divine Orb",
    "Omen of Whittling",
    "Fracturing Orb",
    "Greater Exalted Orb",
];

/// Sub-tab 4: 38/62 Split Crafting Wallet (de-boxed Policy & Budget Left, Stash Stacks + Plan
/// `Need ~N` badges Right). Zero text inputs — strictly `KeyboardMode::None` on Wayland!
#[allow(clippy::too_many_arguments)]
pub(super) fn build_wallet_subtab(
    body: &GtkBox,
    candidate_raw: &str,
    wallet: &WalletState,
    divine_ex_rate: f64,
    craft_state: Rc<RefCell<CraftUiState>>,
    wallet_tab_btn_weak: Option<glib::WeakRef<Button>>,
    ui: OverlayUi,
    tips: &TooltipManager,
    scroll_max_h: i32,
) {
    let div_rate = if divine_ex_rate.is_finite() && divine_ex_rate > 1.0 {
        divine_ex_rate
    } else {
        100.0
    };
    let owned_count = wallet.owned.values().filter(|&&q| q > 0).count();

    // Extract expected material needs from active solved plan's 10k MC summary (if any)
    let mut plan_needs: HashMap<String, f64> = HashMap::new();
    if let Some(plan) = craft_state.borrow().plan_report_for(candidate_raw)
        && let Some(ref mc) = plan.mc_summary
    {
        for (mat, avg) in &mc.avg_currency_used {
            if avg.is_finite() && *avg >= 0.05 {
                plan_needs.insert(canonicalize_currency_name(mat), *avg);
            }
        }
    }

    let cols = GtkBox::new(Orientation::Horizontal, 10);
    cols.add_css_class("craft-cols");
    cols.set_homogeneous(false);

    // ── Left Column (~38%): De-boxed Policy & Budget Controls ──
    let left = GtkBox::new(Orientation::Vertical, 5);
    left.set_size_request(285, -1);

    let policy_prefix = format_wallet_policy_prefix(wallet, div_rate);
    let league_lbl = if wallet.league.is_empty() {
        "Standard"
    } else {
        wallet.league.as_str()
    };
    left.append(&craft_section_header(
        &format!("WALLET POLICY · {}", league_lbl.to_uppercase()),
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
        tips,
    ));

    let cap_sub = Label::new(Some(&format!("{policy_prefix} · {owned_count} tracked stacks")));
    cap_sub.set_xalign(0.0);
    cap_sub.add_css_class("subtitle");
    left.append(&cap_sub);

    // Mode pills
    let ml = Label::new(Some("MODE"));
    ml.set_xalign(0.0);
    ml.add_css_class("tbl-hdr");
    left.append(&ml);

    let mode_row = GtkBox::new(Orientation::Horizontal, 4);
    for (target_mode, label) in [
        (BudgetMode::TradeLiquid, "Trade Liquid"),
        (BudgetMode::SsfOwnedOnly, "SSF Owned Only"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.mode == target_mode {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(target_mode),
                wallet_valuation_tip_key(wallet.valuation),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_mode(target_mode));
        mode_row.append(&btn);
    }
    left.append(&mode_row);

    // Valuation pills
    let vl = Label::new(Some("VALUATION"));
    vl.set_xalign(0.0);
    vl.add_css_class("tbl-hdr");
    vl.set_margin_top(2);
    left.append(&vl);

    let val_row = GtkBox::new(Orientation::Horizontal, 4);
    for (target_val, label) in [
        (WalletValuationMode::OpportunityCost, "Opportunity Cost"),
        (WalletValuationMode::OwnedFree, "Owned = Free"),
    ] {
        let btn = Button::with_label(label);
        btn.add_css_class("wallet-pill");
        if wallet.valuation == target_val {
            btn.add_css_class("active");
        }
        tips.attach(
            &btn,
            explain_wallet_mode(
                wallet_mode_tip_key(wallet.mode),
                wallet_valuation_tip_key(target_val),
                wallet.budget_ex,
                owned_count,
            ),
        );
        let ui_c = ui.clone();
        btn.connect_clicked(move |_| ui_c.request_set_wallet_valuation(target_val));
        val_row.append(&btn);
    }
    left.append(&val_row);

    // Budget presets (Trade Liquid) in balanced 3x2 homogeneous Grid
    if wallet.mode == BudgetMode::TradeLiquid {
        let bl = Label::new(Some("BUDGET CAP"));
        bl.set_xalign(0.0);
        bl.add_css_class("tbl-hdr");
        bl.set_margin_top(2);
        left.append(&bl);

        let presets = WalletState::budget_presets(div_rate);
        let bgrid = Grid::new();
        bgrid.set_column_homogeneous(true);
        bgrid.set_column_spacing(4);
        bgrid.set_row_spacing(4);

        for (i, (label, preset_ex)) in presets.into_iter().enumerate() {
            let btn = Button::with_label(label);
            btn.add_css_class("wallet-pill");
            if budget_preset_matches(wallet.budget_ex, preset_ex) {
                btn.add_css_class("active");
            }
            tips.attach(
                &btn,
                explain_wallet_mode(
                    wallet_mode_tip_key(wallet.mode),
                    wallet_valuation_tip_key(wallet.valuation),
                    preset_ex,
                    owned_count,
                ),
            );
            let ui_c = ui.clone();
            btn.connect_clicked(move |_| ui_c.request_set_wallet_budget(preset_ex));
            bgrid.attach(&btn, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        left.append(&bgrid);
    }

    let sync_hint = Label::new(Some(
        "Auto-syncs stacks on Ctrl+C from your PoE 2 stash.",
    ));
    sync_hint.set_xalign(0.0);
    sync_hint.set_wrap(true);
    sync_hint.set_max_width_chars(34);
    sync_hint.add_css_class("subtitle");
    sync_hint.set_margin_top(4);
    left.append(&sync_hint);

    // ── Right Column (~62%): Compact Stash Stacks + `Need ~N` Plan Badges ──
    let right = GtkBox::new(Orientation::Vertical, 3);
    right.add_css_class("craft-col-right");
    right.set_hexpand(true);

    let stacks_hdr = craft_section_header(
        &format!("STASH STACKS ({owned_count})"),
        explain_wallet_mode(
            wallet_mode_tip_key(wallet.mode),
            wallet_valuation_tip_key(wallet.valuation),
            wallet.budget_ex,
            owned_count,
        ),
        tips,
    );
    right.append(&stacks_hdr);

    let hdr_handles = WalletHeaderHandles {
        policy_prefix,
        cap_sub: cap_sub.downgrade(),
        stacks_hdr: stacks_hdr.downgrade(),
        wallet_tab_btn: wallet_tab_btn_weak,
    };

    let stacks = sort_wallet_stacks(wallet);
    let list = GtkBox::new(Orientation::Vertical, 2);
    if stacks.is_empty() && plan_needs.is_empty() {
        let hint = Label::new(Some(
            "Hover any currency in stash + Ctrl+C to sync, or tap +1 below:",
        ));
        hint.set_xalign(0.0);
        hint.set_wrap(true);
        hint.add_css_class("subtitle");
        right.append(&hint);

        for name in WALLET_STARTER_ORBS {
            build_wallet_stack_row(&list, name, 0, None, hdr_handles.clone(), ui.clone(), tips);
        }
    } else {
        let mut shown_canons: HashSet<String> = HashSet::new();

        for (canon, display, qty) in stacks {
            shown_canons.insert(canon.clone());
            let need = plan_needs.get(&canon).copied();
            build_wallet_stack_row(
                &list,
                &display,
                qty,
                need,
                hdr_handles.clone(),
                ui.clone(),
                tips,
            );
        }
        // Also surface any plan-needed material with 0 owned so player sees missing mats immediately!
        let mut missing_needs: Vec<(String, f64)> = plan_needs
            .into_iter()
            .filter(|(c, _)| !shown_canons.contains(c))
            .collect();
        missing_needs.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (canon, need) in missing_needs {
            let display = format_wallet_currency_name(&canon);
            build_wallet_stack_row(
                &list,
                &display,
                0,
                Some(need),
                hdr_handles.clone(),
                ui.clone(),
                tips,
            );
        }
    }
    right.append(&list);

    cols.append(&left);
    cols.append(&right);
    wrap_craft_scroll_scaled(body, &cols, (scroll_max_h - 50).max(200));
}

#[allow(clippy::too_many_arguments)]
fn build_wallet_stack_row(
    list: &GtkBox,
    display: &str,
    qty: u32,
    need: Option<f64>,
    hdr_handles: WalletHeaderHandles,
    ui: OverlayUi,
    tips: &TooltipManager,
) {
    let row = GtkBox::new(Orientation::Horizontal, 5);
    row.add_css_class("craft-pool-row");

    let name_l = Label::new(Some(display));
    name_l.set_xalign(0.0);
    name_l.set_hexpand(true);
    name_l.set_ellipsize(EllipsizeMode::End);
    name_l.set_max_width_chars(34);
    name_l.add_css_class("advice-text");
    row.append(&name_l);

    let need_l_weak = if let Some(n) = need {
        let need_txt = if n >= 10.0 {
            format!("Need ~{:.0}", n.round())
        } else {
            format!("Need ~{n:.1}")
        };
        let need_l = Label::new(Some(&need_txt));
        need_l.add_css_class("craft-risk-tag");
        need_l.add_css_class(if (qty as f64) >= n { "safe" } else { "warn" });
        need_l.set_valign(Align::Center);
        row.append(&need_l);
        Some(need_l.downgrade())
    } else {
        None
    };

    let live_qty = Rc::new(std::cell::Cell::new(qty));
    let qty_l = Label::new(Some(&format!("×{qty}")));
    qty_l.add_css_class("wallet-owned-tag");
    if qty == 0 {
        qty_l.add_css_class("zero");
    }
    qty_l.set_valign(Align::Center);
    row.append(&qty_l);

    {
        let disp_owned = display.to_string();
        let qty_c = Rc::clone(&live_qty);
        tips.attach_dynamic(&row, move || {
            let cur_q = qty_c.get();
            Some(
                RichTooltip::new(
                    format!("{disp_owned} (×{cur_q})"),
                    "mechanic",
                    "Tracked in your [[craft_wallet|Crafting Wallet]] for budget and SSF craft planning.",
                )
                .section(
                    "Quick Sync",
                    format!(
                        "✓ Press **Ctrl+C** on your **{disp_owned}** stack in stash to auto-refresh\n⚒ Use **−1 / +1** buttons to update stock mid-craft"
                    ),
                )
                .keywords(&["craft_wallet"]),
            )
        });
    }

    let minus_btn = Button::with_label("−1");
    minus_btn.add_css_class("craft-mini-btn");
    minus_btn.set_valign(Align::Center);
    minus_btn.set_sensitive(qty > 0);
    row.append(&minus_btn);

    let plus_btn = Button::with_label("+1");
    plus_btn.add_css_class("craft-mini-btn");
    plus_btn.set_valign(Align::Center);
    row.append(&plus_btn);

    let apply_delta_ui = |delta: i32,
                          ui_c: &OverlayUi,
                          nm: &str,
                          live_qty: &std::cell::Cell<u32>,
                          qty_w: &glib::WeakRef<Label>,
                          minus_w: &glib::WeakRef<Button>,
                          need_w: Option<&glib::WeakRef<Label>>,
                          need_val: Option<f64>,
                          hdr: &WalletHeaderHandles| {
        let (new_q, tracked_cnt) = ui_c.request_adjust_wallet_stack_in_place(nm.to_string(), delta);
        live_qty.set(new_q);
        if let Some(ql) = qty_w.upgrade() {
            ql.set_text(&format!("×{new_q}"));
            if new_q == 0 {
                ql.add_css_class("zero");
            } else {
                ql.remove_css_class("zero");
            }
        }
        if let Some(mb) = minus_w.upgrade() {
            mb.set_sensitive(new_q > 0);
        }
        if let (Some(nl), Some(n)) = (need_w.and_then(|w| w.upgrade()), need_val) {
            nl.remove_css_class("safe");
            nl.remove_css_class("warn");
            nl.add_css_class(if (new_q as f64) >= n { "safe" } else { "warn" });
        }
        hdr.sync_tracked_count(tracked_cnt);
    };

    {
        let ui_c = ui.clone();
        let nm = display.to_string();
        let lq = Rc::clone(&live_qty);
        let qw = qty_l.downgrade();
        let mw = minus_btn.downgrade();
        let nw = need_l_weak.clone();
        let hh = hdr_handles.clone();
        minus_btn.connect_clicked(move |_| {
            apply_delta_ui(-1, &ui_c, &nm, &lq, &qw, &mw, nw.as_ref(), need, &hh);
        });
    }
    {
        let ui_c = ui;
        let nm = display.to_string();
        let lq = Rc::clone(&live_qty);
        let qw = qty_l.downgrade();
        let mw = minus_btn.downgrade();
        let nw = need_l_weak;
        let hh = hdr_handles;
        plus_btn.connect_clicked(move |_| {
            apply_delta_ui(1, &ui_c, &nm, &lq, &qw, &mw, nw.as_ref(), need, &hh);
        });
    }

    list.append(&row);
}
