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
    assert!(t3.contains("/* ── T3 Code Low-Fatigue Dark Skin with Semantic Glance Accents ── */"));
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
        poe2.contains(".item-title.unique, .item-title.item-base.unique {\n    color: #d47a38;")
            || poe2
                .contains(".item-title.unique, .item-title.item-base.unique { color: #d47a38; }")
    );
    assert!(poe2.contains(".equip-btn.primary {\n    background-color: #227a34;"));
    assert!(
        poe2.contains(".equip-btn.primary:hover { background-color: #26873a; color: #ffffff; }")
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
