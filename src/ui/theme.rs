use crate::config::UiConfig;
use crate::ui::scaling::scale_css_px;
use crate::ui::tooltip_style::eu5_tooltip_and_chrome_css;
use std::borrow::Cow;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// Header-plate accents `(variant, light rgb, dark rgb)` matching the endcap SVG palettes.
const PLATE_ACCENTS: [(&str, &str, &str); 5] = [
    ("rare", "216, 182, 108", "111, 83, 36"),
    ("unique", "209, 120, 56", "95, 44, 18"),
    ("magic", "124, 137, 230", "44, 53, 110"),
    ("currency", "207, 192, 155", "94, 83, 60"),
    ("waystone", "204, 85, 76", "84, 27, 23"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeKind {
    T3,
    Poe2,
    Obsidian,
    Noctalia,
}

#[inline]
fn theme_kind(theme: &str) -> ThemeKind {
    let t = theme.trim();
    if t.eq_ignore_ascii_case("t3")
        || t.eq_ignore_ascii_case("t3-code")
        || t.eq_ignore_ascii_case("mono")
        || t.eq_ignore_ascii_case("minimal")
    {
        ThemeKind::T3
    } else if t.eq_ignore_ascii_case("poe2")
        || t.eq_ignore_ascii_case("poe-gold")
        || t.eq_ignore_ascii_case("poe")
    {
        ThemeKind::Poe2
    } else if t.eq_ignore_ascii_case("obsidian") {
        ThemeKind::Obsidian
    } else {
        ThemeKind::Noctalia
    }
}

pub(crate) fn is_poe2_theme(cfg: &UiConfig) -> bool {
    theme_kind(&cfg.theme) == ThemeKind::Poe2
}

pub(crate) fn is_t3_theme(cfg: &UiConfig) -> bool {
    theme_kind(&cfg.theme) == ThemeKind::T3
}

/// Modern geometric sans-serif typography for the T3 Code dark monochrome theme.
pub(crate) const T3_SANS_FONT: &str =
    "\"Inter\", \"Geist\", \"Cantarell\", \"Segoe UI\", sans-serif";

/// PoE 2 Trade typography: Fontin (if installed) with crisp small-caps serif fallbacks.
pub(crate) const POE2_TITLE_FONT: &str =
    "\"Fontin SmallCaps\", \"Fontin\", \"Cinzel\", \"Noto Serif\", \"Liberation Serif\", serif";

/// Trade tooltip header plate fills `(variant, top, mid, bottom, rail rgb)` for the `poe2` theme.
const TRADE_PLATES: [(&str, &str, &str, &str, &str); 5] = [
    ("rare", "#1e190b", "#2d2511", "#171308", "200, 166, 92"),
    ("unique", "#261309", "#381b0c", "#190c05", "201, 120, 60"),
    ("magic", "#0e1328", "#192246", "#0a0d1c", "138, 150, 232"),
    ("currency", "#1c1913", "#2b261c", "#14120d", "191, 174, 134"),
    ("waystone", "#280e0e", "#3b1414", "#1a0909", "196, 85, 76"),
];

/// Clean-room PoE 2 Trade skin (`poe2` theme only, appended last so it wins the cascade):
/// double-bordered rarity header plates, Trade rarity / mod colors, smoky price plates,
/// navy market buttons, burnished-gold live accents and green Instant Buyout badges.
/// Original CSS written from scratch — no GGG stylesheet is used or copied.
fn write_poe2_trade_css(css: &mut String) {
    let _ = write!(
        css,
        r#"
/* ── PoE 2 Trade skin ── */
.card {{
    box-shadow: inset 0 0 0 1px rgba(0, 0, 0, 0.92), inset 0 0 0 2px rgba(110, 91, 52, 0.22), 0 2px 10px rgba(0, 0, 0, 0.55);
}}
.item-title {{
    font-family: {font};
    font-variant-caps: small-caps;
    font-weight: 600;
    text-shadow: 0 1px 2px rgba(0, 0, 0, 0.95);
}}
.item-title.rare {{ color: #ffff77; }}
.item-title.item-base.rare {{ color: #f5e29e; }}
.item-title.unique, .item-title.item-base.unique {{ color: #d47a38; }}
.item-title.magic, .item-title.item-base.magic {{ color: #8888ff; }}
.item-title.currency, .item-title.item-base.currency {{ color: #aa9e82; }}
.item-title.gem, .item-title.item-base.gem {{ color: #1ba29b; }}
.header-plate .item-base {{
    font-size: 15px;
    opacity: 1.0;
}}
.header-plate {{
    border-radius: 1px;
    padding: 2px 0;
    background-size: 100% 100%;
    background-position: center;
}}
.header-plate.plate-two-line {{
    padding: 3px 0;
}}
.plate-endcap {{ opacity: 1.0; margin: 0 -2px; }}
.tab-btn, .equip-btn, .hdr-btn, .section-header, .kpi-label, .price-opt-lbl, .slot-name {{
    font-family: {font};
    font-variant-caps: small-caps;
}}
.section-header {{ color: #a38d6d; letter-spacing: 1.2px; }}
.kpi-label {{ color: #a38d6d; }}
.kpi-sub, .tbl-hdr, .item-props, .subtitle, .hist-count {{ color: #7f7f7f; }}
.item-props {{ color: #a38d6d; }}
.tab-btn.active {{ color: #f3e2b8; border-bottom-color: #c8a86b; }}

/* Importance-graded PoE 2 affix palette: build-defining amber > core rare gold > useful magic blue > low-impact grey.
   Prefix (red) / Suffix (blue) tags stay clearly distinct on the side column. */
.affix-row.tier-unique {{ border-left-color: #d97832; background-color: rgba(217, 120, 50, 0.08); }}
.affix-row.tier-rare {{ border-left-color: #c8a86b; background-color: rgba(200, 168, 107, 0.045); }}
.affix-row.tier-magic {{ border-left-color: #6b7ee0; }}
.affix-row.tier-normal {{ border-left-color: rgba(155, 160, 175, 0.24); }}
.affix-text.tier-unique {{ color: #f29d4b; font-weight: 700; }}
.affix-text.tier-rare {{ color: #efd483; font-weight: 600; }}
.affix-text.tier-magic {{ color: #8da2ff; font-weight: 500; }}
.affix-text.tier-normal {{ color: #7e8390; }}
.affix-tag.tier-unique {{ color: #e28d42; font-weight: 700; }}
.affix-tag.tier-rare {{ color: #ccb26a; }}
.affix-tag.tier-magic {{ color: #7a8ee0; }}
.affix-tag.tier-normal {{ color: #676b76; }}

/* Smoky dark-slate price plate (Fair Value hero, SELL banner, header pill) */
.price-plate, .price-kpi-fair, .price-sell-box {{
    background-color: rgba(28, 28, 32, 0.88);
    background-image: radial-gradient(ellipse at 22% 0%, rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.0) 68%), linear-gradient(to bottom, rgba(255, 255, 255, 0.02), rgba(0, 0, 0, 0.18));
    border: 1px solid #47443d;
    border-radius: 1px;
}}
.price-kpi-fair {{
    padding: 2px 8px 3px 8px;
    border-top: 1px solid rgba(110, 91, 52, 0.42);
    border-bottom: 1px solid rgba(110, 91, 52, 0.42);
    border-left: 1px solid rgba(110, 91, 52, 0.26);
    border-right: 1px solid rgba(110, 91, 52, 0.26);
}}
.price-sell-box {{
    border-left: 2px solid #2a8f3e;
    padding: 4px 6px 4px 8px;
}}
.price-sell-text {{ color: #e2d3ae; }}
.kpi-val.price-fair-val {{ color: #f0e6d2; }}
.price-hero-row {{ margin-top: 1px; }}
.price-pill {{
    background-color: rgba(28, 28, 32, 0.88);
    background-image: radial-gradient(ellipse at 22% 0%, rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.0) 68%);
    border: 1px solid #47443d;
    border-radius: 1px;
    color: #f0e6d2;
}}
.price-pill:hover {{ border-color: #8c682b; color: #ffffff; }}
.price-pill.price-sell {{
    border-color: #2a8f3e;
    background-image: linear-gradient(to right, rgba(42, 143, 62, 0.30), rgba(28, 28, 32, 0.0));
    color: #d8f5dc;
}}

/* Trade navy market buttons */
.trade-btn, .price-action-btn, .price-trade-btn {{
    background-color: #162d47;
    background-image: none;
    border: 1px solid #2c5076;
    border-radius: 1px;
    color: #d7e1ee;
    font-weight: 600;
    letter-spacing: 0.5px;
}}
.trade-btn:hover, .price-action-btn:hover, .price-trade-btn:hover {{
    background-color: #1e3d61;
    border-color: #3d6a99;
    color: #ffffff;
}}

/* Burnished gold live / pinned / active accents */
.hdr-btn.active, .hdr-btn.vs-active, .slot-tab.active, .filter-pill-on, .equip-btn.done {{
    background-color: #5e4419;
    border-color: #8c682b;
    color: #f3e2b8;
}}
.filter-pill-on:hover {{ background-color: #6e5020; border-color: #b08540; color: #ffffff; }}

/* Interactive modifier filter editor (PoE 2 obsidian & burnished gold) */
.filter-scroll {{
    background-color: rgba(14, 14, 18, 0.72);
    border-color: #3a352c;
}}
.filter-row.filter-row-on {{
    border-left-color: #c8a86b;
    background-color: rgba(94, 68, 25, 0.24);
}}
.filter-toggle.filter-toggle-on {{
    background-color: #5e4419;
    border-color: #8c682b;
    color: #f3e2b8;
}}
.filter-toggle.filter-toggle-on:hover {{
    background-color: #6e5020;
    border-color: #b08540;
    color: #ffffff;
}}
.filter-mod-lbl {{
    color: #e6dfd0;
}}
.filter-row-off .filter-mod-lbl {{
    color: #9e9689;
}}
.filter-min-entry {{
    background-color: rgba(12, 12, 16, 0.92);
    border-color: #47443d;
    color: #f0e6d2;
}}
.filter-min-entry:focus {{
    border-color: #c8a86b;
    color: #ffffff;
}}
.filter-min-entry.filter-entry-invalid:focus {{
    border-color: #e8736a;
    color: #ff9c94;
}}

/* Craft inspector & unified drawer obsidian & burnished gold skin */
.craft-expand-btn, .craft-subtab {{
    font-family: {font};
    font-variant-caps: small-caps;
}}
.craft-expand-btn {{
    border-radius: 1px;
}}
.drawer-title, .drawer-subtab, .drawer-act-btn, .drawer-collapse-btn, .maps-copy-btn, .sell-strict-btn {{
    font-family: {font};
    font-variant-caps: small-caps;
    border-radius: 1px;
}}
.drawer-collapse-btn {{
    background-color: rgba(28, 28, 32, 0.88);
    border-color: #6b5530;
    color: #f0e6d2;
}}
.drawer-collapse-btn:hover {{
    background-color: #5e4419;
    border-color: #c8a86b;
    color: #ffffff;
}}
.drawer-subtab.active {{
    background-color: #5e4419;
    border-color: #8c682b;
    color: #f3e2b8;
}}
.drawer-subtab.active:hover {{
    background-color: #6e5020;
    border-color: #b08540;
    color: #ffffff;
}}
.drawer-act-btn:hover {{
    background-color: #5e4419;
    border-color: #c8a86b;
    color: #ffffff;
}}
.maps-copy-btn {{
    background-color: #162d47;
    background-image: none;
    border: 1px solid #2c5076;
    color: #d7e1ee;
}}
.maps-copy-btn:hover {{
    background-color: #1e3d61;
    border-color: #3d6a99;
    color: #ffffff;
}}
.maps-copy-btn.copied {{
    background-color: #227a34;
    border-color: #3fb456;
    color: #ffffff;
}}
.maps-chip {{
    border-color: rgba(110, 91, 52, 0.20);
    background-color: rgba(255, 255, 255, 0.012);
    color: #827b6f;
}}
.roi-rank {{
    color: #e6cc80;
}}
.maps-regex-box {{
    background-color: rgba(12, 12, 16, 0.88);
    border-color: rgba(110, 91, 52, 0.34);
    border-radius: 1px;
}}
.craft-expand-btn {{
    background-color: rgba(28, 28, 32, 0.88);
    border-color: #6b5530;
    color: #f0e6d2;
}}
.craft-expand-btn:hover {{
    background-color: #5e4419;
    border-color: #c8a86b;
    color: #ffffff;
}}
.craft-subtab.active {{
    color: #f3e2b8;
    border-bottom-color: #c8a86b;
}}
.craft-filter-pill.active, .craft-omen-toggle.active, .craft-target-chip.active {{
    background-color: #5e4419;
    border-color: #8c682b;
    color: #f3e2b8;
}}
.craft-filter-pill.active:hover, .craft-omen-toggle.active:hover, .craft-target-chip.active:hover {{
    background-color: #6e5020;
    border-color: #b08540;
    color: #ffffff;
}}
.craft-mini-btn.active {{
    border-color: #8c682b;
    color: #e6cc80;
}}
.craft-bench-orb {{
    font-family: {font};
    font-variant-caps: small-caps;
    border-radius: 1px;
}}
.craft-bench-orb.orb-premium {{
    border-left: 2px solid rgba(200, 168, 107, 0.72);
}}
.drawer-card, .reforge-ev-strip, .breakage-strip, .ange-strip, .doctor-finding {{
    background-color: rgba(255, 255, 255, 0.022);
    border-color: rgba(110, 91, 52, 0.26);
    border-radius: 1px;
}}
.reforge-ev-strip {{
    border-left-color: #7ad36b;
}}
.drawer-card.gold {{
    border-color: rgba(110, 91, 52, 0.36);
    border-left-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.055);
}}
.craft-strip.gold {{
    border-left-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.055);
}}
.drawer-card.scanner {{
    border-color: rgba(110, 91, 52, 0.36);
    border-left-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.045);
}}
.ange-strip.sleeper {{
    border-color: rgba(110, 91, 52, 0.42);
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}}
.trade-shop-btn {{
    font-family: {font};
    font-variant-caps: small-caps;
    background-color: #162d47;
    background-image: none;
    border: 1px solid #2c5076;
    border-radius: 1px;
    color: #d7e1ee;
}}
.trade-shop-btn:hover {{
    background-color: #1e3d61;
    border-color: #3d6a99;
    color: #ffffff;
}}
.wallet-pill, .copy-price-btn {{
    font-family: {font};
    font-variant-caps: small-caps;
    border-radius: 1px;
}}
.wallet-pill.active {{
    background-color: #5e4419;
    border-color: #8c682b;
    color: #f3e2b8;
}}
.wallet-pill.active:hover {{
    background-color: #6e5020;
    border-color: #b08540;
    color: #ffffff;
}}
.copy-price-btn:hover {{
    background-color: #5e4419;
    border-color: #c8a86b;
    color: #ffffff;
}}

/* Instant Buyout / Online badges & primary equip */
.equip-btn.primary {{
    background-color: #227a34;
    border-color: #3fb456;
    color: #ffffff;
}}
.equip-btn.primary:hover {{ background-color: #26873a; color: #ffffff; }}
.comp-badge.comp-instant, .comp-badge.comp-online {{
    background-color: #227a34;
    color: #ffffff;
    border-radius: 1px;
    padding: 0 5px;
}}
.comp-row.comp-instant {{ border-left-color: #2a8f3e; }}
"#,
        font = POE2_TITLE_FONT
    );
    for (variant, top, mid, bot, rail) in TRADE_PLATES {
        let _ = write!(
            css,
            ".header-plate.plate-{variant} {{\n    background-image: linear-gradient(to bottom, {top}, {mid} 50%, {bot});\n    border: 1px solid rgba({rail}, 0.85);\n    box-shadow: inset 0 0 0 1px rgba(6, 5, 3, 0.95), inset 0 0 0 2px rgba({rail}, 0.42), 0 1px 3px rgba(0, 0, 0, 0.7);\n}}\n"
        );
    }
}

/// T3 Code-inspired modern dark monochrome skin: deep pure-black canvas, razor-thin white
/// hairlines, crisp pure-white text, clean geometric sans-serif, zero medieval filigree, and
/// restrained semantic emerald/amber/rose accents strictly for numeric deltas and warnings.
fn write_t3_css(css: &mut String) {
    let _ = write!(
        css,
        r#"
/* ── T3 Code Low-Fatigue Dark Skin with Semantic Glance Accents ── */
.card {{
    font-family: {sans};
    border: 1px solid rgba(226, 228, 233, 0.13);
    border-top: 2px solid rgba(226, 228, 233, 0.22);
    border-radius: 8px;
    padding: 10px 13px 9px 13px;
    box-shadow: 0 12px 30px rgba(0, 0, 0, 0.68), 0 1px 0 rgba(255, 255, 255, 0.04) inset;
    color: #dcdde2;
}}
.card.d-massive {{ border-top-color: #d4b86a; }}
.card.d-good {{ border-top-color: #62b876; }}
.card.d-analyze {{ border-top-color: #d49a47; }}
.card.d-bad {{ border-top-color: #cf6b6b; }}
.card.d-unusable {{ border-top-color: #d96472; }}

.verdict-band {{
    padding: 4px 6px 4px 8px;
    border-radius: 6px;
    background-color: rgba(226, 228, 233, 0.04);
    background-image: none;
    border: 1px solid rgba(226, 228, 233, 0.08);
}}
.verdict-band.d-massive {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(212, 184, 106, 0.17), rgba(212, 184, 106, 0.02));
    border-color: rgba(212, 184, 106, 0.30);
}}
.verdict-band.d-good {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(98, 184, 118, 0.17), rgba(98, 184, 118, 0.02));
    border-color: rgba(122, 199, 139, 0.30);
}}
.verdict-band.d-analyze {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(212, 154, 71, 0.16), rgba(212, 154, 71, 0.02));
    border-color: rgba(220, 167, 88, 0.28);
}}
.verdict-band.d-bad {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(207, 107, 107, 0.15), rgba(207, 107, 107, 0.02));
    border-color: rgba(217, 117, 117, 0.26);
}}
.verdict-band.d-unusable {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(217, 100, 114, 0.20), rgba(217, 100, 114, 0.03));
    border-color: rgba(217, 100, 114, 0.34);
}}
.verdict {{
    font-family: {sans};
    font-size: 12px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: #dcdde2;
}}
.verdict.d-massive {{ color: #e2cb85; }}
.verdict.d-good {{ color: #7ac78b; }}
.verdict.d-analyze {{ color: #dca758; }}
.verdict.d-bad {{ color: #d97575; }}
.verdict.d-unusable {{ color: #e07683; }}
.verdict-hint {{
    font-size: 10.5px;
    color: #9397a3;
}}

/* Sleek PoE 2 centered item plate inside the T3 Code dark frame (soft low-glare rarity plate + endcaps) */
.header-plate {{
    background-color: #18191d;
    background-image: none;
    border: 1px solid rgba(226, 228, 233, 0.15);
    border-radius: 6px;
    padding: 2px 2px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.03);
}}
.header-plate.plate-two-line {{
    padding: 3px 2px;
}}
.header-plate.plate-rare {{
    background-image: linear-gradient(to bottom, rgba(44, 38, 19, 0.90), rgba(30, 27, 16, 0.92) 50%, rgba(22, 20, 14, 0.95));
    border-color: rgba(212, 184, 106, 0.42);
    box-shadow: inset 0 0 0 1px rgba(10, 10, 12, 0.65), 0 1px 3px rgba(0, 0, 0, 0.45);
}}
.header-plate.plate-unique {{
    background-image: linear-gradient(to bottom, rgba(50, 29, 17, 0.90), rgba(34, 21, 14, 0.92) 50%, rgba(24, 16, 12, 0.95));
    border-color: rgba(217, 138, 84, 0.48);
    box-shadow: inset 0 0 0 1px rgba(10, 10, 12, 0.65), 0 1px 3px rgba(0, 0, 0, 0.45);
}}
.header-plate.plate-magic {{
    background-image: linear-gradient(to bottom, rgba(22, 31, 52, 0.90), rgba(18, 24, 39, 0.92) 50%, rgba(15, 19, 29, 0.95));
    border-color: rgba(136, 172, 224, 0.44);
    box-shadow: inset 0 0 0 1px rgba(10, 10, 12, 0.65), 0 1px 3px rgba(0, 0, 0, 0.45);
}}
.header-plate.plate-currency {{
    background-image: linear-gradient(to bottom, rgba(31, 32, 37, 0.92), rgba(24, 25, 29, 0.94) 50%, rgba(19, 20, 24, 0.96));
    border-color: rgba(226, 228, 233, 0.22);
    box-shadow: inset 0 0 0 1px rgba(10, 10, 12, 0.65), 0 1px 3px rgba(0, 0, 0, 0.45);
}}
.header-plate.plate-waystone {{
    background-image: linear-gradient(to bottom, rgba(48, 21, 24, 0.90), rgba(34, 17, 19, 0.92) 50%, rgba(24, 14, 16, 0.95));
    border-color: rgba(207, 107, 107, 0.46);
    box-shadow: inset 0 0 0 1px rgba(10, 10, 12, 0.65), 0 1px 3px rgba(0, 0, 0, 0.45);
}}
.plate-endcap {{ opacity: 0.85; margin: 0 -1px; }}
.plate-title-col {{ padding: 1px 2px; }}
.item-title {{
    font-family: {sans};
    font-variant-caps: normal;
    font-size: 15.5px;
    font-weight: 700;
    color: #dcdde2;
    text-shadow: 0 1px 2px rgba(0, 0, 0, 0.72);
    margin: 0 2px;
}}
.item-title.rare {{ color: #e2cb85; }}
.item-title.item-base.rare {{ color: #cfc093; }}
.item-title.unique {{ color: #df9560; }}
.item-title.item-base.unique {{ color: #cea07e; }}
.item-title.magic {{ color: #96b7e8; }}
.item-title.item-base.magic {{ color: #aec3e3; }}
.item-title.currency, .item-title.item-base.currency {{ color: #d4d6dc; }}
.item-title.gem, .item-title.item-base.gem {{ color: #5ec2b7; }}
.header-plate .item-base {{
    font-size: 13px;
    font-weight: 600;
    opacity: 0.90;
}}
.item-props {{
    font-size: 10.5px;
    color: #9397a3;
}}
.subtitle {{
    font-size: 10.5px;
    color: #7e828f;
}}
.subtitle.vs-diff {{
    color: #7cb4dc;
    font-weight: 700;
}}

/* Header price pill (soft charcoal live, sage SELL!, dashed warm-amber offline) */
.price-pill {{
    background-color: #18191d;
    background-image: none;
    border: 1px solid rgba(226, 228, 233, 0.16);
    border-radius: 6px;
    color: #dcdde2;
    font-size: 11px;
    font-weight: 700;
    padding: 3px 9px;
}}
.price-pill:hover {{
    background-color: #22242a;
    border-color: rgba(226, 228, 233, 0.34);
    color: #eceef2;
}}
.price-pill.price-sell {{
    background-color: rgba(98, 184, 118, 0.16);
    background-image: none;
    border-color: rgba(122, 199, 139, 0.50);
    color: #96d6a4;
}}
.price-pill.price-sell:hover {{
    background-color: rgba(98, 184, 118, 0.24);
    background-image: none;
    border-color: #7ac78b;
    color: #e6f5ea;
}}
.price-pill.price-offline {{
    background-color: rgba(212, 154, 71, 0.09);
    border-style: dashed;
    border-color: rgba(220, 167, 88, 0.42);
    color: #d9b882;
}}
.price-pill.price-offline:hover {{
    background-color: rgba(212, 154, 71, 0.15);
    border-color: #dca758;
    color: #eceef2;
}}
.price-pill.price-loading {{
    background-color: #18191d;
    border-color: rgba(226, 228, 233, 0.13);
    color: #9397a3;
}}

/* KPI strip (crisp top hairline replaces ornate scroll divider) */
.kpi-strip {{
    border-top: 1px solid rgba(226, 228, 233, 0.08);
    margin-top: 4px;
    padding-top: 6px;
    padding-bottom: 4px;
}}
.kpi-label {{
    font-family: {sans};
    font-variant-caps: normal;
    font-size: 9px;
    font-weight: 600;
    letter-spacing: 0.7px;
    color: #7e828f;
}}
.kpi-val {{
    font-size: 15px;
    font-weight: 700;
    color: #dcdde2;
}}
.kpi-val.pos {{ color: #7ac78b; }}
.kpi-val.neg {{ color: #d97575; }}
.kpi-val.warn {{ color: #dca758; }}
.kpi-val.price-fair-val {{ color: #e2e4e9; }}
.kpi-sub {{ color: #7e828f; }}

/* Navigation tabs & soft dark controls */
.nav-row {{
    border-bottom: 1px solid rgba(226, 228, 233, 0.10);
    margin-top: 3px;
}}
.tab-btn {{
    font-family: {sans};
    font-variant-caps: normal;
    font-size: 11px;
    font-weight: 600;
    color: #7e828f;
    padding: 3px 6px;
}}
.tab-btn:hover {{ color: #c8cbd4; }}
.tab-btn.active {{
    color: #e4e6eb;
    border-bottom-color: #c9ccd4;
}}
.tab-btn.tab-price-sell {{ color: #7ac78b; }}
.tab-btn.tab-craft-worthy {{ color: #dcc27a; }}

.hdr-btn, .hist-btn, .slot-tab, .filter-pill, .craft-goal-pill,
.craft-expand-btn, .drawer-collapse-btn, .drawer-subtab, .drawer-act-btn,
.craft-filter-pill, .craft-omen-toggle, .craft-target-chip, .craft-mini-btn,
.wallet-pill, .sell-strict-btn, .trade-shop-btn, .copy-price-btn, .maps-chip {{
    font-family: {sans};
    font-variant-caps: normal;
    border-radius: 5px;
    background-color: #18191d;
    border-color: rgba(226, 228, 233, 0.11);
    color: #b6b9c4;
}}
.hdr-btn:hover, .hist-btn:hover, .slot-tab:hover, .filter-pill:hover,
.craft-goal-pill:hover, .craft-expand-btn:hover, .drawer-collapse-btn:hover,
.drawer-subtab:hover, .drawer-act-btn:hover, .craft-filter-pill:hover,
.craft-omen-toggle:hover, .craft-target-chip:hover, .craft-mini-btn:hover,
.wallet-pill:hover, .sell-strict-btn:hover, .trade-shop-btn:hover,
.copy-price-btn:hover, .maps-chip:hover {{
    background-color: #22242a;
    border-color: rgba(226, 228, 233, 0.26);
    color: #e4e6eb;
}}
.hdr-btn.active, .slot-tab.active, .filter-pill-on,
.craft-goal-pill.active, .drawer-subtab.active, .craft-filter-pill.active,
.craft-omen-toggle.active, .craft-target-chip.active, .craft-mini-btn.active,
.wallet-pill.active {{
    background-color: rgba(226, 228, 233, 0.13);
    border-color: rgba(226, 228, 233, 0.30);
    color: #e4e6eb;
}}
.hdr-btn.vs-active {{
    background-color: rgba(124, 180, 220, 0.15);
    border-color: rgba(124, 180, 220, 0.44);
    color: #9dc8e6;
}}
.filter-pill-on:hover, .craft-filter-pill.active:hover, .wallet-pill.active:hover {{
    background-color: rgba(226, 228, 233, 0.18);
    border-color: rgba(226, 228, 233, 0.42);
    color: #eceef2;
}}
.close-btn {{
    border-radius: 5px;
    color: #7e828f;
}}
.close-btn:hover {{
    background-color: rgba(207, 107, 107, 0.22);
    color: #eceef2;
}}

/* Equip & primary action buttons (calm forest-green Upgrade CTA, soft off-white Re-price/Copy CTA) */
.equip-btn {{
    font-family: {sans};
    font-variant-caps: normal;
    border-radius: 5px;
    background-color: #1c1d22;
    border: 1px solid rgba(226, 228, 233, 0.15);
    color: #dcdde2;
    font-weight: 600;
}}
.equip-btn:hover {{
    background-color: #262830;
    border-color: rgba(226, 228, 233, 0.32);
    color: #eceef2;
}}
.equip-btn.primary {{
    background-color: #247840;
    border-color: #399959;
    color: #eef7f0;
    font-weight: 700;
}}
.equip-btn.primary:hover {{
    background-color: #2c8f4d;
    border-color: #52b573;
    color: #ffffff;
}}
.equip-btn.done {{
    background-color: rgba(98, 184, 118, 0.10);
    border-color: rgba(122, 199, 139, 0.25);
    color: #8cc99a;
}}
.price-action-btn, .maps-copy-btn {{
    background-color: #d4d6dc;
    background-image: none;
    border-color: #d4d6dc;
    border-radius: 5px;
    color: #111214;
    font-weight: 700;
}}
.price-action-btn:hover, .maps-copy-btn:hover {{
    background-color: #e4e6eb;
    border-color: #e4e6eb;
    color: #111214;
}}
.price-trade-btn {{
    background-color: #1c1d22;
    border-color: rgba(226, 228, 233, 0.15);
    color: #dcdde2;
}}
.price-trade-btn:hover {{
    background-color: #262830;
    border-color: rgba(226, 228, 233, 0.32);
    color: #eceef2;
}}
.maps-copy-btn.copied {{
    background-color: #247840;
    border-color: #399959;
    color: #eef7f0;
}}

/* Section headers & body text */
.section-header, .drawer-title {{
    font-family: {sans};
    font-variant-caps: normal;
    font-size: 9.5px;
    font-weight: 700;
    letter-spacing: 0.8px;
    color: #7e828f;
}}
.takeaway {{ color: #dcdde2; }}
.advice-text, .tbl-name, .chg-name, .comp-summary {{ color: #c4c7d0; }}
.tbl-new, .meta-summary, .arch-title, .combo-name {{ color: #e2e4e9; }}
.tbl-num, .tbl-hdr, .comp-age, .hist-count {{ color: #7e828f; }}
.diff-pos, .chg-val.pos, .axis-chip.axis-up, .craft-move-hit, .craft-move-hit.profit-pos {{ color: #7ac78b; }}
.diff-neg, .chg-val.neg, .axis-chip.axis-down, .craft-move-hit.profit-neg {{ color: #d97575; }}
.diff-warn, .chg-val.warn, .craft-move-hit.profit-warn {{ color: #dca758; }}

/* Clean dark inputs & panels */
.filter-scroll, .maps-regex-box {{
    background-color: #18191d;
    border-color: rgba(226, 228, 233, 0.10);
    border-radius: 6px;
}}
.filter-min-entry {{
    background-color: #111214;
    border: 1px solid rgba(226, 228, 233, 0.15);
    border-radius: 4px;
    color: #dcdde2;
}}
.filter-min-entry:focus {{
    border-color: #c9ccd4;
    background-color: #111214;
}}
.filter-min-entry.filter-entry-invalid:focus {{
    border-color: #d97575;
    color: #e6a3a3;
}}
.filter-toggle {{
    border-radius: 4px;
    border-color: rgba(226, 228, 233, 0.16);
    color: #9397a3;
}}
.filter-toggle.filter-toggle-on {{
    background-color: #d4d6dc;
    border-color: #d4d6dc;
    color: #111214;
}}

/* Semantic opportunity & status banners (low-glare gold / sage / sky) */
.potential-box, .base-hint-strip, .craft-callout-strip.build,
.craft-ess-row, .craft-pool-row.fractured, .craft-risk-row.risk-locked,
.drawer-card.gold, .drawer-card.scanner, .craft-strip.gold {{
    background-color: rgba(212, 184, 106, 0.08);
    background-image: none;
    border-color: rgba(212, 184, 106, 0.20);
    border-left-color: #d4b86a;
    border-radius: 5px;
}}
.potential-text, .price-stack-lbl, .craft-pool-tier, .craft-risk-flag.locked,
.node-notable, .roi-rank {{
    color: #dcc27a;
}}
.node-keystone {{ color: #d98a54; }}
.anoint-carry-note, .price-loading-box {{
    background-color: rgba(124, 180, 220, 0.08);
    background-image: none;
    border-color: rgba(124, 180, 220, 0.20);
    border-left-color: #7cb4dc;
    border-radius: 5px;
    color: #9dc8e6;
}}
.price-loading-text, .axis-focus {{
    color: #9dc8e6;
}}
.comp-price {{
    color: #e2e4e9;
}}
.opt-tip-title.opt-tip-med {{
    color: #d9b882;
}}
.price-kpi-fair {{
    background-color: rgba(226, 228, 233, 0.05);
    border: 1px solid rgba(226, 228, 233, 0.11);
    border-radius: 5px;
}}
.price-conf-badge, .prov-pill, .craft-risk-tag, .base-hint-badge,
.craft-callout-badge, .meta-pill, .ange-badge, .scanner-tier-badge,
.scanner-verdict-badge, .craft-lock-pill {{
    border-radius: 4px;
}}
.price-conf-badge.conf-high, .prov-pill.det, .craft-risk-tag.safe, .craft-lock-pill.done {{
    color: #7ac78b;
    border-color: rgba(122, 199, 139, 0.36);
    background-color: rgba(98, 184, 118, 0.11);
}}
.price-conf-badge.conf-med, .price-conf-badge.conf-offline, .prov-pill.cal, .prov-pill.est,
.craft-risk-tag.warn, .craft-lock-pill.todo {{
    color: #dca758;
    border-color: rgba(220, 167, 88, 0.38);
    background-color: rgba(212, 154, 71, 0.11);
}}
.price-conf-badge.conf-low, .craft-risk-tag.protect {{
    color: #d97575;
    border-color: rgba(217, 117, 117, 0.40);
    background-color: rgba(207, 107, 107, 0.12);
}}
.craft-risk-tag.locked, .base-hint-badge.good, .craft-callout-badge, .craft-callout-badge.build {{
    color: #dcc27a;
    border-color: rgba(212, 184, 106, 0.42);
    background-color: rgba(212, 184, 106, 0.12);
}}
.craft-callout-btn.build {{
    border-color: rgba(212, 184, 106, 0.38);
    color: #dcc27a;
}}
.price-sell-box, .reforge-ev-strip, .craft-callout-strip.profit {{
    background-color: rgba(98, 184, 118, 0.11);
    background-image: none;
    border-color: rgba(122, 199, 139, 0.26);
    border-left-color: #62b876;
    border-radius: 5px;
}}
.craft-callout-strip.both {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(98, 184, 118, 0.13), rgba(212, 184, 106, 0.10));
    border-color: rgba(122, 199, 139, 0.30);
    border-left-color: #7ac78b;
    border-radius: 5px;
}}
.price-sell-text, .price-sell-btn, .craft-callout-badge.profit,
.craft-callout-badge.both, .craft-callout-btn.profit, .reforge-ev-badge {{
    color: #96d6a4;
    border-color: rgba(122, 199, 139, 0.42);
}}
.price-sellability-strip.sell-dead {{
    background-color: rgba(217, 117, 117, 0.11);
    border: 1px solid rgba(217, 117, 117, 0.26);
    border-left: 2px solid #d97575;
    border-radius: 5px;
    padding: 5px 8px;
}}
.price-sellability-strip.sell-dead .price-sellability-text {{
    color: #eab3b3;
}}
.price-sellability-strip.sell-stalled {{
    background-color: rgba(232, 145, 74, 0.11);
    border: 1px solid rgba(232, 145, 74, 0.28);
    border-left: 2px solid #e8914a;
    border-radius: 5px;
    padding: 5px 8px;
}}
.price-sellability-strip.sell-stalled .price-sellability-text {{
    color: #f0c29a;
}}
.hist-card {{
    background-color: #15161a;
    border: 1px solid rgba(226, 228, 233, 0.08);
    border-radius: 6px;
    padding: 6px 8px;
}}
.hist-row:hover {{
    background-color: rgba(226, 228, 233, 0.045);
}}
.hist-row.hist-fair .hist-label {{
    color: #96d6a4;
    font-weight: 700;
}}
.hist-row.hist-fair .hist-count {{
    color: #d6eedc;
}}
.hist-row.hist-zero {{
    opacity: 0.42;
}}
progressbar.hist-bar trough {{
    background-color: rgba(226, 228, 233, 0.055);
}}
.hist-bar-fill, progressbar.hist-bar trough > progress {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(114, 150, 206, 0.36), rgba(136, 172, 224, 0.58));
}}
.hist-bar-fill.hist-bar-fair, progressbar.hist-bar.hist-bar-fair trough > progress {{
    background-color: transparent;
    background-image: linear-gradient(to right, rgba(84, 168, 104, 0.72), rgba(122, 199, 139, 0.92));
}}
.comp-row.comp-instant {{
    border-left-color: #62b876;
    background-color: rgba(98, 184, 118, 0.08);
}}
.comp-badge.comp-instant, .comp-badge.comp-online {{
    background-color: #247840;
    color: #eef7f0;
    border-radius: 4px;
    padding: 0 5px;
}}
.comp-badge.comp-afk {{ color: #dca758; }}

/* Semantic importance-graded affix rows (low-glare readable contrast) */
.affix-row.tier-unique {{ border-left-color: #d98a54; background-color: rgba(217, 138, 84, 0.09); }}
.affix-row.tier-rare {{ border-left-color: #d4b86a; background-color: rgba(212, 184, 106, 0.055); }}
.affix-row.tier-magic {{ border-left-color: #78a2d8; background-color: rgba(120, 162, 216, 0.045); }}
.affix-row.tier-normal {{ border-left-color: rgba(226, 228, 233, 0.12); }}
.affix-kind.affix-pre, .affix-tier.affix-pre {{ color: #cf7272; }}
.affix-kind.affix-suf, .affix-tier.affix-suf {{ color: #78a2d8; }}
.affix-text.tier-unique {{ color: #df9560; font-weight: 700; }}
.affix-text.tier-rare {{ color: #dcc27a; font-weight: 600; }}
.affix-text.tier-magic {{ color: #96b7e8; font-weight: 500; }}
.affix-text.tier-normal {{ color: #7e828f; }}
.affix-tier.tier-unique {{ color: #df9560; }}
.affix-tier.tier-rare {{ color: #dcc27a; }}
.affix-tier.tier-magic {{ color: #96b7e8; }}
.affix-tag.tier-unique {{ color: #c78b62; }}
.affix-tag.tier-rare {{ color: #bfb080; }}
.affix-tag.tier-magic {{ color: #83a0cc; }}

/* Craft rows, worth bar, risk ladder & virtual bench orbs */
.craft-move-row.rank-top {{
    border-left-color: #62b876;
    background-color: rgba(98, 184, 118, 0.08);
}}
.craft-worth-bar {{
    border-radius: 5px;
    background-color: #18191d;
}}
.craft-worth-bar.worth-good {{
    border-left-color: #62b876;
    background-color: rgba(98, 184, 118, 0.12);
}}
.craft-worth-bar.worth-warn {{
    border-left-color: #d49a47;
    background-color: rgba(212, 154, 71, 0.12);
}}
.craft-worth-bar.worth-neg {{
    border-left-color: #cf6b6b;
    background-color: rgba(207, 107, 107, 0.12);
}}
.craft-risk-row.risk-safe {{ border-left-color: #62b876; }}
.craft-risk-row.risk-caution {{ border-left-color: #d49a47; }}
.craft-risk-row.risk-whittle {{
    border-left-color: #d98a54;
    background-color: rgba(217, 138, 84, 0.09);
}}
.craft-risk-row.risk-protect {{
    border-left-color: #cf6b6b;
    background-color: rgba(207, 107, 107, 0.10);
}}
.craft-risk-ilv.whittle-min {{ color: #dca758; font-weight: 800; }}
.craft-risk-flag.safe {{ color: #7ac78b; }}
.craft-risk-flag.caution {{ color: #dca758; }}
.craft-risk-flag.whittle {{ color: #df9560; }}
.craft-risk-flag.keep {{ color: #d97575; }}
.craft-bench-orb {{
    font-family: {sans};
    font-variant-caps: normal;
    border-radius: 5px;
    background-color: #18191d;
    border-color: rgba(226, 228, 233, 0.12);
    color: #dcdde2;
}}
.craft-bench-orb:hover {{
    background-color: #22242a;
    border-color: rgba(226, 228, 233, 0.28);
}}
.craft-subtab {{
    font-family: {sans};
    font-variant-caps: normal;
    color: #7e828f;
}}
.craft-subtab.active {{
    color: #e4e6eb;
    border-bottom-color: #c9ccd4;
}}
.scanner-tier-badge.tier-s, .scanner-verdict-badge.juice,
.meta-pill.meta-pill-enabler, .ange-badge.sleeper {{
    color: #dcc27a;
    border-color: rgba(212, 184, 106, 0.44);
    background-color: rgba(212, 184, 106, 0.13);
}}
.breakage-strip.hard, .doctor-finding.critical, .ws-row.sev-brick {{
    background-color: rgba(207, 107, 107, 0.13);
    border-left-color: #cf6b6b;
}}
.breakage-strip.soft, .doctor-finding.warn, .ws-row.sev-warn {{
    background-color: rgba(212, 154, 71, 0.12);
    border-left-color: #d49a47;
}}
.doctor-finding.good {{
    background-color: rgba(98, 184, 118, 0.10);
    border-left-color: #62b876;
}}
.rule {{
    background-image: none;
    background-color: rgba(226, 228, 233, 0.08);
}}
.footer {{
    color: #737784;
}}
"#,
        sans = T3_SANS_FONT
    );
}

/// PoE 2 ornament layer: rarity-tinted header plates and engraved divider tuning.
/// Note: `.hud-card` corner filigree SVGs are rendered in-process via native `GtkSvg` widgets
/// inside `OverlayUi` rather than CSS `url("file:///...svg")`, avoiding spawning an external
/// `bwrap`/`glycin-svg` sandbox process on first HUD draw.
fn write_ornament_css(cfg: &UiConfig, css: &mut String) {
    let poe2 = is_poe2_theme(cfg);
    let (line_a, band_top, band_mid, band_bot, endcap_op, divider_op) = if poe2 {
        (0.55, 0.30, 0.10, 0.20, 1.0, 1.0)
    } else {
        (0.36, 0.16, 0.04, 0.10, 0.85, 0.55)
    };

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
.header-plate .item-base {
    font-size: 0.86em;
    opacity: 0.92;
}
.plate-title-col {
    padding: 1px 0;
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
    let _ = write!(
        css,
        ".plate-endcap {{ opacity: {endcap_op:.2}; }}\n.rule-ornate {{ margin: 1px 0 1px 0; opacity: {divider_op:.2}; }}\n"
    );
    for (variant, light, dark) in PLATE_ACCENTS {
        let _ = write!(
            css,
            ".header-plate.plate-{variant} {{\n    background-image: linear-gradient(to right, rgba({light}, 0.0), rgba({light}, {line_a:.2}) 50%, rgba({light}, 0.0)), linear-gradient(to right, rgba({light}, 0.0), rgba({light}, {line_a:.2}) 50%, rgba({light}, 0.0)), linear-gradient(to bottom, rgba({dark}, {band_top:.2}), rgba(10, 9, 8, {band_mid:.2}) 55%, rgba({dark}, {band_bot:.2}));\n}}\n"
        );
    }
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
    pub accent_hover_bg: &'static str,
    pub border_accent: &'static str,
    pub text: &'static str,
    pub soft: &'static str,
    pub muted: &'static str,
    pub title_font: &'static str,
    pub title_caps: &'static str,
    pub title_size: &'static str,
    pub radius: u8,
}

pub(crate) fn palette(cfg: &UiConfig) -> Palette {
    let op = if cfg.opacity.is_finite() {
        cfg.opacity.clamp(0.4, 1.0)
    } else {
        0.94
    };
    match theme_kind(&cfg.theme) {
        // T3 Code low-fatigue dark charcoal: soft off-white text, calm hairlines, zero harsh halation
        ThemeKind::T3 => Palette {
            bg: format!("rgba(17, 18, 20, {op:.2})"),
            hair: "rgba(226, 228, 233, 0.13)",
            hair_soft: "rgba(226, 228, 233, 0.08)",
            accent: "#d4d6dc",
            accent_dim: "#9397a3",
            accent_bg: "rgba(226, 228, 233, 0.06)",
            accent_hover_bg: "rgba(226, 228, 233, 0.12)",
            border_accent: "rgba(226, 228, 233, 0.24)",
            text: "#dcdde2",
            soft: "#c4c7d0",
            muted: "#7e828f",
            title_font: T3_SANS_FONT,
            title_caps: "normal",
            title_size: "15px",
            radius: 8,
        },
        // Native Path of Exile 2 Trade look: true obsidian, wrought bronze framing, Fontin small caps
        ThemeKind::Poe2 => Palette {
            bg: format!("rgba(6, 6, 8, {op:.2})"),
            hair: "rgba(110, 91, 52, 0.95)",
            hair_soft: "rgba(110, 91, 52, 0.45)",
            accent: "#c8a86b",
            accent_dim: "#a38d6d",
            accent_bg: "rgba(200, 168, 107, 0.08)",
            accent_hover_bg: "rgba(200, 168, 107, 0.18)",
            border_accent: "rgba(200, 168, 107, 0.58)",
            text: "#e6dfd0",
            soft: "#c8bfae",
            muted: "#7f7f7f",
            title_font: POE2_TITLE_FONT,
            title_caps: "small-caps",
            title_size: "17px",
            radius: 2,
        },
        ThemeKind::Obsidian => Palette {
            bg: format!("rgba(9, 10, 14, {op:.2})"),
            hair: "rgba(148, 163, 184, 0.30)",
            hair_soft: "rgba(148, 163, 184, 0.14)",
            accent: "#38bdf8",
            accent_dim: "#6f9fbf",
            accent_bg: "rgba(56, 189, 248, 0.08)",
            accent_hover_bg: "rgba(56, 189, 248, 0.18)",
            border_accent: "rgba(56, 189, 248, 0.55)",
            text: "#f1f5f9",
            soft: "#c6d0dc",
            muted: "#7f8b9c",
            title_font: "sans-serif",
            title_caps: "normal",
            title_size: "15px",
            radius: 6,
        },
        ThemeKind::Noctalia => Palette {
            // Noctalia
            bg: format!("rgba(14, 15, 22, {op:.2})"),
            hair: "rgba(191, 198, 224, 0.28)",
            hair_soft: "rgba(191, 198, 224, 0.12)",
            accent: "#bfc6e0",
            accent_dim: "#8d95ad",
            accent_bg: "rgba(191, 198, 224, 0.08)",
            accent_hover_bg: "rgba(191, 198, 224, 0.18)",
            border_accent: "rgba(191, 198, 224, 0.52)",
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

/// Static base stylesheet referencing `@define-color ui_*` tokens so `build_css` avoids
/// 374 runtime format interpolations.
const BASE_CSS: &str = r#"
window {
    background-color: transparent;
}
.card {
    background-color: @ui_bg;
    border: 1px solid @ui_hair;
    border-top: 2px solid @ui_accent;
    padding: 8px 12px 7px 12px;
    color: @ui_text;
}
/* ── Decision tier (the one loud color on the card) ── */
.card.d-massive { border-top-color: #f5d77f; }
.card.d-good { border-top-color: #7ad36b; }
.card.d-analyze { border-top-color: #f0b43c; }
.card.d-bad { border-top-color: #8a4b46; }
.card.d-unusable { border-top-color: #ff5a4e; }

.verdict-band {
    padding: 3px 4px 3px 8px;
    border-radius: 2px;
    background-image: linear-gradient(to right, rgba(255, 255, 255, 0.05), rgba(255, 255, 255, 0.0));
}
.verdict-band.d-massive { background-image: linear-gradient(to right, rgba(245, 215, 127, 0.26), rgba(245, 215, 127, 0.0)); }
.verdict-band.d-good { background-image: linear-gradient(to right, rgba(122, 211, 107, 0.22), rgba(122, 211, 107, 0.0)); }
.verdict-band.d-analyze { background-image: linear-gradient(to right, rgba(240, 180, 60, 0.20), rgba(240, 180, 60, 0.0)); }
.verdict-band.d-bad { background-image: linear-gradient(to right, rgba(181, 101, 94, 0.12), rgba(181, 101, 94, 0.0)); }
.verdict-band.d-unusable { background-image: linear-gradient(to right, rgba(255, 90, 78, 0.26), rgba(255, 90, 78, 0.0)); }

.verdict {
    font-size: 13px;
    font-weight: 800;
    letter-spacing: 0.7px;
    color: @ui_text;
}
.verdict.d-massive { color: #f5d77f; }
.verdict.d-good { color: #7ad36b; }
.verdict.d-analyze { color: #f0b43c; }
.verdict.d-bad { color: #b5655e; }
.verdict.d-unusable { color: #ff5a4e; }
.verdict-hint {
    font-size: 10.5px;
    color: @ui_muted;
}
.slot-name {
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.6px;
    color: @ui_soft;
    margin-right: 4px;
}

.hdr-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    color: @ui_soft;
    font-size: 10.5px;
    font-weight: 700;
    min-height: 20px;
    min-width: 19px;
    padding: 0 4px;
}
.hdr-btn:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.hdr-btn.active {
    color: @ui_accent;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.hdr-btn.vs-active {
    color: #e6cc80;
    border-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.16);
}
.hdr-btn:disabled, .equip-btn:disabled {
    opacity: 0.48;
}
.dock-btn {
    font-size: 12px;
    padding: 0 5px;
}
.hist-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    color: @ui_soft;
    font-size: 11px;
    font-weight: 800;
    min-height: 18px;
    min-width: 16px;
    padding: 0 3px;
}
.hist-btn:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.hist-btn:disabled {
    opacity: 0.32;
}
.hist-lbl {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_muted;
    padding: 0 2px;
}
.close-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    color: @ui_muted;
    font-weight: 800;
    font-size: 14px;
    min-width: 20px;
    min-height: 20px;
    padding: 0 4px;
    border-radius: 2px;
}
.close-btn:hover {
    background-color: rgba(255, 90, 78, 0.25);
    color: #ffffff;
}

/* ── Item identity (PoE tooltip header) ── */
.item-title {
    font-weight: 700;
    color: #c8c8c8;
}
.item-title.unique { color: #c97b3a; }
.item-title.rare { color: #e6cc80; }
.item-title.magic { color: #8888ff; }
.item-title.currency { color: #d2c39d; }
.item-title.gem { color: #2ec4b6; }
.item-props {
    font-size: 10px;
    color: @ui_muted;
    font-feature-settings: "tnum";
}
.subtitle {
    font-size: 10.5px;
    color: @ui_muted;
}
.subtitle.vs-diff {
    color: #e6cc80;
    font-weight: 700;
}
.rule {
    min-height: 1px;
    background-image: linear-gradient(to right, rgba(0, 0, 0, 0.0), @ui_hair, rgba(0, 0, 0, 0.0));
    margin-top: 2px;
    margin-bottom: 2px;
}

/* ── Blockers (only rendered when something is wrong) ── */
.blocker {
    font-size: 11px;
    font-weight: 700;
    color: #f0b43c;
}
.blocker.hard { color: #ff6a5e; }

/* ── KPI strip: four numbers, hairline separated, no boxes ── */
.kpi-strip {
    padding-top: 2px;
    padding-bottom: 2px;
}
.kpi {
    padding: 0 8px;
}
.kpi.first { padding-left: 2px; }
.kpi.sep { border-left: 1px solid @ui_hair_soft; }
.kpi-label {
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.8px;
    color: @ui_muted;
}
.kpi-val {
    font-size: 15px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.kpi-val.pos { color: #8ccf7e; }
.kpi-val.neg { color: #e8736a; }
.kpi-val.warn { color: #e8b04a; }
.kpi-sub {
    font-size: 9.5px;
    color: @ui_muted;
    font-feature-settings: "tnum";
}

/* ── Tabs (underline) + Equip ── */
.nav-row {
    border-bottom: 1px solid @ui_hair_soft;
    margin-top: 2px;
}
.tab-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding: 2px 4px;
    min-height: 22px;
    font-size: 10.5px;
    font-weight: 700;
    color: @ui_muted;
}
.tab-btn:hover { color: @ui_text; }
.tab-btn.active {
    color: @ui_text;
    border-bottom-color: @ui_accent;
}
.tab-btn.tab-price-sell {
    color: #9bf2a9;
}
.tab-btn.tab-craft-worthy {
    color: #e6cc80;
}
.equip-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair;
    border-radius: 2px;
    color: @ui_text;
    font-size: 10.5px;
    font-weight: 800;
    padding: 1px 7px;
    min-height: 22px;
}
.nav-row .equip-btn {
    margin-bottom: 3px;
}
.equip-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.equip-btn.primary {
    border-color: rgba(122, 211, 107, 0.60);
    background-color: rgba(122, 211, 107, 0.12);
    color: #a6e897;
}
.equip-btn.primary:hover {
    background-color: rgba(122, 211, 107, 0.24);
    color: #ffffff;
}
.equip-btn.done {
    border-color: @ui_accent;
    color: @ui_accent;
    background-color: @ui_accent_bg;
}

.slot-tab {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 0 7px;
    min-height: 20px;
    font-size: 10.5px;
    color: @ui_muted;
}
.slot-tab:hover { color: @ui_text; }
.slot-tab.active {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
    font-weight: 700;
}
.stage-flow flowboxchild {
    padding: 0;
    margin: 0;
    background: none;
}

/* ── Body ── */
.section-header {
    font-size: 9.5px;
    font-weight: 800;
    letter-spacing: 1px;
    color: @ui_accent_dim;
    margin-top: 5px;
}
.takeaway {
    font-size: 11.5px;
    color: @ui_text;
    margin-top: 3px;
}
/* ── Q20 + Iron Rune Potential banner ── */
.potential-box {
    border-left: 2px solid #c8a86b;
    background-color: rgba(200, 168, 107, 0.09);
    border-radius: 2px;
    padding: 3px 7px;
    margin-top: 3px;
}
.potential-text {
    font-size: 10.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: #e6cc80;
}
.chg-name {
    font-size: 11px;
    color: @ui_soft;
}
.chg-val {
    font-size: 11px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.chg-val.pos { color: #8ccf7e; }
.chg-val.neg { color: #e8736a; }
.chg-val.warn { color: #e8b04a; }

.table-box {
    padding-top: 1px;
}
.tbl-hdr {
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.5px;
    color: @ui_muted;
    padding-bottom: 1px;
}
.tbl-name {
    font-size: 11px;
    color: @ui_soft;
}
.tbl-name.main-skill { font-weight: 700; color: @ui_text; }
.tbl-name.tbl-muted { color: @ui_muted; opacity: 0.72; }
.tbl-name.combo-row { font-weight: 700; color: @ui_accent; }
.tbl-name.pinned { font-weight: 700; color: @ui_accent; }
.tbl-name.poe-unique { color: @ui_text; font-weight: 700; }
.tbl-name.poe-rare { color: @ui_text; }
.tbl-name.poe-magic { color: @ui_soft; }
.tbl-name.poe-normal { color: @ui_soft; }
.tbl-num {
    font-size: 11px;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.tbl-new {
    font-size: 11px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_text;
}
.diff-pos { font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #8ccf7e; }
.diff-neg { font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #e8736a; }
.diff-warn { font-size: 11px; font-weight: 700; font-feature-settings: "tnum"; color: #e8b04a; }
.diff-zero { font-size: 11px; font-feature-settings: "tnum"; color: @ui_muted; }

.advice-box {
    padding-top: 1px;
}
.advice-text {
    font-size: 11px;
    color: @ui_soft;
}
.guide-pct {
    font-size: 10.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    color: #8ccf7e;
}
.guide-pct.miss { color: @ui_muted; }
.node-keystone { color: #c97b3a; font-weight: 800; font-size: 11.5px; }
.node-notable { color: #e6cc80; font-weight: 700; font-size: 11.5px; }
.node-small { color: @ui_soft; font-size: 11px; }
.node-stat { color: @ui_muted; font-size: 10px; }

/* ── Affixes ranked by importance, PoE rarity language (Unique > Rare > Magic > Normal) ── */
.affix-row {
    border-left: 2px solid rgba(200, 200, 200, 0.18);
    padding: 1px 0 1px 7px;
}
.affix-row.tier-unique { border-left-color: #af6025; }
.affix-row.tier-rare { border-left-color: rgba(230, 204, 128, 0.70); }
.affix-row.tier-magic { border-left-color: rgba(136, 136, 255, 0.70); }
.affix-row.tier-normal { border-left-color: rgba(200, 200, 200, 0.18); }
.affix-kind {
    font-size: 8.5px;
    font-weight: 700;
    letter-spacing: 0.5px;
    min-width: 26px;
    color: @ui_muted;
}
.affix-tier {
    font-size: 9px;
    font-weight: 800;
    font-feature-settings: "tnum";
    min-width: 18px;
    color: @ui_muted;
}
.affix-kind.affix-pre, .affix-tier.affix-pre { color: #c44d4d; }
.affix-kind.affix-suf, .affix-tier.affix-suf { color: #5d87c4; }
.affix-tier.tier-unique { color: #d68a45; }
.affix-tier.tier-rare { color: #e6cc80; }
.affix-tier.tier-magic { color: #9c9cff; }
.affix-text { font-size: 11px; color: #9a9a9a; }
.affix-text.tier-unique { color: #d68a45; font-weight: 700; }
.affix-text.tier-rare { color: #e6cc80; font-weight: 600; }
.affix-text.tier-magic { color: #9c9cff; }
.affix-text.tier-normal { color: #9a9a9a; }
.affix-tag { font-size: 9.5px; color: @ui_muted; }
.affix-tag.tier-unique { color: #b8743a; }
.affix-tag.tier-rare { color: #b3a066; }
.affix-tag.tier-magic { color: #7c7cd0; }
.affix-more {
    font-size: 9.5px;
    font-style: italic;
    color: @ui_muted;
    padding: 2px 0 0 9px;
}

/* ── Waystone risk rows ── */
.ws-row {
    border-left: 2px solid rgba(148, 163, 184, 0.30);
    padding: 2px 4px 2px 7px;
    border-radius: 1px;
}
.ws-row.sev-brick {
    border-left-color: #ff5a4e;
    background-color: rgba(255, 90, 78, 0.09);
}
.ws-row.sev-warn {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}
.ws-row.sev-safe {
    border-left-color: rgba(148, 163, 184, 0.25);
}
.ws-sev {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    min-width: 34px;
    color: @ui_muted;
}
.ws-sev.sev-brick { color: #ff6a5e; }
.ws-sev.sev-warn { color: #f0b43c; }
.ws-sev.sev-safe { color: @ui_muted; }
.ws-text {
    font-size: 11px;
    color: @ui_soft;
}
.ws-text.sev-brick { color: #ffd4d0; font-weight: 700; }
.ws-text.sev-warn { color: #f7dfb0; font-weight: 600; }
.ws-text.sev-safe { color: @ui_muted; }
.ws-reason {
    font-size: 9.5px;
    color: @ui_muted;
}
.ws-reason.sev-brick { color: #ff8e85; font-weight: 600; }
.ws-reason.sev-warn { color: #e8b04a; }

/* ── Async Price Pill (Header) ── */
.price-pill {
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
}
.price-pill:hover {
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.22);
    color: #fff3cf;
}
.price-pill.price-sell {
    border-color: rgba(112, 224, 134, 0.85);
    background-image: linear-gradient(to right, rgba(72, 196, 118, 0.24), rgba(230, 196, 98, 0.22));
    color: #a6f2b2;
}
.price-pill.price-sell:hover {
    border-color: #a6f2b2;
    background-image: linear-gradient(to right, rgba(72, 196, 118, 0.36), rgba(230, 196, 98, 0.32));
    color: #ffffff;
}
.price-pill.price-offline {
    border-style: dashed;
    border-color: rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.08);
    color: #dfcb9b;
}
.price-pill.price-offline:hover {
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.16);
    color: #f4e4b5;
}
.price-pill.price-loading {
    border-color: rgba(200, 168, 107, 0.34);
    background-color: rgba(200, 168, 107, 0.06);
    color: @ui_muted;
    font-weight: 700;
}
.price-pill.price-offline.price-loading {
    color: #d6c294;
}
.price-pill.price-miss {
    border-color: @ui_hair_soft;
    background-color: transparent;
    color: @ui_muted;
    font-weight: 700;
}
.price-pill.price-miss:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}

/* ── Summary Smart SELL Callout Banner ── */
.price-sell-box {
    border-left: 2px solid #7ad36b;
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.14), rgba(200, 168, 107, 0.07));
    border-radius: 2px;
    padding: 3px 6px 3px 8px;
    margin-top: 3px;
}
.price-sell-text {
    font-size: 10.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #a6f2b2;
}
.price-sell-btn {
    border-color: rgba(122, 211, 107, 0.55);
    color: #a6f2b2;
}

/* ── Price Tab Valuation KPIs, Meta & Banners ── */
.price-kpi-strip {
    padding: 2px 0 3px 0;
    border-bottom: 1px solid @ui_hair_soft;
}
.price-kpi-fair {
    background-color: rgba(200, 168, 107, 0.09);
    border-radius: 2px;
}
.kpi-val.price-fair-val {
    color: #e6cc80;
}
.price-sub-strip {
    padding: 2px 2px 0 2px;
}
.price-stack-lbl {
    font-size: 10.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #e6cc80;
}
.price-meta-row {
    padding: 2px 0;
}
.price-conf-badge {
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.6px;
    font-feature-settings: "tnum";
    padding: 1px 6px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_soft;
}
.price-conf-badge.conf-high {
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.45);
    background-color: rgba(140, 207, 126, 0.10);
}
.price-conf-badge.conf-med {
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.45);
    background-color: rgba(240, 180, 60, 0.10);
}
.price-conf-badge.conf-low {
    color: #e8736a;
    border-color: rgba(232, 115, 106, 0.45);
    background-color: rgba(232, 115, 106, 0.10);
}
.price-conf-badge.conf-offline {
    color: #e6cc80;
    border-style: dashed;
    border-color: rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.10);
}
.price-meta-text {
    font-size: 10px;
    color: @ui_soft;
    font-feature-settings: "tnum";
}
.price-relax-note {
    font-size: 9.5px;
    font-style: italic;
    color: @ui_muted;
}
.price-warn-banner {
    border-left: 2px solid #f0b43c;
    background-color: rgba(240, 180, 60, 0.12);
    border-radius: 2px;
    padding: 4px 8px;
    margin-top: 2px;
}
.price-warn-text {
    font-size: 10.5px;
    font-weight: 700;
    color: #f7d68a;
}
.price-err-banner {
    border-left: 2px solid #e8736a;
    background-color: rgba(232, 115, 106, 0.10);
    border-radius: 2px;
    padding: 4px 8px;
    margin-top: 2px;
}
.price-err-text {
    font-size: 10.5px;
    color: #f5b4ae;
}
.price-loading-box {
    border-left: 2px solid rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.07);
    border-radius: 2px;
    padding: 6px 8px;
    margin-top: 2px;
}
.price-loading-text {
    font-size: 11px;
    font-weight: 700;
    color: #e6cc80;
}
.price-sellability-strip {
    border-radius: 4px;
    padding: 4px 8px;
    margin-top: 2px;
}
.price-sellability-strip.sell-dead {
    border-left: 2px solid #d97575;
    background-color: rgba(217, 117, 117, 0.12);
}
.price-sellability-strip.sell-stalled {
    border-left: 2px solid #e8914a;
    background-color: rgba(232, 145, 74, 0.12);
}
.price-sellability-text {
    font-size: 10.5px;
    font-weight: 600;
    color: #ecd2b0;
}

/* ── Price Distribution Histogram ── */
.hist-card {
    background-color: rgba(16, 15, 19, 0.65);
    border: 1px solid rgba(255, 255, 255, 0.07);
    border-radius: 5px;
    padding: 5px 7px;
}
.hist-row {
    padding: 2px 3px;
    border-radius: 4px;
}
.hist-row:hover {
    background-color: rgba(255, 255, 255, 0.04);
}
.hist-row.hist-fair .hist-label {
    color: #96d6a4;
    font-weight: 700;
}
.hist-row.hist-fair .hist-count {
    color: #d6eedc;
}
.hist-row.hist-zero {
    opacity: 0.42;
}
.hist-label {
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: @ui_soft;
    min-width: 72px;
}
.hist-bar-track {
    min-height: 11px;
    background-color: rgba(255, 255, 255, 0.06);
    border-radius: 3px;
}
.hist-bar-fill {
    min-height: 11px;
    background-image: linear-gradient(to right, rgba(200, 168, 107, 0.55), rgba(230, 204, 128, 0.82));
    border-radius: 3px;
}
.hist-bar-fill.hist-bar-fair {
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.72), rgba(230, 204, 128, 0.94));
}
progressbar.hist-bar {
    padding: 0;
    margin: 0;
    min-height: 11px;
}
progressbar.hist-bar trough {
    min-height: 11px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-color: rgba(255, 255, 255, 0.06);
    border: none;
    border-radius: 3px;
}
progressbar.hist-bar trough > progress {
    min-height: 11px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-image: linear-gradient(to right, rgba(200, 168, 107, 0.55), rgba(230, 204, 128, 0.82));
    border: none;
    border-radius: 3px;
}
progressbar.hist-bar.hist-bar-fair trough > progress {
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.72), rgba(230, 204, 128, 0.94));
}
.hist-count {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_muted;
    min-width: 56px;
}

/* ── Interactive Search Filter Pills & Controls ── */
.filter-flow flowboxchild {
    padding: 0;
    margin: 0;
    background: none;
}
.filter-pill {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 6px;
    min-height: 20px;
    font-size: 10px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.filter-pill:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.filter-pill-on {
    border-color: rgba(200, 168, 107, 0.72);
    background-color: rgba(200, 168, 107, 0.14);
    color: #e6cc80;
    font-weight: 700;
}
.filter-pill-on:hover {
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.22);
    color: #fff3cf;
}

/* ── Interactive Scrollable Modifier Filter List ── */
.filter-scroll {
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    background-color: rgba(0, 0, 0, 0.16);
    padding: 2px;
}
.filter-list {
    padding: 1px 2px;
}
.filter-row {
    padding: 1px 4px;
    border-radius: 2px;
    border-left: 2px solid transparent;
    background-color: transparent;
}
.filter-row.filter-row-on {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.filter-row.filter-row-off {
    border-left-color: transparent;
    opacity: 0.72;
}
.filter-row.filter-row-off:hover {
    opacity: 0.96;
}
.filter-toggle {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    min-width: 18px;
    min-height: 18px;
    padding: 0 3px;
    font-size: 10px;
    font-weight: 800;
    color: @ui_muted;
}
.filter-toggle:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.filter-toggle.filter-toggle-on {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_accent;
}
.filter-mod-lbl {
    font-size: 10.5px;
    font-weight: 600;
    color: @ui_text;
}
.filter-row-off .filter-mod-lbl {
    color: @ui_soft;
    font-weight: 500;
}
.filter-roll-lbl {
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.filter-ge-lbl {
    font-size: 10px;
    font-weight: 700;
    color: @ui_muted;
}
.filter-min-entry {
    background-color: rgba(0, 0, 0, 0.30);
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    color: @ui_text;
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    min-height: 19px;
    padding: 0 4px;
}
.filter-min-entry:focus {
    border-color: @ui_accent;
    background-color: rgba(0, 0, 0, 0.48);
}
.filter-min-entry.filter-entry-invalid {
    border-color: #e8736a;
    color: #ff9c94;
}
.filter-min-entry.filter-entry-invalid:focus {
    border-color: #e8736a;
    color: #ff9c94;
}
.price-opt-row {
    margin-top: 3px;
}
.price-opt-lbl {
    font-size: 9.5px;
    font-weight: 700;
    color: @ui_muted;
}
.price-actions-row {
    margin-top: 4px;
}
.price-actions-row .equip-btn,
.price-actions-row .craft-expand-btn,
.price-actions-row .sell-strict-btn {
    min-height: 22px;
    margin-bottom: 0;
    padding-top: 1px;
    padding-bottom: 1px;
}
.price-action-btn {
    border-color: rgba(200, 168, 107, 0.60);
    background-color: rgba(200, 168, 107, 0.12);
    color: #e6cc80;
}
.price-action-btn:hover {
    border-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.24);
    color: #ffffff;
}
.price-trade-btn {
    border-color: @ui_hair;
    color: @ui_soft;
}
.sell-strict-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 7px;
    min-height: 22px;
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.sell-strict-btn:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}

/* ── PoB-Mechanics Multi-Axis Strip (Mapping · Bossing · Tankiness) ── */
.axis-strip {
    padding: 2px 6px;
    margin-top: 2px;
    border-radius: 2px;
    border-left: 2px solid @ui_hair;
    background-color: rgba(255, 255, 255, 0.025);
}
.axis-chip {
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.axis-chip.axis-up { color: #8ccf7e; }
.axis-chip.axis-mid { color: @ui_muted; }
.axis-chip.axis-down { color: #e8736a; }
.axis-meta {
    font-size: 9.5px;
    color: @ui_muted;
}
.axis-mana-warn {
    font-size: 9.5px;
    font-weight: 700;
    color: #f0b43c;
    margin-top: 1px;
}
.axis-focus {
    font-size: 9.5px;
    font-weight: 700;
    color: @ui_accent;
    margin-top: 1px;
}

/* ── Cross-Build Meta Demand Strip & Price Meta Chip ── */
.meta-demand-box {
    margin-top: 5px;
    padding: 4px 7px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.meta-demand-box.meta-enabler, .price-meta-demand.meta-enabler {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.10);
}
.meta-pill {
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.6px;
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_accent;
    background-color: rgba(0, 0, 0, 0.24);
}
.meta-pill.meta-pill-enabler {
    border-color: rgba(240, 180, 60, 0.72);
    color: #f5d77f;
    background-color: rgba(240, 180, 60, 0.18);
}
.meta-summary {
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_text;
}
.meta-buyer-row {
    padding-top: 1px;
}
.meta-buyer-name {
    font-size: 10px;
    color: @ui_soft;
}
.meta-buyer-fit {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_accent_dim;
}
.price-meta-demand {
    padding: 3px 6px;
    margin-top: 2px;
    border-radius: 2px;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.price-meta-demand-text {
    font-size: 10px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_text;
}

/* ── Build / Archetype & Skill Combo Matrix ── */
.arch-banner {
    padding: 5px 8px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.arch-title {
    font-size: 12px;
    font-weight: 800;
    color: @ui_text;
}
.arch-conf {
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_accent;
}
.combo-card {
    padding: 3px 7px;
    border-radius: 2px;
    border-left: 2px solid @ui_hair_soft;
    background-color: rgba(255, 255, 255, 0.025);
}
.combo-card.combo-active {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.05);
}
.combo-card.combo-partial {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}
.combo-card.combo-missing {
    border-left-color: @ui_hair_soft;
    opacity: 0.80;
}
.combo-role {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.6px;
    padding: 0 4px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_accent_dim;
}
.combo-name {
    font-size: 11px;
    font-weight: 700;
    color: @ui_text;
}
.combo-st {
    font-size: 9.5px;
    font-weight: 800;
}
.combo-st.combo-st-active { color: #8ccf7e; }
.combo-st.combo-st-partial { color: #f0b43c; }
.combo-st.combo-st-missing { color: @ui_muted; }
.combo-missing-lbl {
    font-size: 10px;
    font-weight: 700;
    color: #f0b43c;
}
.combo-mech {
    font-size: 10px;
    color: @ui_soft;
}
.wset-card {
    padding: 4px 7px;
    border-radius: 2px;
    border-left: 2px solid #7ad36b;
    background-color: rgba(122, 211, 107, 0.05);
}
.wset-card.wset-warn {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.08);
}
.opt-tip-row {
    padding: 2px 6px;
    border-left: 2px solid @ui_hair_soft;
}
.opt-tip-row.opt-tip-high { border-left-color: #f0b43c; }
.opt-tip-row.opt-tip-med { border-left-color: @ui_accent; }
.opt-tip-title {
    font-size: 10.5px;
    font-weight: 700;
    color: @ui_text;
}
.opt-tip-title.opt-tip-high { color: #f0b43c; }
.opt-tip-title.opt-tip-med { color: #e6cc80; }
.opt-tip-title.opt-tip-note { color: @ui_soft; }

/* ── Top Comparable Listings Table ── */
.comp-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
}
.comp-row.comp-instant {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.05);
}
.comp-row.comp-rejected {
    border-left-color: rgba(232, 115, 106, 0.45);
    background-color: rgba(232, 115, 106, 0.04);
    opacity: 0.56;
}
.comp-price {
    font-size: 11px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: #e6cc80;
    min-width: 56px;
}
.comp-sim {
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.comp-badge {
    font-size: 9.5px;
    font-weight: 700;
    color: @ui_muted;
}
.comp-badge.comp-instant {
    color: #8ccf7e;
}
.comp-badge.comp-online {
    color: @ui_soft;
}
.comp-badge.comp-afk {
    color: #e8b04a;
}
.comp-age {
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
button.comp-open-btn {
    min-height: 15px;
    min-width: 17px;
    padding: 0 3px;
    margin: 0 0 0 2px;
    border-radius: 3px;
    border: 1px solid rgba(226, 228, 233, 0.14);
    background-color: rgba(255, 255, 255, 0.04);
    color: @ui_soft;
    font-size: 10px;
    font-weight: 700;
}
button.comp-open-btn:hover {
    background-color: rgba(226, 228, 233, 0.14);
    border-color: rgba(226, 228, 233, 0.32);
    color: @ui_text;
}
.comp-summary {
    font-size: 10px;
    color: @ui_soft;
}
.comp-reject-reason {
    font-size: 9.5px;
    font-style: italic;
    color: #e8736a;
}

/* ── Craft Tab: De-Boxed Craft Inspector & Craft M3 Bench ── */
.craft-status-bar {
    padding: 0 0 2px 0;
}
.craft-status-txt {
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: @ui_soft;
}
.craft-status-txt.ok {
    color: @ui_accent;
}
.craft-status-txt.locked {
    color: #e8736a;
}
.craft-plan-tracker {
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    border-left: 2px solid @ui_accent;
    border-radius: 1px;
    padding: 3px 7px;
    margin-top: 2px;
    background-color: @ui_accent_bg;
    color: @ui_text;
}
.craft-plan-tracker:hover {
    background-color: @ui_accent_hover_bg;
}
.craft-diag-strip {
    border-top: 1px solid @ui_hair_soft;
    border-bottom: 1px solid @ui_hair_soft;
    padding: 3px 0;
    margin-top: 0;
}
.craft-diag-cell {
    padding: 0 6px;
}
.craft-diag-cell.first {
    padding-left: 2px;
}
.craft-diag-cell.sep {
    border-left: 1px solid @ui_hair_soft;
    padding-left: 8px;
    min-width: 118px;
}
.craft-diag-hdr {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.7px;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.craft-diag-val {
    font-size: 10.5px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_text;
}
.craft-diag-val.good {
    color: #8ccf7e;
}
.craft-diag-val.warn {
    color: #f0b43c;
}
.craft-diag-val.danger {
    color: #e8736a;
}
.craft-diag-val.muted {
    color: @ui_muted;
}
.craft-strip {
    padding: 3px 7px;
    margin-top: 2px;
    border-radius: 1px;
    border: none;
    border-left: 2px solid @ui_hair;
    background-color: rgba(255, 255, 255, 0.02);
}
.craft-strip.good {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.06);
}
.craft-strip.warn {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}
.craft-strip.danger {
    border-left-color: #e8736a;
    background-color: rgba(232, 115, 106, 0.09);
}
.craft-strip.gold {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-expand-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_border_accent;
    background-color: @ui_accent_bg;
    border-radius: 2px;
    color: @ui_accent;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.4px;
    min-height: 20px;
    padding: 0 7px;
}
.craft-expand-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_hover_bg;
    color: @ui_text;
}
.craft-expand-btn:disabled {
    opacity: 0.45;
}
.craft-subtab {
    background: none;
    background-image: none;
    box-shadow: none;
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding: 2px 7px;
    min-height: 21px;
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: @ui_muted;
}
.craft-subtab:hover {
    color: @ui_text;
}
.craft-subtab.active {
    color: @ui_text;
    border-bottom-color: @ui_accent;
}
.craft-filter-pill {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 6px;
    min-height: 19px;
    font-size: 9.5px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.craft-filter-pill:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-filter-pill.active {
    border-color: @ui_border_accent;
    background-color: @ui_accent_bg;
    color: @ui_accent;
    font-weight: 700;
}
.craft-filter-pill.active:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_hover_bg;
    color: @ui_text;
}
.craft-filter-pill.empty {
    opacity: 0.45;
}
.craft-lock-pill {
    font-size: 9.5px;
    font-weight: 700;
    letter-spacing: 0.3px;
    font-feature-settings: "tnum";
    padding: 1px 6px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_soft;
    background-color: rgba(255, 255, 255, 0.025);
}
.craft-lock-pill.done {
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.45);
    background-color: rgba(140, 207, 126, 0.10);
}
.craft-lock-pill.todo {
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.50);
    background-color: rgba(240, 180, 60, 0.11);
}
.craft-risk-tag {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_muted;
    background-color: rgba(0, 0, 0, 0.22);
}
.craft-risk-tag.safe {
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.42);
    background-color: rgba(140, 207, 126, 0.09);
}
.craft-risk-tag.warn {
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.48);
    background-color: rgba(240, 180, 60, 0.10);
}
.craft-risk-tag.protect {
    color: #ff8e85;
    border-color: rgba(232, 115, 106, 0.55);
    background-color: rgba(232, 115, 106, 0.13);
}
.craft-risk-tag.locked {
    color: #e6cc80;
    border-color: rgba(200, 168, 107, 0.62);
    background-color: rgba(200, 168, 107, 0.13);
}
.craft-risk-row {
    border: none;
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 4px 2px 6px;
    border-radius: 0;
    background-color: transparent;
}
.craft-risk-row:hover {
    background-color: @ui_accent_bg;
}
.craft-risk-row.risk-safe {
    border-left-color: rgba(140, 207, 126, 0.55);
}
.craft-risk-row.risk-caution {
    border-left-color: rgba(240, 180, 60, 0.72);
}
.craft-risk-row.risk-whittle {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.055);
}
.craft-risk-row.risk-protect {
    border-left-color: #e8736a;
    background-color: rgba(232, 115, 106, 0.05);
}
.craft-risk-row.risk-locked {
    border-left-color: #c8a86b;
    background-color: rgba(200, 168, 107, 0.055);
    opacity: 1.0;
}
.craft-risk-ilv {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    min-width: 24px;
    color: @ui_muted;
}
.craft-risk-ilv.whittle-min {
    color: #f0b43c;
    font-weight: 800;
}
.craft-risk-flag {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    min-width: 52px;
    margin-left: 6px;
    color: @ui_muted;
}
.craft-risk-flag.keep {
    color: #ff8e85;
}
.craft-risk-flag.whittle {
    color: #f0b43c;
}
.craft-risk-flag.locked {
    color: #e6cc80;
}
.craft-risk-flag.safe {
    color: #8ccf7e;
}
.craft-risk-flag.caution {
    color: #e8b04a;
}
.craft-pool-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
    background-color: rgba(255, 255, 255, 0.015);
}
.craft-pool-row:hover {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-pool-row.blocked {
    border-left-color: rgba(155, 160, 175, 0.28);
    opacity: 0.68;
}
.craft-pool-row.fractured {
    border-left-color: #d6b25e;
    background-color: rgba(200, 168, 107, 0.09);
    opacity: 1.0;
}
.craft-pool-tier {
    font-size: 9px;
    font-weight: 800;
    font-feature-settings: "tnum";
    min-width: 58px;
    color: #e6cc80;
}
.craft-pool-ilvl {
    font-size: 9px;
    font-weight: 700;
    font-feature-settings: "tnum";
    min-width: 52px;
    color: @ui_muted;
}
.craft-pool-tags {
    font-size: 9px;
    color: @ui_accent_dim;
}
.craft-ess-row {
    border-left: 2px solid rgba(200, 168, 107, 0.55);
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
    background-color: rgba(200, 168, 107, 0.045);
}
.craft-ess-row.dim {
    border-left-color: @ui_hair_soft;
    background-color: transparent;
    opacity: 0.54;
}
.craft-cols {
    margin-top: 3px;
    padding: 1px 0;
}
.craft-col-right {
    border-left: 1px solid @ui_hair_soft;
    padding-left: 10px;
}
.craft-verdict-strip {
    border: none;
    border-left: 2px solid @ui_accent;
    border-radius: 1px;
    padding: 4px 7px;
    margin-top: 2px;
    background-color: rgba(255, 255, 255, 0.02);
}
.craft-verdict-strip.craft-wins {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.07);
}
.craft-verdict-strip.buy-instead {
    border-left-color: #e8736a;
    background-color: rgba(232, 115, 106, 0.08);
}
.craft-verdict-strip.close-call {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.07);
}
.craft-step-row {
    border: none;
    border-left: 2px solid @ui_hair_soft;
    border-bottom: 1px solid @ui_hair_soft;
    padding: 3px 5px 3px 7px;
    border-radius: 0;
    background-color: transparent;
}
.craft-step-row.step-first {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-step-row:hover {
    background-color: @ui_accent_bg;
}
.craft-omen-toggle {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 6px;
    min-height: 20px;
    font-size: 9.5px;
    font-weight: 600;
    color: @ui_muted;
}
.craft-omen-toggle:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-omen-toggle.active {
    border-color: @ui_border_accent;
    background-color: @ui_accent_bg;
    color: @ui_accent;
    font-weight: 700;
}
.craft-bench-orb {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 3px 6px;
    min-height: 28px;
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_text;
    background-color: rgba(255, 255, 255, 0.022);
}
.craft-bench-orb:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: #ffffff;
}
.craft-bench-orb:disabled {
    opacity: 0.36;
}
.craft-orb-name {
    font-size: 9.5px;
    font-weight: 700;
    color: @ui_text;
}
.craft-orb-price {
    font-family: sans-serif;
    font-variant-caps: normal;
    font-size: 9px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.craft-bench-orb.orb-danger {
    border-left: 2px solid rgba(232, 115, 106, 0.55);
}
.craft-bench-orb.orb-premium {
    border-left: 2px solid @ui_accent;
}
.craft-bench-orb.orb-abyssal {
    border-left: 2px solid rgba(138, 150, 232, 0.62);
}
.craft-bench-orb.orb-ineligible {
    opacity: 0.45;
}
.craft-target-chip {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 5px;
    min-height: 20px;
    font-size: 9.5px;
    font-weight: 600;
    color: @ui_soft;
}
.craft-target-chip:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
}
.craft-target-chip.active {
    border-color: @ui_border_accent;
    background-color: @ui_accent_bg;
    color: @ui_accent;
    font-weight: 700;
}
.craft-mini-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 0 5px;
    min-height: 17px;
    font-size: 8.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.craft-mini-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
}
.craft-mini-btn.active {
    border-color: @ui_border_accent;
    color: @ui_accent;
}
.craft-mini-btn:disabled {
    opacity: 0.45;
}
.craft-mc-canvas {
    margin-top: 2px;
    margin-bottom: 1px;
}
.craft-bench-kpi {
    border-top: 1px solid @ui_hair_soft;
    border-bottom: 1px solid @ui_hair_soft;
    padding: 3px 0;
    margin-top: 2px;
}
.craft-log-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
}

/* ── Base iLv Hint Strip, Carried-Over Anoint & Reforge 3-to-1 EV ── */
.base-hint-strip {
    padding: 3px 7px;
    margin-top: 3px;
    border-radius: 1px;
    border: none;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.base-hint-badge {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.6px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_accent;
    background-color: rgba(0, 0, 0, 0.24);
}
.base-hint-badge.good {
    color: #e6cc80;
    border-color: rgba(200, 168, 107, 0.70);
    background-color: rgba(200, 168, 107, 0.16);
}
.base-hint-badge.warn {
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.58);
    background-color: rgba(240, 180, 60, 0.13);
}
.craft-callout-strip {
    padding: 3px 7px;
    margin-top: 3px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-callout-strip.build {
    border-color: rgba(200, 168, 107, 0.34);
    border-left-color: #e6cc80;
    background-color: rgba(200, 168, 107, 0.10);
}
.craft-callout-strip.profit {
    border-color: rgba(122, 211, 107, 0.34);
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.10);
}
.craft-callout-strip.both {
    border-color: rgba(200, 168, 107, 0.42);
    border-left-color: #9bf2a9;
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.12), rgba(200, 168, 107, 0.10));
}
.craft-callout-badge {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.6px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: #e6cc80;
    background-color: rgba(0, 0, 0, 0.26);
}
.craft-callout-badge.build {
    color: #e6cc80;
    border-color: rgba(200, 168, 107, 0.70);
    background-color: rgba(200, 168, 107, 0.16);
}
.craft-callout-badge.profit {
    color: #a6f2b2;
    border-color: rgba(122, 211, 107, 0.68);
    background-color: rgba(122, 211, 107, 0.16);
}
.craft-callout-badge.both {
    color: #d6f7b5;
    border-color: rgba(168, 224, 128, 0.72);
    background-color: rgba(122, 211, 107, 0.18);
}
.craft-callout-text {
    font-size: 10px;
    color: @ui_text;
}
.craft-callout-btn {
    font-size: 9.5px;
    font-weight: 700;
    padding: 1px 6px;
    min-height: 18px;
}
.craft-callout-btn.build {
    border-color: rgba(200, 168, 107, 0.55);
    color: #e6cc80;
}
.craft-callout-btn.profit {
    border-color: rgba(122, 211, 107, 0.55);
    color: #a6f2b2;
}
.anoint-carry-note {
    font-size: 9.5px;
    font-style: italic;
    color: @ui_accent_dim;
    border-left: 2px solid rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.06);
    border-radius: 2px;
    padding: 2px 7px;
    margin-top: 2px;
}
.reforge-ev-strip {
    padding: 3px 7px;
    margin-top: 3px;
    border-radius: 2px;
    border: 1px solid rgba(122, 211, 107, 0.32);
    border-left: 2px solid #7ad36b;
    background-image: linear-gradient(to right, rgba(122, 211, 107, 0.12), rgba(200, 168, 107, 0.05));
}
.reforge-ev-badge {
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.5px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid rgba(122, 211, 107, 0.55);
    background-color: rgba(122, 211, 107, 0.14);
    color: #a6f2b2;
}

/* ── Wave 2: Breakage Audit, Anti-Snipe Ange, Build Doctor, Wallet & Queue ── */
.breakage-strip {
    padding: 3px 7px;
    margin-top: 3px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_hair;
    background-color: rgba(255, 255, 255, 0.025);
}
.breakage-strip.hard {
    border-color: rgba(255, 90, 78, 0.34);
    border-left-color: #ff5a4e;
    background-color: rgba(255, 90, 78, 0.11);
}
.breakage-strip.soft {
    border-color: rgba(240, 180, 60, 0.30);
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.09);
}
.breakage-fix-note {
    font-size: 9.5px;
    font-feature-settings: "tnum";
    color: @ui_soft;
    padding-top: 1px;
}

.ange-strip {
    padding: 3px 7px;
    margin-top: 3px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_accent;
    background-color: @ui_accent_bg;
}
.ange-strip.sleeper {
    border-color: rgba(200, 168, 107, 0.48);
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.11);
}
.ange-badge {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.5px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_accent;
    background-color: rgba(0, 0, 0, 0.24);
}
.ange-badge.sleeper {
    color: #f5d77f;
    border-color: rgba(240, 180, 60, 0.72);
    background-color: rgba(240, 180, 60, 0.18);
}

.doctor-finding {
    padding: 3px 7px;
    margin-top: 2px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_hair;
    background-color: rgba(255, 255, 255, 0.02);
}
.doctor-finding.critical {
    border-color: rgba(255, 90, 78, 0.32);
    border-left-color: #ff5a4e;
    background-color: rgba(255, 90, 78, 0.10);
}
.doctor-finding.warn {
    border-color: rgba(240, 180, 60, 0.30);
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.08);
}
.doctor-finding.good {
    border-color: rgba(122, 211, 107, 0.28);
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.06);
}

.roi-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
    background-color: rgba(255, 255, 255, 0.018);
}
.roi-row:hover {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.roi-rank {
    font-size: 9.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    min-width: 20px;
    color: @ui_accent;
}
.trade-shop-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair;
    border-radius: 2px;
    color: @ui_soft;
    font-size: 9.5px;
    font-weight: 700;
    letter-spacing: 0.4px;
    min-height: 19px;
    padding: 0 7px;
}
.trade-shop-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
}
.trade-shop-btn:disabled {
    opacity: 0.45;
}

.wallet-pill {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 6px;
    min-height: 19px;
    font-size: 9.5px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_muted;
}
.wallet-pill:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.wallet-pill.active {
    border-color: @ui_border_accent;
    background-color: @ui_accent_bg;
    color: @ui_accent;
    font-weight: 700;
}
.wallet-pill.active:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_hover_bg;
    color: @ui_text;
}
.wallet-owned-tag {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.4px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid rgba(140, 207, 126, 0.48);
    background-color: rgba(140, 207, 126, 0.11);
    color: #8ccf7e;
}
.wallet-owned-tag.zero {
    color: @ui_muted;
    border-color: @ui_hair_soft;
    background-color: rgba(255, 255, 255, 0.02);
}

.queue-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
    background-color: rgba(255, 255, 255, 0.018);
}
.queue-row:hover {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.queue-row.sleeper {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.09);
}
.copy-price-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    color: @ui_soft;
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    min-height: 18px;
    padding: 0 6px;
}
.copy-price-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
}

.prov-pill {
    font-size: 8.5px;
    font-weight: 800;
    letter-spacing: 0.4px;
    font-feature-settings: "tnum";
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_muted;
    background-color: rgba(0, 0, 0, 0.22);
}
.prov-pill.det {
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.45);
    background-color: rgba(140, 207, 126, 0.10);
}
.prov-pill.cal {
    color: #e6cc80;
    border-color: rgba(200, 168, 107, 0.55);
    background-color: rgba(200, 168, 107, 0.12);
}
.prov-pill.est {
    color: #f0b43c;
    border-color: rgba(240, 180, 60, 0.45);
    background-color: rgba(240, 180, 60, 0.09);
}

.craft-move-row {
    border: none;
    border-left: 2px solid transparent;
    border-bottom: 1px solid @ui_hair_soft;
    border-radius: 0;
    padding: 3px 4px 3px 7px;
    background-color: transparent;
}
.craft-move-row.rank-top {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.craft-move-row:hover {
    background-color: @ui_accent_bg;
}
.craft-move-hit {
    min-width: 54px;
    font-size: 10px;
    font-weight: 700;
    font-feature-settings: "tnum";
    color: #8ccf7e;
}
.craft-move-hit.profit-pos {
    color: #8ccf7e;
}
.craft-move-hit.profit-warn {
    color: #f0b43c;
}
.craft-move-hit.profit-neg {
    color: #e27878;
}
.craft-move-cost {
    min-width: 46px;
    font-size: 10px;
    font-weight: 600;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.craft-goal-pill {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 0px 6px;
    min-height: 17px;
    min-width: 0;
    font-size: 9px;
    font-weight: 700;
    letter-spacing: 0.3px;
    color: @ui_muted;
}
.craft-goal-pill:hover {
    color: @ui_text;
    border-color: @ui_accent_dim;
}
.craft-goal-pill.active {
    color: @ui_accent;
    border-color: @ui_accent_dim;
    background-color: @ui_accent_bg;
}
.craft-worth-bar {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    margin: 2px 0 3px 0;
    background-color: rgba(255, 255, 255, 0.02);
}
.craft-worth-bar.worth-good {
    border-left-color: #8ccf7e;
    background-color: rgba(140, 207, 126, 0.07);
}
.craft-worth-bar.worth-warn {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.08);
}
.craft-worth-bar.worth-neg {
    border-left-color: #e27878;
    background-color: rgba(226, 120, 120, 0.08);
}

/* ── Wave 3: Unified Expanded Drawer Chrome (.drawer-*) & Endgame Mapping Suite (.maps-*) ── */
.drawer-topbar {
    padding-bottom: 2px;
    margin-bottom: 2px;
}
.drawer-title {
    font-size: 10px;
    font-weight: 800;
    letter-spacing: 1px;
    color: @ui_accent_dim;
}
.drawer-subtab {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 8px;
    min-height: 20px;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.4px;
    color: @ui_muted;
}
.drawer-subtab:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.drawer-subtab.active {
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
    color: @ui_text;
}
.drawer-act-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 0 7px;
    min-height: 20px;
    font-size: 9.5px;
    font-weight: 700;
    color: @ui_soft;
}
.drawer-act-btn:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.drawer-act-btn:disabled {
    opacity: 0.42;
}
.drawer-collapse-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_border_accent;
    background-color: @ui_accent_bg;
    border-radius: 2px;
    color: @ui_accent;
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.4px;
    min-height: 20px;
    padding: 0 7px;
}
.drawer-collapse-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_hover_bg;
    color: @ui_text;
}
.drawer-cols {
    margin-top: 3px;
    padding: 1px 4px 1px 0;
}
.drawer-col-right {
    border-left: 1px solid @ui_hair_soft;
    padding-left: 10px;
}
.drawer-card {
    padding: 4px 7px;
    margin-top: 3px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    border-left: 2px solid @ui_hair;
    background-color: rgba(255, 255, 255, 0.022);
}
.drawer-card.gold {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.drawer-card.good {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.06);
}
.drawer-card.warn {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.08);
}
.drawer-card.danger {
    border-left-color: #e8736a;
    background-color: rgba(232, 115, 106, 0.10);
}
.drawer-card.scanner {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.drawer-kpi-strip {
    padding: 3px 0 4px 0;
    border-top: 1px solid @ui_hair_soft;
    border-bottom: 1px solid @ui_hair_soft;
    margin-top: 2px;
}
.drawer-row {
    border-left: 2px solid @ui_hair_soft;
    padding: 2px 5px 2px 7px;
    border-radius: 1px;
    background-color: rgba(255, 255, 255, 0.018);
}
.drawer-row:hover {
    border-left-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.drawer-row.live {
    border-left-color: #7ad36b;
    background-color: rgba(122, 211, 107, 0.08);
}
.drawer-row.rip {
    border-left-color: #e8736a;
    background-color: rgba(232, 115, 106, 0.07);
}
.drawer-row.divine {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.09);
}
.drawer-row.sleeper {
    border-left-color: #f0b43c;
    background-color: rgba(240, 180, 60, 0.09);
}
.queue-verdict-txt {
    font-size: 9.5px;
    font-weight: 700;
    letter-spacing: 0.3px;
    padding: 0 3px;
}

/* ── Maps Header Button, Regex Chips, Budget Bar & Scanner Badges ── */
.hdr-btn.maps-btn {
    min-width: 22px;
    min-height: 22px;
    padding: 0 4px;
}
.hdr-btn.maps-btn.maps-live {
    border-color: rgba(122, 211, 107, 0.78);
    background-color: rgba(122, 211, 107, 0.14);
}
.hdr-btn.maps-btn.maps-live:hover {
    border-color: #8ccf7e;
    background-color: rgba(122, 211, 107, 0.24);
}
.maps-zone-pill {
    font-size: 9.5px;
    font-weight: 700;
    font-feature-settings: "tnum";
    padding: 1px 7px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_muted;
    background-color: rgba(255, 255, 255, 0.025);
}
.maps-zone-pill.in-map {
    border-color: rgba(122, 211, 107, 0.62);
    background-color: rgba(122, 211, 107, 0.14);
    color: #9bf2a9;
}
.maps-chip {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    padding: 1px 5px;
    min-height: 17px;
    font-size: 9px;
    font-weight: 600;
    color: @ui_muted;
}
.maps-chip:hover {
    color: @ui_text;
    border-color: @ui_accent;
    background-color: @ui_accent_bg;
}
.maps-chip.brick.active {
    border-color: rgba(232, 115, 106, 0.70);
    background-color: rgba(232, 115, 106, 0.16);
    color: #ffb8b2;
    font-weight: 700;
}
.maps-chip.brick.active:hover {
    border-color: #ff8e85;
    background-color: rgba(232, 115, 106, 0.25);
    color: #ffffff;
}
.maps-chip.juice.active {
    border-color: rgba(122, 211, 107, 0.68);
    background-color: rgba(122, 211, 107, 0.15);
    color: #a6f2b2;
    font-weight: 700;
}
.maps-chip.juice.active:hover {
    border-color: #8ccf7e;
    background-color: rgba(122, 211, 107, 0.24);
    color: #ffffff;
}
.maps-chip.dropped {
    border-style: dashed;
    border-color: rgba(240, 180, 60, 0.58);
    opacity: 0.82;
}
.maps-char-count {
    font-size: 9.5px;
    font-weight: 800;
    font-feature-settings: "tnum";
    color: @ui_soft;
}
.maps-char-count.warn { color: #f0b43c; }
.maps-char-count.over { color: #ff6a5e; }

progressbar.maps-budget-bar {
    padding: 0;
    margin: 2px 0;
    min-height: 4px;
}
progressbar.maps-budget-bar trough {
    min-height: 4px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-color: rgba(255, 255, 255, 0.08);
    border: none;
    border-radius: 1px;
}
progressbar.maps-budget-bar trough > progress {
    min-height: 4px;
    min-width: 0;
    padding: 0;
    margin: 0;
    background-color: #7ad36b;
    border: none;
    border-radius: 1px;
}
progressbar.maps-budget-bar.warn trough > progress {
    background-color: #f0b43c;
}
progressbar.maps-budget-bar.over trough > progress {
    background-color: #ff5a4e;
}

.maps-regex-box {
    border: 1px solid @ui_hair_soft;
    border-radius: 2px;
    background-color: rgba(0, 0, 0, 0.28);
    padding: 5px 7px;
    margin: 2px 0;
}
.maps-regex-text {
    font-family: monospace;
    font-size: 10px;
    color: @ui_text;
}
.maps-regex-placeholder {
    font-size: 10px;
    font-style: italic;
    color: @ui_muted;
}
.maps-copy-btn {
    background: none;
    background-image: none;
    box-shadow: none;
    border: 1px solid @ui_accent;
    background-color: @ui_accent_bg;
    border-radius: 2px;
    color: @ui_text;
    font-size: 10px;
    font-weight: 800;
    letter-spacing: 0.4px;
    min-height: 22px;
    padding: 1px 10px;
}
.maps-copy-btn:hover {
    border-color: @ui_accent;
    background-color: @ui_accent_hover_bg;
    color: #ffffff;
}
.maps-copy-btn.copied {
    border-color: rgba(122, 211, 107, 0.85);
    background-color: rgba(122, 211, 107, 0.22);
    color: #b9f7c4;
}
.maps-copy-btn:disabled {
    opacity: 0.42;
}

.scanner-tier-badge {
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.5px;
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_soft;
}
.scanner-tier-badge.tier-s {
    color: #f5d77f;
    border-color: rgba(245, 215, 127, 0.72);
    background-color: rgba(245, 215, 127, 0.16);
}
.scanner-tier-badge.tier-a {
    color: #8ccf7e;
    border-color: rgba(140, 207, 126, 0.58);
    background-color: rgba(140, 207, 126, 0.12);
}
.scanner-tier-badge.tier-b {
    color: #8da2ff;
    border-color: rgba(141, 162, 255, 0.50);
    background-color: rgba(141, 162, 255, 0.10);
}
.scanner-tier-badge.tier-c {
    color: @ui_muted;
    border-color: @ui_hair_soft;
}
.scanner-verdict-badge {
    font-size: 9px;
    font-weight: 800;
    letter-spacing: 0.5px;
    padding: 0 5px;
    border-radius: 2px;
    border: 1px solid @ui_hair_soft;
    color: @ui_soft;
}
.scanner-verdict-badge.juice {
    color: #f5d77f;
    border-color: rgba(245, 215, 127, 0.72);
    background-color: rgba(245, 215, 127, 0.16);
}
.scanner-verdict-badge.sellable {
    color: #9bf2a9;
    border-color: rgba(122, 211, 107, 0.62);
    background-color: rgba(122, 211, 107, 0.14);
}
.scanner-verdict-badge.solid {
    color: @ui_text;
    border-color: @ui_hair;
}
.scanner-verdict-badge.reforge {
    color: #e8b04a;
    border-color: rgba(232, 176, 74, 0.45);
    background-color: rgba(232, 176, 74, 0.10);
}

scrollbar slider {
    min-width: 4px;
    background-color: @ui_hair;
}

.footer {
    font-size: 9.5px;
    color: @ui_muted;
    margin-top: 3px;
}
.footer.ok { color: #8ccf7e; }
.footer.err { color: #e8736a; }
"#;

pub(crate) fn build_css(cfg: &UiConfig) -> String {
    let pal = palette(cfg);
    let Palette {
        bg,
        hair,
        hair_soft,
        accent,
        accent_dim,
        accent_bg,
        accent_hover_bg,
        border_accent,
        text,
        soft,
        muted,
        title_font,
        title_caps,
        title_size,
        radius,
    } = &pal;

    let mut css = String::with_capacity(if is_poe2_theme(cfg) {
        84 * 1024
    } else {
        64 * 1024
    });
    let _ = write!(
        css,
        r#"@define-color ui_bg {bg};
@define-color ui_hair {hair};
@define-color ui_hair_soft {hair_soft};
@define-color ui_accent {accent};
@define-color ui_accent_dim {accent_dim};
@define-color ui_accent_bg {accent_bg};
@define-color ui_accent_hover_bg {accent_hover_bg};
@define-color ui_border_accent {border_accent};
@define-color ui_text {text};
@define-color ui_soft {soft};
@define-color ui_muted {muted};
.card {{ border-radius: {radius}px; }}
.item-title {{ font-family: {title_font}; font-variant-caps: {title_caps}; font-size: {title_size}; }}
"#
    );
    css.push_str(BASE_CSS);
    write_ornament_css(cfg, &mut css);
    if is_poe2_theme(cfg) {
        write_poe2_trade_css(&mut css);
    } else if is_t3_theme(cfg) {
        write_t3_css(&mut css);
    }
    css.push_str(&eu5_tooltip_and_chrome_css(cfg, &pal));
    css
}

/// Returns true when the GTK4 software Cairo renderer is explicitly selected,
/// in which case CSS hover `transition:` rules should be omitted to avoid 60 FPS CPU repaints.
pub(crate) fn is_software_cairo_renderer() -> bool {
    static IS_CAIRO: OnceLock<bool> = OnceLock::new();
    *IS_CAIRO.get_or_init(|| {
        std::env::var("GSK_RENDERER")
            .ok()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("cairo"))
    })
}

/// Strips `transition: ...;` CSS declarations without altering selector blocks or braces.
pub(crate) fn strip_css_transitions(css: &str) -> String {
    if !css.contains("transition:") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    for line in css.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("transition:") && trimmed.ends_with(';') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Returns true when a single CSS `box-shadow` layer has a non-zero blur radius
/// (the 3rd numeric length token in `<offset-x> <offset-y> [<blur-radius> [<spread-radius>]]`).
fn box_shadow_layer_has_blur(layer: &str) -> bool {
    let mut len_idx = 0usize;
    let bytes = layer.as_bytes();
    let mut i = 0usize;
    let mut paren_depth = 0u32;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'(' {
            paren_depth += 1;
            i += 1;
            continue;
        }
        if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        if paren_depth > 0 || b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        // Scan one token outside parentheses.
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'('
            && bytes[i] != b')'
        {
            i += 1;
        }
        let tok = &layer[start..i];
        let tb = tok.as_bytes();
        let is_len = !tb.is_empty()
            && (tb[0].is_ascii_digit()
                || ((tb[0] == b'-' || tb[0] == b'+') && tb.len() > 1 && tb[1].is_ascii_digit()));
        if is_len {
            len_idx += 1;
            if len_idx == 3 {
                let num_part = tok.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
                return num_part.parse::<f64>().is_ok_and(|v| v.abs() > 1e-6);
            }
        }
    }
    false
}

/// Flattens blurred CSS `box-shadow` declarations (`blur > 0`) to crisp 0-blur borders/insets
/// (or `box-shadow: none;` when every shadow layer in a declaration was blurred), avoiding
/// costly software Gaussian blur passes under GTK4's Cairo renderer.
pub(crate) fn flatten_blurred_box_shadows(css: &str) -> String {
    if !css.contains("box-shadow:") {
        return css.to_string();
    }
    let mut out = String::with_capacity(css.len());
    for line in css.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed
            .strip_prefix("box-shadow:")
            .and_then(|s| s.strip_suffix(';'))
        {
            let val_t = val.trim();
            if val_t.eq_ignore_ascii_case("none") {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            // Split comma-separated shadow layers outside `rgba(...)` parentheses.
            let mut kept: Vec<&str> = Vec::new();
            let mut depth = 0u32;
            let mut seg_start = 0usize;
            for (idx, b) in val_t.bytes().enumerate() {
                match b {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => {
                        let layer = val_t[seg_start..idx].trim();
                        if !layer.is_empty() && !box_shadow_layer_has_blur(layer) {
                            kept.push(layer);
                        }
                        seg_start = idx + 1;
                    }
                    _ => {}
                }
            }
            let last_layer = val_t[seg_start..].trim();
            if !last_layer.is_empty() && !box_shadow_layer_has_blur(last_layer) {
                kept.push(last_layer);
            }
            let indent_len = line.len() - line.trim_start().len();
            out.push_str(&line[..indent_len]);
            if kept.is_empty() {
                out.push_str("box-shadow: none;\n");
            } else {
                out.push_str("box-shadow: ");
                for (k, layer) in kept.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(layer);
                }
                out.push_str(";\n");
            }
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Cache key `(theme_lowercase, opacity_pct, is_software_cairo)` for the unscaled base CSS
/// so live zoom/resize only scales pixel lengths instead of re-formatting `theme.rs` + `tooltip_style.rs`.
pub(crate) fn base_css_cache_key(cfg: &UiConfig) -> (String, u32, bool) {
    let op = if cfg.opacity.is_finite() {
        cfg.opacity.clamp(0.4, 1.0)
    } else {
        0.94
    };
    (
        cfg.theme.trim().to_ascii_lowercase(),
        (op * 100.0).round() as u32,
        is_software_cairo_renderer(),
    )
}

/// Builds the unscaled base stylesheet for `cfg`, stripping transitions and blurred box-shadows
/// when running under GTK4's software Cairo renderer.
pub(crate) fn build_unscaled_base_css(cfg: &UiConfig) -> String {
    let mut base = build_css(cfg);
    if is_software_cairo_renderer() {
        base = strip_css_transitions(&base);
        base = flatten_blurred_box_shadows(&base);
    }
    base
}

#[cfg(test)]
pub(crate) fn build_cairo_base_css(cfg: &UiConfig) -> String {
    let base = build_css(cfg);
    flatten_blurred_box_shadows(&strip_css_transitions(&base))
}

/// Scales a cached unscaled base stylesheet by `scale` (`1.0` = identity, zero-copy).
pub(crate) fn scale_cached_base_css(base_css: &str, scale: f64) -> Cow<'_, str> {
    if !scale.is_finite() || (scale - 1.0).abs() < 0.005 {
        return Cow::Borrowed(base_css);
    }
    Cow::Owned(scale_css_px(base_css, scale))
}

/// Builds the full theme stylesheet scaled proportionally by `effective_scale` (1.0 = baseline 1080p),
/// omitting CSS hover transitions and blurred box-shadows when running under software Cairo.
#[cfg(test)]
pub(crate) fn build_css_scaled(cfg: &UiConfig, scale: f64) -> String {
    let base = build_unscaled_base_css(cfg);
    scale_cached_base_css(&base, scale).into_owned()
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
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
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
            // Corner filigree SVGs are rendered via in-process GtkSvg overlay widgets, never
            // CSS `url("file:///...svg")` (which would spawn an external bwrap/glycin-svg sandbox).
            assert!(
                !css.contains("url(\"file://"),
                "{theme}: CSS must not load SVGs via url(file://)"
            );
            // Ornament overrides must come after the base `.price-pill` rule to win the cascade.
            let base = css.find(".price-pill {").expect("base pill");
            let over = css.rfind(".price-pill {").expect("override pill");
            assert!(over > base, "{theme}: ornament layer must be appended last");
        }
    }

    #[test]
    fn poe2_trade_skin_is_scoped_to_poe2_theme() {
        let poe2 = build_css(&cfg("poe2"));
        for needle in [
            "\"Fontin SmallCaps\", \"Fontin\", \"Cinzel\", \"Noto Serif\", \"Liberation Serif\", serif",
            "rgba(6, 6, 8,",
            "rgba(110, 91, 52, 0.95)",
            "#ffff77",
            "#f5e29e",
            "#d47a38",
            "#8888ff",
            "#aa9e82",
            "#1ba29b",
            "#c44d4d",
            "#5d87c4",
            "rgba(28, 28, 32, 0.88)",
            "#47443d",
            "#162d47",
            "#2c5076",
            "#1e3d61",
            "#5e4419",
            "#8c682b",
            "#227a34",
            "#26873a",
        ] {
            assert!(poe2.contains(needle), "poe2 missing {needle}");
        }
        for (variant, top, mid, bot, _) in TRADE_PLATES {
            assert!(
                poe2.contains(&format!(
                    "linear-gradient(to bottom, {top}, {mid} 50%, {bot})"
                )),
                "{variant} plate gradient"
            );
        }
        // Skin is appended after the ornament layer so it wins the cascade.
        let orn = poe2.find(".plate-endcap {").expect("ornament layer");
        let skin = poe2.find("PoE 2 Trade skin").expect("trade skin");
        assert!(skin > orn);

        for theme in ["noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            for needle in ["Fontin", "#162d47", "PoE 2 Trade skin", "#ffff77"] {
                assert!(!css.contains(needle), "{theme} leaked {needle}");
            }
            assert!(css.contains(".item-base {"), "{theme} base-line style");
        }
    }

    #[test]
    fn theme_matching_is_case_insensitive_and_opacity_is_sanitized() {
        for raw in ["PoE2", " POE-GOLD ", "POE"] {
            let css = build_css(&cfg(raw));
            assert!(
                css.contains("PoE 2 Trade skin"),
                "{raw} should use poe2 skin"
            );
            assert!(
                css.contains("rgba(6, 6, 8,"),
                "{raw} should use poe2 palette"
            );
        }
        let obs = build_css(&cfg(" Obsidian "));
        assert!(obs.contains("rgba(9, 10, 14,"));
        assert!(!obs.contains("PoE 2 Trade skin"));

        for bad_op in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut c = cfg("poe2");
            c.opacity = bad_op;
            let css = build_css(&c);
            assert!(!css.contains("NaN") && !css.contains("inf"));
            assert!(css.contains("rgba(6, 6, 8, 0.94)"));
        }
        let mut low = cfg("poe2");
        low.opacity = 0.1;
        assert!(build_css(&low).contains("rgba(6, 6, 8, 0.40)"));
        let mut mid = cfg("poe2");
        mid.opacity = 0.65;
        assert!(build_css(&mid).contains("rgba(6, 6, 8, 0.65)"));
        let mut high = cfg("poe2");
        high.opacity = 2.0;
        assert!(build_css(&high).contains("rgba(6, 6, 8, 1.00)"));
    }

    #[test]
    fn modifier_filter_editor_and_dock_btn_styled_across_all_themes() {
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for cls in [
                ".dock-btn {",
                ".filter-scroll {",
                ".filter-row.filter-row-on {",
                ".filter-row.filter-row-off {",
                ".filter-toggle.filter-toggle-on {",
                ".filter-mod-lbl {",
                ".filter-roll-lbl {",
                ".filter-min-entry {",
                ".filter-min-entry.filter-entry-invalid {",
                ".filter-min-entry.filter-entry-invalid:focus {",
            ] {
                assert!(css.contains(cls), "{theme} missing {cls}");
            }
            let focus_pos = css
                .rfind(".filter-min-entry:focus {")
                .expect("min-entry focus rule");
            let invalid_focus_pos = css
                .rfind(".filter-min-entry.filter-entry-invalid:focus {")
                .expect("invalid min-entry focus rule");
            assert!(
                invalid_focus_pos > focus_pos,
                "{theme}: invalid:focus rule must come after :focus rule so red border stays visible while typing"
            );
        }
    }

    #[test]
    fn archetype_and_meta_demand_classes_styled_across_all_themes() {
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for cls in [
                ".axis-focus {",
                ".meta-demand-box {",
                ".meta-pill-enabler {",
                ".price-meta-demand {",
                ".arch-banner {",
                ".combo-card.combo-active {",
                ".combo-card.combo-partial {",
                ".wset-card.wset-warn {",
                ".opt-tip-row.opt-tip-high {",
            ] {
                assert!(css.contains(cls), "{theme} missing {cls}");
            }
        }
    }

    #[test]
    fn craft_inspector_and_hint_classes_styled_with_valid_gtk4_css_across_all_themes() {
        let required = [
            ".craft-strip {",
            ".craft-strip.good {",
            ".craft-strip.warn {",
            ".craft-strip.danger {",
            ".craft-strip.gold {",
            ".craft-expand-btn {",
            ".craft-subtab {",
            ".craft-subtab.active {",
            ".craft-filter-pill {",
            ".craft-filter-pill.active {",
            ".craft-lock-pill {",
            ".craft-lock-pill.done {",
            ".craft-lock-pill.todo {",
            ".craft-risk-tag {",
            ".craft-risk-tag.safe {",
            ".craft-risk-tag.warn {",
            ".craft-risk-tag.protect {",
            ".craft-risk-tag.locked {",
            ".craft-pool-row {",
            ".craft-pool-row.blocked {",
            ".craft-pool-row.fractured {",
            ".affix-kind.affix-pre, .affix-tier.affix-pre {",
            ".affix-kind.affix-suf, .affix-tier.affix-suf {",
            ".craft-pool-tier {",
            ".craft-pool-ilvl {",
            ".craft-pool-tags {",
            ".craft-ess-row {",
            ".craft-ess-row.dim {",
            ".craft-cols {",
            ".base-hint-strip {",
            ".base-hint-badge {",
            ".base-hint-badge.good {",
            ".base-hint-badge.warn {",
            ".anoint-carry-note {",
            ".reforge-ev-strip {",
            ".reforge-ev-badge {",
        ];
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for cls in required {
                assert!(css.contains(cls), "{theme} missing {cls}");
            }
            assert!(!css.contains("var("), "{theme}: invalid GTK4 CSS var()");
            // Check exact CSS declaration property names (so `background-position` is allowed
            // while unsupported GTK4 properties like `position` or `gap` are rejected).
            let mut rest = css.as_str();
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}').expect("unclosed block") + open;
                let body = &rest[open + 1..close];
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    if let Some((prop, _)) = decl.split_once(':') {
                        let prop = prop.trim();
                        assert!(
                            !matches!(
                                prop,
                                "gap"
                                    | "cursor"
                                    | "backdrop-filter"
                                    | "display"
                                    | "position"
                                    | "z-index"
                                    | "line-height"
                            ),
                            "{theme}: invalid GTK4 CSS property {prop:?}"
                        );
                    }
                }
                rest = &rest[close + 1..];
            }
            let scaled = build_css_scaled(&cfg(theme), 1.33);
            assert_eq!(
                scaled.matches('{').count(),
                scaled.matches('}').count(),
                "{theme}: scaled CSS unbalanced braces"
            );
        }

        let poe2 = build_css(&cfg("poe2"));
        assert!(poe2.contains(".craft-expand-btn, .craft-subtab {"));
        assert!(poe2.contains(
            ".craft-subtab.active {\n    color: #f3e2b8;\n    border-bottom-color: #c8a86b;\n}"
        ));
        assert!(poe2.contains(
            ".craft-filter-pill.active, .craft-omen-toggle.active, .craft-target-chip.active {"
        ));

        // Verify Craft M3 de-boxed classes & underline subtabs across all 3 themes
        let m3_required = [
            ".craft-status-bar {",
            ".craft-plan-tracker {",
            ".craft-diag-strip {",
            ".craft-diag-cell {",
            ".craft-diag-val {",
            ".craft-move-row.rank-top {",
            ".craft-move-hit {",
            ".craft-move-cost {",
            ".craft-risk-row {",
            ".craft-risk-row.risk-safe {",
            ".craft-risk-row.risk-caution {",
            ".craft-risk-row.risk-whittle {",
            ".craft-risk-row.risk-protect {",
            ".craft-risk-row.risk-locked {",
            ".craft-risk-ilv {",
            ".craft-risk-ilv.whittle-min {",
            ".craft-risk-flag {",
            ".craft-col-right {",
            ".craft-verdict-strip {",
            ".craft-verdict-strip.craft-wins {",
            ".craft-verdict-strip.buy-instead {",
            ".craft-verdict-strip.close-call {",
            ".craft-step-row {",
            ".craft-omen-toggle {",
            ".craft-bench-orb {",
            ".craft-target-chip {",
            ".craft-mini-btn {",
            "min-width: 58px;",
            "min-width: 52px;",
        ];
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            for cls in m3_required {
                assert!(css.contains(cls), "{theme}: missing M3 CSS {cls}");
            }
            assert!(
                css.contains(".craft-pool-row.blocked {\n    border-left-color: rgba(155, 160, 175, 0.28);\n    opacity: 0.68;\n}"),
                "{theme}: expected .craft-pool-row.blocked at 0.68 opacity"
            );
            assert!(
                css.contains(".craft-pool-row.fractured {\n    border-left-color: #d6b25e;\n    background-color: rgba(200, 168, 107, 0.09);\n    opacity: 1.0;\n}"),
                "{theme}: expected .craft-pool-row.fractured gold highlight at full opacity"
            );
        }
    }

    #[test]
    fn wave2_classes_styled_with_valid_gtk4_css_across_all_themes() {
        let required = [
            ".breakage-strip {",
            ".breakage-strip.hard {",
            ".breakage-strip.soft {",
            ".breakage-fix-note {",
            ".ange-strip {",
            ".ange-strip.sleeper {",
            ".ange-badge {",
            ".ange-badge.sleeper {",
            ".doctor-finding {",
            ".doctor-finding.critical {",
            ".doctor-finding.warn {",
            ".doctor-finding.good {",
            ".roi-row {",
            ".trade-shop-btn {",
            ".wallet-pill {",
            ".wallet-pill.active {",
            ".wallet-owned-tag {",
            ".queue-row {",
            ".queue-row.sleeper {",
            ".copy-price-btn {",
            ".prov-pill {",
            ".prov-pill.det {",
            ".prov-pill.cal {",
            ".prov-pill.est {",
            ".craft-move-row {",
        ];
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for cls in required {
                assert!(css.contains(cls), "{theme} missing {cls}");
            }
            assert!(!css.contains("var("), "{theme}: invalid GTK4 CSS var()");
            let mut rest = css.as_str();
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}').expect("unclosed block") + open;
                let body = &rest[open + 1..close];
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    if let Some((prop, _)) = decl.split_once(':') {
                        let prop = prop.trim();
                        assert!(
                            !matches!(
                                prop,
                                "gap"
                                    | "cursor"
                                    | "backdrop-filter"
                                    | "display"
                                    | "position"
                                    | "z-index"
                                    | "line-height"
                            ),
                            "{theme}: invalid GTK4 CSS property {prop:?}"
                        );
                    }
                }
                rest = &rest[close + 1..];
            }
            let scaled = build_css_scaled(&cfg(theme), 1.33);
            assert_eq!(
                scaled.matches('{').count(),
                scaled.matches('}').count(),
                "{theme}: scaled CSS unbalanced braces"
            );
        }

        let poe2 = build_css(&cfg("poe2"));
        assert!(poe2.contains(".wallet-pill, .copy-price-btn {"));
        assert!(poe2.contains(".trade-shop-btn {\n    font-family:"));
    }

    #[test]
    fn wave3_drawer_and_maps_classes_styled_with_valid_gtk4_css_across_all_themes() {
        let required = [
            ".nav-row .equip-btn {",
            ".drawer-topbar {",
            ".drawer-title {",
            ".drawer-subtab {",
            ".drawer-subtab.active {",
            ".drawer-act-btn {",
            ".drawer-collapse-btn {",
            ".drawer-cols {",
            ".drawer-card {",
            ".drawer-card.scanner {",
            ".drawer-kpi-strip {",
            ".drawer-row {",
            ".drawer-row.live {",
            ".drawer-row.rip {",
            ".drawer-row.divine {",
            ".queue-verdict-txt {",
            ".hdr-btn.maps-btn {",
            ".hdr-btn.maps-btn.maps-live {",
            ".maps-zone-pill {",
            ".maps-zone-pill.in-map {",
            ".maps-chip {",
            ".maps-chip.brick.active {",
            ".maps-chip.juice.active {",
            ".maps-char-count {",
            ".maps-char-count.warn {",
            ".maps-char-count.over {",
            "progressbar.maps-budget-bar {",
            ".maps-regex-box {",
            ".maps-regex-text {",
            ".maps-copy-btn {",
            ".maps-copy-btn.copied {",
            ".scanner-tier-badge.tier-s {",
            ".scanner-verdict-badge.juice {",
        ];
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for cls in required {
                assert!(css.contains(cls), "{theme} missing {cls}");
            }
            assert!(!css.contains("var("), "{theme}: invalid GTK4 CSS var()");
            // Verify generic `.equip-btn` no longer forces `margin-bottom: 3px` outside `.nav-row`
            let eq_start = css.find("\n.equip-btn {").expect("equip-btn rule");
            let eq_end = css[eq_start..].find('}').unwrap() + eq_start;
            assert!(
                !css[eq_start..eq_end].contains("margin-bottom"),
                "{theme}: margin-bottom must be scoped strictly to .nav-row .equip-btn"
            );
            let mut rest = css.as_str();
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}').expect("unclosed block") + open;
                let body = &rest[open + 1..close];
                for decl in body.split(';').map(str::trim).filter(|d| !d.is_empty()) {
                    if let Some((prop, _)) = decl.split_once(':') {
                        let prop = prop.trim();
                        assert!(
                            !matches!(
                                prop,
                                "gap"
                                    | "cursor"
                                    | "backdrop-filter"
                                    | "display"
                                    | "position"
                                    | "z-index"
                                    | "line-height"
                            ),
                            "{theme}: invalid GTK4 CSS property {prop:?}"
                        );
                    }
                }
                rest = &rest[close + 1..];
            }
        }
        let poe2 = build_css(&cfg("poe2"));
        assert!(poe2.contains(
            ".drawer-title, .drawer-subtab, .drawer-act-btn, .drawer-collapse-btn, .maps-copy-btn, .sell-strict-btn {"
        ));
        assert!(poe2.contains("rgba(110, 91, 52, 0.26)"));
        assert!(poe2.contains("rgba(255, 255, 255, 0.022)"));
    }

    #[test]
    fn reforge_ev_strip_green_rail_and_disabled_buttons_styled_correctly() {
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "{theme}: unbalanced braces"
            );
            for rule in [
                ".craft-expand-btn:disabled {\n    opacity: 0.45;\n}",
                ".trade-shop-btn:disabled {\n    opacity: 0.45;\n}",
                ".craft-mini-btn:disabled {\n    opacity: 0.45;\n}",
            ] {
                assert!(css.contains(rule), "{theme}: missing disabled rule {rule}");
            }
        }
        let poe2 = build_css(&cfg("poe2"));
        let shared_pos = poe2
            .rfind(".drawer-card, .reforge-ev-strip,")
            .expect("poe2 shared card border override");
        let rail_pos = poe2
            .rfind(".reforge-ev-strip {\n    border-left-color: #7ad36b;\n}")
            .expect("poe2 green profit left rail override on .reforge-ev-strip");
        assert!(
            rail_pos > shared_pos,
            "poe2 .reforge-ev-strip green left rail must come after shared brown border-color rule"
        );
    }

    #[test]
    fn wcag_copied_contrast_zero_gold_leaks_in_slate_themes_and_cairo_transition_strip() {
        let poe2 = build_css(&cfg("poe2"));
        assert!(
            poe2.contains(".maps-copy-btn.copied {\n    background-color: #227a34;"),
            "poe2 .maps-copy-btn.copied must use #227a34 (>= 4.5:1 WCAG AA contrast with white)"
        );

        for cls in [
            ".roi-rank {",
            ".drawer-col-right {",
            ".craft-orb-name {",
            ".craft-orb-price {",
            ".craft-bench-orb.orb-danger {",
            ".craft-bench-orb.orb-premium {",
            ".craft-bench-orb.orb-abyssal {",
            ".craft-bench-orb.orb-ineligible {",
            ".craft-filter-pill.empty {",
            ".wallet-owned-tag.zero {",
        ] {
            for theme in ["poe2", "obsidian", "noctalia"] {
                let css = build_css(&cfg(theme));
                assert!(css.contains(cls), "{theme}: missing new class {cls}");
            }
        }

        // Verify Wave 3 drawer & craft active/collapse/card controls never leak PoE 2 gold
        // (`#c8a86b`, `#e6cc80`, `200, 168, 107`) in `obsidian` or `noctalia`.
        let tokenized_selectors = [
            ".drawer-collapse-btn {",
            ".drawer-collapse-btn:hover {",
            ".craft-expand-btn {",
            ".craft-expand-btn:hover {",
            ".drawer-card.gold {",
            ".drawer-card.scanner {",
            ".craft-plan-tracker:hover {",
            ".craft-filter-pill.active {",
            ".craft-omen-toggle.active {",
            ".craft-target-chip.active {",
            ".craft-mini-btn.active {",
            ".wallet-pill.active {",
        ];
        for theme in ["t3", "obsidian", "noctalia"] {
            let css = build_css(&cfg(theme));
            for sel in tokenized_selectors {
                let start = css
                    .find(sel)
                    .unwrap_or_else(|| panic!("{theme}: missing {sel}"));
                let end = css[start..].find('}').unwrap() + start;
                let block = &css[start..end];
                assert!(
                    !block.contains("#c8a86b")
                        && !block.contains("#e6cc80")
                        && !block.contains("200, 168, 107"),
                    "{theme}: {sel} leaked hardcoded PoE 2 gold: {block}"
                );
            }
        }
        let t3 = build_css(&cfg("t3"));
        assert!(t3.contains("rgba(17, 18, 20,"));
        assert!(t3.contains("color: #dcdde2;"));
        assert!(
            t3.contains("/* ── T3 Code Low-Fatigue Dark Skin with Semantic Glance Accents ── */")
        );
        assert!(t3.contains(".verdict.d-analyze { color: #dca758; }"));
        assert!(t3.contains(".item-title.rare { color: #e2cb85; }"));
        assert!(t3.contains(".plate-endcap { opacity: 0.85;"));
        assert!(is_t3_theme(&cfg("t3")));
        assert!(is_t3_theme(&cfg("T3-Code")));
        assert!(!is_t3_theme(&cfg("poe2")));

        // Verify software Cairo transition stripper removes `transition:` lines while keeping braces balanced.
        let stripped = strip_css_transitions(&poe2);
        assert!(!stripped.contains("transition:"));
        assert_eq!(stripped.matches('{').count(), stripped.matches('}').count());

        // R12-10: WCAG AA 4.5:1 contrast on poe2 primary equip, comp badges, and unique title
        assert!(
            poe2.contains(
                ".item-title.unique, .item-title.item-base.unique {\n    color: #d47a38;"
            ) || poe2
                .contains(".item-title.unique, .item-title.item-base.unique { color: #d47a38; }")
        );
        assert!(poe2.contains(".equip-btn.primary {\n    background-color: #227a34;"));
        assert!(
            poe2.contains(
                ".equip-btn.primary:hover { background-color: #26873a; color: #ffffff; }"
            )
        );
        assert!(poe2.contains(
            ".comp-badge.comp-instant, .comp-badge.comp-online {\n    background-color: #227a34;"
        ));

        // P05-02: Cairo box-shadow flattener drops blurred layers (`blur > 0`) while keeping crisp 0-blur insets
        let flat = flatten_blurred_box_shadows(&poe2);
        assert_eq!(flat.matches('{').count(), flat.matches('}').count());
        assert!(
            flat.contains("box-shadow: inset 0 0 0 1px rgba(0, 0, 0, 0.92), inset 0 0 0 2px rgba(110, 91, 52, 0.22);"),
            ".card must keep crisp 0-blur inset borders and drop 10px blur"
        );
        assert!(!flat.contains("0 2px 10px rgba(0, 0, 0, 0.55)"));
        assert!(!flat.contains("0 1px 3px rgba(0, 0, 0, 0.7)"));
        for line in flat.lines() {
            if let Some(val) = line
                .trim()
                .strip_prefix("box-shadow:")
                .and_then(|s| s.strip_suffix(';'))
            {
                let vt = val.trim();
                if !vt.eq_ignore_ascii_case("none") {
                    assert!(
                        !box_shadow_layer_has_blur(vt),
                        "flattened CSS still had blurred box-shadow: {line}"
                    );
                }
            }
        }

        // P05-01: base CSS cache key ignores scale & layout fields and tracks theme + opacity
        let mut c1 = cfg("poe2");
        c1.scale = 1.0;
        let mut c2 = cfg("PoE2");
        c2.scale = 1.35;
        assert_eq!(base_css_cache_key(&c1), base_css_cache_key(&c2));
        c2.opacity = 0.80;
        assert_ne!(base_css_cache_key(&c1), base_css_cache_key(&c2));
    }

    #[test]
    fn item_title_omits_letter_spacing_across_all_themes() {
        // R10-1: Wrapped .item-title labels with letter-spacing trigger GTK4 GtkBox measure() warnings.
        for theme in ["t3", "poe2", "noctalia", "obsidian"] {
            let css = build_css(&cfg(theme));
            let mut rest = css.as_str();
            while let Some(open) = rest.find('{') {
                let sel = rest[..open].trim();
                let close = rest[open..].find('}').expect("unclosed block") + open;
                let body = &rest[open + 1..close];
                if sel.split(',').any(|s| s.trim() == ".item-title") {
                    assert!(
                        !body.contains("letter-spacing"),
                        "{theme}: .item-title must not set letter-spacing: {body}"
                    );
                }
                rest = &rest[close + 1..];
            }
        }
    }
}
