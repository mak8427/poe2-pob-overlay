//! Crafting tab, Whittling, Fracture, Profit Craft, MDP Solver, Virtual Bench, and Summary Craft Callout tooltips.

use super::{RichTooltip, fmt_ex_plain};
use crate::ui::format::{fmt_num, fmt_pct, format_price_ex};

pub(crate) fn explain_craft_tab_button() -> RichTooltip {
    RichTooltip::new(
        "Craft Inspector",
        "mechanic",
        "Checks exact [[whittling]] targets, [[fracturing_orb]] odds, PoB 2 removal risk, guaranteed Essences, and legal mod pools.",
    )
    .badge("PoE 2 1.0")
    .section(
        "What It Checks",
        "⚒ Exact rules (**Det**): Whittling targets, Fracture odds, pre-lock checks, and guaranteed Essences.\n◈ Random rolls: Next Moves show [[craft_weights_provenance|odds confidence]] tags (Cal Est. or Range Est.).\n⚠ Base checks: flags [[ilvl_breakpoints]], non-3/3 [[craft_base_caps]], [[desecrated_mods]], and Bloodmarked skills.",
    )
    .note("For hybrid mods (like Phys% + Accuracy), press **Alt+Ctrl+C** in game so Whittling reads each mod's exact level.")
    .wiki("https://www.poe2wiki.net/wiki/Crafting")
    .keywords(&[
        "whittling",
        "fracturing_orb",
        "ilvl_breakpoints",
        "sanctification",
        "desecrated_mods",
        "bloodmarked",
        "craft_weights_provenance",
    ])
}

pub(crate) fn explain_craft_expand_button(expanded: bool) -> RichTooltip {
    if expanded {
        RichTooltip::new(
            "Collapse Craft Bench",
            "control",
            "Shrinks the Craft tab back to compact HUD width so it stays out of your way while mapping.",
        )
        .badge("Expanded")
        .note("Keeps your saved HUD position and [[hud_scale|zoom scale]] intact. Click **⤡ Compact** or switch tabs anytime to collapse.")
        .keywords(&["hud_scale", "whittling"])
    } else {
        RichTooltip::new(
            "Expand Craft Bench",
            "control",
            "Widens the Craft tab into a 4-section workbench for mod pools, Essences, risk audits, and your [[craft_wallet|Crafting Wallet]].",
        )
        .badge("Compact")
        .section(
            "Workbench Panels",
            "• Searchable legal mod pool and Essence guarantees\n• 2-column [[whittling]] & PoB 2 removal-risk audit\n• Multi-step Craft Plan, Virtual Bench, and Crafting Wallet",
        )
        .note("Click **⤡ Compact** or switch tabs anytime to return to compact HUD width.")
        .keywords(&["hud_scale", "whittling", "fracturing_orb", "craft_wallet"])
    }
}

pub(crate) fn explain_whittling_target(
    title: &str,
    detail: &str,
    is_ambiguous: bool,
    has_unrevealed_desec: bool,
) -> RichTooltip {
    let clean_title = if title.trim().is_empty() {
        "Omen of Whittling"
    } else {
        title.trim()
    };
    let is_tie = detail.to_ascii_lowercase().contains("tie");
    let badge = if has_unrevealed_desec {
        "⚠ Unveil First"
    } else if is_ambiguous {
        "⚠ Press Alt+Ctrl+C"
    } else if is_tie {
        "Lowest Mod iLv · Tie"
    } else {
        "Lowest Mod iLv"
    };
    let summary = if has_unrevealed_desec {
        "Unveil the [[desecrated_mods|Desecrated mod]] first: it breaks PoE 2's orange [[whittling]] highlight so the preview can mislead you."
    } else if is_ambiguous {
        "Press **Alt+Ctrl+C** in game before spending a Chaos Orb so [[whittling]] reads each stat's exact mod level (**i##**)."
    } else {
        "Activate [[whittling|Omen of Whittling]] before using a Chaos Orb to reroll ONLY the unlocked stat with the **lowest mod level (i##)**."
    };

    let mut tip = RichTooltip::new(clean_title, "mechanic", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Omen_of_Whittling")
        .keywords(&["whittling", "mod_tier", "fracturing_orb", "desecrated_mods"]);

    if !detail.trim().is_empty() {
        tip = tip.section("What Gets Removed", detail.trim());
    }

    let rules = match (has_unrevealed_desec, is_ambiguous) {
        (true, true) => {
            "⚠ Unrevealed Desecrated mod desyncs PoE 2's in-game orange highlight.\n⚠ Plain Ctrl+C merged hybrid lines, hiding at least one mod's true **i##** level.\n⚒ Unveil at the Well of Souls first, then copy with **Alt+Ctrl+C** before using a Chaos Orb."
        }
        (true, false) => {
            "⚠ An unrevealed Desecrated mod makes PoE 2's orange Whittling highlight point at the wrong stat.\n⚒ Unveil it at the Well of Souls before activating Omen of Whittling and clicking a Chaos Orb."
        }
        (false, true) => {
            "⚠ Plain Ctrl+C merges hybrid mods (like Phys% + Accuracy), hiding each mod's real required level.\n⚒ Hover the item in PoE 2 and press **Alt+Ctrl+C** so every stat's exact **i##** level is verified first."
        }
        (false, false) => {
            "✦ Checks hidden **i## mod level** (see Mod Risk Ladder), NOT the visual [[mod_tier|T-number]].\n✓ [[fracturing_orb|Fractured]] mods are permanently safe; tied **i##** levels are a **50/50** coin flip.\n⚒ Pair with **Sinistral Erasure** ([[prefix|Prefixes]] only) or **Dextral Erasure** ([[suffix|Suffixes]] only) to shield the other side."
        }
    };
    let note = if has_unrevealed_desec || is_ambiguous {
        "Do not click a Chaos Orb until the target line is verified clean."
    } else {
        "Keep the Omen active in your inventory right before clicking the Chaos Orb."
    };
    tip.section("Rules & Safeguards", rules).note(note)
}

pub(crate) fn explain_whittling_requires_rare(rarity_label: &str) -> RichTooltip {
    let rar = if rarity_label.trim().is_empty() {
        "non-Rare"
    } else {
        rarity_label.trim()
    };
    RichTooltip::new(
        "Omen of Whittling",
        "mechanic",
        format!(
            "Upgrade this **{rar}** item to [[rare_item|Rare]] first: [[whittling|Omen of Whittling]] only works with Chaos Orbs on Rare items."
        ),
    )
    .badge("Requires Rare Item")
    .section(
        "How To Use It Later",
        "⚒ Upgrade to Rare with a Regal Orb, Alchemy Orb, or Essence first.\n✦ Once Rare, an active Omen of Whittling makes your next Chaos Orb replace the unlocked mod with the **lowest mod level (i##)**.",
    )
    .wiki("https://www.poe2wiki.net/wiki/Omen_of_Whittling")
    .keywords(&["whittling", "rare_item", "mod_tier", "fracturing_orb"])
}

pub(crate) fn explain_craft_move_goal(is_profit: bool) -> RichTooltip {
    if is_profit {
        RichTooltip::new(
            "For Profit Mode",
            "pricing",
            "Ranks crafting orbs by expected resale profit after orb costs using [[offline_estimate|offline pricing]] and live Alva rates.",
        )
        .badge("Resale Value")
        .section(
            "How It Differs From My Build",
            "◈ Values stats OTHER builds pay for (Spell Damage, Energy Shield, Crit, Resists), even if useless to you.\n⚠ Flags losing crafts when every legal orb loses Exalts on average.",
        )
        .note("Offline pricing carries ~25% spread. Small positive gains show as Thin Margin instead of guaranteed profit.")
        .keywords(&["craft_goal_profit", "craft_goal_build", "craft_wallet"])
    } else {
        RichTooltip::new(
            "For My Build Mode",
            "mechanic",
            "Ranks crafting orbs by how much they upgrade **your active PoB 2 build** per Exalt.",
        )
        .badge("Build Upgrade")
        .section(
            "How It Scores Orbs",
            "⚔ Weights rollable mods by your live PoB 2 DPS, [[ehp|EHP]], and [[max_hit|Max Hit]] gains (75%), slot baseline (25%), and guide targets (+40%).\n◈ Divides expected character gain by orb cost; ignores market resale value.",
        )
        .note("Check the verdict banner above: on low-iLv downgrades, buying a cheap Rare or waiting for a higher-iLv base beats slamming orbs.")
        .keywords(&["craft_goal_build", "craft_goal_profit", "craft_weights_provenance"])
    }
}

pub(crate) fn explain_craft_worth_banner(
    title: &str,
    detail: &str,
    badge: &str,
    is_profit_mode: bool,
) -> RichTooltip {
    let cat = if is_profit_mode { "pricing" } else { "mechanic" };
    let mut tip = RichTooltip::new(title, cat, detail).badge(badge);
    if is_profit_mode {
        tip = tip
            .section(
                "When Is Crafting Profitable?",
                "✓ Marked **Profitable** only when expected resale gain clearly beats orb cost plus a safety margin.\n◈ Safety margin is the largest of **15%** of item value, **0.40 Ex**, or **25%** of orb cost.\n⚠ Anything below that floor shows as **Thin Margin** or **Negative EV**.",
            )
            .keywords(&["craft_goal_profit", "craft_goal_build", "craft_wallet"]);
    } else {
        tip = tip
            .section(
                "When Is Crafting Worth It?",
                "✓ Worth rolling: high-iLv bases (**iLv 75+** or key [[ilvl_breakpoints]]), near-upgrades, and items with **T1–T2** keeper mods.\n✕ Skip rolling: low-iLv leveling bases that are already big downgrades rarely beat buying a cheap Rare.",
            )
            .keywords(&["craft_goal_build", "craft_goal_profit", "ilvl_breakpoints"]);
    }
    tip
}

/// Extracts only the non-redundant driver from a profit-move `summary_line`, stripping the
/// repeated `Now X · After Y (... val, -... cost, ... net, ...% win)` math already displayed in
/// `Expected Profit Math` right above it.
pub(crate) fn extract_profit_move_driver(summary_line: &str) -> Option<String> {
    let s = summary_line.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(idx) = s.find("top hit ") {
        let mut tail = s[idx + "top hit ".len()..].trim();
        // Strip only unmatched outer ')' from `(... · top hit Mod (~3.8 Ex))`
        let open_n = tail.bytes().filter(|&b| b == b'(').count();
        let close_n = tail.bytes().filter(|&b| b == b')').count();
        for _ in 0..close_n.saturating_sub(open_n) {
            if let Some(stripped) = tail.strip_suffix(')') {
                tail = stripped.trim_end();
            }
        }
        if !tail.is_empty() {
            return Some(format!("✦ Top hit: {tail}"));
        }
    }
    if let Some(idx) = s.find(" · Now ") {
        let head = s[..idx].trim();
        if !head.is_empty() {
            return Some(head.to_string());
        }
    }
    if s.starts_with("Now ")
        || s.starts_with("Live baseline ")
        || s.starts_with("Cost ")
    {
        return None;
    }
    Some(s.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_profit_craft_move(
    action: &str,
    current_ex: f64,
    current_q25_ex: f64,
    current_q75_ex: f64,
    post_ex: f64,
    cost_ex: f64,
    net_ex: f64,
    profit_prob: f64,
    upside_ex: f64,
    verdict_badge: &str,
    owned: bool,
    summary_line: &str,
    risk_note: &str,
    current_is_live: bool,
    verification_label: &str,
    ood_note: Option<&str>,
) -> RichTooltip {
    let cur_clean = if current_ex.is_finite() {
        current_ex.max(0.0)
    } else {
        0.0
    };
    let post_clean = if post_ex.is_finite() {
        post_ex.max(0.0)
    } else {
        0.0
    };
    let cost_clean = if cost_ex.is_finite() {
        cost_ex.max(0.0)
    } else {
        0.0
    };
    let net_clean = if net_ex.is_finite() {
        net_ex
    } else {
        post_clean - cur_clean - cost_clean
    };
    let gain_ex = post_clean - cur_clean;
    let gain_sign = if gain_ex >= 0.0 { "+" } else { "-" };
    let prob_pct = if profit_prob.is_finite() {
        (profit_prob.clamp(0.0, 1.0) * 100.0).round() as u32
    } else {
        0
    };

    let headline = if net_clean >= 0.0 {
        format!(
            "Expected net profit: **+{}** (**{}%** chance to beat orb cost).",
            fmt_ex_plain(net_clean.abs()),
            prob_pct,
        )
    } else {
        format!(
            "Expected net loss: **-{}** (**{}%** chance to beat orb cost).",
            fmt_ex_plain(net_clean.abs()),
            prob_pct,
        )
    };

    let base_tag = if current_is_live {
        "live Trade2"
    } else {
        "[[offline_estimate|offline estimate]]"
    };
    let ver_low = verification_label.to_ascii_lowercase();
    let ver_icon = if ver_low.contains("disproved") {
        "✕"
    } else if ver_low.contains("verified") && !ver_low.contains("unverified") {
        "✓"
    } else if ver_low.contains("rate-limit")
        || ver_low.contains("cooling")
        || ver_low.contains("checking")
        || ver_low.contains("verifying")
        || ver_low.contains("skipped")
    {
        "⏳"
    } else if ver_low.contains("unusually") || ver_low.contains("too few") {
        "⚠"
    } else {
        "◈"
    };
    let math_block = format!(
        "◈ Now ({base_tag}): **~{}** (range {}–{})\n⚒ Expected after craft: **~{}** (**{gain_sign}{}** value change)\n◈ Orb cost: **-{}**{}\n✦ High-roll upside (top 10%): **~{}**\n{ver_icon} Market check: **{}**",
        fmt_ex_plain(cur_clean),
        fmt_ex_plain(current_q25_ex),
        fmt_ex_plain(current_q75_ex),
        fmt_ex_plain(post_clean),
        fmt_ex_plain(gain_ex.abs()),
        fmt_ex_plain(cost_clean),
        if owned {
            " (owned in stash)"
        } else {
            " (live Alva rate)"
        },
        fmt_ex_plain(upside_ex),
        verification_label,
    );

    let mut tip = RichTooltip::new(action, "pricing", headline)
        .badge(verdict_badge)
        .section("Profit Breakdown", math_block)
        .keywords(&[
            "craft_goal_profit",
            "craft_goal_build",
            "craft_wallet",
            "offline_estimate",
        ]);

    if let Some(ood) = ood_note
        && !ood.trim().is_empty()
    {
        tip = tip.section("Live Market Check", ood.trim());
    }
    if let Some(driver) = extract_profit_move_driver(summary_line) {
        tip = tip.section("What Drives This Move", driver);
    }
    if !risk_note.trim().is_empty() {
        tip = tip.section("Safety & Risk", risk_note.trim());
    }
    tip
}

pub(crate) fn explain_fracture_odds(
    eligible: bool,
    denom: usize,
    unrevealed_trick: bool,
    detail: &str,
) -> RichTooltip {
    let pct = if denom > 0 { 100.0 / denom as f64 } else { 0.0 };
    let (title, badge, summary, rules, note) = if !eligible {
        (
            "Fracturing Orb: Not Eligible".to_string(),
            "Blocked".to_string(),
            "Blocked: [[fracturing_orb|Fracturing Orbs]] need a craftable [[rare_item|Rare]] with 4+ explicit mods and no existing fractured mod.".to_string(),
            "✕ Cannot fracture items with fewer than 4 explicit mods, an existing fractured mod, or a locked state.\n⚒ Exalt or [[desecrated_mods|Desecrate]] up to 4 explicit mods (3 normal + 1 unrevealed Desecrated gives **1-in-3** odds).".to_string(),
            "Reach 4 explicit mods first, or use 3 normal mods + 1 unrevealed Desecrated mod for 1-in-3 odds.".to_string(),
        )
    } else if unrevealed_trick {
        let frac_title = if denom > 0 {
            format!("Fracturing Orb: 1-in-{denom} ({pct:.1}%)")
        } else {
            "Fracturing Orb: 1-in-3 (33.3%)".to_string()
        };
        (
            frac_title,
            "★ 33.3% Trick".to_string(),
            "Unrevealed [[desecrated_mods|Desecrated mod]] boosts target fracture odds from **25%** (**1-in-4**) to **33.3%** (**1-in-3**).".to_string(),
            "★ The unrevealed Desecrated mod counts toward the 4-mod minimum yet **cannot be fractured**.\n⚠ Do NOT unveil before clicking [[fracturing_orb]]: unveiling adds it to the pool and drops odds back to **25%** (**1-in-4**).".to_string(),
            "Fracture BEFORE visiting the Well of Souls to keep the 1-in-3 odds.".to_string(),
        )
    } else if denom > 0 {
        let (rules_txt, note_txt) = if denom > 4 {
            (
                format!(
                    "⚠ Extra mods past 4 dilute your odds (**1-in-{denom}** / **{pct:.1}%** vs **25%** at 4 mods).\n⚒ Check if [[whittling]] can strip junk safely before spending a [[fracturing_orb]].\n✓ Once fractured, that mod survives Chaos, Annulment, Essences, and Whittling."
                ),
                "Trim low-level junk mods first if your target mod is worth protecting.".to_string(),
            )
        } else {
            (
                format!(
                    "✓ Optimal 4-mod pool (**{pct:.1}%** per mod) with no extra mods diluting your odds.\n✓ Once fractured, that mod stays locked through Chaos, Annulment, Essences, and [[whittling]]."
                ),
                "Only a Vaal Orb or [[sanctification|Omen of Sanctification]] can alter or lock a fractured item afterward.".to_string(),
            )
        };
        (
            format!("Fracturing Orb: 1-in-{denom} ({pct:.1}%)"),
            format!("{pct:.1}% per mod"),
            format!(
                "Locks 1 of **{denom}** eligible explicit mods at random (**{pct:.1}%**, **1-in-{denom}** to hit your target mod)."
            ),
            rules_txt,
            note_txt,
        )
    } else {
        (
            "Fracturing Orb Odds".to_string(),
            "Eligible".to_string(),
            "Permanently locks 1 random explicit mod on a 4+ mod [[rare_item|Rare]] so later orbs cannot remove it.".to_string(),
            "✓ Locked mods survive Chaos Orbs, Annulment, Essences, and [[whittling]].\n★ Leaving 1 [[desecrated_mods|Desecrated mod]] unrevealed boosts 4-mod odds from **25%** to **33.3%** (**1-in-3**).".to_string(),
            "Use 4 explicit mods (or 3 normal + 1 unrevealed Desecrated) for the best fracture odds.".to_string(),
        )
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Fracturing_Orb")
        .keywords(&["fracturing_orb", "desecrated_mods", "whittling", "rare_item"]);
    if !detail.trim().is_empty() {
        tip = tip.section("On This Item", detail.trim());
    }
    tip.section("Fracture Rules", rules).note(note)
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn explain_mod_risk_row(
    mod_line: &str,
    dps_pct: f64,
    ehp_pct: f64,
    max_hit: f64,
    res_uncapped: &[String],
    is_whittle_target: bool,
    is_fractured: bool,
) -> RichTooltip {
    explain_mod_risk_row_with_status(
        mod_line,
        dps_pct,
        ehp_pct,
        max_hit,
        res_uncapped,
        is_whittle_target,
        is_fractured,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_mod_risk_row_with_status(
    mod_line: &str,
    dps_pct: f64,
    ehp_pct: f64,
    max_hit: f64,
    res_uncapped: &[String],
    is_whittle_target: bool,
    is_fractured: bool,
    has_pob_delta: bool,
) -> RichTooltip {
    let dps = if dps_pct.is_finite() { dps_pct } else { 0.0 };
    let ehp = if ehp_pct.is_finite() { ehp_pct } else { 0.0 };
    let mh = if max_hit.is_finite() { max_hit } else { 0.0 };
    let high_loss = has_pob_delta
        && (!res_uncapped.is_empty() || dps <= -8.0 || ehp <= -8.0 || mh <= -500.0);
    let med_loss = has_pob_delta && (dps <= -2.0 || ehp <= -2.0 || mh <= -150.0);

    let (title, badge, summary) = if is_fractured {
        (
            "Fractured Mod",
            "LOCKED",
            "[[fracturing_orb|Fractured]] permanently: Chaos Orbs, Annulments, Essences, and [[whittling]] cannot delete or reroll this stat.",
        )
    } else if !has_pob_delta {
        if is_whittle_target {
            (
                "Whittling Target",
                "UNSIMULATED · WHITTLE TARGET",
                "[[whittling|Omen of Whittling]] targets this mod next, but no PoB 2 removal simulation ran for this line.",
            )
        } else {
            (
                "Mod Removal Impact",
                "NOT EVALUATED",
                "No PoB 2 removal impact was simulated for this mod (unrevealed, non-equippable, or skipped check).",
            )
        }
    } else if is_whittle_target {
        (
            "Whittling Target",
            if high_loss {
                "⚠ PROTECT · WHITTLE TARGET"
            } else if med_loss {
                "CAUTION · WHITTLE TARGET"
            } else {
                "SAFE · WHITTLE TARGET"
            },
            "Shows what your PoB 2 build loses if [[whittling|Omen of Whittling]] removes ONLY this stat next.",
        )
    } else {
        (
            "If This Mod Is Removed",
            if high_loss {
                "PROTECT"
            } else if med_loss {
                "CAUTION"
            } else {
                "SAFE TO LOSE"
            },
            "Shows what your PoB 2 build loses if an Annul, Chaos, or Essence removes ONLY this stat.",
        )
    };

    let impact = if !has_pob_delta {
        "⚠ Not evaluated in PoB 2. Do not assume **0.0%** impact without checking this stat manually."
            .to_string()
    } else {
        let mh_str = if mh >= 0.0 {
            format!("+{}", fmt_num(mh))
        } else {
            format!("-{}", fmt_num(mh.abs()))
        };
        let mut s = format!(
            "⚔ DPS: **{}**\n🛡 [[ehp|EHP]]: **{}**  ·  [[max_hit|Worst Max Hit]]: **{mh_str}**",
            fmt_pct(dps),
            fmt_pct(ehp)
        );
        if !res_uncapped.is_empty() {
            s.push_str(&format!(
                "\n⚠ Breaks [[resistance_cap|75% Resistance Cap]]: **{}**",
                res_uncapped.join(", ")
            ));
        }
        s
    };

    let note = if is_fractured {
        "Safe to craft around. Only a Vaal Orb or [[sanctification|Omen of Sanctification]] can lock or alter its roll."
            .to_string()
    } else if !has_pob_delta {
        if is_whittle_target {
            "Removal impact was not simulated. Check whether your build needs this stat before using an Omen of Whittling."
                .to_string()
        } else {
            "Check this stat manually (or test it on the Virtual Bench) before using an Annul, Chaos, or Perfect Essence."
                .to_string()
        }
    } else if is_whittle_target && high_loss {
        "⚠ Whittling removes this stat next and hurts your build badly. Use Sinistral or Dextral Erasure, or skip whittling."
            .to_string()
    } else if is_whittle_target {
        "✓ Whittling removes this stat next and your build barely misses it, so it's safe to reroll."
            .to_string()
    } else if !res_uncapped.is_empty() {
        format!(
            "⚠ Removing this stat drops **{}** below your 75% cap. Keep a Rune or swap ready first.",
            res_uncapped.join(", ")
        )
    } else if high_loss {
        "★ Important stat for your build. Use [[crystallisation|Sinistral or Dextral Crystallisation]] or Erasure Omens to protect this side."
            .to_string()
    } else {
        "✓ Your build barely misses this stat, so it's fine if an Annul, Chaos, or Essence removes it."
            .to_string()
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .section("Build Impact If Removed", impact)
        .note(note)
        .keywords(&[
            "whittling",
            "fracturing_orb",
            "crystallisation",
            "resistance_cap",
            "max_hit",
        ]);
    if !mod_line.trim().is_empty() {
        tip = tip.section("Modifier Line", mod_line.trim());
    }
    tip
}

pub(crate) fn explain_safety_warning(title: &str, detail: &str) -> RichTooltip {
    let clean_title = if title.trim().is_empty() {
        "Crafting Safety Warning"
    } else {
        title.trim()
    };
    let clean_detail = if detail.trim().is_empty() {
        "Irreversible crafting hazard detected on this item. Verify every detail before clicking an orb or Omen."
    } else {
        detail.trim()
    };
    let combined = format!(
        "{} {}",
        clean_title.to_ascii_lowercase(),
        clean_detail.to_ascii_lowercase()
    );

    let (why, note, wiki, kws): (
        &'static str,
        &'static str,
        Option<&'static str>,
        &'static [&'static str],
    ) = if combined.contains("bloodmark") || combined.contains("runeforg") {
        (
            "✕ Runeforging an item with a [[bloodmarked|Bloodmarked suffix]] silently deletes its granted active skill with no warning popup.",
            "Do NOT Runeforge this item if you want to keep its Bloodmark skill.",
            Some("https://www.poe2wiki.net/wiki/Reforging_Bench"),
            &["bloodmarked", "sockets_runes", "sanctification"],
        )
    } else if combined.contains("desecrat") || combined.contains("unrevealed") {
        (
            "⚠ An unrevealed [[desecrated_mods|Desecrated mod]] desyncs PoE 2's orange [[whittling]] preview so it can highlight the wrong stat.\n★ Keeping it unrevealed raises [[fracturing_orb]] odds on 4-mod Rares from **25%** to **33.3%** (**1-in-3**).",
            "Unveil at the Well of Souls before whittling. Leave it unrevealed only if your next click is a Fracturing Orb.",
            Some("https://www.poe2wiki.net/wiki/Desecrated_modifier"),
            &["desecrated_mods", "whittling", "fracturing_orb", "abyssal_echoes"],
        )
    } else if combined.contains("hybrid") || combined.contains("alt+ctrl+c") {
        (
            "⚠ Normal Ctrl+C merges hybrid mods (like Phys% + Accuracy), hiding each mod's real required level from [[whittling]].\n⚒ Hover the item in PoE 2 and press **Alt+Ctrl+C** to read exact [[mod_tier|tiers]] and [[item_level|mod levels]].",
            "Always copy with **Alt+Ctrl+C** before spending an Omen of Whittling on an item with hybrid lines.",
            Some("https://www.poe2wiki.net/wiki/Omen_of_Whittling"),
            &["whittling", "mod_tier", "item_level"],
        )
    } else if combined.contains("sanctif")
        || combined.contains("corrupt")
        || combined.contains("mirror")
    {
        (
            "✕ [[corrupted|Corrupted]], [[sanctified|Sanctified]], and Mirrored items permanently reject crafting orbs, Quality, Artificer Sockets, and [[amulet_anoint|Amulet Anoints]].",
            "Judge this item strictly on its existing stats. No further orb crafting is possible.",
            Some("https://www.poe2wiki.net/wiki/Omen_of_Sanctification"),
            &["sanctification", "corrupted", "sanctified"],
        )
    } else if combined.contains("drop tier") {
        (
            "✦ Unidentified Drop Tier (Tier 1–5) only trims weak mods on initial identification ([[drop_tier_vs_mod_tier]]).\n⚒ Every orb used afterward checks [[item_level]] and [[ilvl_breakpoints]] instead.",
            "Do not pay extra assuming Drop Tier improves Chaos or Exalt rolls.",
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            &["drop_tier_vs_mod_tier", "ilvl_breakpoints", "item_level"],
        )
    } else if combined.contains("cap")
        || combined.contains("dusk")
        || combined.contains("gloam")
        || combined.contains("penumbra")
        || combined.contains("tenebrous")
        || combined.contains("absent")
    {
        (
            "⚠ This base does not use the standard **3 Prefix / 3 Suffix** layout ([[craft_base_caps]]).\n⚒ Check open [[prefix|Prefix]] and [[suffix|Suffix]] counts against this base's true cap before slamming Exalts or Essences.",
            "Assumed 3P/3S layouts can accidentally fill the wrong side on asymmetric bases.",
            Some("https://www.poe2wiki.net/wiki/Modifier"),
            &["craft_base_caps", "open_affix", "prefix", "suffix"],
        )
    } else {
        (
            "⚠ PoE 2 crafting steps are permanent. Verify item state and active inventory Omens before clicking.",
            "Review the pre-lock checklist and Mod Risk Ladder before spending expensive currency.",
            None,
            &["whittling", "fracturing_orb", "sanctification"],
        )
    };

    let mut tip = RichTooltip::new(clean_title, "mechanic", clean_detail)
        .badge("⚠ Craft Guard")
        .section("Why This Matters", why)
        .note(note)
        .keywords(kws);
    if let Some(url) = wiki {
        tip = tip.wiki(url);
    }
    tip
}

pub(crate) fn explain_pre_lock_item(label: &str, done: bool, detail: &str) -> RichTooltip {
    let clean_lbl = label.trim();
    let low = clean_lbl.to_ascii_lowercase();
    let title = if clean_lbl.is_empty() {
        "Pre-Lock Checklist Step".to_string()
    } else {
        format!("Pre-Lock Check: {clean_lbl}")
    };

    let is_socket = low.contains("socket") || low.contains("artificer");
    let is_rune = low.contains("rune") || low.contains("soul core");

    let (summary, wiki, kws): (&'static str, &'static str, &'static [&'static str]) =
        if low.contains("quality") || low.contains("catalyst") {
            (
                "Reach **20%** [[quality|Quality]] before locking: [[sanctification|Omen of Sanctification]] and [[corrupted|Vaal Corruption]] permanently block Whetstones, Scraps, and Catalysts.",
                "https://www.poe2wiki.net/wiki/Quality",
                &["quality", "sanctification", "corrupted"],
            )
        } else if is_socket {
            (
                "Add max Artificer Sockets before locking: Artificer's Orbs cannot modify [[corrupted|Corrupted]] or [[sanctified|Sanctified]] items.",
                "https://www.poe2wiki.net/wiki/Rune",
                &["sockets_runes", "sanctification", "corrupted"],
            )
        } else if low.contains("anoint") || low.contains("instill") {
            (
                "Apply your 3-Emotion [[amulet_anoint|Amulet Anoint]] before locking: [[corrupted|Corrupted]] and [[sanctified|Sanctified]] Amulets can never be instilled.",
                "https://www.poe2wiki.net/wiki/Liquid_Emotion",
                &["amulet_anoint", "notable", "sanctification"],
            )
        } else if is_rune {
            (
                "Socket your final [[sockets_runes|Runes or Soul Cores]] before locking so no socket stays permanently empty or misaligned.",
                "https://www.poe2wiki.net/wiki/Rune",
                &["sockets_runes", "sanctification", "bloodmarked"],
            )
        } else {
            (
                "Finish this reversible step before using a Vaal Orb or [[sanctification|Omen of Sanctification]] to permanently lock the item.",
                "https://www.poe2wiki.net/wiki/Omen_of_Sanctification",
                &["sanctification", "corrupted", "quality", "sockets_runes"],
            )
        };

    let mut status_lines = Vec::new();
    if !detail.trim().is_empty() {
        let prefix = if done { "✓" } else { "⚠" };
        status_lines.push(format!("{prefix} {}", detail.trim()));
    } else if done {
        status_lines.push("✓ Completed on this item.".to_string());
    } else {
        status_lines.push(
            "⚠ Missing on this item. Finish this before clicking a Vaal Orb or Omen of Sanctification."
                .to_string(),
        );
    }
    if is_socket {
        status_lines.push(
            "⚒ Max sockets: **1** on 1H/helm/gloves/boots, **2** on 2H/body armour.".to_string(),
        );
    } else if is_rune {
        status_lines.push("⚠ Check for [[bloodmarked|Bloodmarked]] skills before Runeforging.".to_string());
    }

    RichTooltip::new(title, "mechanic", summary)
        .badge(if done {
            "✓ Ready"
        } else {
            "⚠ Do Before Locking"
        })
        .section("On This Item", status_lines.join("\n"))
        .note(if done {
            "✓ This step is complete. Check that every other pre-lock pill is green before corrupting or sanctifying."
        } else {
            "✕ Do NOT Vaal or Sanctify yet. Once locked, you can never come back to finish this step."
        })
        .wiki(wiki)
        .keywords(kws)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_pool_entry(
    stat_line: &str,
    group: &str,
    req_ilvl: u8,
    tier_rank: u8,
    total_tiers: u8,
    pool_kind: &str,
    tags: &[String],
    blocked_by_existing: bool,
) -> RichTooltip {
    let title = if stat_line.trim().is_empty() {
        "Legal Modifier Pool Entry"
    } else {
        stat_line.trim()
    };
    let badge = if tier_rank > 0 && total_tiers > 0 {
        format!("T{tier_rank}/{total_tiers} · iLv {req_ilvl}")
    } else {
        format!("iLv {req_ilvl}")
    };

    let pk = pool_kind.to_ascii_lowercase();
    let (pool_line, wiki, mut kws): (&'static str, &'static str, Vec<&'static str>) =
        if pk.contains("blood") {
            (
                "⚒ Pool: PoE 2 1.0 [[bloodmarked|Bloodmarked suffix]] via Bloodvials at Varric's Reforging Bench (max 1 per item).",
                "https://www.poe2wiki.net/wiki/Reforging_Bench",
                vec!["bloodmarked", "mod_tier", "ilvl_breakpoints", "whittling"],
            )
        } else if pk.contains("desec") || pk.contains("abyss") {
            (
                "⚒ Pool: [[desecrated_mods|Desecrated]] Well of Souls unveil pool (max 1 per item; reroll once with [[abyssal_echoes]]).",
                "https://www.poe2wiki.net/wiki/Desecrated_modifier",
                vec![
                    "desecrated_mods",
                    "abyssal_echoes",
                    "mod_tier",
                    "ilvl_breakpoints",
                ],
            )
        } else if pk.contains("essence") {
            (
                "⚒ Pool: Guaranteed by a matching Essence (pair Rare Essences with [[crystallisation]] to target Prefix or Suffix).",
                "https://www.poe2wiki.net/wiki/Essence",
                vec!["crystallisation", "mod_tier", "ilvl_breakpoints"],
            )
        } else {
            (
                "⚒ Pool: Standard legal mod pool at this base's [[item_level]] ([[ilvl_breakpoints]]).",
                "https://www.poe2wiki.net/wiki/Modifier",
                vec!["mod_tier", "ilvl_breakpoints", "whittling", "item_level"],
            )
        };

    let summary = if tier_rank == 1 && total_tiers > 0 {
        format!("Top bracket (**T1** of {total_tiers}) requiring **iLv {req_ilvl}+** on this base.")
    } else if tier_rank > 0 && total_tiers > 0 {
        format!(
            "Tier **T{tier_rank}** of {total_tiers} ([[mod_tier|T1 is best]]), requiring **iLv {req_ilvl}+** on this base."
        )
    } else {
        format!("Legal modifier requiring base **iLv {req_ilvl}+** on this item.")
    };

    let mut details = vec![pool_line.to_string()];
    if !group.trim().is_empty() {
        details.push(format!(
            "• Exclusive group: **{}** (max 1 mod from this group per item).",
            group.trim()
        ));
    }
    let clean_tags: Vec<&str> = tags
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !clean_tags.is_empty() {
        details.push(format!("• Mod tags: {}", clean_tags.join(", ")));
    }

    let note = if blocked_by_existing {
        let g = if group.trim().is_empty() {
            "this exclusive group"
        } else {
            group.trim()
        };
        format!(
            "✕ BLOCKED RIGHT NOW: This item already holds a mod in **{g}**. Remove that mod before this line can roll."
        )
    } else {
        format!(
            "✓ Can roll right now. Its **iLv {req_ilvl}** level is also what [[whittling|Omen of Whittling]] checks if it lands."
        )
    };

    if blocked_by_existing && !kws.contains(&"open_affix") {
        kws.push("open_affix");
    }

    RichTooltip::new(title, "modifier", summary)
        .badge(badge)
        .section("Pool Rules", details.join("\n"))
        .note(note)
        .wiki(wiki)
        .keywords(&kws)
}

pub(crate) fn explain_essence_guarantee(
    name: &str,
    tier: &str,
    stat: &str,
    applies: bool,
    note: &str,
) -> RichTooltip {
    let clean_name = if name.trim().is_empty() {
        "Essence Guarantee"
    } else {
        name.trim()
    };
    let clean_tier = tier.trim();
    let tier_low = clean_tier.to_ascii_lowercase();
    let is_rare_essence = tier_low.contains("perfect") || tier_low.contains("corrupted");

    let badge = if clean_tier.is_empty() {
        if applies {
            "Usable Now".to_string()
        } else {
            "Wrong Rarity".to_string()
        }
    } else if applies {
        format!("{clean_tier} · Usable Now")
    } else {
        format!("{clean_tier} · Needs Different Rarity")
    };

    let summary = if !stat.trim().is_empty() {
        if is_rare_essence {
            format!(
                "Guarantees **{}** on a [[rare_item|Rare]] by removing 1 random non-fractured mod first.",
                stat.trim()
            )
        } else {
            format!(
                "Upgrades a [[magic_item|Magic]] item to [[rare_item|Rare]] while keeping existing mods and guaranteeing **{}**.",
                stat.trim()
            )
        }
    } else if is_rare_essence {
        "Removes 1 random non-fractured mod from a [[rare_item|Rare]] and adds its guaranteed stat."
            .to_string()
    } else {
        "Upgrades a [[magic_item|Magic]] item to [[rare_item|Rare]] while keeping existing mods and adding its guaranteed stat."
            .to_string()
    };

    let status_line = if !note.trim().is_empty() {
        format!("{} {}", if applies { "✓" } else { "⚠" }, note.trim())
    } else if applies {
        "✓ Matches this base type and current rarity. Ready to apply.".to_string()
    } else {
        "⚠ Matches this base type, but your item's current rarity does not match this Essence tier."
            .to_string()
    };
    let mech_line = if is_rare_essence {
        "⚒ Pair with [[crystallisation|Sinistral or Dextral Crystallisation]] to limit removal to [[prefix|Prefixes]] or [[suffix|Suffixes]]."
    } else {
        "• Lesser, Normal, and Greater Essences upgrade Magic bases; Perfect and Corrupted Essences modify Rares."
    };

    let footer_note = if !applies {
        "Use Lesser, Normal, or Greater Essences on Magic items, and Perfect or Corrupted Essences on Rares."
    } else if is_rare_essence {
        "Check your Mod Risk Ladder first so you do not remove a core keeper stat."
    } else {
        "Cannot duplicate a mod group already on the Magic base. Check existing mods before clicking."
    };

    RichTooltip::new(clean_name, "mechanic", summary)
        .badge(badge)
        .section("On This Item", format!("{status_line}\n{mech_line}"))
        .note(footer_note)
        .wiki("https://www.poe2wiki.net/wiki/Essence")
        .keywords(&["crystallisation", "rare_item", "magic_item", "prefix", "suffix"])
}

pub(crate) fn explain_base_craft_hint(hint: &crate::types::BaseCraftHint) -> RichTooltip {
    let clean_badge = hint.badge.trim();
    let title = if !clean_badge.is_empty() && hint.ilvl > 0 {
        format!("{clean_badge} · iLv {}", hint.ilvl)
    } else if !clean_badge.is_empty() {
        clean_badge.to_string()
    } else if hint.ilvl > 0 {
        format!("Base iLv Cutoff Check · iLv {}", hint.ilvl)
    } else {
        "Base iLv Cutoff Check".to_string()
    };

    let badge = if hint.worth_crafting {
        "Worth Crafting"
    } else if !hint.missed_breakpoints.is_empty() {
        "Below Top iLv"
    } else {
        "Base Check"
    };

    let summary = if !hint.headline.trim().is_empty() {
        hint.headline.trim().to_string()
    } else if hint.worth_crafting {
        format!(
            "At **iLv {}**, this base clears key endgame [[ilvl_breakpoints]] for crafting.",
            hint.ilvl
        )
    } else {
        format!(
            "Evaluated **iLv {}** against PoE 2 1.0 [[ilvl_breakpoints]] and [[craft_base_caps]].",
            hint.ilvl
        )
    };

    let mut tip = RichTooltip::new(title, "mechanic", summary)
        .badge(badge)
        .wiki("https://www.poe2wiki.net/wiki/Item_level")
        .keywords(&[
            "ilvl_breakpoints",
            "item_level",
            "drop_tier_vs_mod_tier",
            "craft_base_caps",
            "fracturing_orb",
        ]);

    if !hint.unlocked_highlights.is_empty() {
        let lines: Vec<String> = hint
            .unlocked_highlights
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("✓ {s}"))
            .collect();
        if !lines.is_empty() {
            tip = tip.section("Unlocked At This iLv", lines.join("\n"));
        }
    }
    if !hint.missed_breakpoints.is_empty() {
        let lines: Vec<String> = hint
            .missed_breakpoints
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| format!("✕ {s}"))
            .collect();
        if !lines.is_empty() {
            tip = tip.section("Missed iLv Cutoffs", lines.join("\n"));
        }
    }
    if let Some(dt) = hint
        .drop_tier_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tip = tip.section(
            "Drop Tier vs iLv",
            format!("✦ {dt} ([[drop_tier_vs_mod_tier]])"),
        );
    }

    let note = if hint.worth_crafting && hint.missed_breakpoints.is_empty() {
        "Open the Craft tab for exact T1 mod pools, guaranteed Essences, and [[fracturing_orb]] odds."
    } else if !hint.missed_breakpoints.is_empty() {
        "Fine for cheap Essences or leveling upgrades. Save Divines and Omens for an **iLv 81–82+** base that unlocks every T1 roll."
    } else {
        "Open the Craft tab to check legal mod tiers, Essences, and [[fracturing_orb]] odds before spending expensive orbs."
    };
    tip.note(note)
}

pub(crate) fn explain_summary_craft_callout(
    build_reason: Option<&str>,
    profit: Option<&crate::types::SummaryProfitSignal>,
    hint: Option<&crate::types::BaseCraftHint>,
) -> RichTooltip {
    let (title, cat, badge, summary, build_section) = match (build_reason, profit) {
        (Some(b), Some(p)) => (
            "Worth Crafting: Build & Market Profit".to_string(),
            "mechanic",
            if p.verified {
                "✓ Build + Trade2"
            } else {
                "Build + Profit"
            },
            "Strong crafting candidate for **both** your [[craft_goal_build|build]] and [[craft_goal_profit|market profit]]. Click **⚒ Build** or **◈ Profit** to inspect moves.".to_string(),
            (!b.trim().is_empty()).then(|| ("Build Fit", format!("⚔ {}", b.trim()))),
        ),
        (Some(b), None) => (
            "Worth Crafting for Your Build".to_string(),
            "build",
            "Build Craft",
            "Good [[craft_goal_build|build upgrade]] base. Click **⚒ Build** for Essences, [[desecrated_mods|Abyssal Bones]], and safe [[whittling]].".to_string(),
            (!b.trim().is_empty()).then(|| ("Why It Fits", format!("⚒ {}", b.trim()))),
        ),
        (None, Some(p)) => (
            format!("Profitable Craft: {}", p.best_move_name),
            "pricing",
            if p.verified {
                "✓ Trade2 Verified"
            } else {
                "Profit Est."
            },
            "Expected [[craft_goal_profit|resale profit]] beats orb cost. Click **◈ Profit** for full upside odds and live Trade2 comps.".to_string(),
            None,
        ),
        (None, None) => {
            if let Some(h) = hint {
                return explain_base_craft_hint(h);
            }
            return RichTooltip::new(
                "Crafting Callout",
                "mechanic",
                "Click **⚒ Craft** to inspect legal mod pools, Essences, and expected value on this item.",
            );
        }
    };

    let mut tip = RichTooltip::new(title, cat, summary)
        .badge(badge)
        .keywords(&[
            "craft_goal_build",
            "craft_goal_profit",
            "ilvl_breakpoints",
            "fracturing_orb",
            "whittling",
        ]);

    if let Some((sec_title, sec_body)) = build_section
        && !sec_body.trim().is_empty()
    {
        tip = tip.section(sec_title, sec_body);
    }

    if let Some(p) = profit {
        let ver_line = if p.verified {
            "✓ Verified against live Trade2 listings."
        } else {
            "⚠ Estimated from [[offline_estimate|offline pricing]]. Check live Trade2 before spending Divines."
        };
        let mut p_lines = Vec::new();
        if !p.summary_line.trim().is_empty() {
            p_lines.push(format!("◈ {}", p.summary_line.trim()));
        }
        if !p.detail.trim().is_empty() {
            p_lines.push(format!("• {}", p.detail.trim()));
        }
        p_lines.push(ver_line.to_string());
        tip = tip.section("Market Profit Math", p_lines.join("\n"));
    }

    if let Some(h) = hint {
        let mut base_lines = Vec::new();
        if h.ilvl > 0 {
            let slots = if h.rarity == "Normal" {
                "Normal white base".to_string()
            } else if h.rarity == "Magic" {
                format!("Magic · {}P / {}S open", h.open_prefixes, h.open_suffixes)
            } else {
                format!("{}P / {}S open", h.open_prefixes, h.open_suffixes)
            };
            base_lines.push(format!("✦ **iLv {}** · {slots}", h.ilvl));
        }
        if !h.badge.trim().is_empty() && !h.headline.trim().is_empty() {
            base_lines.push(format!("⚒ {}: {}", h.badge.trim(), h.headline.trim()));
        }
        for hl in h.unlocked_highlights.iter().take(2) {
            if !hl.trim().is_empty() {
                base_lines.push(format!("✓ {}", hl.trim()));
            }
        }
        if !base_lines.is_empty() {
            tip = tip.section("Base & Open Slots", base_lines.join("\n"));
        }
    }
    tip
}

pub(crate) fn explain_reforge_ev(ev: &crate::types::ReforgeEvInfo) -> RichTooltip {
    let input = if ev.input_name.trim().is_empty() {
        "Input"
    } else {
        ev.input_name.trim()
    };
    let output = if ev.output_name.trim().is_empty() {
        "Next Tier"
    } else {
        ev.output_name.trim()
    };
    let in_ex = if ev.input_ex.is_finite() {
        ev.input_ex.max(0.0)
    } else {
        0.0
    };
    let out_ex = if ev.output_ex.is_finite() {
        ev.output_ex.max(0.0)
    } else {
        0.0
    };
    let profit = if ev.profit_ex.is_finite() {
        ev.profit_ex
    } else {
        out_ex - in_ex * 3.0
    };
    let roi = if ev.roi_pct.is_finite() {
        ev.roi_pct
    } else {
        0.0
    };
    let cost_3 = in_ex * 3.0;

    let (title, summary, net_icon, note) = if ev.profitable {
        (
            format!("Reforge 3-to-1 Profit: {input} to {output}"),
            format!(
                "Reforging 3× **{input}** into 1× **{output}** nets **+{profit:.1} Ex** (**{roi:+.0}%**) over selling inputs directly."
            ),
            "✓",
            "✓ Guaranteed profit with no RNG. Reforge in sets of 3 before selling on Alva, and check buy-order volume on big stacks.",
        )
    } else if profit > 0.0 {
        (
            format!("Reforge 3-to-1 Marginal: {input} to {output}"),
            format!(
                "Reforging 3× **{input}** into 1× **{output}** clears only **+{profit:.1} Ex**, below the **5% ROI** fee buffer."
            ),
            "⚠",
            "⚠ Profit margin is too small after trade fees. Sell the 3 inputs directly on Alva instead.",
        )
    } else {
        (
            format!("Reforge 3-to-1 Loss: {input} to {output}"),
            format!(
                "Reforging 3× **{input}** into 1× **{output}** loses about **{:.1} Ex** (**{roi:.0}%**); sell the inputs directly instead.",
                profit.abs()
            ),
            "✕",
            "✕ Skip reforging at current league prices. Selling 3 inputs on Alva pays more than 1 upgraded tier.",
        )
    };

    RichTooltip::new(title, "pricing", summary)
        .badge(format!("{profit:+.1} Ex ({roi:+.0}%)"))
        .section(
            "3-to-1 Math (Alva Rates)",
            format!(
                "◈ Inputs: **3× {input}** = **{cost_3:.2} Ex**\n⚒ Output: **1× {output}** = **{out_ex:.2} Ex** ([[reforge_3to1|Reforging Bench]])\n{net_icon} Net per reforge: **{profit:+.2} Ex** (**{roi:+.1}% ROI**)"
            ),
        )
        .note(note)
        .wiki("https://www.poe2wiki.net/wiki/Reforging_Bench")
        .keywords(&["reforge_3to1", "fair_value", "divine_exalt_rate"])
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. WAVE 2 TOOLTIPS (BREAKAGE, ANGE SAFETY, CRAFT MOVES, BUILD DOCTOR, QUEUE)
// ═══════════════════════════════════════════════════════════════════════════

#[allow(clippy::too_many_arguments)]
pub(crate) fn explain_next_craft_move(
    action: &str,
    hit_label: &str,
    provenance: &str,
    cost_ex: f64,
    owned: bool,
    gain_note: &str,
    risk_note: &str,
) -> RichTooltip {
    let clean_action = if action.trim().is_empty() {
        "Next Craft Step"
    } else {
        action.trim()
    };
    let clean_hit = hit_label.trim();
    let cost = if cost_ex.is_finite() && cost_ex > 0.0 {
        cost_ex
    } else {
        0.0
    };
    let prov_low = provenance.trim().to_ascii_lowercase();
    let is_det = prov_low.contains("det");
    let is_guaranteed = clean_hit == "100%" || (is_det && clean_hit.starts_with("100%"));

    let badge_odds = if is_guaranteed {
        "Guaranteed"
    } else if !clean_hit.is_empty() && clean_hit.len() <= 16 {
        clean_hit
    } else if is_det {
        "Exact Odds"
    } else if prov_low.contains("cal") {
        "Estimated"
    } else {
        "Range Est."
    };

    let badge = if owned {
        format!("{badge_odds} · In Stash")
    } else if cost > 0.0 {
        format!("{badge_odds} · ~{}", fmt_ex_plain(cost))
    } else {
        badge_odds.to_string()
    };

    let summary = if is_guaranteed {
        if owned {
            "Guaranteed [[craft_goal_build|build upgrade]] using currency already in your [[craft_wallet|stash]].".to_string()
        } else if cost > 0.0 {
            format!(
                "Guaranteed [[craft_goal_build|build upgrade]] costing **~{}** per try at live Alva rates.",
                fmt_ex_plain(cost)
            )
        } else {
            "Guaranteed [[craft_goal_build|build upgrade]] at negligible currency cost.".to_string()
        }
    } else if !clean_hit.is_empty() {
        if owned {
            format!(
                "**{clean_hit}** chance to hit a [[craft_goal_build|build upgrade]] using currency in your [[craft_wallet|stash]]."
            )
        } else if cost > 0.0 {
            format!(
                "**{clean_hit}** chance to hit a [[craft_goal_build|build upgrade]] at **~{}** per try.",
                fmt_ex_plain(cost)
            )
        } else {
            format!(
                "**{clean_hit}** chance to hit a [[craft_goal_build|build upgrade]] at negligible cost."
            )
        }
    } else if cost > 0.0 {
        format!(
            "Recommended [[craft_goal_build|build upgrade]] step costing **~{}** per try.",
            fmt_ex_plain(cost)
        )
    } else {
        "Recommended [[craft_goal_build|build upgrade]] step for your current item.".to_string()
    };

    let mut details: Vec<String> = Vec::new();
    if !gain_note.trim().is_empty() {
        details.push(format!("✦ {}", gain_note.trim()));
    }
    let clean_risk = risk_note.trim();
    if !clean_risk.is_empty() {
        if clean_risk.starts_with(['✓', '⚠', '✕', '◈', '⚒', '✦', '★']) {
            details.push(clean_risk.to_string());
        } else if clean_risk.to_ascii_lowercase().starts_with("safe") {
            details.push(format!("✓ {clean_risk}"));
        } else {
            details.push(format!("⚠ {clean_risk}"));
        }
    }
    if owned && cost > 0.0 {
        details.push(format!(
            "◈ **In your stash** (worth **~{}** if sold on Alva instead).",
            fmt_ex_plain(cost)
        ));
    }
    let odds_source_line = if is_guaranteed {
        "✓ Guaranteed by PoE 2 crafting rules ([[craft_weights_provenance|how odds work]]).".to_string()
    } else if is_det {
        format!(
            "✓ Exact **{clean_hit}** odds from PoE 2 rules ([[craft_weights_provenance|how odds work]])."
        )
    } else if prov_low.contains("cal") {
        "◈ Estimated odds from PoE 2 tier rarity; GGG keeps exact weights hidden ([[craft_weights_provenance|how odds work]]).".to_string()
    } else {
        "⚠ Estimated range; GGG keeps exact spawn weights hidden ([[craft_weights_provenance|how odds work]]).".to_string()
    };
    details.push(odds_source_line);

    let note = if is_guaranteed {
        if owned {
            "Materials are in your stash. Still check if selling the orb or buying a finished upgrade on Trade2 beats crafting."
        } else {
            "Check Trade2 first in case a finished upgrade is cheaper, or switch to [[craft_goal_profit|For Profit]] for resale value."
        }
    } else if owned {
        "Materials are in your stash. Weigh their resale value against buying a finished upgrade or switching to [[craft_goal_profit|For Profit]]."
    } else {
        "Expect roughly **cost ÷ hit chance** on average. Compare against Trade2 buyouts, or switch to [[craft_goal_profit|For Profit]] for resale value."
    };

    RichTooltip::new(clean_action, "mechanic", summary)
        .badge(badge)
        .section("What It Does", details.join("\n"))
        .note(note)
        .wiki("https://www.poe2wiki.net/wiki/Crafting")
        .keywords(&[
            "craft_weights_provenance",
            "craft_wallet",
            "whittling",
            "fracturing_orb",
            "crystallisation",
        ])
}

pub(crate) fn explain_wallet_mode(
    mode: &str,
    valuation: &str,
    budget_ex: Option<f64>,
    owned_count: usize,
) -> RichTooltip {
    let mode_low = mode.trim().to_ascii_lowercase();
    let val_low = valuation.trim().to_ascii_lowercase();

    let (mode_title, mode_desc) =
        if mode_low.contains("own") || mode_low.contains("stash") || mode_low.contains("ssf") {
            (
                "SSF Owned Only",
                "⚒ Mode: **SSF Owned Only** (uses only currency stacks copied via Ctrl+C in stash).",
            )
        } else {
            (
                "Trade Liquid",
                "⚒ Mode: **Trade Liquid** (prices every orb, Omen, Essence, and Bone at live Alva league rates).",
            )
        };

    let val_desc = if val_low.contains("sunk") || val_low.contains("free") {
        "◈ Valuation: **Owned = Free** (treats stash orbs as 0 Ex outlay to show all no-trade steps)."
    } else {
        "◈ Valuation: **Opportunity Cost** (prices stash orbs at Alva resale value so you do not waste 2-Div Omens on 40-Ex bases)."
    };

    let clean_budget = budget_ex.filter(|b| b.is_finite() && *b >= 0.0);
    let badge = match (clean_budget, owned_count) {
        (Some(b), n) if b > 0.0 && n > 0 => format!("{} · {n} stacks", fmt_ex_plain(b)),
        (Some(b), _) if b > 0.0 => format!("Budget {}", fmt_ex_plain(b)),
        (_, n) if n > 0 => format!("{n} stash stacks"),
        _ => mode_title.to_string(),
    };

    let budget_line = match clean_budget {
        Some(b) if b > 0.0 => format!("Budget cap: **{}**", fmt_ex_plain(b)),
        _ => "Budget cap: **Uncapped**".to_string(),
    };
    let stash_line = if owned_count == 1 {
        "Tracked stacks: **1 stack**".to_string()
    } else {
        format!("Tracked stacks: **{owned_count} stacks**")
    };

    RichTooltip::new(
        format!("Crafting Wallet: {mode_title}"),
        "control",
        "Sets how your [[craft_wallet|Crafting Wallet]] budgets orbs, Omens, Essences, and Abyssal Bones without any external login.",
    )
    .badge(badge)
    .section(
        "Active Settings",
        format!("{mode_desc}\n{val_desc}\n• {budget_line}  ·  {stash_line}"),
    )
    .note("Press **Ctrl+C** on any currency stack in stash to refresh your tracked counts automatically.")
    .keywords(&["craft_wallet", "fair_value", "divine_exalt_rate"])
}

pub(crate) fn explain_craft_target_chip(
    label: &str,
    slot_code: &str,
    min_tier: u8,
    min_ilvl: u8,
    active: bool,
) -> RichTooltip {
    let tier_txt = match min_tier {
        1 => "T1 only".to_string(),
        n if n > 1 => format!("T{n}+"),
        _ => "Any tier".to_string(),
    };
    let summary = if active {
        format!(
            "Active target for your [[craft_mdp_plan|Craft Plan]] (**{tier_txt}**, mod **iLv {min_ilvl}+**)."
        )
    } else {
        format!(
            "Click to add **{label}** ({slot_code}, **{tier_txt}**) to your [[craft_mdp_plan|Craft Plan]] (up to 4 targets)."
        )
    };
    let mut tip = RichTooltip::new(label, "modifier", summary)
        .badge(format!("{slot_code} · {tier_txt}"))
        .keywords(&["craft_mdp_plan", "mod_tier", "ilvl_breakpoints"]);
    if active {
        tip = tip.section(
            "Controls & Cutoff",
            format!(
                "⚒ Click the tier badge to cycle **T1 / T2+ / T3+**, or click **×** to remove.\n✦ Requires base **iLv {min_ilvl}+** to roll this [[mod_tier|tier]] ([[ilvl_breakpoints]])."
            ),
        );
    }
    tip
}

pub(crate) fn explain_craft_solve_mode(mode: crate::craft::SolveMode) -> RichTooltip {
    match mode {
        crate::craft::SolveMode::MinExpectedCost => RichTooltip::new(
            "Lowest Average Cost",
            "control",
            "Finds the legal PoE 2 crafting path with the lowest average Exalt cost, including fresh-base restarts when cheaper.",
        )
        .badge("Avg Cost")
        .section(
            "Best For",
            "◈ Trade-league crafters with enough currency to absorb normal RNG swings across [[mc_percentiles|cost percentiles]].",
        )
        .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_weights_provenance"]),
        crate::craft::SolveMode::MaxBudgetSurvival => RichTooltip::new(
            "Max Budget Survival %",
            "control",
            "Maximizes your chance to finish inside your [[craft_wallet|Wallet]] budget cap instead of chasing a risky average.",
        )
        .badge("Fixed Budget")
        .section(
            "Best For",
            "🛡 Tight budgets where running out of Exalts mid-craft hurts more than paying slightly more on average.",
        )
        .keywords(&["budget_survival_dp", "mc_percentiles", "craft_wallet"]),
        crate::craft::SolveMode::SsfOwnedOnly => RichTooltip::new(
            "SSF Owned-Only Plan",
            "control",
            "Builds a path using ONLY orbs, Omens, Essences, and Bones tracked in your [[craft_wallet|Crafting Wallet]].",
        )
        .badge("Zero Trade")
        .section(
            "Best For",
            "⚒ Solo Self-Found or no-trade sessions. Assumes zero market purchases.",
        )
        .keywords(&["craft_wallet", "craft_mdp_plan", "mc_percentiles"]),
    }
}

pub(crate) fn explain_craft_mc_bar(
    mc: &crate::craft::McVerificationReport,
    budget_ex: f64,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let mut body = format!(
        "✦ Lucky (p10): **{}**  ·  Typical (p50): **{}**\n◈ Average (mean): **{}**  ·  Unlucky (p90): **{}**\n✓ Finished across {} trials: **{:.1}%**",
        format_price_ex(mc.p10_ex, rate),
        format_price_ex(mc.p50_ex, rate),
        format_price_ex(mc.mean_ex, rate),
        format_price_ex(mc.p90_ex, rate),
        mc.trials,
        (mc.success_rate * 100.0).clamp(0.0, 100.0),
    );
    if budget_ex.is_finite() && budget_ex > 0.0 {
        body.push_str(&format!(
            "\n🛡 Within **{}** budget: **{:.1}%**",
            format_price_ex(budget_ex, rate),
            (mc.prob_within_budget * 100.0).clamp(0.0, 100.0),
        ));
    }
    let mut tip = RichTooltip::new(
        "10,000-Trial Craft Cost Spread",
        "mechanic",
        format!(
            "Simulates **{}** real crafting runs against PoE 2's mod pool, blockers, and [[fracturing_orb|Fracture]]/[[whittling|Whittling]] rules.",
            mc.trials
        ),
    )
    .badge(format!("p50 {}", format_price_ex(mc.p50_ex, rate)))
    .section("Simulated Percentiles", body)
    .keywords(&[
        "mc_percentiles",
        "craft_mdp_plan",
        "budget_survival_dp",
        "craft_weights_provenance",
    ]);
    if let Some(ref w) = mc.gap_warning {
        tip = tip.note(w.clone());
    } else {
        tip = tip.note(
            "Bring closer to the unlucky cost (**p75–p90**) than the typical cost (**p50**) so bad RNG doesn't leave you half-finished.",
        );
    }
    tip
}

pub(crate) fn explain_craft_recipe_step(
    step: &crate::craft::CraftRecipeStep,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let hit_txt = if let Some((lo, hi)) = step.hit_prob_range {
        format!(
            "{:.0}–{:.0}%",
            (lo * 100.0).clamp(0.0, 100.0),
            (hi * 100.0).clamp(0.0, 100.0)
        )
    } else {
        format!("{:.0}%", (step.hit_prob * 100.0).clamp(0.0, 100.0))
    };
    let summary = if step.plain_tip.trim().is_empty() {
        format!(
            "Step {}: use **{}** (~{}, **{hit_txt}** hit odds) from your [[craft_mdp_plan|Craft Plan]].",
            step.step_num,
            step.action_label,
            format_price_ex(step.cost_ex, rate),
        )
    } else {
        step.plain_tip.trim().to_string()
    };
    let branches = format!(
        "✓ On Hit: {}\n⚠ On Miss: {}\n◈ Stash: {}",
        step.on_hit_summary, step.on_miss_summary, step.wallet_owned_note
    );
    RichTooltip::new(
        format!("Step {}: {}", step.step_num, step.action_label),
        "mechanic",
        summary,
    )
    .badge(format!("{hit_txt} · {}", format_price_ex(step.cost_ex, rate)))
    .section("Branches & Materials", branches)
    .keywords(&[
        "craft_mdp_plan",
        "craft_weights_provenance",
        "craft_wallet",
        "whittling",
        "fracturing_orb",
    ])
}

pub(crate) fn explain_craft_vs_buy(
    verdict: &crate::craft::CraftVsBuyVerdict,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    match verdict {
        crate::craft::CraftVsBuyVerdict::CraftWins {
            expected_craft_ex,
            market_buy_ex,
            savings_ex,
            summary: _,
        } => {
            let craft_str = format_price_ex(*expected_craft_ex, rate);
            let buy_str = format_price_ex(*market_buy_ex, rate);
            let save_str = format_price_ex(*savings_ex, rate);
            RichTooltip::new(
                "Craft Wins vs. Market",
                "pricing",
                format!(
                    "Crafting saves **~{save_str}** on average compared to buying this item finished."
                ),
            )
            .badge(format!("Save ~{save_str}"))
            .section(
                "Craft vs. Market",
                format!(
                    "⚒ Expected craft cost: **~{craft_str}**\n◈ Market estimate: **~{buy_str}**\n✓ Expected savings: **~{save_str}**"
                ),
            )
            .note("Click **Buy Similar** to check live [[instant_buyout|Trade2 buyouts]] first, and budget for unlucky RNG (**p75–p90**).")
            .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
        }
        crate::craft::CraftVsBuyVerdict::BuyInstead {
            expected_craft_ex,
            market_buy_ex,
            extra_cost_ex,
            summary: _,
        } => {
            let buy_str = format_price_ex(*market_buy_ex, rate);
            if !expected_craft_ex.is_finite() || *expected_craft_ex <= 0.0 {
                RichTooltip::new(
                    "Buy Instead of Crafting",
                    "pricing",
                    format!(
                        "Buy this item for **~{buy_str}** instead: current base or constraints cannot finish this craft."
                    ),
                )
                .badge(format!("Buy ~{buy_str}"))
                .section(
                    "Craft vs. Market",
                    format!(
                        "✕ Craft plan: **Not feasible** with current base or wallet limits\n◈ Market estimate: **~{buy_str}**"
                    ),
                )
                .note("Click **Buy Similar** to open live [[instant_buyout|Trade2 instant buyouts]] matching these exact target mods.")
                .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
            } else {
                let craft_str = format_price_ex(*expected_craft_ex, rate);
                let extra_str = format_price_ex(*extra_cost_ex, rate);
                RichTooltip::new(
                    "Buy Instead of Crafting",
                    "pricing",
                    format!(
                        "Buying saves **~{extra_str}** on average instead of rolling these mods yourself."
                    ),
                )
                .badge(format!("+{extra_str} to craft"))
                .section(
                    "Craft vs. Market",
                    format!(
                        "⚒ Expected craft cost: **~{craft_str}**\n◈ Market estimate: **~{buy_str}**\n⚠ Extra cost to craft: **+{extra_str}**"
                    ),
                )
                .note("Click **Buy Similar** to open live [[instant_buyout|Trade2 instant buyouts]] matching these exact target mods.")
                .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
            }
        }
        crate::craft::CraftVsBuyVerdict::CloseCall {
            expected_craft_ex,
            market_buy_ex,
            summary: _,
        } => {
            let craft_str = format_price_ex(*expected_craft_ex, rate);
            let buy_str = format_price_ex(*market_buy_ex, rate);
            RichTooltip::new(
                "Craft vs. Buy: Close Call",
                "pricing",
                format!(
                    "Expected craft cost (**~{craft_str}**) sits close to market price (**~{buy_str}**). Check live listings first."
                ),
            )
            .badge("Close Call")
            .section(
                "Craft vs. Market",
                format!(
                    "⚒ Expected craft cost: **~{craft_str}**\n◈ Market estimate: **~{buy_str}**\n⚠ Toss-up: buying skips [[mc_percentiles|RNG swings]]; crafting wins mainly if you own the base or orbs."
                ),
            )
            .note("Click **Buy Similar** to check current [[instant_buyout|Trade2 listings]] before spending currency.")
            .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
        }
        crate::craft::CraftVsBuyVerdict::UnpricedCheckTrade2 {
            expected_craft_ex,
            reason: _,
        } => {
            if expected_craft_ex.is_finite() && *expected_craft_ex > 0.0 {
                let craft_str = format_price_ex(*expected_craft_ex, rate);
                RichTooltip::new(
                    "Check Live Trade2 Before Crafting",
                    "pricing",
                    format!(
                        "No cached market price yet. Compare your **~{craft_str}** expected craft cost against live [[instant_buyout|Trade2 buyouts]] first."
                    ),
                )
                .badge(format!("Est {craft_str}"))
                .section(
                    "Craft Cost Estimate",
                    format!(
                        "⚒ Expected craft cost: **~{craft_str}**\n⏳ Market price: **Not cached** (check Trade2 before committing currency)"
                    ),
                )
                .note("Click **Buy Similar** to search live PoE 2 Trade instant buyouts filtered to these exact target mods.")
                .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
            } else {
                RichTooltip::new(
                    "Check Live Trade2 Before Crafting",
                    "pricing",
                    "Current base or budget cannot finish these targets. Search live [[instant_buyout|Trade2 buyouts]] for finished alternatives.",
                )
                .badge("Check Trade2")
                .note("Click **Buy Similar** to compare finished items on Trade2 or relax your target mods.")
                .keywords(&["craft_vs_buy_trade", "mc_percentiles", "instant_buyout"])
            }
        }
    }
}

pub(crate) fn explain_virtual_bench_orb(
    name: &str,
    cost_ex: f64,
    detail: &str,
    div_rate: f64,
) -> RichTooltip {
    let rate = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    RichTooltip::new(name, "control", detail)
        .badge(format!("~{}", format_price_ex(cost_ex, rate)))
        .note("✓ Sandbox only: spends zero currency in game. Use **Undo** or **Reset** anytime in the [[virtual_craft_bench]].")
        .keywords(&["virtual_craft_bench", "whittling", "fracturing_orb"])
}

pub(crate) fn explain_virtual_bench_omen(name: &str, active: bool, detail: &str) -> RichTooltip {
    RichTooltip::new(name, "control", detail)
        .badge(if active { "✓ Active" } else { "Off" })
        .note("Toggle Omens on before clicking Exalt, Chaos, Annul, or Abyssal Bone on the [[virtual_craft_bench]].")
        .keywords(&[
            "virtual_craft_bench",
            "whittling",
            "crystallisation",
            "abyssal_echoes",
        ])
}

pub(crate) fn explain_compact_plan_tracker(
    tracker_line: &str,
    outcome_note: Option<&str>,
) -> RichTooltip {
    let mut tip = RichTooltip::new(
        "Pinned Craft Plan Tracker",
        "mechanic",
        "Tracks your pinned [[craft_mdp_plan|Craft Plan]] in Compact Craft and auto-updates the next step whenever you press **Ctrl+C**.",
    )
    .badge("Click to Open Bench")
    .keywords(&["craft_mdp_plan", "mc_percentiles", "craft_wallet"]);

    if !tracker_line.trim().is_empty() {
        tip = tip.section("Current Step", format!("⚒ {}", tracker_line.trim()));
    }
    if let Some(note) = outcome_note.filter(|s| !s.trim().is_empty()) {
        tip = tip.note(note.trim());
    } else {
        tip = tip.note(
            "Press **Ctrl+C** on the item after each orb to update added and removed mods automatically.",
        );
    }
    tip
}
