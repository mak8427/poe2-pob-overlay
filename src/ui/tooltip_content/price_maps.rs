//! Market pricing KPIs, comparables, histogram, Ange safety, waystones, and Maps suite tooltips.

use super::{RichTooltip, explain_modifier_line};
use crate::maps::{TabletTier, TabletVerdict};
use crate::types::{
    ComparableListing, ComparisonResult, PriceBucket, PriceConfidence, PriceEstimate,
    PriceFilterSpec, PriceSource, SellabilityInfo, WaystoneModRisk, WaystoneReport,
    WaystoneSeverity,
};
use crate::ui::format::{
    MarketLiquidity, PriceCertainty, classify_price_certainty, format_age_hours, format_price_ex,
    format_price_range, format_wait_hours, is_rate_limited_price,
};

pub(crate) fn explain_waystone_kpi(kpi_label: &str, ws: &WaystoneReport) -> RichTooltip {
    match kpi_label {
        "TIER" => RichTooltip::new(
            format!("Waystone Tier T{} (Area Lv {})", ws.tier, ws.area_level),
            "waystone",
            "Sets monster level, boss scaling, and dropped gear [[item_level]] inside this [[waystone|Waystone]].",
        )
        .section(
            "Endgame Breakpoints",
            "✦ **T15 (Area Lv 79)** plus Irradiated or [[corrupted|Corrupted]] bonuses pushes drops to **iLv 81–82+**.\n⚒ Reaching **iLv 81–82+** unlocks top [[mod_tier|T1 crafting rolls]] on endgame bases.",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "item_level", "ilvl_breakpoints", "mod_tier"]),
        "ITEM RARITY" => RichTooltip::new(
            format!("Map Item Rarity (+{}%)", ws.item_rarity_pct),
            "waystone",
            "Boosts [[item_rarity|Item Rarity]] across the whole map, upgrading gear tiers and currency drops.",
        )
        .badge(format!("Waystone Drop +{}%", ws.waystone_drop_pct))
        .section(
            "Sustain & Loot",
            format!(
                "◈ Higher rarity shifts drops toward stronger [[rare_item|Rares]] and higher-tier currency.\n✦ **Waystone Drop +{}%** keeps your high-tier [[waystone|Waystone]] pool self-sustaining.",
                ws.waystone_drop_pct
            ),
        )
        .wiki("https://www.poe2wiki.net/wiki/Rarity")
        .keywords(&["item_rarity", "waystone", "rare_item"]),
        "PACK SIZE" => RichTooltip::new(
            format!("Monster Pack Size (+{}%)", ws.pack_size_pct),
            "waystone",
            "Adds more monsters to every pack for faster XP, more loot, and steadier flask refills.",
        )
        .section(
            "Why It Matters",
            "⚔ Multiplies monster density for Breach, Delirium, and Ritual encounters.\n◈ Stacks with [[item_rarity]] and [[precursor_tablet|Tower Tablets]] to scale total drops per [[waystone|Waystone]].",
        )
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "mapping_axis", "item_rarity"]),
        _ => {
            let bricks = ws
                .mods
                .iter()
                .filter(|m| m.severity == WaystoneSeverity::Brick)
                .count();
            let warns = ws
                .mods
                .iter()
                .filter(|m| m.severity == WaystoneSeverity::Warn)
                .count();
            let summary = if bricks > 0 {
                format!(
                    "Skip or reroll: **{bricks} brick mod(s)** hard-counter your build in this [[waystone|Waystone]]."
                )
            } else if warns > 0 {
                format!(
                    "Run with care: **{warns} warning mod(s)** raise death risk in this [[waystone|Waystone]]."
                )
            } else {
                "Safe to run: zero brick or warning mods detected for your build.".to_string()
            };
            RichTooltip::new("Waystone Risk", "waystone", summary)
                .badge(format!("{bricks} Brick · {warns} Warn"))
                .section(
                    "Risk Tiers",
                    "✕ **BRICK**: breaks your core [[resistances]], recovery, or damage loop.\n⚠ **WARN**: spikes incoming hits against your [[max_hit|Max Hit]] or slows clear speed.\n• Hover any mod row below to inspect how it hits your stats.",
                )
                .wiki("https://www.poe2wiki.net/wiki/Waystone")
                .keywords(&["waystone", "max_hit", "resistances"])
        }
    }
}

pub(crate) fn explain_price_kpi(kpi_label: &str, p: &PriceEstimate) -> RichTooltip {
    let rate = p.divine_ex_rate;
    let lbl = kpi_label.to_ascii_uppercase();
    let is_offline = p.source == PriceSource::OfflineModel;
    if lbl.starts_with("QUICK-SELL") {
        if is_offline {
            RichTooltip::new(
                "Offline Quick-Sell Estimate (Q25)",
                "pricing",
                "Conservative Q25 [[offline_estimate|Offline Estimate]] from item stats and [[item_level]], before live comps load.",
            )
            .badge(format_price_ex(p.quick_sell_ex, rate))
            .section(
                "How It Updates",
                "⏳ Auto-upgrades to live [[quick_sell|Quick-Sell (Q25)]] once GGG Trade comps arrive.\n◈ Click **Check Live** or **Open on Trade** to confirm before listing.",
            )
            .keywords(&["offline_estimate", "quick_sell", "item_level"])
        } else {
            RichTooltip::new(
                "Quick-Sell Price (25th Percentile)",
                "pricing",
                "List near this [[quick_sell|Quick-Sell (Q25)]] price to turn the item into fast currency.",
            )
            .badge(format_price_ex(p.quick_sell_ex, rate))
            .section(
                "Why Not Cheapest?",
                "◈ Sits at the **25th percentile** so you sell fast without matching fake floor listings.\n⚠ The lowest **1–3** Trade listings are often [[price_fixer|price-fixer]] bait or instant snipes.",
            )
            .keywords(&["quick_sell", "fair_value", "price_fixer"])
        }
    } else if lbl.starts_with("FAIR VALUE") || lbl.starts_with("UNIT VALUE") {
        if is_offline {
            RichTooltip::new(
                "Offline Estimate (Q50 Median)",
                "pricing",
                "Local Q50 [[offline_estimate|Offline Estimate]] from item stats and [[item_level]], before live comps load.",
            )
            .badge(format_price_ex(p.fair_ex, rate))
            .section(
                "How It Updates",
                "⏳ Auto-upgrades to live [[fair_value|Fair Value]] once GGG Trade comparables arrive.\n◈ Click **Check Live** or **Open on Trade** before listing high-value drops.",
            )
            .keywords(&["offline_estimate", "fair_value", "item_level"])
        } else if p.comp_count == 0 {
            let src = if p.source == PriceSource::Unknown {
                "League Market Index"
            } else {
                p.source.as_str()
            };
            let title = if lbl.starts_with("UNIT VALUE") {
                "Unit Market Value (League Index)"
            } else {
                "Fair Market Value (League Index)"
            };
            RichTooltip::new(
                title,
                "pricing",
                format!(
                    "Direct league-wide [[fair_value|Fair Value]] quote from **{src}** instead of rare-item comparables."
                ),
            )
            .badge(format_price_ex(p.fair_ex, rate))
            .section(
                "How It's Priced",
                "✓ Standardized items (currency, fragments, gems, and [[unique_item|Uniques]]) trade at uniform league rates.\n◈ Converted at the live [[divine_exalt_rate]] without per-mod Trade filtering.",
            )
            .keywords(&["fair_value", "divine_exalt_rate", "unique_item"])
        } else {
            RichTooltip::new(
                "Fair Market Value (Weighted Median)",
                "pricing",
                "Realistic [[fair_value|Fair Value]] target after stripping price-fixer bait and weighting closer comparables.",
            )
            .badge(format_price_ex(p.fair_ex, rate))
            .section(
                "How It's Calculated",
                "✓ Weights [[instant_buyout|Instant Buyout]] higher than [[in_person_trade|In-Person]] listings.\n◈ Favors higher [[comp_similarity|similarity]] matches and discounts stale or AFK sellers.\n⚠ Drops suspicious bottom outliers automatically to block [[price_fixer|price fixers]].",
            )
            .keywords(&["fair_value", "instant_buyout", "price_fixer", "confidence"])
        }
    } else if lbl.starts_with("PATIENT") {
        if is_offline {
            RichTooltip::new(
                "Offline Patient Estimate (Q75)",
                "pricing",
                "Upper-band Q75 [[offline_estimate|Offline Estimate]] from item stats and [[item_level]], before live comps load.",
            )
            .badge(format_price_ex(p.patient_ex, rate))
            .section(
                "How It Updates",
                "⏳ Auto-upgrades to live [[patient_price|Patient Price (Q75)]] once GGG Trade comps arrive.\n✦ Check live comps before pricing items with top [[roll_pct|roll percentiles]] or [[open_affix|open affixes]].",
            )
            .keywords(&["offline_estimate", "patient_price", "roll_pct", "open_affix"])
        } else {
            RichTooltip::new(
                "Patient Price (75th Percentile)",
                "pricing",
                "Start near this [[patient_price]] if your rolls are strong and you can wait.",
            )
            .badge(format_price_ex(p.patient_ex, rate))
            .section(
                "When To Aim High",
                "✦ Best when your item has top [[roll_pct|roll percentiles]] or useful [[open_affix|open affixes]].\n◈ Step down **10–15%** every few hours toward [[fair_value|Fair Value]] if unsold.",
            )
            .keywords(&["patient_price", "roll_pct", "open_affix"])
        }
    } else if lbl.starts_with("STACK") {
        let n = p.stack_size.unwrap_or(1);
        let mut tip = RichTooltip::new(
            format!("Full Stack Total ({n}×)"),
            "pricing",
            format!("Combined value of all **{n}** items in this stack (**Unit Value × {n}**)."),
        )
        .section(
            "Bulk Pricing",
            "◈ Converted using the live [[divine_exalt_rate]] for the active league.\n• Full stacks often trade slightly above single-unit [[fair_value|Fair Value]].",
        )
        .keywords(&["fair_value", "divine_exalt_rate"]);
        if p.fair_ex.is_finite() && p.fair_ex > 0.0 {
            tip = tip.badge(format_price_ex(p.fair_ex * n as f64, rate));
        }
        tip
    } else if lbl.starts_with("7D TREND") {
        let mut tip = RichTooltip::new(
            "7-Day Market Price Trend",
            "pricing",
            "Shows whether league prices for this item rose or fell over the past **7 days**.",
        )
        .section(
            "Trading Signal",
            "✓ **Positive (+)**: rising demand; holding near [[patient_price]] often pays off.\n⚠ **Negative (-)**: drifting down; selling closer to [[quick_sell]] avoids losing value.",
        )
        .keywords(&["fair_value", "divine_exalt_rate"]);
        if let Some(pct) = p.trend_7d_pct.filter(|v| v.is_finite()) {
            tip = tip.badge(format!("{pct:+.1}% (7d)"));
        }
        tip
    } else if lbl.starts_with("CONFIDENCE") || lbl.starts_with("SOURCE") {
        if is_offline {
            RichTooltip::new(
                format!("Offline Model Estimate ({}%)", p.confidence_pct),
                "pricing",
                "Local [[offline_estimate|Offline Estimate]] from item stats and [[item_level]], before live PoE 2 Trade comps load.",
            )
            .badge("OFFLINE EST.")
            .section(
                "How To Confirm",
                "⏳ Auto-upgrades to live [[fair_value|Fair Value]] once GGG Trade comparables arrive.\n◈ Click **Check Live**, **Retry**, or **Open on Trade** before listing big-ticket drops.",
            )
            .keywords(&["offline_estimate", "fair_value", "confidence"])
        } else if p.comp_count == 0 {
            let src = if p.source == PriceSource::Unknown {
                "League Market Index"
            } else {
                p.source.as_str()
            };
            RichTooltip::new(
                format!("Market Price Source ({src})"),
                "pricing",
                "Direct league-wide market quote from live economy feeds instead of rare-item comparables.",
            )
            .badge(src)
            .section(
                "Why No Comps?",
                "✓ Standardized items (currency, fragments, gems, and [[unique_item|Uniques]]) trade at uniform league rates.\n◈ Uses live **poe2scout** and **poe.ninja** quotes converted at the current [[divine_exalt_rate]].",
            )
            .keywords(&["fair_value", "divine_exalt_rate"])
        } else {
            let conf_lbl = p.confidence.as_str();
            let title = if p.confidence == PriceConfidence::None {
                format!("Valuation Confidence ({}%)", p.confidence_pct)
            } else {
                format!("Valuation Confidence ({conf_lbl} {}%)", p.confidence_pct)
            };
            let sample_body = if p.filtered_outliers > 0 {
                format!(
                    "◈ Sample: **{}** unique sellers (**{}** [[instant_buyout|Instant]], **{}** [[in_person_trade|In-Person]]).\n✓ Stripped **{}** suspicious lowball listing(s) for [[price_fixer|price-fixer]] protection.\n⚠ Low confidence signals thin supply or loose filters: double-check the comps below.",
                    p.comp_count, p.instant_count, p.in_person_count, p.filtered_outliers
                )
            } else {
                format!(
                    "◈ Sample: **{}** unique sellers (**{}** [[instant_buyout|Instant]], **{}** [[in_person_trade|In-Person]]).\n⚠ Low confidence signals thin supply or loose filters: double-check the comps below.",
                    p.comp_count, p.instant_count, p.in_person_count
                )
            };
            RichTooltip::new(
                title,
                "pricing",
                "Shows how tightly live PoE 2 Trade sellers agree on this item's [[confidence|price estimate]].",
            )
            .badge(p.source.as_str())
            .section("Sample Breakdown", sample_body)
            .keywords(&["confidence", "instant_buyout", "in_person_trade"])
        }
    } else {
        RichTooltip::new(
            kpi_label,
            "pricing",
            "Live PoE 2 Market status: tweak filters and click **Retry**, or click **Open on Trade**.",
        )
        .section(
            "Quick Adjustments",
            "◈ Lower the [[roll_floor|Roll %]] button or uncheck **1–2** niche mods if supply looks thin.\n• Click **Open on Trade** to verify unusual bases directly on GGG Trade.",
        )
        .keywords(&["fair_value", "roll_floor"])
    }
}

pub(crate) fn explain_price_error(err: &str) -> RichTooltip {
    let low = err.to_ascii_lowercase();
    let is_rate_limit = low.contains("rate") || low.contains("429") || low.contains("limit");
    let is_unsupported = low.contains("not supported") || low.contains("without an item name");
    let summary = if err.trim().is_empty() {
        "No live PoE 2 Trade listings matched your active filters."
    } else {
        err
    };
    let (badge, fix) = if is_rate_limit {
        (
            "Rate Limited",
            "⏳ GGG Trade is cooling down briefly after rapid queries.\n• Wait a few seconds and click **Retry**, or click **Trade** to check manually.",
        )
    } else if is_unsupported {
        (
            "Use Trade",
            "◈ Automatic comparable search does not cover this item type.\n• Click **Trade** to check live listings directly on GGG Trade.",
        )
    } else {
        (
            "No Match",
            "⚠ No live listing matched every active filter at once.\n• Click **Edit all**, uncheck **1–2** niche mods, or lower [[roll_floor|Roll]] to **75%**.\n• Turn off [[same_base]] for rares, then click **Retry** or **Trade**.",
        )
    };
    RichTooltip::new("Why Pricing Missed", "pricing", summary)
        .badge(badge)
        .section("How To Fix", fix)
        .keywords(&["roll_floor", "same_base"])
}

pub(crate) fn explain_waystone_mod(m: &WaystoneModRisk) -> RichTooltip {
    let (badge, practical, note) = match m.severity {
        WaystoneSeverity::Brick => (
            "✕ BRICK · Reroll",
            "Avoid or reroll: this [[waystone|Waystone]] mod hard-counters your build's core defense, sustain, or damage.",
            "✕ Running a bricked Waystone risks losing the map and all Tower juice.",
        ),
        WaystoneSeverity::Warn => (
            "⚠ WARN · Caution",
            "Play carefully or reroll if pushing XP: this mod spikes incoming hits or slows clear.",
            "⚠ Check your [[max_hit|Max Hit]] and [[resistances]] before opening boss or Breach fights.",
        ),
        WaystoneSeverity::Safe => (
            "✓ SAFE · Low Impact",
            "Safe to run: minimal impact on your current defenses and recovery.",
            "✓ No reroll needed for this modifier alone.",
        ),
    };
    let mut tip = RichTooltip::new("Waystone Modifier Risk", "waystone", practical)
        .badge(badge)
        .section("Exact Mod", &m.text)
        .note(note)
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&["waystone", "max_hit", "resistances"]);
    if !m.reason.trim().is_empty() {
        tip = tip.section("Why Flagged For Your Build", &m.reason);
    }
    tip
}

pub(crate) fn explain_price_filter_row(
    spec: &PriceFilterSpec,
    slot_hint: Option<&str>,
) -> RichTooltip {
    if spec.id == "req.lvl_max" {
        let cap_txt = spec
            .min_value
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| format!("{:.0}", v.round()))
            .unwrap_or_else(|| "any".to_string());
        let state = if spec.enabled {
            format!(
                "✓ Active in PoE 2 Trade search: caps comparable listings to **Requires Level ≤ {cap_txt}**.\n• Stops Lv 65+ endgame dump-tab gear from polluting leveling item prices."
            )
        } else {
            "• Disabled in PoE 2 Trade search (any character level).\n• Check the box or enter a level cap to restrict comparables to your level bracket.".to_string()
        };
        let mut tip = RichTooltip::new(
            "Max Required Character Level",
            "pricing",
            "Limits Trade2 comparables to items equippable at or below this character level.",
        )
        .badge(format!("Req Lv ≤ {cap_txt}"))
        .section("Trade Search Filter", state)
        .keywords(&["fair_value", "confidence"]);
        if spec.item_value.is_finite() && spec.item_value > 0.0 {
            tip = tip.note(format!(
                "◈ Your item requires **Level {:.0}**. Campaign items auto-cap below endgame (Lv 40–62) so Lv 65+ endgame dump gear cannot distort the price.",
                spec.item_value
            ));
        }
        return tip;
    }

    let mut tip = explain_modifier_line(&spec.label, None, None, None, None, slot_hint);
    let state_desc = match (spec.enabled, spec.min_value) {
        (true, Some(mv)) if mv.is_finite() && mv >= 0.0 => format!(
            "✓ Active in PoE 2 Trade search (requires **≥ {mv:.1}**).\n• Uncheck to widen results, or edit the minimum and press **Enter** to re-price."
        ),
        (true, _) => "✓ Active in PoE 2 Trade search (any roll).\n• Uncheck to broaden comparables when supply is thin.".to_string(),
        (false, _) => "• Ignored in PoE 2 Trade search.\n• Check the box or enter a minimum value to include this mod.".to_string(),
    };
    tip = tip.section("Trade Search Filter", state_desc);
    if spec.item_value.is_finite() && spec.item_value > 0.0 {
        tip = tip.note(format!(
            "◈ Your item rolled **{:.1}**. Use [[roll_floor|Roll 75% / 85% / 95%]] below to scale all minimums together.",
            spec.item_value
        ));
    }
    tip.keywords.push("roll_floor");
    tip
}

pub(crate) fn explain_histogram_bucket(
    bucket: &PriceBucket,
    is_fair_bucket: bool,
    is_exact_fair: bool,
) -> RichTooltip {
    let single_price = (bucket.max_ex - bucket.min_ex).abs() <= 1e-6 * bucket.max_ex.max(1.0);
    let title = if single_price {
        format!("Price Level: {}", bucket.label)
    } else {
        format!("Price Band: {}", bucket.label)
    };
    let mut tip = RichTooltip::new(
        title,
        "pricing",
        format!(
            "Holds **{}** comparable listing(s) at this [[histogram|price band]], including **{}** via [[instant_buyout|Instant Buyout]].",
            bucket.count, bucket.instant_count
        ),
    )
    .badge(if is_fair_bucket && is_exact_fair {
        "★ Fair Value Bucket"
    } else if is_fair_bucket {
        "★ Nearest to Fair Value"
    } else {
        "Market Bucket"
    })
    .section(
        "How To Read",
        if is_fair_bucket {
            "★ Tall bars near this bucket show tight seller agreement around [[fair_value|Fair Value]].\n⚠ Isolated bars far to the left are usually [[price_fixer|price-fixer]] bait."
        } else {
            "◈ Taller bars mark where most live sellers cluster their asking prices.\n⚠ Lonely bars far below the main cluster are often [[price_fixer|price-fixer]] bait."
        },
    )
    .keywords(&["histogram", "fair_value", "instant_buyout", "price_fixer"]);
    if is_fair_bucket {
        tip = tip.note(if is_exact_fair {
            "★ This highlighted bar holds the item's anti-fixer Fair Value."
        } else {
            "★ Nearest populated market bar to the item's Fair Value."
        });
    }
    tip
}

pub(crate) fn explain_comp_listing(comp: &ComparableListing, rate: f64) -> RichTooltip {
    let price_txt = if comp.price_display.trim().is_empty() {
        format_price_ex(comp.price_ex, rate)
    } else {
        comp.price_display.clone()
    };
    let trade_type = if comp.is_instant {
        "[[instant_buyout|Instant Buyout]] listing: strongest price signal because buyers purchase right away with no whisper."
    } else if comp.is_afk {
        "AFK [[in_person_trade|In-Person]] seller: heavily down-weighted because the seller may not answer whispers."
    } else {
        "Online [[in_person_trade|In-Person]] listing: requires whispering the seller, weighted below Instant Buyout."
    };
    let age_txt = if comp.age_label.trim().is_empty() {
        format_age_hours(comp.age_hours)
    } else {
        comp.age_label.trim().to_string()
    };
    let badge_txt = if age_txt.is_empty() {
        format!("Sim {}%", comp.similarity_pct)
    } else {
        format!("Sim {}% · {age_txt}", comp.similarity_pct)
    };
    let mut tip = RichTooltip::new(
        format!("Comparable Listing · {price_txt}"),
        "pricing",
        trade_type,
    )
    .badge(badge_txt)
    .keywords(&[
        "comp_similarity",
        "instant_buyout",
        "price_fixer",
        "fair_value",
    ]);

    let matched_line = match (comp.base_type.trim(), comp.summary.trim()) {
        ("", "") => None,
        (base, "") => Some(base.to_string()),
        ("", sum) => Some(sum.to_string()),
        (base, sum) => Some(format!("{base} · {sum}")),
    };
    if let Some(line) = matched_line {
        tip = tip.section("Matched Stats", line);
    }
    if let Some(reason) = comp
        .rejected_reason
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        tip = tip.note(format!(
            "✕ Excluded from [[fair_value|Fair Value]]: {reason}"
        ));
    } else {
        tip = tip.note(format!(
            "◈ Weighted at **{}%** [[comp_similarity|similarity]] toward [[fair_value|Fair Value]].",
            comp.similarity_pct
        ));
    }
    tip
}

pub(crate) fn explain_price_pill(res: &ComparisonResult, is_sell: bool) -> RichTooltip {
    let Some(p) = &res.price else {
        return RichTooltip::new(
            "Market Price Check",
            "pricing",
            "Click to pin the HUD and fetch live PoE 2 Trade comparables for this item.",
        )
        .keywords(&["fair_value", "price_fixer"]);
    };
    let cert = classify_price_certainty(p);
    let fair = format_price_ex(p.fair_ex, p.divine_ex_rate);
    let tilde = if cert.needs_tilde { "~" } else { "" };

    let build_iqr_section = |p: &PriceEstimate| -> Option<String> {
        let mut lines = Vec::new();
        if p.quick_sell_ex.is_finite()
            && p.quick_sell_ex > 0.0
            && p.patient_ex.is_finite()
            && p.patient_ex > 0.0
        {
            let q25 = format_price_ex(p.quick_sell_ex, p.divine_ex_rate);
            let q75 = format_price_ex(p.patient_ex, p.divine_ex_rate);
            if q25 != q75 {
                let band = format_price_range(p.quick_sell_ex, p.patient_ex, p.divine_ex_rate);
                lines.push(format!(
                    "◈ IQR (Q25–Q75): **{band}** (Quick-Sell **{q25}** · Fair **{fair}** · Patient **{q75}**)"
                ));
            } else {
                lines.push(format!(
                    "◈ Tight cluster around **{fair}** (Q25 and Q75 match)."
                ));
            }
        }
        if let Some(r) = cert.iqr_ratio {
            if r >= 3.0 {
                lines.push(format!(
                    "✕ Huge **{r:.1}×** IQR spread: listings vary wildly, so one number is only a rough guide."
                ));
            } else if r >= 1.75 {
                lines.push(format!(
                    "⚠ Wide **{r:.1}×** IQR spread: roll quality, open slots, or secondary mods swing price heavily."
                ));
            } else if r >= 1.35 {
                lines.push(format!(
                    "✦ Normal **{r:.1}×** IQR spread: stronger rolls lean toward Patient Price."
                ));
            } else if cert.liquidity != MarketLiquidity::LeagueIndex {
                lines.push(format!(
                    "✓ Tight **{r:.2}×** IQR spread: live sellers agree closely on value."
                ));
            }
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    };

    let build_signal_lines = |p: &PriceEstimate| -> Vec<String> {
        let mut signals = Vec::new();
        match cert.liquidity {
            MarketLiquidity::Deep => {
                if p.total_matches > p.comp_count as u64 {
                    signals.push(format!(
                        "✓ **Deep market:** **{}** unique sellers (**{}** total listings).",
                        p.comp_count, p.total_matches
                    ));
                } else {
                    signals.push(format!(
                        "✓ **Deep market:** **{}** unique sellers.",
                        p.comp_count
                    ));
                }
            }
            MarketLiquidity::Active => {
                signals.push(format!(
                    "✓ **Active market:** **{}** unique comparable sellers.",
                    p.comp_count
                ));
            }
            MarketLiquidity::Thin => {
                signals.push(format!(
                    "⚠ **Thin market:** only **{}** live sellers, so a few sales can swing prices.",
                    p.comp_count
                ));
            }
            MarketLiquidity::Barren => {
                let n = p.comp_count;
                signals.push(format!(
                    "✕ **Barren market:** only **{}** live {}, so reliable pricing is very difficult.",
                    n,
                    if n == 1 { "offer" } else { "offers" }
                ));
            }
            MarketLiquidity::LeagueIndex => {
                let src = if p.source == PriceSource::Unknown {
                    "league index"
                } else {
                    p.source.as_str()
                };
                signals.push(format!(
                    "✓ **Standardized market:** uniform quote from **{src}**."
                ));
            }
            MarketLiquidity::OfflineOnly => {
                signals.push(
                    "⏳ **Offline pricing model:** estimated from item stats & iLv before live Trade2 confirmation (wider uncertainty band)."
                        .to_string(),
                );
            }
        }

        if let Some(share) = cert.instant_share
            && p.comp_count > 0
        {
            let pct = (share * 100.0).round() as u32;
            if share >= 0.5 {
                signals.push(format!(
                    "✓ **{}% Instant Buyout** (**{}/{}**): binding buyouts resistant to fake bait.",
                    pct, p.instant_count, p.comp_count
                ));
            } else if p.instant_count == 0 {
                signals.push(format!(
                    "⚠ **No Instant Buyouts** (**0/{}**): whisper-only sellers are softer signals.",
                    p.comp_count
                ));
            } else {
                signals.push(format!(
                    "⚠ **Low Instant Buyout share** (**{}%**, **{}/{}**): mostly whisper listings.",
                    pct, p.instant_count, p.comp_count
                ));
            }
        }

        if let Some(sim) = cert.avg_similarity_pct {
            if sim < 60 {
                signals.push(format!(
                    "⚠ **Loose comparables ({sim}% avg match):** closest live listings differ on rolls or secondary stats."
                ));
            } else if sim >= 85 {
                signals.push(format!(
                    "✓ **Close twins ({sim}% avg match):** live comparables closely mirror your item's rolls."
                ));
            }
        }

        if p.sellability.is_none()
            && let Some(age_h) = cert.median_age_hours
        {
            let age_str = format_age_hours(age_h);
            if age_h >= 72.0 {
                signals.push(format!(
                    "⚠ **Slow-moving market (median age {age_str}):** listings sit unsold for days; undercut slightly to sell fast."
                ));
            } else if age_h <= 6.0 {
                signals.push(format!(
                    "✦ **Fresh listings (median age {age_str}):** active right-now demand."
                ));
            }
        }

        if let Some(afk) = cert.afk_share
            && afk >= 0.50
        {
            let pct = (afk * 100.0).round() as u32;
            signals.push(format!(
                "⚠ **Mostly AFK sellers ({pct}% AFK):** whisper-only asking prices may go unanswered."
            ));
        }

        if let Some(rel) = p
            .relaxation_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if rel.starts_with("Auto-tightened") {
                signals.push(format!("✓ **Tightened search:** {rel}."));
            } else {
                signals.push(format!(
                    "⚠ **Scarce exact matches:** widened search ({rel})."
                ));
            }
        }

        if p.filtered_outliers > 0 {
            let n = p.filtered_outliers;
            if n >= 3 {
                signals.push(format!(
                    "✕ **Heavy price-fixer noise:** stripped **{n}** suspicious lowball listings ([[price_fixer]])."
                ));
            } else if n == 2 {
                signals.push(
                    "⚠ Stripped **2** suspicious lowball listings for [[price_fixer|price-fixer]] protection."
                        .to_string(),
                );
            } else {
                signals.push(
                    "✓ Stripped **1** lowball outlier cleanly for [[price_fixer|price-fixer]] protection."
                        .to_string(),
                );
            }
        } else if let Some(w) = p
            .fixer_warning
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            signals.push(format!("⚠ {w}"));
        }

        if let Some(pct) = p.trend_7d_pct.filter(|v| v.is_finite() && v.abs() >= 8.0) {
            if pct > 0.0 {
                signals.push(format!(
                    "✦ **Rising demand ({pct:+.0}% / 7d):** trending up; starting near Patient Price can pay off."
                ));
            } else {
                signals.push(format!(
                    "⚠ **Falling price ({pct:+.0}% / 7d):** trending down; selling closer to Quick-Sell avoids losing value."
                ));
            }
        }

        if let Some(ref ange) = p.ange_safety
            && ange.is_meta_sleeper
        {
            signals.push(
                "★ **Off-build Meta Sleeper:** strong demand from other builds; Merchant Tab snipers buy underpriced drops fast."
                    .to_string(),
            );
        }

        signals
    };

    if p.loading {
        if p.ok && p.source == PriceSource::OfflineModel {
            let mut tip = RichTooltip::new(
                format!("Offline Estimate: ~{fair} (Checking Live…)"),
                "pricing",
                "Showing local [[offline_estimate|Offline Estimate]] now while live PoE 2 Trade listings load.",
            )
            .badge(format!("{} · Updating", cert.badge_label))
            .keywords(&["offline_estimate", "fair_value", "price_spread", "price_fixer"]);
            if let Some(iqr) = build_iqr_section(p) {
                tip = tip.section("IQR Price Range", iqr);
            }
            tip = tip.section(
                "What Happens Next",
                "⏳ Upgrades automatically to live [[fair_value|Fair Value]] once GGG Trade responds.\n• Click to pin and inspect search filters on the Price tab.",
            );
            return tip;
        }
        if p.ok {
            return RichTooltip::new(
                format!("Updating Live Price (was ~{fair})…"),
                "pricing",
                "Fetching fresh PoE 2 Trade comparables using your updated search filters.",
            )
            .badge("Updating")
            .note("⏳ Price refreshes in place once GGG Trade responds.")
            .keywords(&["fair_value", "roll_floor", "price_fixer"]);
        }
        return RichTooltip::new(
            "Fetching Market Price…",
            "pricing",
            "Querying live PoE 2 Trade comparables and filtering out [[price_fixer|price-fixer]] bait.",
        )
        .badge("Loading")
        .note("⏳ Click to pin the HUD and adjust live filters on the Price tab.")
        .keywords(&["fair_value", "price_fixer"]);
    }

    if is_rate_limited_price(p) {
        let err = p
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("GGG Trade is temporarily rate-limiting searches.");
        let mut tip = RichTooltip::new(
            "GGG Trade Rate-Limited",
            "pricing",
            "Live Trade2 pricing paused briefly to respect GGG's burst limit. Wait a few seconds and click **Retry** (or **Trade**).",
        )
        .badge("Rate Limited")
        .section("Status", format!("⏳ {err}"))
        .keywords(&["fair_value", "offline_estimate"]);
        if p.ok && p.fair_ex.is_finite() && p.fair_ex > 0.0 {
            tip = tip.section(
                "Rough Local Prior (Unverified)",
                format!(
                    "⚠ Local offline model guesses **~{fair}** without live comps (can run high on campaign/leveling gear; verify live once cooldown ends)."
                ),
            );
        }
        return tip.note(
            "⏳ Avoid rapid Ctrl+C spam for a few seconds, then click **Retry** on the Price tab.",
        );
    }

    if !p.ok {
        return RichTooltip::new(
            "Barren / No Market Match",
            "pricing",
            p.error
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("No live listings matched your current strict filters."),
        )
        .badge("No Match")
        .section(
            "How To Price It",
            "✕ Zero comparable listings matched all active filters at once.\n• Click to open the Price tab, uncheck **1–2** niche mods, or lower [[roll_floor|Roll %]].\n• Turn off [[same_base]] for rares, then click **Retry** or **Trade**.",
        )
        .note("✕ Barren search: loosen filters or check live Trade2 manually before listing.")
        .keywords(&["roll_floor", "same_base"]);
    }

    let is_offline = p.source == PriceSource::OfflineModel;
    let sell_info = p.sellability.as_ref();
    let title = if is_sell {
        format!("SELL! Worth {tilde}{fair}")
    } else if is_offline {
        format!("Offline Estimate: ~{fair}")
    } else if sell_info.is_some_and(|s| s.below_trade_friction) {
        format!("Asking Floor: {tilde}{fair} (Low Demand)")
    } else if cert.level == PriceCertainty::High {
        format!("Fair Value: {tilde}{fair}")
    } else {
        format!("Estimated Value: {tilde}{fair}")
    };

    let badge =
        if let Some(s) = sell_info.filter(|s| s.below_trade_friction || s.sell_prob_24h < 0.25) {
            let p24 = (s.sell_prob_24h * 100.0).round() as u32;
            if p24 < 1 {
                format!("{} · <1% / 24h", cert.badge_label)
            } else {
                format!("{} · ~{p24}% / 24h", cert.badge_label)
            }
        } else if p.confidence_pct > 0 && cert.liquidity != MarketLiquidity::LeagueIndex {
            format!("{} · {}%", cert.badge_label, p.confidence_pct)
        } else {
            cert.badge_label.to_string()
        };

    let summary = if is_sell {
        "Downgrade for your build, yet its market value clears your [[sell_callout|SELL! threshold]]: list it instead of vendoring."
    } else if sell_info.is_some_and(|s| s.below_trade_friction) {
        "Surviving listings sit unsold with stronger comps at the same floor, pushing real clearing value below PoE 2's 1 Ex gear trade friction."
    } else {
        match cert.level {
            PriceCertainty::High => {
                "High-certainty [[fair_value|Fair Value]] backed by strong, liquid market consensus. Click to open the Price tab."
            }
            PriceCertainty::Moderate => {
                "Real tradeable item with moderate uncertainty: check the [[price_spread|IQR range]] and market signals below before listing."
            }
            PriceCertainty::Weak => {
                if sell_info.is_some_and(|s| s.sell_prob_24h < 0.20) {
                    "Stalled or dominated asking floor: listing at asking price will sit unsold unless you undercut toward Fast-Clear."
                } else {
                    "High-uncertainty price signal (wide spread, heavy fixer bait, AFK sellers, or low index confidence): verify live Trade comps before listing."
                }
            }
            PriceCertainty::Dead => {
                "Barren or unsellable market: almost zero active clearing demand makes this unreliable or not worth listing."
            }
        }
    };

    let mut tip = RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .keywords(&[
            "fair_value",
            "price_spread",
            "confidence",
            "instant_buyout",
            "price_fixer",
        ]);

    if let Some(iqr) = build_iqr_section(p) {
        tip = tip.section("IQR Price Range", iqr);
    }

    if let Some(s) = sell_info {
        let mut s_lines = Vec::new();
        let p24 = (s.sell_prob_24h * 100.0).round() as u32;
        let wait = format_wait_hours(s.expected_sell_hours);
        let floor_age = format_age_hours(s.front_median_age_hours);
        if s.sell_prob_24h >= 0.65 {
            s_lines.push(format!(
                "✓ **Liquid (~{p24}% in 24h · {wait} wait):** active floor comps turn over fast (median age {floor_age})."
            ));
        } else if s.sell_prob_24h >= 0.25 {
            s_lines.push(format!(
                "⏳ **Moderate turnover (~{p24}% in 24h · {wait} wait):** front listings sit around {floor_age}."
            ));
        } else {
            let p24_txt = if p24 < 1 {
                "<1%".to_string()
            } else {
                format!("~{p24}%")
            };
            s_lines.push(format!(
                "✕ **Stalled asking floor ({p24_txt} in 24h · {wait} wait):** front listings sit unsold for {floor_age}."
            ));
        }

        if s.dominating_front_count > 0 && s.dominating_share >= 0.25 {
            let dom_pct = (s.dominating_share * 100.0).round() as u32;
            s_lines.push(format!(
                "⚠ **Stronger comps ahead:** **{}/{}** floor listings ({dom_pct}%) beat your rolls at the same or lower price.",
                s.dominating_front_count, s.front_count
            ));
        }

        let clear_str = format_price_ex(s.clear_price_ex, p.divine_ex_rate);
        if s.below_trade_friction {
            s_lines.push(format!(
                "✕ **Implied fast-sell value (~{clear_str}):** below 1 Ex gear trade friction, so buyers will not bother purchasing."
            ));
        } else if s.clear_price_ex < p.fair_ex * 0.88 {
            s_lines.push(format!(
                "✦ **Fast-Clear ('Steal') Price: ~{clear_str}** to clear within ~12–24h instead of waiting {wait}."
            ));
        }
        tip = tip.section("Sellability & Clearing Speed", s_lines.join("\n"));
    }

    let signals = build_signal_lines(p);
    if !signals.is_empty() {
        tip = tip.section("Market & Uncertainty Signals", signals.join("\n"));
    }

    if is_sell && let Some(h) = res.sell_hint.as_deref().filter(|s| !s.is_empty()) {
        tip = tip.section("Your Sell Threshold", format!("◈ {h}"));
    }

    let note = if is_offline
        && let Some(err) = p.error.as_deref().map(str::trim).filter(|s| !s.is_empty())
    {
        format!("⚠ {err}")
    } else if let Some(s) = sell_info.filter(|s| s.below_trade_friction) {
        let clear_str = format_price_ex(s.clear_price_ex, p.divine_ex_rate);
        format!(
            "✕ Realistic clearing value (~{clear_str}) sits below trade friction: vendor or disenchant instead of wasting a stash slot."
        )
    } else if let Some(s) =
        sell_info.filter(|s| s.sell_prob_24h < 0.20 && s.clear_price_ex < p.fair_ex * 0.88)
    {
        let clear_str = format_price_ex(s.clear_price_ex, p.divine_ex_rate);
        format!(
            "⚠ Asking pool is stalled. List near ~{clear_str} as a fast-clear steal, or expect a multi-day wait."
        )
    } else {
        match cert.level {
            PriceCertainty::High => format!(
                "✓ Strong liquid consensus. Safe to list near **{fair}**, or click to inspect comps."
            ),
            PriceCertainty::Moderate => {
                "⚠ Normal tradeable item with moderate spread or niche supply. Click to inspect comps before listing."
                    .to_string()
            }
            PriceCertainty::Weak => {
                "⚠ High asking noise or slow turnover. Inspect Top Comps and undercut stalled sellers if you want fast currency."
                    .to_string()
            }
            PriceCertainty::Dead => {
                "✕ Barren market with too few live offers. Start high near Patient Price or click **Trade** to check manually."
                    .to_string()
            }
        }
    };
    tip.note(note)
}

pub(crate) fn explain_sellability_strip(
    s: &SellabilityInfo,
    fair_ex: f64,
    total_matches: u64,
    div_rate: f64,
) -> RichTooltip {
    let fair = format_price_ex(fair_ex, div_rate);
    let clear = format_price_ex(s.clear_price_ex, div_rate);
    let wait = format_wait_hours(s.expected_sell_hours);
    let floor_age = format_age_hours(s.front_median_age_hours);
    let p24 = (s.sell_prob_24h * 100.0).round() as u32;
    let p24_txt = if p24 < 1 {
        "<1%".to_string()
    } else {
        format!("~{p24}%")
    };

    let (title, badge, summary, note) = if s.below_trade_friction {
        (
            "Almost Unsellable Floor",
            format!("{p24_txt} / 24h · Vendor"),
            format!(
                "Live listings ask **{fair}**, but unsold ages and stronger comps push true fast-sell value to **~{clear}**, below PoE 2's 1 Ex gear trade friction."
            ),
            "✕ Better rolls sit unsold ahead of this item at the same floor: vendor or disenchant instead of burning a stash slot.".to_string(),
        )
    } else {
        (
            "Stalled Asking Floor · Fast-Clear Price",
            format!("Steal ~{clear}"),
            format!(
                "Surviving comps ask **{fair}** but sit unsold for **{floor_age}** ({p24_txt} 24h clear odds, est. **{wait}** wait)."
            ),
            format!(
                "✦ List near **~{clear}** to clear within ~12–24h, or hold near **{fair}** if you do not mind waiting {wait}."
            ),
        )
    };

    let mut reasoning = vec![format!(
        "⏳ **Surviving floor age:** median **{floor_age}** unsold across active front listings (Renewal Theory clear rate: **{p24_txt}** in 24h)."
    )];
    if s.dominating_front_count > 0 {
        let dom_pct = (s.dominating_share * 100.0).round() as u32;
        reasoning.push(format!(
            "⚠ **Competing roll quality:** **{}/{}** floor comps ({dom_pct}%) have stronger stats at the same or lower price.",
            s.dominating_front_count, s.front_count
        ));
    }
    if total_matches > s.front_count as u64 {
        reasoning.push(format!(
            "◈ **Supply queue depth:** **{total_matches}** matching listings compete for buyers in this search."
        ));
    }
    reasoning.push(format!(
        "✦ **Implied 12h clearing value:** **~{clear}** (derived smoothly from survival hazard and posted-price elasticity)."
    ));

    RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .section("How Clearing Speed Is Derived", reasoning.join("\n"))
        .note(note)
        .keywords(&["fair_value", "quick_sell", "instant_buyout", "confidence"])
}

pub(crate) fn explain_ange_safety(
    info: &crate::types::AngeSafetyInfo,
    div_rate: f64,
) -> RichTooltip {
    let div = if div_rate.is_finite() && div_rate > 1.0 {
        div_rate
    } else {
        100.0
    };
    let floor_ex = if info.safe_floor_ex.is_finite() && info.safe_floor_ex > 0.0 {
        info.safe_floor_ex
    } else {
        0.0
    };
    let patient_ex = if info.patient_list_ex.is_finite() && info.patient_list_ex > 0.0 {
        info.patient_list_ex.max(floor_ex)
    } else {
        floor_ex
    };
    let has_floor = floor_ex > 0.0;
    let has_patient = patient_ex > 0.0;
    let floor_str = if has_floor {
        format_price_ex(floor_ex, div)
    } else {
        "Verify on Trade".to_string()
    };
    let patient_str = if has_patient {
        format_price_ex(patient_ex, div)
    } else {
        "Verify on Trade".to_string()
    };

    let title = if info.is_meta_sleeper {
        "Meta Sleeper · Ange Safe Listing"
    } else {
        "Ange / Merchant Tab Safe Listing"
    };
    let badge = if info.is_meta_sleeper {
        "★ Meta Sleeper".to_string()
    } else if has_floor {
        format!("Floor {floor_str}")
    } else {
        "Verify on Trade".to_string()
    };

    let summary = match (info.is_meta_sleeper, has_floor, has_patient) {
        (true, true, _) => format!(
            "Start at **{patient_str}** and never undercut **{floor_str}**: this [[meta_sleeper]] sells instantly in [[ange_safe_floor|Ange buyouts]]."
        ),
        (true, false, true) => format!(
            "Start near **{patient_str}** and verify on Trade first: this [[meta_sleeper]] sells instantly in [[ange_safe_floor|Ange buyouts]]."
        ),
        (true, false, false) => {
            "Verify on Trade before listing: this [[meta_sleeper]] can sell instantly in [[ange_safe_floor|Ange buyouts]].".to_string()
        }
        (false, true, _) => format!(
            "Start at **{patient_str}** and stay above **{floor_str}**: [[ange_safe_floor|Ange buyouts]] sell automatically with zero whisper check."
        ),
        (false, false, true) => format!(
            "Start near **{patient_str}** and verify on Trade: [[ange_safe_floor|Ange buyouts]] sell automatically with zero whisper check."
        ),
        (false, false, false) => {
            "Verify on Trade before listing: [[ange_safe_floor|Ange buyouts]] sell automatically with zero whisper check.".to_string()
        }
    };

    let ladder_body = if has_floor || has_patient {
        format!(
            "★ Start (Patient List): **{patient_str}**\n🛡 Do-Not-Cross Floor: **{floor_str}**\n◈ Drop **10–15%** every few hours if unsold instead of dumping straight to the floor."
        )
    } else {
        "★ Start (Patient List): **Verify on Trade**\n🛡 Do-Not-Cross Floor: **Verify on Trade**\n◈ Confirm live comparables before setting an automatic Merchant Tab price.".to_string()
    };

    let mut tip = RichTooltip::new(title, "pricing", summary)
        .badge(badge)
        .section("Anti-Snipe Listing Ladder", ladder_body)
        .keywords(&[
            "ange_safe_floor",
            "meta_sleeper",
            "instant_buyout",
            "price_fixer",
            "fair_value",
        ]);

    let clean_reasons: Vec<String> = info
        .sleeper_reasons
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| format!("✦ {s}"))
        .collect();
    if info.is_meta_sleeper && !clean_reasons.is_empty() {
        tip = tip.section(
            "Cross-Build Meta Sleeper Hits",
            format!(
                "{}\n• High value to another PoE 2 archetype even when it is a downgrade for your build.",
                clean_reasons.join("\n")
            ),
        );
    }

    if let Some(callout) = info
        .fixer_callout
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        tip = tip.section(
            "Price-Fixer Bait Stripped",
            format!("⚠ {callout} ([[price_fixer]])."),
        );
    }

    let note = if info.is_meta_sleeper {
        "✕ Never vendor or toss into a flat dump tab: confirm live PoE 2 Trade comps before listing."
    } else {
        "⚠ Merchant Tab buyouts give zero second chances: start high and step down toward Safe Floor."
    };
    tip.note(note)
}

pub(crate) fn explain_dump_queue_button(count: usize) -> RichTooltip {
    let badge = match count {
        0 => "Empty".to_string(),
        1 => "1 Item".to_string(),
        n => format!("{n} Items"),
    };

    let body = if count == 0 {
        "• **0** items queued yet this session.\n◈ Press **Ctrl+C** on dump-tab rares to log their [[ange_safe_floor|Safe Ange floor]] prices here."
            .to_string()
    } else if count == 1 {
        "◈ Tracking **1** session item at its [[ange_safe_floor|Safe Ange floor]] price.\n• Click the row's copy button to copy the exact listing price."
            .to_string()
    } else {
        format!(
            "◈ Tracking **{count}** session items at their [[ange_safe_floor|Safe Ange floor]] prices.\n• Click any row's copy button to paste exact Merchant Tab prices without re-checking Trade."
        )
    };

    RichTooltip::new(
        "Session Dump & Pricing Queue",
        "pricing",
        "Tracks every Ctrl+C item this session so you clear dump tabs fast without underpricing [[meta_sleeper|Meta Sleepers]].",
    )
    .badge(badge)
    .section("Queue Status", body)
    .note("★ Highlighted Meta Sleepers protect multi-Divine rares from flat 5 Ex dump tabs.")
    .keywords(&[
        "ange_safe_floor",
        "meta_sleeper",
        "instant_buyout",
        "sell_callout",
    ])
}

// ═══════════════════════════════════════════════════════════════════════════
// 7. WAVE 3 TOOLTIPS (MAPS REGEX, SESSION DIV/HR, PRECURSOR TABLETS & RELICS)
// ═══════════════════════════════════════════════════════════════════════════

pub(crate) fn explain_maps_header_btn(
    in_map: bool,
    active_zone: &str,
    div_per_hour: f64,
    maps_completed: usize,
    div_rate: f64,
) -> RichTooltip {
    let zone = active_zone.trim();
    let mut tip = RichTooltip::new(
        "Maps & Session Drawer",
        "waystone",
        "Opens build-aware [[stash_regex|Stash Regex]], live [[map_session|Div/hr]] tracking, and [[precursor_tablet|Tablet]] / [[sekhema_relic|Relic]] scoring.",
    )
    .badge(if in_map {
        "⚔ In Map"
    } else if maps_completed > 0 {
        "Session Active"
    } else {
        "Endgame Suite"
    })
    .keywords(&[
        "stash_regex",
        "map_session",
        "precursor_tablet",
        "sekhema_relic",
    ]);

    if in_map || maps_completed > 0 {
        let rate_str = if div_per_hour.is_finite() && div_per_hour > 0.01 {
            if div_per_hour >= 1.0 {
                format!("{div_per_hour:.1} Div/hr")
            } else {
                let rate = if div_rate.is_finite() && div_rate > 1.0 {
                    div_rate
                } else {
                    100.0
                };
                format!("{:.0} Ex/hr", div_per_hour * rate)
            }
        } else {
            "0 Ex/hr".to_string()
        };
        let z_txt = if zone.is_empty() { "Hideout" } else { zone };
        tip = tip.section(
            "Current Session",
            format!("⚔ Zone: **{z_txt}**\n✦ Maps completed: **{maps_completed}**\n◈ Loot pace: **{rate_str}**"),
        );
    } else {
        tip = tip.section(
            "Included Tools",
            "• **Stash Regex**: click-to-build 250-byte Ctrl+F filters.\n• **Session Tracker**: live maps/hr, clear time, and Div/hr.\n• **Tablet & Relic Scorer**: instant Keep vs Reforge verdicts.",
        );
    }

    tip.note("✓ Zero typing needed: click chips to build your regex and paste straight into PoE 2's Ctrl+F box.")
}

pub(crate) fn explain_maps_regex_mode(mode: crate::maps::RegexMode) -> RichTooltip {
    use crate::maps::RegexMode;
    match mode {
        RegexMode::Waystones => RichTooltip::new(
            "Waystone Stash Regex",
            "waystone",
            "Builds a 250-byte [[stash_regex|Stash Regex]] that blocks your build's [[waystone|Waystone]] bricks and highlights juiced maps.",
        )
        .badge("Build-Seeded")
        .section(
            "Auto-Seeded Checks",
            "🛡 Auto-blocks bricks using your PoB 2 defenses, [[overcap|overcap]], and [[chaos_resistance]] plus your custom danger mods.\n✦ Highlights high Pack Size, Item Quantity, [[item_rarity|Rarity]], and Rare Monsters.",
        )
        .note("✓ Paste into your Waystone tab with **Ctrl+F** to filter a full quad tab in seconds.")
        .wiki("https://www.poe2wiki.net/wiki/Waystone")
        .keywords(&[
            "stash_regex",
            "waystone",
            "overcap",
            "resistance_cap",
            "chaos_resistance",
        ]),
        RegexMode::PrecursorTablets => RichTooltip::new(
            "Precursor Tablet Regex",
            "waystone",
            "Highlights high-juice [[precursor_tablet|Precursor Tablets]] in your stash while dimming hazard ground mods.",
        )
        .badge("Atlas Towers")
        .section(
            "What It Targets",
            "✦ Matches Quantity, Rarity, Pack Size, Rare Monsters, Breach, Delirium, Ritual, and Expedition.\n✕ Filters out unwanted ground hazards so top Tower tablets stand out immediately.",
        )
        .note("◈ Pulls your best Tower tablets out of a dump tab before juicing an Atlas cluster.")
        .wiki("https://www.poe2wiki.net/wiki/Precursor_Tablet")
        .keywords(&["stash_regex", "precursor_tablet", "reforge_3to1"]),
        RegexMode::SekhemaRelics => RichTooltip::new(
            "Sekhema Relic Regex",
            "waystone",
            "Highlights keeper [[sekhema_relic|Sekhema Relics]] in your stash and hides low-value filler.",
        )
        .badge("Trial Altar")
        .section(
            "Top Relic Rolls",
            "✦ Matches Honour Resistance, Merchant Choices, Boss Damage, Relic Quantity, and [[move_speed|Movement Speed]].\n⚒ Separates keepers from [[reforge_3to1|3-to-1 Reforge]] fodder right after a Trial run.",
        )
        .note("✓ Paste into your Relic stash with **Ctrl+F** after every Trial run.")
        .wiki("https://www.poe2wiki.net/wiki/Relic")
        .keywords(&["stash_regex", "sekhema_relic", "reforge_3to1"]),
        RegexMode::VendorGear => RichTooltip::new(
            "Town Vendor & Dump Gear Regex",
            "waystone",
            "Highlights leveling winners and salvage gear inside Town Vendor and dump tabs.",
        )
        .badge("1-Click Vendor Check")
        .section(
            "Archetype Aware",
            "✦ Targets [[move_speed]] boots, [[skill_level|+Skill Level]] gear, [[spirit]], Life or ES, and [[sockets_runes|Sockets]] / [[quality|Quality]] salvage.\n✓ Auto-seeds your build's weapon class and defense layer during campaign leveling.",
        )
        .note("✓ Paste once into each Act vendor after leveling up: vendor stock refreshes every level.")
        .keywords(&["stash_regex", "move_speed", "skill_level", "spirit"]),
    }
}

pub(crate) fn explain_maps_regex_chip(
    rule: &crate::maps::RegexRule,
    selected: bool,
    dropped: bool,
) -> RichTooltip {
    let state_badge = if dropped {
        "⚠ Dropped (250ch Cap)"
    } else if selected && rule.exclude {
        "✕ Blocking Brick"
    } else if selected {
        "✓ Highlighting"
    } else if rule.exclude {
        "Click To Block"
    } else {
        "Click To Match"
    };

    let mode_tag = if rule.exclude {
        "✕ Exclusion (!)"
    } else {
        "✓ Include"
    };

    let (mode_kw, wiki_url) = match rule.mode {
        crate::maps::RegexMode::Waystones => {
            ("waystone", Some("https://www.poe2wiki.net/wiki/Waystone"))
        }
        crate::maps::RegexMode::PrecursorTablets => (
            "precursor_tablet",
            Some("https://www.poe2wiki.net/wiki/Precursor_Tablet"),
        ),
        crate::maps::RegexMode::SekhemaRelics => {
            ("sekhema_relic", Some("https://www.poe2wiki.net/wiki/Relic"))
        }
        crate::maps::RegexMode::VendorGear => ("move_speed", None),
    };

    let mut tip = RichTooltip::new(rule.label, "waystone", rule.plain_tip)
        .badge(state_badge)
        .section(
            "Compiled Pattern",
            format!(
                "{mode_tag} fragment: **{}**\n• Packing priority: **{}** (higher packs first inside the 250-byte [[stash_regex|Stash Regex]] cap).",
                rule.pattern, rule.priority
            ),
        )
        .keywords(&["stash_regex", mode_kw]);
    if let Some(url) = wiki_url {
        tip = tip.wiki(url);
    }

    if dropped {
        tip = tip.note(
            "⚠ Selected, but higher-priority bricks filled the 250-byte search cap first. Uncheck a lower-value chip to make room.",
        );
    } else if rule.exclude {
        tip = tip.note("✕ Items matching this fragment stay dimmed out in your stash tab.");
    } else {
        tip =
            tip.note("✦ Items matching this fragment glow bright in your stash or vendor window.");
    }
    tip
}

pub(crate) fn explain_maps_regex_budget(
    byte_len: usize,
    max_len: usize,
    dropped_count: usize,
) -> RichTooltip {
    let remaining = max_len.saturating_sub(byte_len);
    let badge = if dropped_count > 0 {
        format!("⚠ {dropped_count} Dropped")
    } else {
        format!("{byte_len} / {max_len} ch")
    };
    let summary = format!(
        "Using **{byte_len} / {max_len} bytes** (**{remaining} left**) in PoE 2's [[stash_regex|Ctrl+F search box]]."
    );
    let body = if dropped_count > 0 {
        format!(
            "⚠ Skipped **{dropped_count}** lower-priority chip(s) so your top build bricks stay inside the **{max_len}-byte** cap.\n🛡 Exclusions (bricks) always pack ahead of positive juice filters."
        )
    } else {
        format!(
            "✓ Every selected chip fits inside PoE 2's **{max_len}-byte** Ctrl+F truncation limit.\n🛡 If space runs tight, exclusions (bricks) pack ahead of positive juice filters."
        )
    };
    RichTooltip::new("PoE 2 250-Character Search Cap", "waystone", summary)
        .badge(badge)
        .section("How Packing Works", body)
        .note("• Uncheck less important juice chips if you need room for extra build bricks.")
        .keywords(&["stash_regex"])
}

pub(crate) fn explain_maps_session_kpi(
    kpi: &str,
    snap: &crate::maps::MapSessionSnapshot,
) -> RichTooltip {
    let rate = if snap.divine_exalt_rate.is_finite() && snap.divine_exalt_rate > 1.0 {
        snap.divine_exalt_rate
    } else {
        100.0
    };
    match kpi {
        "MAPS/HR" => {
            let total_mins = (snap.total_map_secs + snap.total_hideout_secs) as f64 / 60.0;
            RichTooltip::new(
                "Maps Completed Per Hour",
                "waystone",
                format!(
                    "Completed **{}** map(s) across **{total_mins:.1} min** of tracked [[map_session|session play]].",
                    snap.maps_completed
                ),
            )
            .badge(if snap.maps_per_hour.is_finite() && snap.maps_per_hour > 0.0 {
                format!("{:.1}/hr", snap.maps_per_hour)
            } else {
                "Waiting".to_string()
            })
            .section(
                "How Runs Count",
                "✓ Counts every combat map run lasting at least **15s**.\n• Quick hideout dumps under **90s** resume the same map instead of splitting it.",
            )
            .keywords(&["map_session", "mapping_axis"])
        }
        "AVG TIME" => {
            let ho_pct = if snap.hideout_pct.is_finite() {
                snap.hideout_pct.clamp(0.0, 100.0)
            } else {
                0.0
            };
            RichTooltip::new(
                "Average Map Clear Time",
                "waystone",
                format!(
                    "Average combat time per completed map, with **{ho_pct:.0}%** of session spent in Hideout or Town."
                ),
            )
            .badge(format!("HO {ho_pct:.0}%"))
            .section(
                "Pace Lever",
                "⚔ Measures pure combat clear speed inside each [[map_session|tracked map]].\n◈ Trimming Hideout downtime between maps raises real Div/hr faster than small DPS upgrades.",
            )
            .keywords(&["map_session", "mapping_axis"])
        }
        "DIV/HR" => {
            let gross = if snap.gross_ex.is_finite() && snap.gross_ex > 0.0 {
                snap.gross_ex
            } else {
                0.0
            };
            RichTooltip::new(
                "Session Loot Pace (Div/hr)",
                "pricing",
                format!(
                    "Logged **{}** across **{}** Ctrl+C valued drop(s) at **1 Div ≈ {:.0} Ex**.",
                    format_price_ex(gross, rate),
                    snap.drops_logged,
                    rate.round()
                ),
            )
            .badge(format!("{} drops", snap.drops_logged))
            .section(
                "Passive Ctrl+C Tracking",
                "◈ Every **Ctrl+C** item worth **1 Ex+** logs once into your [[map_session|session total]].\n✓ Re-copying the same item within **3 minutes** is ignored to prevent double-counting.",
            )
            .keywords(&["map_session", "divine_exalt_rate", "fair_value"])
        }
        _ => RichTooltip::new(
            "Session Deaths",
            "defense",
            format!(
                "Tracked **{}** death(s) from Client.txt during this [[map_session|mapping session]].",
                snap.deaths
            ),
        )
        .badge(if snap.deaths == 0 {
            "✓ Deathless".to_string()
        } else {
            format!("✕ {} Deaths", snap.deaths)
        })
        .section(
            "Diagnosing Deaths",
            "✕ Completed map rows mark deaths with a red **✕** rail.\n🛡 Repeated map deaths usually point to a low [[max_hit|Max Hit]] or an unchecked [[waystone|Waystone]] brick mod.",
        )
        .keywords(&["map_session", "max_hit", "waystone"]),
    }
}

pub(crate) fn explain_tablet_relic_report(
    rep: &crate::maps::TabletRelicReport,
    div_rate: f64,
) -> RichTooltip {
    let is_tablet = rep.kind == crate::maps::TabletRelicKind::PrecursorTablet;
    let concept = if is_tablet {
        "precursor_tablet"
    } else {
        "sekhema_relic"
    };
    let concept_link = if is_tablet {
        "[[precursor_tablet|Precursor Tablet]]"
    } else {
        "[[sekhema_relic|Sekhema Relic]]"
    };
    let concept_plain = if is_tablet {
        "Precursor Tablet"
    } else {
        "Sekhema Relic"
    };
    let wiki = if is_tablet {
        "https://www.poe2wiki.net/wiki/Precursor_Tablet"
    } else {
        "https://www.poe2wiki.net/wiki/Relic"
    };

    let summary = {
        let base = rep.plain_summary.trim().trim_end_matches('.');
        if base.is_empty() {
            format!(
                "Scored **{}-Tier ({}/100)** ({}) for this {concept_plain}.",
                rep.tier, rep.juice_score, rep.verdict
            )
        } else {
            format!("{base}.")
        }
    };

    let mut tip = RichTooltip::new(
        format!("{} ({}-Tier)", rep.name, rep.tier),
        "waystone",
        summary,
    )
    .badge(format!("{} · {}/100", rep.verdict, rep.juice_score))
    .wiki(wiki)
    .keywords(&[concept, "reforge_3to1", "fair_value"]);

    if !rep.synergies.is_empty() {
        let lines: Vec<String> = rep.synergies.iter().map(|s| format!("✦ {s}")).collect();
        tip = tip.section("Detected Synergies", lines.join("\n"));
    }
    if let Some(ex) = rep.economy_price_ex.filter(|v| v.is_finite() && *v > 0.0) {
        let rate = if div_rate.is_finite() && div_rate > 1.0 {
            div_rate
        } else {
            100.0
        };
        tip = tip.section(
            "League Market Quote",
            format!("◈ Est. **{}**.", format_price_ex(ex, rate)),
        );
    }

    let note = if rep.unidentified {
        format!(
            "⚠ Unidentified {concept_link}: identify before running or [[reforge_3to1|3-to-1 reforging]]."
        )
    } else if rep.verdict == TabletVerdict::Craft {
        format!(
            "⚒ Uncrafted Normal {concept_link}: apply Transmutation and Augmentation before running or [[reforge_3to1|3-to-1 reforging]]."
        )
    } else if rep.verdict == TabletVerdict::Reforge {
        format!(
            "⚒ Low endgame value: combine **3** at the [[reforge_3to1|Reforging Bench]] to roll a fresh {concept_link}."
        )
    } else if rep.verdict == TabletVerdict::KeepJuice {
        if is_tablet {
            format!("★ Top-tier {concept_link}: save for a high-reach Atlas Tower cluster.")
        } else {
            format!(
                "★ Top-tier {concept_link}: save for a Floor 4 Sekhema run or price-check before listing."
            )
        }
    } else {
        format!(
            "✓ Usable {concept_link}: run it yourself or check live PoE 2 Trade comparables before listing."
        )
    };
    tip.note(note)
}

pub(crate) fn explain_tablet_relic_mod(m: &crate::maps::TabletRelicModScore) -> RichTooltip {
    let title = if m.tag.trim().is_empty() {
        "Scored Modifier"
    } else {
        m.tag.trim()
    };
    let summary = if m.note.trim().is_empty() {
        m.text.clone()
    } else {
        m.note.clone()
    };
    let note = if m.points == 0
        || m.tag.eq_ignore_ascii_case("Downside")
        || m.tag.eq_ignore_ascii_case("Hazard Ground")
    {
        "⚠ Downside or hazard mod that lowers this item's value (never [[reforge_3to1|3-to-1 reforge]] Uniques)."
    } else {
        match m.tier {
            TabletTier::S | TabletTier::A => {
                "★ High-value multiplier: keep for juiced [[precursor_tablet|Towers]] or [[sekhema_relic|Trial runs]]."
            }
            TabletTier::B => "✓ Solid filler roll: usable alongside a stronger second modifier.",
            TabletTier::C => {
                "⚒ Low-impact roll: strong candidate for the [[reforge_3to1|3-to-1 Reforging Bench]]."
            }
        }
    };
    RichTooltip::new(title, "waystone", summary)
        .badge(format!("{}-Tier · {} pts", m.tier, m.points))
        .section("Modifier Text", &m.text)
        .note(note)
        .keywords(&["precursor_tablet", "sekhema_relic", "reforge_3to1"])
}
