use super::maps::{DaemonMapSession, MapPollerStateKey, valuable_drop_ex};
use super::profit_verify::summary_profit_prescan_eligible;
use crate::types::PriceEstimate;

#[test]
fn map_poller_state_key_detects_rate_log_configured_and_league_changes_while_idle() {
    let now = 1_750_000_000;
    let mut ms = DaemonMapSession::default();
    ms.tracker.league = "Standard".to_string();
    ms.tracker.divine_exalt_rate = 100.0;
    ms.log_configured = false;

    let mut key = MapPollerStateKey::from_session(&ms, now);
    assert!(!key.in_map);
    assert!(key.matches(&ms, now));

    // Economy divine/exalt rate refresh while idle in Hideout triggers broadcast.
    ms.tracker.set_divine_exalt_rate(142.5);
    assert!(!key.matches(&ms, now));
    key = MapPollerStateKey::from_session(&ms, now);
    assert!(key.matches(&ms, now));

    // Client.txt appearing / being configured while idle triggers broadcast.
    ms.log_configured = true;
    assert!(!key.matches(&ms, now));
    key = MapPollerStateKey::from_session(&ms, now);
    assert!(key.matches(&ms, now));

    // League switch while idle triggers broadcast.
    ms.tracker.league = "Dawn of the Hunt".to_string();
    assert!(!key.matches(&ms, now));
    key = MapPollerStateKey::from_session(&ms, now);
    assert!(key.matches(&ms, now));
}

#[test]
fn summary_profit_prescan_rejects_uncraftable_and_low_ilvl_items() {
    let craftable_rare = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 78\n--------\n+40 to Maximum Life\n";
    assert!(summary_profit_prescan_eligible(craftable_rare));

    let low_ilvl = "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 64\n--------\n+40 to Maximum Life\n";
    assert!(!summary_profit_prescan_eligible(low_ilvl));

    let unique_item =
        "Item Class: Rings\nRarity: Unique\nHeadhunter\nHeavy Belt\n--------\nItem Level: 82\n";
    assert!(!summary_profit_prescan_eligible(unique_item));

    for lock in ["Corrupted", "Mirrored", "Sanctified", "Unidentified"] {
        let locked = format!(
            "Item Class: Rings\nRarity: Rare\nDoom Band\nRuby Ring\n--------\nItem Level: 82\n--------\n{lock}\n"
        );
        assert!(
            !summary_profit_prescan_eligible(&locked),
            "prescan must reject {lock}"
        );
    }
}

#[test]
fn valuable_drop_ex_rejects_all_offline_sources_and_scales_stacks() {
    let mut est = PriceEstimate {
        ok: true,
        loading: false,
        source: crate::types::PriceSource::OfflineModel,
        fair_ex: 50.0,
        stack_size: Some(1),
        ..Default::default()
    };
    assert_eq!(valuable_drop_ex(&est), None);

    est.source = crate::types::PriceSource::LegacyV3Offline;
    assert_eq!(valuable_drop_ex(&est), None);

    est.source = crate::types::PriceSource::Trade2Comps;
    assert_eq!(valuable_drop_ex(&est), Some(50.0));

    est.fair_ex = 0.5;
    est.stack_size = Some(4);
    assert_eq!(valuable_drop_ex(&est), Some(2.0));

    est.stack_size = Some(1);
    assert_eq!(valuable_drop_ex(&est), None);
}
