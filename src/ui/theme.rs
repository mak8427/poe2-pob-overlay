use crate::config::UiConfig;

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
    padding: 2px 8px;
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
"#
    )
}
