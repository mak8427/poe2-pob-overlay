use crate::config::UiConfig;
use crate::ui::assets::asset_uri;

/// Header-plate accents `(variant, light rgb, dark rgb)` matching the endcap SVG palettes.
const PLATE_ACCENTS: [(&str, &str, &str); 5] = [
    ("rare", "216, 182, 108", "111, 83, 36"),
    ("unique", "209, 120, 56", "95, 44, 18"),
    ("magic", "124, 137, 230", "44, 53, 110"),
    ("currency", "207, 192, 155", "94, 83, 60"),
    ("waystone", "204, 85, 76", "84, 27, 23"),
];

fn is_poe2_theme(cfg: &UiConfig) -> bool {
    matches!(cfg.theme.as_str(), "poe2" | "poe-gold" | "poe")
}

/// PoE 2 ornament layer: rarity-tinted header plates, engraved divider tuning and corner
/// filigree on `.hud-card` (rich burnished bronze in `poe2`, low-contrast slate elsewhere).
/// Asset-backed rules are skipped cleanly when the SVG cache is unavailable.
pub(crate) fn ornament_css(cfg: &UiConfig) -> String {
    let poe2 = is_poe2_theme(cfg);
    let (line_a, band_top, band_mid, band_bot, endcap_op, divider_op) = if poe2 {
        (0.55, 0.30, 0.10, 0.20, 1.0, 1.0)
    } else {
        (0.36, 0.16, 0.04, 0.10, 0.85, 0.55)
    };

    let mut css = String::with_capacity(4096);
    css.push_str(
        r#"
/* ── PoE 2 ornate header plate: [endcap  Item Name  endcap] ── */
.header-plate {
    border-radius: 2px;
    padding: 1px 0;
    background-repeat: no-repeat;
    background-size: 100% 1px, 100% 1px, 100% 100%;
    background-position: top, bottom, center;
}
.header-plate .item-title {
    margin: 0 2px;
}
.icon-only {
    padding: 0 3px;
}
.price-pill {
    padding: 1px 7px 1px 5px;
}
.kpi-icon-row {
    margin-bottom: 0;
}
"#,
    );
    css.push_str(&format!(
        ".plate-endcap {{ opacity: {endcap_op:.2}; }}\n.rule-ornate {{ margin: 1px 0 1px 0; opacity: {divider_op:.2}; }}\n"
    ));
    for (variant, light, dark) in PLATE_ACCENTS {
        let line = format!(
            "linear-gradient(to right, rgba({light}, 0.0), rgba({light}, {line_a:.2}) 50%, rgba({light}, 0.0))"
        );
        css.push_str(&format!(
            ".header-plate.plate-{variant} {{\n    background-image: {line}, {line}, linear-gradient(to bottom, rgba({dark}, {band_top:.2}), rgba(10, 9, 8, {band_mid:.2}) 55%, rgba({dark}, {band_bot:.2}));\n}}\n"
        ));
    }

    let suffix = if poe2 { "" } else { "-slate" };
    let corners: Option<Vec<String>> = ["tl", "tr", "bl", "br"]
        .iter()
        .map(|c| asset_uri(&format!("corner-{c}{suffix}.svg")).map(|u| format!("url(\"{u}\")")))
        .collect();
    if let Some(urls) = corners {
        css.push_str(&format!(
            ".hud-card {{\n    background-image: {};\n    background-position: left top, right top, left bottom, right bottom;\n    background-size: 14px 14px;\n    background-repeat: no-repeat;\n}}\n",
            urls.join(", ")
        ));
    }
    css
}

/// Theme palette. Verdict / delta / rarity colors are shared across themes so the
/// "glance language" (green = equip, amber = look, brick = vendor, red = skip) never changes.
pub(crate) struct Palette {
    pub bg: String,
    pub hair: &'static str,
    pub hair_soft: &'static str,
    pub accent: &'static str,
    pub accent_dim: &'static str,
    pub accent_bg: &'static str,
    pub text: &'static str,
    pub soft: &'static str,
    pub muted: &'static str,
    pub title_font: &'static str,
    pub title_caps: &'static str,
    pub title_size: &'static str,
    pub radius: u8,
}

pub(crate) fn palette(cfg: &UiConfig) -> Palette {
    let op = cfg.opacity.clamp(0.75, 1.0);
    match cfg.theme.as_str() {
        // Native Path of Exile 2 look: smoked obsidian, bronze hairlines, serif small-caps titles
        "poe2" | "poe-gold" | "poe" => Palette {
            bg: format!("rgba(12, 12, 14, {op:.2})"),
            hair: "rgba(92, 75, 46, 0.95)",
            hair_soft: "rgba(92, 75, 46, 0.50)",
            accent: "#c8a86b",
            accent_dim: "#9c8457",
            accent_bg: "rgba(200, 168, 107, 0.08)",
            text: "#e6dfd0",
            soft: "#bfb5a0",
            muted: "#857a66",
            title_font: "\"Noto Serif\", \"Liberation Serif\", serif",
            title_caps: "small-caps",
            title_size: "17px",
            radius: 3,
        },
        "obsidian" => Palette {
            bg: format!("rgba(9, 10, 14, {op:.2})"),
            hair: "rgba(148, 163, 184, 0.30)",
            hair_soft: "rgba(148, 163, 184, 0.14)",
            accent: "#38bdf8",
            accent_dim: "#6f9fbf",
            accent_bg: "rgba(56, 189, 248, 0.08)",
            text: "#f1f5f9",
            soft: "#c6d0dc",
            muted: "#7f8b9c",
            title_font: "sans-serif",
            title_caps: "normal",
            title_size: "15px",
            radius: 6,
        },
        _ => Palette {
            // Noctalia
            bg: format!("rgba(14, 15, 22, {op:.2})"),
            hair: "rgba(191, 198, 224, 0.28)",
            hair_soft: "rgba(191, 198, 224, 0.12)",
            accent: "#bfc6e0",
            accent_dim: "#8d95ad",
            accent_bg: "rgba(191, 198, 224, 0.08)",
            text: "#e8ecf7",
            soft: "#c3c9db",
            muted: "#868ea6",
            title_font: "sans-serif",
            title_caps: "normal",
            title_size: "15px",
            radius: 8,
        },
    }
}

pub(crate) fn build_css(cfg: &UiConfig) -> String {
    let Palette {
        bg,
        hair,
        hair_soft,
        accent,
        accent_dim,
        accent_bg,
        text,
        soft,
        muted,
        title_font,
        title_caps,
        title_size,
        radius,
    } = palette(cfg);
    let ornaments = ornament_css(cfg);

    format!(
        r#"
window {{
    background-color: transparent;
}}
.card {{
    background-color: {bg};
    border: 1px solid {hair};
    border-top: 2px solid {accent};
    border-radius: {radius}px;
    padding: 8px 12px 7px 12px;
    color: {text};
}}
/* ── Decision tier (the one loud color on the card) ── */
.card.d-good {{ border-top-color: #7ad36b; }}
.card.d-analyze {{ border-top-color: #f0b43c; }}
.card.d-bad {{ border-top-color: #8a4b46; }}
.card.d-unusable {{ border-top-color: #ff5a4e; }}

.verdict-band {{
    padding: 3px 4px 3px 8px;
    border-radius: 2px;
    background-image: linear-gradient(to right, rgba(255, 255, 255, 0.05), rgba(255, 255, 255, 0.0));
}}
.verdict-band.d-good {{ background-image: linear-gradient(to right, rgba(122, 211, 107, 0.22), rgba(122, 211, 107, 0.0)); }}
.verdict-band.d-analyze {{ background-image: linear-gradient(to right, rgba(240, 180, 60, 0.20), rgba(240, 180, 60, 0.0)); }}
.verdict-band.d-bad {{ background-image: linear-gradient(to right, rgba(181, 101, 94, 0.12), rgba(181, 101, 94, 0.0)); }}
.verdict-band.d-unusable {{ background-image: linear-gradient(to right, rgba(255, 90, 78, 0.26), rgba(255, 90, 78, 0.0)); }}

.verdict {{
    font-size: 14px;
    font-weight: 800;
    letter-spacing: 1px;
    color: {text};
}}
.verdict.d-good {{ color: #7ad36b; }}
.verdict.d-analyze {{ color: #f0b43c; }}
.verdict.d-bad {{ color: #b5655e; }}
.verdict.d-unusable {{ color: #ff5a4e; }}
.verdict-hint {{
    font-size: 10.5px;
    color: {muted};
}}
.slot-name {{
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.6px;
    color: {soft};
    margin-right: 4px;
}}

.hdr-btn {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid {hair_soft};
    border-radius: 2px;
    color: {soft};
    font-size: 10.5px;
    font-weight: 700;
    min-height: 20px;
    min-width: 20px;
    padding: 0 6px;
}}
.hdr-btn:hover {{
    color: {text};
    border-color: {accent};
    background-color: {accent_bg};
}}
.hdr-btn.active {{
    color: {accent};
    border-color: {accent};
    background-color: {accent_bg};
}}
.hdr-btn.vs-active {{
    color: #e6cc80;
    border-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.16);
}}
.hdr-btn:disabled, .equip-btn:disabled {{
    opacity: 0.48;
}}
.hist-btn {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid {hair_soft};
    border-radius: 2px;
    color: {soft};
    font-size: 11px;
    font-weight: 800;
    min-height: 18px;
    min-width: 18px;
    padding: 0 4px;
}}
.hist-btn:hover {{
    color: {text};
    border-color: {accent};
    background-color: {accent_bg};
}}
.hist-btn:disabled {{
    opacity: 0.32;
}}
.hist-lbl {{
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: {muted};
    padding: 0 2px;
}}
.close-btn {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    color: {muted};
    font-weight: 800;
    font-size: 14px;
    min-width: 20px;
    min-height: 20px;
    padding: 0 4px;
    border-radius: 2px;
}}
.close-btn:hover {{
    background-color: rgba(255, 90, 78, 0.25);
    color: #ffffff;
}}

/* ── Item identity (PoE tooltip header) ── */
.item-title {{
    font-family: {title_font};
    font-variant-caps: {title_caps};
    font-size: {title_size};
    font-weight: 700;
    color: #c8c8c8;
}}
.item-title.unique {{ color: #c97b3a; }}
.item-title.rare {{ color: #e6cc80; }}
.item-title.magic {{ color: #8888ff; }}
.item-title.currency {{ color: #d2c39d; }}
.item-title.gem {{ color: #2ec4b6; }}
.item-props {{
    font-size: 10px;
    color: {muted};
    font-feature-settings: "tnum";
}}
.subtitle {{
    font-size: 10.5px;
    color: {muted};
}}
.subtitle.vs-diff {{
    color: #e6cc80;
    font-weight: 700;
}}
.rule {{
    min-height: 1px;
    background-image: linear-gradient(to right, rgba(0, 0, 0, 0.0), {hair}, rgba(0, 0, 0, 0.0));
    margin-top: 2px;
    margin-bottom: 2px;
}}

/* ── Blockers (only rendered when something is wrong) ── */
.blocker {{
    font-size: 11px;
    font-weight: 700;
    color: #f0b43c;
}}
.blocker.hard {{ color: #ff6a5e; }}

/* ── KPI strip: four numbers, hairline separated, no boxes ── */
.kpi-strip {{
    padding-top: 2px;
    padding-bottom: 2px;
}}
.kpi {{
    padding: 0 8px;
}}
.kpi.first {{ padding-left: 2px; }}
.kpi.sep {{ border-left: 1px solid {hair_soft}; }}
.kpi-label {{
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.8px;
    color: {muted};
}}
.kpi-val {{
    font-size: 15px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: {soft};
}}
.kpi-val.pos {{ color: #8ccf7e; }}
.kpi-val.neg {{ color: #e8736a; }}
.kpi-val.warn {{ color: #e8b04a; }}
.kpi-sub {{
    font-size: 9.5px;
    color: {muted};
    font-feature-settings: "tnum";
}}

/* ── Tabs (underline) + Equip ── */
.nav-row {{
    border-bottom: 1px solid {hair_soft};
    margin-top: 2px;
}}
.tab-btn {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding: 2px 6px;
    min-height: 22px;
    font-size: 11px;
    font-weight: 700;
    color: {muted};
}}
.tab-btn:hover {{ color: {text}; }}
.tab-btn.active {{
    color: {text};
    border-bottom-color: {accent};
}}
.tab-btn.tab-price-sell {{
    color: #9bf2a9;
}}
.equip-btn {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid {hair};
    border-radius: 2px;
    color: {text};
    font-size: 11px;
    font-weight: 800;
    padding: 1px 10px;
    min-height: 22px;
    margin-bottom: 3px;
}}
.equip-btn:hover {{
    border-color: {accent};
    background-color: {accent_bg};
}}
.equip-btn.primary {{
    border-color: rgba(122, 211, 107, 0.60);
    background-color: rgba(122, 211, 107, 0.12);
    color: #a6e897;
}}
.equip-btn.primary:hover {{
    background-color: rgba(122, 211, 107, 0.24);
    color: #ffffff;
}}
.equip-btn.done {{
    border-color: {accent};
    color: {accent};
    background-color: {accent_bg};
}}

.slot-tab {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid {hair_soft};
    border-radius: 2px;
    padding: 0 7px;
    min-height: 20px;
    font-size: 10.5px;
    color: {muted};
}}
.slot-tab:hover {{ color: {text}; }}
.slot-tab.active {{
    border-color: {accent};
    background-color: {accent_bg};
    color: {text};
    font-weight: 700;
}}
.stage-flow flowboxchild {{
    padding: 0;
    margin: 0;
    background: none;
}}

/* ── Body ── */
.section-header {{
    font-size: 9.5px;
    font-weight: 800;
    letter-spacing: 1px;
    color: {accent_dim};
    margin-top: 5px;
}}
.takeaway {{
    font-size: 11.5px;
    color: {text};
    margin-top: 3px;
}}
/* ── Q20 + Iron Rune Potential banner ── */
.potential-box {{
    border-left: 2px solid #c8a86b;
    background-color: rgba(200, 168, 107, 0.09);
    border-radius: 2px;
    padding: 3px 7px;
    margin-top: 3px;
}}
.potential-text {{
    font-size: 10.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: #e6cc80;
}}
.chg-name {{
    font-size: 11px;
    color: {soft};
}}
.chg-val {{
    font-size: 11px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: {soft};
}}
.chg-val.pos {{ color: #8ccf7e; }}
.chg-val.neg {{ color: #e8736a; }}
.chg-val.warn {{ color: #e8b04a; }}

.table-box {{
    padding-top: 1px;
}}
.tbl-hdr {{
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.5px;
    color: {muted};
    padding-bottom: 1px;
}}
.tbl-name {{
    font-size: 11px;
    color: {soft};
}}
.tbl-name.main-skill {{ font-weight: 700; color: {text}; }}
.tbl-name.combo-row {{ font-weight: 700; color: {accent}; }}
.tbl-name.pinned {{ font-weight: 700; color: {accent}; }}
.tbl-name.poe-unique {{ color: {text}; font-weight: 700; }}
.tbl-name.poe-rare {{ color: {text}; }}
.tbl-name.poe-magic {{ color: {soft}; }}
.tbl-name.poe-normal {{ color: {soft}; }}
.tbl-num {{
    font-size: 11px;
    font-feature-settings: "tnum";
    color: {muted};
}}
.tbl-new {{
    font-size: 11px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: {text};
}}
.diff-pos {{ font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #8ccf7e; }}
.diff-neg {{ font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #e8736a; }}
.diff-warn {{ font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #e8b04a; }}
.diff-zero {{ font-size: 11px; font-feature-settings: "tnum"; color: {muted}; }}

.advice-box {{
    padding-top: 1px;
}}
.advice-text {{
    font-size: 11px;
    color: {soft};
}}
.guide-pct {{
    font-size: 10.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    color: #8ccf7e;
}}
.guide-pct.miss {{ color: {muted}; }}
.node-keystone {{ color: #c97b3a; font-weight: 800; font-size: 11.5px; }}
.node-notable {{ color: #e6cc80; font-weight: 700; font-size: 11.5px; }}
.node-small {{ color: {soft}; font-size: 11px; }}
.node-stat {{ color: {muted}; font-size: 10px; }}

/* ── Affixes ranked by importance, PoE rarity language (Unique > Rare > Magic > Normal) ── */
.affix-row {{
    border-left: 2px solid rgba(200, 200, 200, 0.18);
    padding: 1px 0 1px 7px;
}}
.affix-row.tier-unique {{ border-left-color: #af6025; }}
.affix-row.tier-rare {{ border-left-color: rgba(230, 204, 128, 0.70); }}
.affix-row.tier-magic {{ border-left-color: rgba(136, 136, 255, 0.70); }}
.affix-row.tier-normal {{ border-left-color: rgba(200, 200, 200, 0.18); }}
.affix-kind {{
    font-size: 8.5px;
    font-weight: 700;
    letter-spacing: 0.5px;
    min-width: 26px;
    color: {muted};
}}
.affix-tier {{
    font-size: 9px;
    font-weight: 800;
    font-feature-settings: "tnum";
    min-width: 18px;
    color: {muted};
}}
.affix-tier.tier-unique {{ color: #d68a45; }}
.affix-tier.tier-rare {{ color: #e6cc80; }}
.affix-tier.tier-magic {{ color: #9c9cff; }}
.affix-text {{ font-size: 11px; color: #9a9a9a; }}
.affix-text.tier-unique {{ color: #d68a45; font-weight: 700; }}
.affix-text.tier-rare {{ color: #e6cc80; font-weight: 600; }}
.affix-text.tier-magic {{ color: #9c9cff; }}
.affix-text.tier-normal {{ color: #9a9a9a; }}
.affix-tag {{ font-size: 9.5px; color: {muted}; }}
.affix-tag.tier-unique {{ color: #b8743a; }}
.affix-tag.tier-rare {{ color: #b3a066; }}
.affix-tag.tier-magic {{ color: #7c7cd0; }}
.affix-more {{
    font-size: 9.5px;
    font-style: italic;
    color: {muted};
    padding: 2px 0 0 9px;
}}

/* ── Waystone risk rows ── */
.ws-row {{
    border-left: 2px solid rgba(148, 163, 184, 0.30);
    padding: 2px 4px 2px 7px;
    border-radius: 1px;
}}
.ws-row.sev-brick {{
    border-left-color: #ff5a4e;
    background-color: rgba(255, 90, 78, 0.09);
}}
.ws-row.sev-warn {{
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}}
.ws-row.sev-safe {{
    border-left-color: rgba(148, 163, 184, 0.25);
}}
.ws-sev {{
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    min-width: 34px;
    color: {muted};
}}
.ws-sev.sev-brick {{ color: #ff6a5e; }}
.ws-sev.sev-warn {{ color: #f0b43c; }}
.ws-sev.sev-safe {{ color: {muted}; }}
.ws-text {{
    font-size: 11px;
    color: {soft};
}}
.ws-text.sev-brick {{ color: #ffd4d0; font-weight: 700; }}
.ws-text.sev-warn {{ color: #f7dfb0; font-weight: 600; }}
.ws-text.sev-safe {{ color: {muted}; }}
.ws-reason {{
    font-size: 9.5px;
    color: {muted};
}}
.ws-reason.sev-brick {{ color: #ff8e85; font-weight: 600; }}
.ws-reason.sev-warn {{ color: #e8b04a; }}

/* ── Async Price Pill (Header) ── */
.price-pill {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid rgba(200, 168, 107, 0.48);
    background-color: rgba(200, 168, 107, 0.11);
    border-radius: 3px;
    color: #e6cc80;
    font-size: 10.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    min-height: 20px;
    padding: 1px 8px;
}}
.price-pill:hover {{
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.22);
    color: #fff3cf;
}}
.price-pill.price-sell {{
    border-color: rgba(112, 224, 134, 0.85);
    background-image: linear-gradient(to right, rgba(72, 196, 118, 0.24), rgba(230, 196, 98, 0.22));
    color: #a6f2b2;
}}
.price-pill.price-sell:hover {{
    border-color: #a6f2b2;
    background-image: linear-gradient(to right, rgba(72, 196, 118, 0.36), rgba(230, 196, 98, 0.32));
    color: #ffffff;
}}
.price-pill.price-loading {{
    border-color: rgba(200, 168, 107, 0.28);
    background-color: rgba(200, 168, 107, 0.05);
    color: {muted};
    font-weight: 700;
}}
.price-pill.price-miss {{
    border-color: {hair_soft};
    background-color: transparent;
    color: {muted};
    font-weight: 700;
}}
.price-pill.price-miss:hover {{
    color: {text};
    border-color: {accent};
    background-color: {accent_bg};
}}

/* ── Summary Smart SELL Callout Banner ── */
.price-sell-box {{
    border-left: 2px solid #7ad36b;
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.14), rgba(200, 168, 107, 0.07));
    border-radius: 2px;
    padding: 3px 6px 3px 8px;
    margin-top: 3px;
}}
.price-sell-text {{
    font-size: 10.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #a6f2b2;
}}
.price-sell-btn {{
    border-color: rgba(122, 211, 107, 0.55);
    color: #a6f2b2;
}}

/* ── Price Tab Valuation KPIs, Meta & Banners ── */
.price-kpi-strip {{
    padding: 2px 0 3px 0;
    border-bottom: 1px solid {hair_soft};
}}
.price-kpi-fair {{
    background-color: rgba(200, 168, 107, 0.09);
    border-radius: 2px;
}}
.kpi-val.price-fair-val {{
    color: #e6cc80;
}}
.price-sub-strip {{
    padding: 2px 2px 0 2px;
}}
.price-stack-lbl {{
    font-size: 10.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #e6cc80;
}}
.price-meta-row {{
    padding: 2px 0;
}}
.price-conf-badge {{
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.6px;
    font-feature-settings: "tnum";
    padding: 1px 6px;
    border-radius: 2px;
    border: 1px solid {hair_soft};
    color: {soft};
}}
.price-conf-badge.conf-high {{
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.45);
    background-color: rgba(140, 207, 126, 0.10);
}}
.price-conf-badge.conf-med {{
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.45);
    background-color: rgba(240, 180, 60, 0.10);
}}
.price-conf-badge.conf-low {{
    color: #e8736a;
    border-color: rgba(232, 115, 106, 0.45);
    background-color: rgba(232, 115, 106, 0.10);
}}
.price-meta-text {{
    font-size: 10px;
    color: {soft};
    font-feature-settings: "tnum";
}}
.price-relax-note {{
    font-size: 9.5px;
    font-style: italic;
    color: {muted};
}}
.price-warn-banner {{
    border-left: 2px solid #f0b43c;
    background-color: rgba(240, 180, 60, 0.12);
    border-radius: 2px;
    padding: 4px 8px;
    margin-top: 2px;
}}
.price-warn-text {{
    font-size: 10.5px;
    font-weight: 700;
    color: #f7d68a;
}}
.price-err-banner {{
    border-left: 2px solid #e8736a;
    background-color: rgba(232, 115, 106, 0.10);
    border-radius: 2px;
    padding: 4px 8px;
    margin-top: 2px;
}}
.price-err-text {{
    font-size: 10.5px;
    color: #f5b4ae;
}}
.price-loading-box {{
    border-left: 2px solid rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.07);
    border-radius: 2px;
    padding: 6px 8px;
    margin-top: 2px;
}}
.price-loading-text {{
    font-size: 11px;
    font-weight: 700;
    color: #e6cc80;
}}

/* ── Price Distribution Histogram ── */
.hist-row {{
    padding: 1px 0;
}}
.hist-label {{
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: {soft};
    min-width: 78px;
}}
.hist-bar-track {{
    min-height: 9px;
    background-color: rgba(255, 255, 255, 0.06);
    border-radius: 2px;
}}
.hist-bar-fill {{
    min-height: 9px;
    background-image: linear-gradient(to right, rgba(200, 168, 107, 0.55), rgba(230, 204, 128, 0.82));
    border-radius: 2px;
}}
.hist-bar-fill.hist-bar-fair {{
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.72), rgba(230, 204, 128, 0.94));
}}
.hist-count {{
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: {muted};
    min-width: 54px;
}}

/* ── Interactive Search Filter Pills & Controls ── */
.filter-flow flowboxchild {{
    padding: 0;
    margin: 0;
    background: none;
}}
.filter-pill {{
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid {hair_soft};
    border-radius: 2px;
    padding: 1px 6px;
    min-height: 20px;
    font-size: 10px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: {muted};
}}
.filter-pill:hover {{
    color: {text};
    border-color: {accent};
    background-color: {accent_bg};
}}
.filter-pill-on {{
    border-color: rgba(200, 168, 107, 0.72);
    background-color: rgba(200, 168, 107, 0.14);
    color: #e6cc80;
    font-weight: 700;
}}
.filter-pill-on:hover {{
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.22);
    color: #fff3cf;
}}
.price-opt-row {{
    margin-top: 3px;
}}
.price-opt-lbl {{
    font-size: 9.5px;
    font-weight: 700;
    color: {muted};
}}
.price-actions-row {{
    margin-top: 4px;
}}
.price-action-btn {{
    border-color: rgba(200, 168, 107, 0.60);
    background-color: rgba(200, 168, 107, 0.12);
    color: #e6cc80;
}}
.price-action-btn:hover {{
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.24);
    color: #ffffff;
}}
.price-trade-btn {{
    border-color: {hair};
    color: {soft};
}}

/* ── Top Comparable Listings Table ── */
.comp-row {{
    border-left: 2px solid {hair_soft};
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
}}
.comp-row.comp-instant {{
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.05);
}}
.comp-row.comp-rejected {{
    border-left-color: rgba(232, 115, 106, 0.45);
    background-color: rgba(232, 115, 106, 0.04);
    opacity: 0.56;
}}
.comp-price {{
    font-size: 11px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #e6cc80;
    min-width: 56px;
}}
.comp-sim {{
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: {soft};
}}
.comp-badge {{
    font-size: 9.5px;
    font-weight: 700;
    color: {muted};
}}
.comp-badge.comp-instant {{
    color: #8ccf7e;
}}
.comp-badge.comp-online {{
    color: {soft};
}}
.comp-badge.comp-afk {{
    color: #e8b04a;
}}
.comp-age {{
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: {muted};
}}
.comp-summary {{
    font-size: 10px;
    color: {soft};
}}
.comp-reject-reason {{
    font-size: 9.5px;
    font-style: italic;
    color: #e8736a;
}}

scrollbar slider {{
    min-width: 4px;
    background-color: {hair};
}}

.footer {{
    font-size: 9.5px;
    color: {muted};
    margin-top: 3px;
}}
.footer.ok {{ color: #8ccf7e; }}
.footer.err {{ color: #e8736a; }}
{ornaments}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(theme: &str) -> UiConfig {
        UiConfig {
            theme: theme.to_string(),
            ..UiConfig::default()
        }
    }

    #[test]
    fn ornament_css_covers_every_plate_and_theme() {
        for theme in ["poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for (variant, _, _) in PLATE_ACCENTS {
                assert!(
                    css.contains(&format!(".header-plate.plate-{variant} {{")),
                    "{theme} {variant}"
                );
            }
            assert!(css.contains(".rule-ornate {"), "{theme}");
            assert!(css.contains(".plate-endcap {"), "{theme}");
            // Asset-backed corner filigree: bronze for poe2, slate for the calmer themes.
            if css.contains(".hud-card {") {
                let want = if theme == "poe2" {
                    "corner-tl.svg"
                } else {
                    "corner-tl-slate.svg"
                };
                assert!(css.contains(want), "{theme}: expected {want}");
                assert!(css.contains("url(\"file:///"), "{theme}: file URI");
            }
            // Ornament overrides must come after the base `.price-pill` rule to win the cascade.
            let base = css.find(".price-pill {").expect("base pill");
            let over = css.rfind(".price-pill {").expect("override pill");
            assert!(over > base, "{theme}: ornament layer must be appended last");
        }
    }
}
