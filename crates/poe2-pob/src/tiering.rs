use crate::scoring::INF_SENTINEL;
use poe2_core::text::{contains_ascii_ci, round1};
use poe2_core::types::{
    AxisGrade, CharacterInfo, EncounterBench, ItemMeta, PotentialSummary, SkillDelta, SlotLeverage,
    StatDeltas, UpgradeTierCode, UpgradeTierReport,
};
use std::borrow::Cow;
use std::collections::HashMap;

// Exact Path of Building 2 combat tables from `Data/Misc.lua` (levels 1..=100).
const MONSTER_LIFE_TABLE: [f64; 100] = [
    15.0, 20.0, 24.0, 28.0, 33.0, 38.0, 45.0, 50.0, 58.0, 67.0, 78.0, 89.0, 103.0, 118.0, 134.0,
    158.0, 178.0, 200.0, 224.0, 249.0, 276.0, 305.0, 335.0, 366.0, 400.0, 434.0, 472.0, 510.0,
    551.0, 593.0, 637.0, 683.0, 731.0, 790.0, 853.0, 921.0, 995.0, 1074.0, 1160.0, 1253.0, 1353.0,
    1462.0, 1578.0, 1705.0, 1841.0, 1967.0, 2101.0, 2244.0, 2395.0, 2556.0, 2726.0, 2909.0, 3102.0,
    3307.0, 3525.0, 3756.0, 4002.0, 4264.0, 4540.0, 4834.0, 5147.0, 5478.0, 5829.0, 6203.0, 6555.0,
    7079.0, 7646.0, 8257.0, 8918.0, 11148.0, 11984.0, 12882.0, 13849.0, 14887.0, 18609.0, 20005.0,
    21505.0, 23118.0, 24852.0, 31065.0, 31997.0, 32956.0, 33945.0, 34963.0, 36012.0, 37093.0,
    38206.0, 39352.0, 40532.0, 41748.0, 43001.0, 44291.0, 45619.0, 46988.0, 48398.0, 49850.0,
    51345.0, 52885.0, 54472.0, 56106.0,
];

const MONSTER_DAMAGE_TABLE: [f64; 100] = [
    9.16, 10.26, 11.39, 12.57, 13.78, 15.03, 16.32, 17.65, 19.02, 20.44, 21.90, 23.41, 24.97,
    26.57, 28.23, 29.93, 31.69, 33.50, 35.37, 37.29, 39.27, 41.31, 43.41, 45.57, 47.80, 50.09,
    52.45, 54.88, 57.37, 59.94, 62.59, 65.31, 68.10, 70.98, 73.94, 76.98, 80.11, 83.32, 86.63,
    90.02, 93.51, 97.10, 100.79, 104.57, 108.46, 112.46, 116.57, 120.78, 125.12, 129.56, 134.13,
    138.82, 143.64, 148.58, 153.66, 158.87, 164.21, 169.70, 175.34, 181.12, 187.05, 193.14, 199.38,
    205.79, 212.36, 219.11, 226.03, 233.12, 240.40, 247.86, 255.52, 263.37, 271.42, 279.68, 288.14,
    296.82, 305.72, 314.84, 324.19, 333.78, 343.60, 353.67, 364.00, 374.58, 385.42, 396.53, 407.92,
    419.58, 431.54, 443.79, 456.34, 469.20, 482.38, 495.87, 509.70, 523.86, 538.37, 553.23, 568.46,
    584.05,
];

const MONSTER_ARMOUR_TABLE: [f64; 100] = [
    3.0, 6.0, 8.0, 10.0, 13.0, 16.0, 19.0, 22.0, 26.0, 30.0, 34.0, 39.0, 43.0, 49.0, 54.0, 60.0,
    67.0, 73.0, 81.0, 89.0, 97.0, 106.0, 116.0, 126.0, 137.0, 149.0, 161.0, 174.0, 189.0, 204.0,
    220.0, 237.0, 255.0, 274.0, 295.0, 317.0, 340.0, 364.0, 391.0, 418.0, 448.0, 479.0, 512.0,
    547.0, 585.0, 624.0, 666.0, 711.0, 758.0, 808.0, 861.0, 917.0, 976.0, 1039.0, 1105.0, 1176.0,
    1250.0, 1329.0, 1412.0, 1500.0, 1594.0, 1692.0, 1796.0, 1906.0, 2023.0, 2146.0, 2276.0, 2413.0,
    2558.0, 2712.0, 2874.0, 3044.0, 3225.0, 3416.0, 3617.0, 3829.0, 4053.0, 4290.0, 4540.0, 4803.0,
    5081.0, 5375.0, 5684.0, 6011.0, 6355.0, 6718.0, 7101.0, 7505.0, 7930.0, 8379.0, 8852.0, 9351.0,
    9877.0, 10431.0, 11015.0, 11630.0, 12279.0, 12962.0, 13682.0, 14441.0,
];

const MONSTER_AILMENT_THRESHOLD_TABLE: [f64; 100] = [
    15.0, 20.0, 24.0, 28.0, 34.0, 39.0, 46.0, 52.0, 60.0, 70.0, 81.0, 95.0, 110.0, 126.0, 144.0,
    171.0, 193.0, 218.0, 245.0, 275.0, 306.0, 340.0, 376.0, 413.0, 455.0, 497.0, 543.0, 590.0,
    641.0, 695.0, 752.0, 812.0, 874.0, 950.0, 1033.0, 1123.0, 1220.0, 1326.0, 1442.0, 1568.0,
    1705.0, 1854.0, 2015.0, 2192.0, 2384.0, 2564.0, 2757.0, 2966.0, 3188.0, 3426.0, 3681.0, 3955.0,
    4247.0, 4560.0, 4895.0, 5254.0, 5638.0, 6049.0, 6489.0, 6959.0, 7462.0, 8001.0, 8576.0, 9193.0,
    9649.0, 10228.0, 10841.0, 11492.0, 12181.0, 18272.0, 19369.0, 20531.0, 21763.0, 23068.0,
    34602.0, 36679.0, 38879.0, 41212.0, 43685.0, 65527.0, 68415.0, 71303.0, 74191.0, 77079.0,
    79967.0, 82855.0, 85743.0, 88631.0, 91519.0, 94407.0, 97295.0, 100183.0, 103071.0, 105959.0,
    108847.0, 111735.0, 114623.0, 117511.0, 120399.0, 123287.0,
];

const MONSTER_POISE_THRESHOLD_TABLE: [f64; 100] = [
    30.0, 40.0, 48.0, 57.0, 67.0, 79.0, 93.0, 106.0, 122.0, 142.0, 165.0, 192.0, 220.0, 254.0,
    290.0, 344.0, 390.0, 437.0, 488.0, 542.0, 599.0, 659.0, 724.0, 791.0, 862.0, 937.0, 1015.0,
    1097.0, 1183.0, 1273.0, 1367.0, 1464.0, 1567.0, 1660.0, 1758.0, 1864.0, 1976.0, 2093.0, 2219.0,
    2352.0, 2494.0, 2644.0, 2804.0, 2971.0, 3150.0, 3369.0, 3598.0, 3846.0, 4109.0, 4387.0, 4685.0,
    5002.0, 5338.0, 5697.0, 6078.0, 6485.0, 6915.0, 7377.0, 7866.0, 8386.0, 8940.0, 9528.0,
    10153.0, 10819.0, 26703.0, 28651.0, 30662.0, 32890.0, 35192.0, 53405.0, 57263.0, 61392.0,
    65810.0, 70537.0, 106973.0, 114630.0, 122820.0, 131580.0, 140949.0, 213635.0, 225270.0,
    236905.0, 248540.0, 260175.0, 271810.0, 283445.0, 295080.0, 306715.0, 318350.0, 329985.0,
    341620.0, 353255.0, 364890.0, 376525.0, 388160.0, 399795.0, 411430.0, 423065.0, 434700.0,
    446335.0,
];

const DEFAULT_MEDIAN_LEVERAGE: f64 = 0.35;

/// Constructs a PoE 2 encounter benchmark directly from PoB 2's `Data/Misc.lua` tables.
/// Used both as a fallback when Lua doesn't return `encounter_bench` and in unit tests.
pub fn encounter_bench_for_level(level: i64) -> EncounterBench {
    let char_level = level.clamp(1, 100);
    let map_level = char_level.clamp(1, 82);
    let boss_level = map_level.max((char_level + 2).min(82));
    let pinnacle_level = 82i64;

    let map_idx = (map_level - 1) as usize;
    let boss_idx = (boss_level - 1) as usize;
    let pin_idx = (pinnacle_level - 1) as usize;

    // Matches `lua/pob_bridge.lua` and PoB 2 `Modules/Data.lua` (single-type total hit scale:
    // normal = 1.0x, stdBoss = 4.0x, pinnacle = 8.0x after undoing the 4.40 multi-type split).
    let map_hit_dmg = MONSTER_DAMAGE_TABLE[map_idx] * 1.5 * 1.0;
    let boss_slam_dmg = MONSTER_DAMAGE_TABLE[boss_idx] * 1.5 * 4.0 * 2.5;
    let pinnacle_slam_dmg = MONSTER_DAMAGE_TABLE[pin_idx] * 1.5 * 8.0 * 2.0;

    EncounterBench {
        char_level,
        map_level,
        boss_level,
        pinnacle_level,
        map_mob_hp: MONSTER_LIFE_TABLE[map_idx],
        map_hit_dmg,
        map_mob_armour: MONSTER_ARMOUR_TABLE[map_idx],
        boss_slam_dmg,
        pinnacle_slam_dmg,
        boss_armour: MONSTER_ARMOUR_TABLE[boss_idx],
        boss_poise_thresh: MONSTER_POISE_THRESHOLD_TABLE[boss_idx] * 6.0,
        map_ailment_thresh: MONSTER_AILMENT_THRESHOLD_TABLE[map_idx],
    }
}

fn resolve_bench(bench: Option<&EncounterBench>, char_level: i64) -> EncounterBench {
    if let Some(b) = bench
        && b.map_mob_hp > 0.0
        && b.boss_slam_dmg > 0.0
        && b.map_hit_dmg > 0.0
    {
        return b.clone();
    }
    let lvl = if char_level > 0 { char_level } else { 70 };
    encounter_bench_for_level(lvl)
}

/// Symmetric log-ratio percentage delta: `100 * ln(new / old)`.
/// Guarantees `log_delta_pct(x, 2x) == -log_delta_pct(x, 0.5x)` and guards against `<= 0` / `NaN` / `inf`.
pub fn log_delta_pct(old: f64, new: f64) -> f64 {
    if !old.is_finite() || !new.is_finite() {
        return 0.0;
    }
    if old <= 0.0 && new <= 0.0 {
        return 0.0;
    }
    if old <= 0.0 {
        return 150.0;
    }
    if new <= 0.0 {
        return -150.0;
    }
    let ratio = new / old;
    if !ratio.is_finite() || ratio <= 0.0 {
        return 0.0;
    }
    (100.0 * ratio.ln()).clamp(-150.0, 150.0)
}

/// Smooth concave boss-slam survival utility: `35.0 * tanh(0.85 * (r - 1.0))`.
/// Steepest across the one-shot inflection (`0.6x -> 1.2x`), saturates when already slam-immune (`3.0x+`).
pub fn survival_sigmoid(ratio: f64) -> f64 {
    if !ratio.is_finite() {
        return 0.0;
    }
    35.0 * (0.85 * (ratio.max(0.0) - 1.0)).tanh()
}

fn smooth_step_down(x: f64, edge: f64, width: f64) -> f64 {
    let z = ((x - edge) / width).clamp(-30.0, 30.0);
    1.0 / (1.0 + z.exp())
}

/// Hits-to-kill breakpoint utility: strongly rewards crossing 3→2→1 hit pack kills while
/// smoothly saturating in extreme overkill (`< 0.35` hits) so MoveSpeed / AoE / EHP shine.
fn htk_utility(htk: f64) -> f64 {
    let h = htk.clamp(0.05, 25.0);
    let one_shot = 7.5 * smooth_step_down(h, 1.05, 0.22);
    let two_shot = 4.5 * smooth_step_down(h, 2.05, 0.32);
    let three_shot = 2.5 * smooth_step_down(h, 3.10, 0.45);
    let smooth_tail = -4.0 * (h + 0.35).ln();
    one_shot + two_shot + three_shot + smooth_tail
}

fn cc_margin_utility(threshold: f64, map_hit_dmg: f64) -> f64 {
    if threshold <= 0.0 || !threshold.is_finite() {
        return -6.0;
    }
    let dangerous_hit = (map_hit_dmg * 2.0).max(1.0);
    let ratio = threshold / dangerous_hit;
    6.0 * (0.55 * (ratio - 1.2)).tanh()
}

fn axis_symbol_and_grade(score: f64) -> (&'static str, &'static str) {
    if score >= 16.0 {
        ("▲▲▲", "Major+")
    } else if score >= 7.0 {
        ("▲▲", "Up")
    } else if score >= 2.2 {
        ("▲", "Slight+")
    } else if score > -2.2 {
        ("·", "Flat")
    } else if score > -7.0 {
        ("▼", "Slight-")
    } else if score > -16.0 {
        ("▼▼", "Down")
    } else {
        ("▼▼▼", "Major-")
    }
}

fn format_compact_num(v: f64) -> String {
    if v >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if v >= 1_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.0}", v)
    }
}

fn effective_single_target_log_delta(d: &StatDeltas, skills: &[SkillDelta]) -> f64 {
    let main_log = log_delta_pct(d.old_dps, d.new_dps);
    if skills.iter().filter(|s| s.in_rotation).count() > 1 && d.rotation_old_dps > 0.0 {
        let rot_log = log_delta_pct(d.rotation_old_dps, d.rotation_new_dps);
        if d.old_dps > 0.0 {
            0.5 * main_log + 0.5 * rot_log
        } else {
            rot_log
        }
    } else if d.old_dps <= 0.0 && d.rotation_old_dps > 0.0 {
        log_delta_pct(d.rotation_old_dps, d.rotation_new_dps)
    } else {
        main_log
    }
}

fn effective_hit_damage(avg_hit: f64, dps: f64, speed: f64) -> f64 {
    if avg_hit.is_finite() && avg_hit > 0.0 {
        avg_hit
    } else if dps.is_finite() && dps > 0.0 {
        dps / speed.max(1.0)
    } else {
        0.0
    }
}

fn effective_ehp_log(d: &StatDeltas) -> f64 {
    match (d.old_ehp_inf, d.new_ehp_inf) {
        (false, true) => 45.0,
        (true, false) => -45.0,
        (true, true) => 0.0,
        (false, false) => log_delta_pct(d.old_ehp, d.new_ehp),
    }
}

fn collect_damage_vectors(d: &StatDeltas, is_new: bool) -> ([(&'static str, f64); 5], usize) {
    let (p, f, c, l, ch, ch_inf) = if is_new {
        (
            d.new_phys_max,
            d.new_fire_max,
            d.new_cold_max,
            d.new_light_max,
            d.new_chaos_max,
            d.new_chaos_max_hit_inf,
        )
    } else {
        (
            d.old_phys_max,
            d.old_fire_max,
            d.old_cold_max,
            d.old_light_max,
            d.old_chaos_max,
            d.old_chaos_max_hit_inf,
        )
    };
    let mut vecs = [("", 0.0); 5];
    let mut len = 0usize;
    for (name, val) in [("Phys", p), ("Fire", f), ("Cold", c), ("Light", l)] {
        if val.is_finite() && val > 0.0 && val < INF_SENTINEL {
            vecs[len] = (name, val);
            len += 1;
        }
    }
    if !ch_inf && ch.is_finite() && ch > 0.0 && ch < INF_SENTINEL {
        vecs[len] = ("Chaos", ch);
        len += 1;
    }
    vecs[..len].sort_by(|a, b| a.1.total_cmp(&b.1));
    (vecs, len)
}

fn worst_and_second_max_hit(
    d: &StatDeltas,
    is_new: bool,
) -> (Option<(&'static str, f64)>, f64, f64) {
    let (vecs, len) = collect_damage_vectors(d, is_new);
    if len > 0 {
        let worst = vecs[0];
        let second = if len > 1 { vecs[1].1 } else { worst.1 };
        return (Some(worst), worst.1, second);
    }
    let fallback = if is_new {
        d.new_worst_max_hit
    } else {
        d.old_worst_max_hit
    };
    if fallback.is_finite() && fallback > 0.0 && fallback < INF_SENTINEL {
        (Some(("Max Hit", fallback)), fallback, fallback)
    } else {
        (None, 0.0, 0.0)
    }
}

/// Auto-detects defensive archetype directly from PoB `StatDeltas`.
pub fn detect_archetype(d: &StatDeltas) -> String {
    let life = d.old_life.max(0.0);
    let es = d.old_es.max(0.0);
    let ar = d.old_armour.max(0.0);
    let ev = d.old_evasion.max(0.0);
    let block = d.old_block.max(0.0);
    let deflect = d.old_deflect_chance.max(0.0);
    let evade = d.old_evade_chance.max(0.0);

    if d.old_chaos_max_hit_inf || (es > 0.0 && life <= 10.0) {
        return "Pure ES / CI".to_string();
    }
    if es >= life * 2.0 && es >= 400.0 {
        return "Pure ES".to_string();
    }
    if block >= 20.0 && ar >= ev * 0.8 && ar >= 300.0 {
        return "Armour+Block".to_string();
    }
    if ev > ar * 1.25 && (deflect >= 10.0 || evade >= 35.0) {
        return "Evasion+Deflect".to_string();
    }
    if ar >= ev * 1.5 && ar >= 400.0 && es < life * 0.8 {
        return "Armour".to_string();
    }
    if ev >= ar * 1.5 && ev >= 400.0 && es < life * 0.8 {
        return "Evasion".to_string();
    }
    if es >= life * 0.4 && life >= 100.0 {
        return "Hybrid Life/ES".to_string();
    }
    "Hybrid".to_string()
}

fn res_cap(val: f64) -> f64 {
    if val.is_finite() && val > 0.0 {
        val
    } else {
        75.0
    }
}

struct ResistCheck {
    broken_caps: [(&'static str, f64, f64); 3],
    broken_caps_len: usize,
    cap_penalty: f64,
    fix_bonus: f64,
    chaos_bonus: f64,
}

impl ResistCheck {
    #[inline]
    fn broken_slice(&self) -> &[(&'static str, f64, f64)] {
        &self.broken_caps[..self.broken_caps_len]
    }
}

fn evaluate_resist_cliffs(d: &StatDeltas) -> ResistCheck {
    let mut broken_caps = [("", 0.0, 0.0); 3];
    let mut broken_caps_len = 0usize;
    let mut cap_penalty = 0.0;
    let mut fix_bonus = 0.0;

    let eles = [
        (
            "Fire",
            d.old_fire_res,
            d.new_fire_res,
            res_cap(d.fire_res_max_old),
            res_cap(d.fire_res_max_new),
        ),
        (
            "Cold",
            d.old_cold_res,
            d.new_cold_res,
            res_cap(d.cold_res_max_old),
            res_cap(d.cold_res_max_new),
        ),
        (
            "Light",
            d.old_light_res,
            d.new_light_res,
            res_cap(d.light_res_max_old),
            res_cap(d.light_res_max_new),
        ),
    ];

    for (name, old_r, new_r, old_cap, new_cap) in eles {
        if old_r >= old_cap && new_r < old_r && new_r < new_cap {
            let short = (new_cap - new_r).clamp(0.0, 40.0);
            cap_penalty += 8.0 + 0.35 * short;
            broken_caps[broken_caps_len] = (name, new_r, new_cap);
            broken_caps_len += 1;
        } else if old_r < old_cap && new_r > old_r {
            let gained = (new_r.min(new_cap) - old_r).clamp(0.0, 50.0);
            fix_bonus += 0.18 * gained;
        }
    }

    let chaos_bonus = if !d.old_chaos_max_hit_inf && !d.new_chaos_max_hit_inf {
        let c_cap_old = res_cap(d.chaos_res_max_old);
        let c_cap_new = res_cap(d.chaos_res_max_new);
        let eff_old = d.old_chaos_res.min(c_cap_old);
        let eff_new = d.new_chaos_res.min(c_cap_new);
        ((eff_new - eff_old).clamp(-40.0, 40.0)) * 0.12
    } else {
        0.0
    };

    ResistCheck {
        broken_caps,
        broken_caps_len,
        cap_penalty,
        fix_bonus,
        chaos_bonus,
    }
}

struct ManaLoopDiag {
    warning: bool,
    mapping_pts: f64,
    bossing_pts: f64,
    new_net: f64,
    fixed_loop: bool,
}

fn stat_opt_nonneg(stats: Option<&HashMap<String, f64>>, key: &str) -> Option<f64> {
    stats
        .and_then(|m| m.get(key).copied())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn evaluate_mana_loop(
    d: &StatDeltas,
    old_stats: Option<&HashMap<String, f64>>,
    new_stats: Option<&HashMap<String, f64>>,
) -> ManaLoopDiag {
    if stat_opt_nonneg(old_stats, "EnergyShieldProtectsMana").is_some_and(|v| v > 0.5)
        || stat_opt_nonneg(new_stats, "EnergyShieldProtectsMana").is_some_and(|v| v > 0.5)
    {
        return ManaLoopDiag {
            warning: false,
            mapping_pts: 0.0,
            bossing_pts: 0.0,
            new_net: 0.0,
            fixed_loop: false,
        };
    }
    let old_on_hit = stat_opt_nonneg(old_stats, "ManaOnHitRate").unwrap_or(0.0);
    let new_on_hit = stat_opt_nonneg(new_stats, "ManaOnHitRate").unwrap_or(0.0);
    let old_in = d.old_mana_regen.max(0.0) + d.old_mana_leech.max(0.0) + old_on_hit;
    let new_in = d.new_mana_regen.max(0.0) + d.new_mana_leech.max(0.0) + new_on_hit;
    let old_has_cd = stat_opt_nonneg(old_stats, "Cooldown").is_some_and(|v| v > 0.5);
    let new_has_cd = stat_opt_nonneg(new_stats, "Cooldown").is_some_and(|v| v > 0.5);
    let old_spend = stat_opt_nonneg(old_stats, "ManaPerSecondCost").unwrap_or_else(|| {
        if old_has_cd || new_has_cd {
            0.0
        } else {
            d.old_mana_cost.max(0.0) * d.old_speed.max(0.0)
        }
    });
    let new_spend = stat_opt_nonneg(new_stats, "ManaPerSecondCost").unwrap_or_else(|| {
        if new_has_cd {
            0.0
        } else {
            d.new_mana_cost.max(0.0) * d.new_speed.max(0.0)
        }
    });
    let old_net = old_in - old_spend;
    let new_net = new_in - new_spend;

    // Only flag skills that actually spend mana and have mana tracking present.
    let has_mana_economy = new_spend > 1.0 && (old_in > 0.0 || new_in > 0.0 || d.old_mana > 0.0);
    if !has_mana_economy {
        return ManaLoopDiag {
            warning: false,
            mapping_pts: 0.0,
            bossing_pts: 0.0,
            new_net,
            fixed_loop: false,
        };
    }

    if old_net >= -0.5 && new_net < -1.0 {
        let deficit_ratio = (-new_net / new_spend.max(1.0)).clamp(0.0, 1.5);
        let map_pen = -(4.5 + 8.0 * deficit_ratio);
        let boss_pen = -(3.0 + 4.0 * deficit_ratio);
        return ManaLoopDiag {
            warning: true,
            mapping_pts: map_pen,
            bossing_pts: boss_pen,
            new_net,
            fixed_loop: false,
        };
    }

    if old_net < -0.5 && new_net < old_net - 2.0 && (-new_net / new_spend.max(1.0)) > 0.25 {
        let worsened_ratio = ((old_net - new_net) / new_spend.max(1.0)).clamp(0.0, 1.0);
        return ManaLoopDiag {
            warning: true,
            mapping_pts: -(3.0 + 4.5 * worsened_ratio),
            bossing_pts: -(2.0 + 2.5 * worsened_ratio),
            new_net,
            fixed_loop: false,
        };
    }

    if old_net < -1.0 && new_net >= -0.5 {
        return ManaLoopDiag {
            warning: false,
            mapping_pts: 5.5,
            bossing_pts: 3.5,
            new_net,
            fixed_loop: true,
        };
    }

    ManaLoopDiag {
        warning: false,
        mapping_pts: 0.0,
        bossing_pts: 0.0,
        new_net,
        fixed_loop: false,
    }
}

fn compute_slot_leverage_factor(
    slot: &str,
    slot_leverage_map: &HashMap<String, SlotLeverage>,
) -> (f64, f64) {
    let lev_opt = slot_leverage_map.get(slot).or_else(|| {
        if slot.starts_with("Weapon 1") {
            slot_leverage_map.get("Weapon 1")
        } else if slot.starts_with("Weapon 2") {
            slot_leverage_map.get("Weapon 2")
        } else {
            None
        }
    });

    let median_lev = if slot_leverage_map.len() >= 6 {
        let n = slot_leverage_map.len();
        let med = if n <= 24 {
            let mut stack_vals = [0.0f64; 24];
            for (dst, l) in stack_vals.iter_mut().zip(slot_leverage_map.values()) {
                *dst =
                    (0.6 * l.dps_share + 0.4 * l.max_hit_share.max(l.ehp_share)).clamp(0.18, 1.0);
            }
            let slice = &mut stack_vals[..n];
            slice.sort_by(|a, b| a.total_cmp(b));
            let mid = n / 2;
            if n.is_multiple_of(2) {
                0.5 * (slice[mid - 1] + slice[mid])
            } else {
                slice[mid]
            }
        } else {
            let mut vals: Vec<f64> = slot_leverage_map
                .values()
                .map(|l| {
                    (0.6 * l.dps_share + 0.4 * l.max_hit_share.max(l.ehp_share)).clamp(0.18, 1.0)
                })
                .collect();
            vals.sort_by(|a, b| a.total_cmp(b));
            let mid = vals.len() / 2;
            if vals.len().is_multiple_of(2) {
                0.5 * (vals[mid - 1] + vals[mid])
            } else {
                vals[mid]
            }
        };
        med.clamp(0.22, 0.50)
    } else {
        DEFAULT_MEDIAN_LEVERAGE
    };

    let Some(lev) = lev_opt else {
        return (1.0, round1(median_lev * 100.0));
    };

    let raw_lev =
        (0.6 * lev.dps_share + 0.4 * lev.max_hit_share.max(lev.ehp_share)).clamp(0.18, 1.0);
    let norm_factor = (median_lev / raw_lev).clamp(0.50, 1.25);
    (norm_factor, round1(raw_lev * 100.0))
}

fn preset_axis_weights(preset: &str, baseline_slam_ratio: f64) -> (f64, f64, f64) {
    let p = preset.trim();
    if p.eq_ignore_ascii_case("speed")
        || p.eq_ignore_ascii_case("mapper")
        || p.eq_ignore_ascii_case("rf")
    {
        (0.55, 0.20, 0.25)
    } else if p.eq_ignore_ascii_case("dps")
        || p.eq_ignore_ascii_case("boss")
        || p.eq_ignore_ascii_case("glass")
    {
        (0.20, 0.60, 0.20)
    } else if p.eq_ignore_ascii_case("tank")
        || p.eq_ignore_ascii_case("hc")
        || p.eq_ignore_ascii_case("hardcore")
    {
        (0.15, 0.25, 0.60)
    } else {
        // Adaptive balanced blend: fragile builds (r < 1.1) automatically lean Tank/Boss-survival;
        // genuinely slam-safe builds lean Offense + Mapping.
        if baseline_slam_ratio < 0.85 {
            (0.22, 0.36, 0.42)
        } else if baseline_slam_ratio < 1.10 {
            (0.28, 0.36, 0.36)
        } else if baseline_slam_ratio < 2.00 {
            (0.36, 0.38, 0.26)
        } else {
            (0.42, 0.40, 0.18)
        }
    }
}

/// Maps a finite net score onto the symmetric 8-tier ladder (`U4..=D3`).
pub fn score_to_tier(net_score: f64) -> (UpgradeTierCode, &'static str) {
    if net_score >= 22.0 {
        (UpgradeTierCode::U4, "★ MASSIVE UPGRADE")
    } else if net_score >= 12.0 {
        (UpgradeTierCode::U3, "▲▲ MAJOR UPGRADE")
    } else if net_score >= 5.5 {
        (UpgradeTierCode::U2, "▲ UPGRADE")
    } else if net_score >= 2.0 {
        (UpgradeTierCode::U1, "↗ SLIGHT UPGRADE")
    } else if net_score > -2.0 {
        (UpgradeTierCode::Side, "⇄ SIDEGRADE")
    } else if net_score > -5.5 {
        (UpgradeTierCode::D1, "↘ SLIGHT DOWNGRADE")
    } else if net_score > -12.0 {
        (UpgradeTierCode::D2, "▼ DOWNGRADE")
    } else {
        (UpgradeTierCode::D3, "▼▼ MAJOR DOWNGRADE")
    }
}

fn short_tier_name(code: UpgradeTierCode) -> &'static str {
    match code {
        UpgradeTierCode::U4 => "MASSIVE",
        UpgradeTierCode::U3 => "MAJOR",
        UpgradeTierCode::U2 => "UPGRADE",
        UpgradeTierCode::U1 => "SLIGHT UP",
        UpgradeTierCode::Side => "SIDEGRADE",
        UpgradeTierCode::D1 => "SLIGHT DOWN",
        UpgradeTierCode::D2 => "DOWNGRADE",
        UpgradeTierCode::D3 => "MAJOR DOWN",
        UpgradeTierCode::Blocked | UpgradeTierCode::Unspecified => "UNUSABLE",
    }
}

fn concise_potential_tag(label: &str) -> Cow<'_, str> {
    let has_q20 = contains_ascii_ci(label, "q20") || label.contains("20%");
    let has_rune = contains_ascii_ci(label, "rune");
    if has_q20 && has_rune {
        Cow::Borrowed("Q20+Runes")
    } else if has_q20 {
        Cow::Borrowed("Q20")
    } else if has_rune {
        Cow::Borrowed("Runes")
    } else {
        let trimmed = label.trim();
        if trimmed.is_empty() {
            Cow::Borrowed("Q20+Runes")
        } else {
            Cow::Borrowed(trimmed)
        }
    }
}

/// Computes `potential_tier_label` (e.g. `"→ MAJOR w/ Q20+Runes"`) when a Q20/Rune normalized
/// evaluation promotes the item up at least 1 tier over `base_report`.
pub fn compute_potential_tier_label(
    base_report: &UpgradeTierReport,
    pot_report: &UpgradeTierReport,
    pot_label: &str,
) -> Option<String> {
    // Never promote an item if the Q20/Rune potential version itself is BLOCKED (e.g. Req Lv / attrs)
    // or if the base item is fundamentally skill-incompatible (`✕ UNUSABLE` with severe negative score).
    if pot_report.tier_code == UpgradeTierCode::Blocked {
        return None;
    }
    if base_report.tier_code == UpgradeTierCode::Blocked
        && base_report.label == "✕ UNUSABLE"
        && base_report.net_score <= -40.0
    {
        return None;
    }
    let (base_raw_code, _) = score_to_tier(base_report.net_score);
    let (pot_raw_code, _) = score_to_tier(pot_report.net_score);
    if pot_raw_code.rank() >= UpgradeTierCode::Side.rank()
        && pot_raw_code.rank() > base_raw_code.rank()
    {
        let target = short_tier_name(pot_raw_code);
        let tag = concise_potential_tag(pot_label);
        return Some(format!("→ {target} w/ {tag}"));
    }
    None
}

fn hard_requirement_blocker(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    d: &StatDeltas,
    blockers: &[String],
) -> Option<(bool, String)> {
    // 1. Skill incompatibility always wins -> true incompatible blocker (never locked upgrade).
    if d.old_dps > 0.0 && d.new_dps <= 0.0 {
        return Some((true, "Disables main skill".to_string()));
    }
    if blockers
        .iter()
        .any(|b| b.starts_with('!') && contains_ascii_ci(b, "disables"))
    {
        return Some((true, "Disables main skill".to_string()));
    }

    // 2. Character level requirement
    if item_meta.req_level > character.level && character.level > 0 {
        return Some((false, format!("Req Lv {}", item_meta.req_level)));
    }

    // 3. Item attribute requirements
    for (lbl, req, have) in [
        ("Str", item_meta.req_str, d.new_str as i64),
        ("Dex", item_meta.req_dex, d.new_dex as i64),
        ("Int", item_meta.req_int, d.new_int as i64),
    ] {
        if req > 0 && have < req {
            return Some((false, format!("Req {req} {lbl}")));
        }
    }

    // 4. Any other `!`-prefixed hard blocker emitted by `scoring.rs`
    if let Some(raw) = blockers.iter().find(|b| b.starts_with('!')) {
        let cleaned = raw.trim_start_matches('!').trim();
        return Some((false, cleaned.to_string()));
    }

    None
}

#[allow(clippy::too_many_arguments)]
fn build_tradeoff_note(
    mapping: &AxisGrade,
    bossing: &AxisGrade,
    tankiness: &AxisGrade,
    mana_warning: bool,
    broken_caps: &[(&'static str, f64, f64)],
    move_speed_pct: f64,
    spirit_overflow: bool,
    raw_tier_code: UpgradeTierCode,
) -> Option<String> {
    let is_upgrade = raw_tier_code.is_upgrade();

    // Check strong axis divergence first (e.g. Boss ▲▲ vs Tank ▼▼)
    let axes = [("Map", mapping), ("Boss", bossing), ("Tank", tankiness)];
    let best = axes.iter().max_by(|a, b| a.1.score.total_cmp(&b.1.score));
    let worst = axes.iter().min_by(|a, b| a.1.score.total_cmp(&b.1.score));
    if let (Some((b_name, b_ax)), Some((w_name, w_ax))) = (best, worst)
        && b_ax.score >= 5.0
        && w_ax.score <= -5.0
    {
        return Some(format!(
            "{b_name} {} vs {w_name} {}",
            b_ax.symbol, w_ax.symbol
        ));
    }

    if is_upgrade {
        if spirit_overflow {
            return Some("Upgrade · overflows Spirit".to_string());
        }
        if !broken_caps.is_empty() {
            let mut s = String::from("Upgrade · uncaps ");
            for (i, (n, _, _)) in broken_caps.iter().enumerate() {
                if i > 0 {
                    s.push('/');
                }
                s.push_str(n);
            }
            s.push_str(" res");
            return Some(s);
        }
        if mana_warning {
            return Some("Upgrade · breaks mana sustain".to_string());
        }
        if move_speed_pct <= -5.0 {
            return Some(format!(
                "Upgrade · -{:.0}% Move Speed",
                move_speed_pct.abs()
            ));
        }
    } else if mana_warning {
        return Some("Breaks mana sustain loop".to_string());
    }

    None
}

#[inline]
fn push_note<'a>(notes: &mut [Cow<'a, str>; 2], n: &mut usize, note: Cow<'a, str>) {
    if *n < 2 {
        notes[*n] = note;
        *n += 1;
    }
}

/// Evaluates an item swap across 3 real PoE 2 gameplay axes (Mapping, Bossing, Tankiness),
/// normalized by the build's actual Leave-One-Out slot leverage and PoB 2 encounter tables.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_upgrade_tier(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    slot: &str,
    deltas: &StatDeltas,
    skills: &[SkillDelta],
    blockers: &[String],
    potential: Option<&PotentialSummary>,
    preset: &str,
    bench: Option<&EncounterBench>,
    slot_leverage_map: &HashMap<String, SlotLeverage>,
) -> UpgradeTierReport {
    evaluate_upgrade_tier_with_stats(
        character,
        item_meta,
        slot,
        deltas,
        skills,
        blockers,
        potential,
        preset,
        bench,
        slot_leverage_map,
        None,
        None,
    )
}

struct TierAxisContext<'a> {
    bench: &'a EncounterBench,
    d: &'a StatDeltas,
    dps_log: f64,
    ehp_log: f64,
    mana_diag: &'a ManaLoopDiag,
    res_check: &'a ResistCheck,
    old_worst: f64,
    old_second: f64,
    new_worst: f64,
    new_second: f64,
    new_worst_tagged: Option<(&'static str, f64)>,
    r_old: f64,
    r_new: f64,
    surv_sigmoid_delta: f64,
    map_ehp_weight: f64,
    tank_ehp_weight: f64,
    stun_cc_delta: f64,
    ailment_cc_delta: f64,
}

fn format_mapping_summary(
    ctx: &TierAxisContext<'_>,
    crossed_one_shot: bool,
    aoe_pts: f64,
) -> String {
    let d = ctx.d;
    let mut map_notes: [Cow<'static, str>; 2] = [Cow::Borrowed(""), Cow::Borrowed("")];
    let mut map_n = 0usize;
    if ctx.mana_diag.warning {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Owned(format!("⚠ Mana deficit ({:+.0}/s)", ctx.mana_diag.new_net)),
        );
    } else if ctx.mana_diag.fixed_loop {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Borrowed("✓ Fixes mana sustain"),
        );
    }
    if crossed_one_shot {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Borrowed("✦ 1-shot breakpoint"),
        );
    }
    if d.move_speed_pct.abs() >= 4.0 {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Owned(format!("{:+.0}% MS", d.move_speed_pct)),
        );
    }
    if aoe_pts.abs() >= 1.5 {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Owned(format!("{:+.0}% AoE", d.new_aoe_mod - d.old_aoe_mod)),
        );
    }
    if map_n < 2 && ctx.dps_log.abs() >= 3.0 {
        push_note(
            &mut map_notes,
            &mut map_n,
            Cow::Owned(format!("{:+.1}% Clear DPS", d.dps_pct)),
        );
    }
    if map_n < 2 && ctx.ehp_log.abs() >= 4.0 {
        if d.new_ehp_inf && !d.old_ehp_inf {
            push_note(&mut map_notes, &mut map_n, Cow::Borrowed("EHP → ∞"));
        } else if d.old_ehp_inf && !d.new_ehp_inf {
            push_note(&mut map_notes, &mut map_n, Cow::Borrowed("EHP ∞ → finite"));
        } else {
            push_note(
                &mut map_notes,
                &mut map_n,
                Cow::Owned(format!("{:+.1}% EHP", d.ehp_pct)),
            );
        }
    }
    match map_n {
        0 => "Minimal clear change".to_string(),
        1 => map_notes[0].clone().into_owned(),
        _ => format!("{}, {}", map_notes[0], map_notes[1]),
    }
}

fn score_mapping_axis(ctx: &TierAxisContext<'_>) -> AxisGrade {
    let d = ctx.d;
    let white_hp = ctx.bench.map_mob_hp.max(15.0);
    let magic_hp = white_hp * 2.5;
    let hit_old = effective_hit_damage(d.old_avg_hit, d.old_dps, d.old_speed);
    let hit_new = effective_hit_damage(d.new_avg_hit, d.new_dps, d.new_speed);

    let (htk_delta, crossed_one_shot) = if hit_old > 0.0 && hit_new > 0.0 {
        let hw_old = white_hp / hit_old;
        let hw_new = white_hp / hit_new;
        let hm_old = magic_hp / hit_old;
        let hm_new = magic_hp / hit_new;
        let delta = 0.60 * (htk_utility(hw_new) - htk_utility(hw_old))
            + 0.40 * (htk_utility(hm_new) - htk_utility(hm_old));
        let crossed = hw_old > 1.05 && hw_new <= 1.0;
        (delta, crossed)
    } else {
        (0.0, false)
    };

    // Dampen raw DPS weight in mapping once build is deep in overkill territory so MS/AoE/EHP shine.
    let peak_dps = d.old_dps.max(d.new_dps).max(0.0);
    let overkill_ratio = peak_dps / (white_hp * 4.0);
    let overkill_damp =
        (1.0 / (1.0 + (overkill_ratio / 6.0).max(0.0).powf(0.65))).clamp(0.22, 0.85);
    let map_dps_pts = ctx.dps_log * (0.62 * overkill_damp) + htk_delta;

    // Movement speed (symmetric log-delta on `100 + ms_pct`), AoE, attack/cast speed, action speed.
    let ms_base_old = (100.0 + d.old_ms_pct).max(20.0);
    let ms_base_new = (100.0 + d.new_ms_pct).max(20.0);
    let ms_pts = log_delta_pct(ms_base_old, ms_base_new) * 0.75;
    let aoe_pts = if d.old_aoe_mod > 0.0 && d.new_aoe_mod > 0.0 {
        log_delta_pct(d.old_aoe_mod, d.new_aoe_mod) * 0.22
    } else {
        0.0
    };
    let speed_pts = if d.old_speed > 0.0 && d.new_speed > 0.0 {
        log_delta_pct(d.old_speed, d.new_speed) * 0.12
    } else {
        0.0
    };
    let action_pts = if d.old_action_speed > 0.0 && d.new_action_speed > 0.0 {
        log_delta_pct(d.old_action_speed, d.new_action_speed) * 0.25
    } else {
        0.0
    };
    let rarity_pts = (d.new_rarity_pct - d.old_rarity_pct).clamp(-100.0, 100.0) * 0.02;

    let map_ehp_pts = ctx.ehp_log * ctx.map_ehp_weight;
    let map_cc_pts = 0.65 * (ctx.stun_cc_delta + ctx.ailment_cc_delta);
    let map_score = round1(
        map_dps_pts
            + ms_pts
            + aoe_pts
            + speed_pts
            + action_pts
            + rarity_pts
            + map_ehp_pts
            + map_cc_pts
            + ctx.mana_diag.mapping_pts,
    );

    let map_summary = format_mapping_summary(ctx, crossed_one_shot, aoe_pts);
    let (map_sym, map_grade) = axis_symbol_and_grade(map_score);
    AxisGrade {
        score: map_score,
        grade: map_grade.to_string(),
        symbol: map_sym.to_string(),
        summary: map_summary,
    }
}

fn compute_boss_recovery_pts(d: &StatDeltas) -> f64 {
    let old_pool = d.old_life.max(0.0) + d.old_es.max(0.0);
    let new_pool = d.new_life.max(0.0) + d.new_es.max(0.0);
    if old_pool <= 10.0 || new_pool <= 10.0 {
        return 0.0;
    }
    let old_rec = d.old_life_regen
        + d.old_life_leech.max(0.0)
        + d.old_life_on_hit.max(0.0) * 0.5
        + d.old_es_regen
        + d.old_es_recharge.max(0.0) * 0.45
        + (d.old_life_recoup.max(0.0) / 100.0) * (old_pool * 0.15);
    let new_rec = d.new_life_regen
        + d.new_life_leech.max(0.0)
        + d.new_life_on_hit.max(0.0) * 0.5
        + d.new_es_regen
        + d.new_es_recharge.max(0.0) * 0.45
        + (d.new_life_recoup.max(0.0) / 100.0) * (new_pool * 0.15);
    let rec_util = |rec: f64, pool: f64| {
        let pct = rec / pool;
        if pct >= 0.0 {
            6.0 * (pct / 0.15).tanh()
        } else {
            6.0 * (pct / 0.10).tanh()
        }
    };
    rec_util(new_rec, new_pool) - rec_util(old_rec, old_pool)
}

fn format_bossing_summary(
    ctx: &TierAxisContext<'_>,
    skills: &[SkillDelta],
    poise_pts: f64,
    recovery_pts: f64,
) -> String {
    let d = ctx.d;
    let mut boss_notes: [Cow<'static, str>; 2] = [Cow::Borrowed(""), Cow::Borrowed("")];
    let mut boss_n = 0usize;
    if ctx.surv_sigmoid_delta >= 4.0 && ctx.r_old < 1.0 && ctx.r_new >= 1.0 {
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Owned(format!(
                "Survives slam ({:.2}×→{:.2}×)",
                ctx.r_old, ctx.r_new
            )),
        );
    } else if ctx.surv_sigmoid_delta <= -4.0 && ctx.r_old >= 1.0 && ctx.r_new < 1.0 {
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Owned(format!(
                "One-shot risk ({:.2}×→{:.2}×)",
                ctx.r_old, ctx.r_new
            )),
        );
    } else if ctx.surv_sigmoid_delta.abs() >= 3.0 {
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Owned(format!("Slam {:.2}×→{:.2}×", ctx.r_old, ctx.r_new)),
        );
    }
    if ctx.dps_log.abs() >= 2.5 {
        let pct_show =
            if skills.iter().filter(|s| s.in_rotation).count() > 1 && d.rotation_old_dps > 0.0 {
                d.rotation_dps_pct
            } else {
                d.dps_pct
            };
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Owned(format!("{:+.1}% ST DPS", pct_show)),
        );
    }
    if boss_n < 2 && poise_pts.abs() >= 1.5 {
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Borrowed(if poise_pts > 0.0 {
                "Heavy Stun+"
            } else {
                "Heavy Stun-"
            }),
        );
    }
    if boss_n < 2 && recovery_pts.abs() >= 1.5 {
        push_note(
            &mut boss_notes,
            &mut boss_n,
            Cow::Borrowed(if recovery_pts > 0.0 {
                "Recovery+"
            } else {
                "Recovery-"
            }),
        );
    }
    match boss_n {
        0 => "Minimal boss change".to_string(),
        1 => boss_notes[0].clone().into_owned(),
        _ => format!("{}, {}", boss_notes[0], boss_notes[1]),
    }
}

fn score_bossing_axis(ctx: &TierAxisContext<'_>, skills: &[SkillDelta]) -> AxisGrade {
    let d = ctx.d;
    let boss_dps_pts = ctx.dps_log * 0.95;

    let armour_break_pts = if d.old_armour_break > 0.0 || d.new_armour_break > 0.0 {
        let denom = ctx.bench.boss_armour.max(100.0);
        let old_ab = (d.old_armour_break.max(0.0) / denom).clamp(0.0, 4.0);
        let new_ab = (d.new_armour_break.max(0.0) / denom).clamp(0.0, 4.0);
        4.5 * ((new_ab * 2.0).tanh() - (old_ab * 2.0).tanh())
    } else {
        0.0
    };

    let poise_pts = if d.old_stun_buildup > 0.0 || d.new_stun_buildup > 0.0 {
        // PoB 2's `HeavyStunBuildupAvg` is ALREADY `% of enemyPoiseThreshold per hit`.
        // Bosses have 6× poise threshold, so boss stuns/sec = (buildup_pct / 100) * speed / 6.
        let old_rate = (d.old_stun_buildup.max(0.0) / 100.0) * d.old_speed.max(0.5) / 6.0;
        let new_rate = (d.new_stun_buildup.max(0.0) / 100.0) * d.new_speed.max(0.5) / 6.0;
        let tanh_part = 6.0 * ((new_rate * 4.0).tanh() - (old_rate * 4.0).tanh());
        let log_part = if d.old_stun_buildup > 0.0 && d.new_stun_buildup > 0.0 {
            (log_delta_pct(d.old_stun_buildup, d.new_stun_buildup) * 0.03).clamp(-2.5, 2.5)
        } else {
            0.0
        };
        tanh_part + log_part
    } else {
        0.0
    };

    let recovery_pts = compute_boss_recovery_pts(d);
    let boss_score = round1(
        boss_dps_pts
            + ctx.surv_sigmoid_delta
            + armour_break_pts
            + poise_pts
            + recovery_pts
            + ctx.mana_diag.bossing_pts,
    );
    let boss_summary = format_bossing_summary(ctx, skills, poise_pts, recovery_pts);
    let (boss_sym, boss_grade) = axis_symbol_and_grade(boss_score);
    AxisGrade {
        score: boss_score,
        grade: boss_grade.to_string(),
        symbol: boss_sym.to_string(),
        summary: boss_summary,
    }
}

fn score_tankiness_axis(ctx: &TierAxisContext<'_>) -> (AxisGrade, String, String, bool) {
    let d = ctx.d;
    let archetype = detect_archetype(d);
    let worst_log = if ctx.old_worst > 0.0 && ctx.new_worst > 0.0 {
        log_delta_pct(ctx.old_worst, ctx.new_worst)
    } else {
        0.0
    };
    let second_log = if ctx.old_second > 0.0 && ctx.new_second > 0.0 {
        log_delta_pct(ctx.old_second, ctx.new_second)
    } else {
        0.0
    };
    let spirit_overflow = d.old_spirit_unreserved >= 0.0 && d.new_spirit_unreserved < 0.0;
    let spirit_pen = if spirit_overflow { 12.0 } else { 0.0 };
    let deflect_pts = (d.new_deflect_chance - d.old_deflect_chance).clamp(-40.0, 40.0) * 0.12;
    let ele_armour_pts = if d.old_ele_armour > 50.0 && d.new_ele_armour > 50.0 {
        (log_delta_pct(d.old_ele_armour, d.new_ele_armour) * 0.04).clamp(-3.0, 3.0)
    } else {
        0.0
    };

    let tank_score = round1(
        worst_log * 0.38
            + second_log * 0.18
            + ctx.surv_sigmoid_delta * 0.45
            + ctx.ehp_log * ctx.tank_ehp_weight
            - ctx.res_check.cap_penalty
            + ctx.res_check.fix_bonus
            + ctx.res_check.chaos_bonus
            - spirit_pen
            + 0.75 * (ctx.stun_cc_delta + ctx.ailment_cc_delta)
            + deflect_pts
            + ele_armour_pts,
    );

    let broken_slice = ctx.res_check.broken_slice();
    let weakest_vector = if !broken_slice.is_empty() {
        if broken_slice.len() == 1 {
            let (n, cur, cap) = broken_slice[0];
            format!("{n} Cap Broken ({cur:.0}%/{cap:.0}%)")
        } else {
            let mut s = String::with_capacity(28);
            for (i, (n, _, _)) in broken_slice.iter().enumerate() {
                if i > 0 {
                    s.push('/');
                }
                s.push_str(n);
            }
            s.push_str(" Cap Broken");
            s
        }
    } else if spirit_overflow {
        format!("Spirit Overflow ({:.0})", d.new_spirit_unreserved)
    } else if let Some((vec_name, val)) = ctx.new_worst_tagged {
        if vec_name == "Max Hit" {
            format!("Max Hit ({})", format_compact_num(val))
        } else {
            format!("{vec_name} Max Hit ({})", format_compact_num(val))
        }
    } else {
        "Max Hit".to_string()
    };

    let mut tank_notes: [Cow<'_, str>; 2] = [Cow::Borrowed(""), Cow::Borrowed("")];
    let mut tank_n = 0usize;
    if !broken_slice.is_empty() {
        tank_notes[tank_n] = Cow::Borrowed(weakest_vector.as_str());
        tank_n += 1;
    } else if spirit_overflow {
        tank_notes[tank_n] = Cow::Borrowed("⚠ Spirit overflow");
        tank_n += 1;
    }
    if tank_n < 2 && worst_log.abs() >= 3.0 {
        let w_pct = if ctx.old_worst > 0.0 {
            (ctx.new_worst - ctx.old_worst) / ctx.old_worst * 100.0
        } else {
            0.0
        };
        tank_notes[tank_n] = Cow::Owned(format!("{:+.1}% Max Hit", w_pct));
        tank_n += 1;
    }
    if tank_n < 2 && ctx.ehp_log.abs() >= 3.5 {
        tank_notes[tank_n] = if d.new_ehp_inf && !d.old_ehp_inf {
            Cow::Borrowed("EHP → ∞")
        } else if d.old_ehp_inf && !d.new_ehp_inf {
            Cow::Borrowed("EHP ∞ → finite")
        } else {
            Cow::Owned(format!("{:+.1}% EHP", d.ehp_pct))
        };
        tank_n += 1;
    }
    let tank_summary = match tank_n {
        0 => archetype.clone(),
        1 => tank_notes[0].clone().into_owned(),
        _ => format!("{}, {}", tank_notes[0], tank_notes[1]),
    };
    let (tank_sym, tank_grade) = axis_symbol_and_grade(tank_score);
    let tankiness = AxisGrade {
        score: tank_score,
        grade: tank_grade.to_string(),
        symbol: tank_sym.to_string(),
        summary: tank_summary,
    };
    (tankiness, archetype, weakest_vector, spirit_overflow)
}

fn project_potential_deltas(d: &StatDeltas, pot: &PotentialSummary) -> StatDeltas {
    let mut proj = d.clone();
    if proj.old_dps > 0.0 && pot.dps_pct.is_finite() {
        proj.new_dps = (proj.old_dps * (1.0 + pot.dps_pct / 100.0)).max(0.0);
        proj.dps_delta = proj.new_dps - proj.old_dps;
        proj.dps_pct = pot.dps_pct;
        if proj.rotation_old_dps > 0.0 {
            proj.rotation_new_dps = (proj.rotation_old_dps * (1.0 + pot.dps_pct / 100.0)).max(0.0);
            proj.rotation_dps_pct = pot.dps_pct;
        }
        if proj.old_avg_hit > 0.0 {
            proj.new_avg_hit = (proj.old_avg_hit * (1.0 + pot.dps_pct / 100.0)).max(0.0);
        }
    }
    if proj.old_ehp > 0.0 && !proj.old_ehp_inf && !d.new_ehp_inf && pot.ehp_pct.is_finite() {
        let ehp_mult = (1.0 + pot.ehp_pct / 100.0).max(0.01);
        let old_mult = (1.0 + d.ehp_pct / 100.0).max(0.01);
        let rel_gain = (ehp_mult / old_mult).clamp(0.5, 2.0);
        proj.new_ehp = proj.old_ehp * ehp_mult;
        proj.ehp_pct = pot.ehp_pct;
        let scale_max_hit = |v: f64| {
            if v.is_finite() && v > 0.0 && v < INF_SENTINEL {
                let scaled = v * rel_gain;
                if scaled < INF_SENTINEL { scaled } else { 0.0 }
            } else {
                0.0
            }
        };
        proj.new_phys_max = scale_max_hit(proj.new_phys_max);
        proj.new_fire_max = scale_max_hit(proj.new_fire_max);
        proj.new_cold_max = scale_max_hit(proj.new_cold_max);
        proj.new_light_max = scale_max_hit(proj.new_light_max);
        proj.new_chaos_max = scale_max_hit(proj.new_chaos_max);
        proj.new_worst_max_hit = scale_max_hit(proj.new_worst_max_hit);
    }
    proj
}

fn build_tier_axis_context<'a>(
    bench: &'a EncounterBench,
    d: &'a StatDeltas,
    skills: &[SkillDelta],
    mana_diag: &'a ManaLoopDiag,
    res_check: &'a ResistCheck,
) -> TierAxisContext<'a> {
    let dps_log = effective_single_target_log_delta(d, skills);
    let ehp_log = effective_ehp_log(d);
    let (_, old_worst, old_second) = worst_and_second_max_hit(d, false);
    let (new_worst_tagged, new_worst, new_second) = worst_and_second_max_hit(d, true);

    let slam_dmg = if bench.char_level >= 78 {
        bench.pinnacle_slam_dmg.max(bench.boss_slam_dmg).max(100.0)
    } else {
        bench.boss_slam_dmg.max(100.0)
    };
    let has_max_hit = old_worst > 0.0 && new_worst > 0.0;
    let r_old = if has_max_hit {
        old_worst / slam_dmg
    } else {
        1.25
    };
    let r_new = if has_max_hit {
        new_worst / slam_dmg
    } else {
        1.25
    };
    let surv_sigmoid_delta = if has_max_hit {
        survival_sigmoid(r_new) - survival_sigmoid(r_old)
    } else {
        0.0
    };

    // Paper-EHP trap check: high evasion/block EHP hiding a low worst max hit.
    let paper_ehp = !d.old_ehp_inf && old_worst > 0.0 && (d.old_ehp / old_worst) > 6.0;
    let map_ehp_weight = if paper_ehp { 0.16 } else { 0.26 };
    let tank_ehp_weight = if paper_ehp { 0.10 } else { 0.24 };

    // CC thresholds vs normal/rare map hits (`map_hit_dmg`).
    let stun_cc_delta = if d.old_stun_thresh > 0.0 && d.new_stun_thresh > 0.0 {
        cc_margin_utility(d.new_stun_thresh, bench.map_hit_dmg)
            - cc_margin_utility(d.old_stun_thresh, bench.map_hit_dmg)
    } else {
        0.0
    };
    let ailment_cc_delta = if d.old_ailment_thresh > 0.0 && d.new_ailment_thresh > 0.0 {
        cc_margin_utility(d.new_ailment_thresh, bench.map_hit_dmg)
            - cc_margin_utility(d.old_ailment_thresh, bench.map_hit_dmg)
    } else {
        0.0
    };

    TierAxisContext {
        bench,
        d,
        dps_log,
        ehp_log,
        mana_diag,
        res_check,
        old_worst,
        old_second,
        new_worst,
        new_second,
        new_worst_tagged,
        r_old,
        r_new,
        surv_sigmoid_delta,
        map_ehp_weight,
        tank_ehp_weight,
        stun_cc_delta,
        ailment_cc_delta,
    }
}

/// Same as [`evaluate_upgrade_tier`], additionally consulting raw PoB `old_stats`/`new_stats`
/// when available (e.g. `ManaPerSecondCost` and `ManaOnHitRate` for accurate mana-loop checks).
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_upgrade_tier_with_stats(
    character: &CharacterInfo,
    item_meta: &ItemMeta,
    slot: &str,
    deltas: &StatDeltas,
    skills: &[SkillDelta],
    blockers: &[String],
    potential: Option<&PotentialSummary>,
    preset: &str,
    bench: Option<&EncounterBench>,
    slot_leverage_map: &HashMap<String, SlotLeverage>,
    old_stats: Option<&HashMap<String, f64>>,
    new_stats: Option<&HashMap<String, f64>>,
) -> UpgradeTierReport {
    let bench = resolve_bench(bench, character.level);
    let d = deltas;
    let mana_diag = evaluate_mana_loop(d, old_stats, new_stats);
    let res_check = evaluate_resist_cliffs(d);
    let axis_ctx = build_tier_axis_context(&bench, d, skills, &mana_diag, &res_check);

    let mapping = score_mapping_axis(&axis_ctx);
    let bossing = score_bossing_axis(&axis_ctx, skills);
    let (tankiness, archetype, weakest_vector, spirit_overflow) = score_tankiness_axis(&axis_ctx);

    // Slot leverage normalization + preset blend + symmetric 8-tier ladder
    let (norm_factor, slot_leverage_pct) = compute_slot_leverage_factor(slot, slot_leverage_map);
    let (w_map, w_boss, w_tank) = preset_axis_weights(preset, axis_ctx.r_old);
    let raw_net = w_map * mapping.score + w_boss * bossing.score + w_tank * tankiness.score;
    let mut net_score = round1(raw_net * norm_factor);
    let (raw_tier_code, raw_label) = score_to_tier(net_score);

    let (tier_code, label) = if let Some((incompatible, reason)) =
        hard_requirement_blocker(character, item_meta, d, blockers)
    {
        if incompatible {
            net_score = net_score.min(-50.0);
            (UpgradeTierCode::Blocked, "✕ UNUSABLE".to_string())
        } else if matches!(raw_tier_code, UpgradeTierCode::U4 | UpgradeTierCode::U3) {
            (
                UpgradeTierCode::Blocked,
                format!("🔒 {} · {reason}", short_tier_name(raw_tier_code)),
            )
        } else {
            (UpgradeTierCode::Blocked, "✕ UNUSABLE".to_string())
        }
    } else {
        (raw_tier_code, raw_label.to_string())
    };

    let tradeoff_note = build_tradeoff_note(
        &mapping,
        &bossing,
        &tankiness,
        mana_diag.warning,
        res_check.broken_slice(),
        d.move_speed_pct,
        spirit_overflow,
        if label.starts_with('🔒') {
            raw_tier_code
        } else {
            tier_code
        },
    );

    let mut report = UpgradeTierReport {
        tier_code,
        label,
        potential_tier_label: None,
        net_score,
        mapping,
        bossing,
        tankiness,
        archetype,
        weakest_vector,
        slot_leverage_pct,
        mana_warning: mana_diag.warning,
        tradeoff_note,
    };

    // Pure-Rust projection fallback when `potential` is already populated (e.g., unit tests or
    // re-evaluation without a second full PoB comparison slot). Live `PobEngine::attach_item_potentials`
    // further refines this with the exact PoB-evaluated `pot_slot.tier_report`.
    if let Some(pot) = potential {
        let proj = project_potential_deltas(d, pot);
        let pot_report = evaluate_upgrade_tier_with_stats(
            character,
            item_meta,
            slot,
            &proj,
            skills,
            blockers,
            None,
            preset,
            Some(&bench),
            slot_leverage_map,
            old_stats,
            new_stats,
        );
        report.potential_tier_label =
            compute_potential_tier_label(&report, &pot_report, &pot.label);
    }

    report
}

/// Formats a compact, non-scoring archetype focus pill (e.g. `"Boss / ST · Physical DPS, +Melee Skill Levels"`)
/// for upgrades and locked future upgrades, leaving all v0.5.1 scoring math untouched.
pub fn format_axis_focus_pill(
    tier: &UpgradeTierReport,
    focus: Option<&crate::archetypes::UpgradeAxisFocus>,
) -> Option<String> {
    let focus = focus?;
    let is_upgrade = tier.tier_code.is_upgrade() || tier.label.starts_with('🔒');
    if !is_upgrade {
        return None;
    }
    let short_axis = match focus.primary_axis.as_str() {
        "Boss / Single-Target" => "Boss / ST",
        "Clear / AoE" => "Clear / AoE",
        "Defense / EHP" => "Defense / EHP",
        "Combo-Enabler" => "Combo-Enabler",
        "Balanced" => "Balanced",
        other if !other.trim().is_empty() => other.trim(),
        _ => return None,
    };
    let mut keys = [""; 2];
    let mut kn = 0usize;
    match focus.primary_axis.as_str() {
        "Clear / AoE" => {
            for k in focus.matched_clear_keys.iter().take(2) {
                keys[kn] = k.as_str();
                kn += 1;
            }
        }
        "Boss / Single-Target" => {
            for k in focus.matched_boss_keys.iter().take(2) {
                keys[kn] = k.as_str();
                kn += 1;
            }
        }
        "Balanced" => {
            if let Some(c) = focus.matched_clear_keys.first() {
                keys[kn] = c.as_str();
                kn += 1;
            }
            if let Some(b) = focus.matched_boss_keys.first()
                && (kn == 0 || keys[0] != b.as_str())
            {
                keys[kn] = b.as_str();
                kn += 1;
            }
        }
        _ => {}
    }
    match kn {
        0 => Some(short_axis.to_string()),
        1 => Some(format!("{short_axis} · {}", keys[0])),
        _ => Some(format!("{short_axis} · {}, {}", keys[0], keys[1])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline_deltas(dps: f64, ehp: f64, max_hit: f64) -> StatDeltas {
        StatDeltas {
            old_dps: dps,
            new_dps: dps,
            old_avg_hit: dps / 1.5,
            new_avg_hit: dps / 1.5,
            old_speed: 1.5,
            new_speed: 1.5,
            old_action_speed: 100.0,
            new_action_speed: 100.0,
            old_aoe_mod: 100.0,
            new_aoe_mod: 100.0,
            old_ehp: ehp,
            new_ehp: ehp,
            old_phys_max: max_hit,
            new_phys_max: max_hit,
            old_fire_max: max_hit * 1.4,
            new_fire_max: max_hit * 1.4,
            old_cold_max: max_hit * 1.4,
            new_cold_max: max_hit * 1.4,
            old_light_max: max_hit * 1.4,
            new_light_max: max_hit * 1.4,
            old_chaos_max: max_hit,
            new_chaos_max: max_hit,
            old_worst_max_hit: max_hit,
            new_worst_max_hit: max_hit,
            old_life: 2500.0,
            new_life: 2500.0,
            old_armour: 5000.0,
            new_armour: 5000.0,
            old_fire_res: 75.0,
            new_fire_res: 75.0,
            old_cold_res: 75.0,
            new_cold_res: 75.0,
            old_light_res: 75.0,
            new_light_res: 75.0,
            old_chaos_res: 35.0,
            new_chaos_res: 35.0,
            fire_res_max_old: 75.0,
            cold_res_max_old: 75.0,
            light_res_max_old: 75.0,
            chaos_res_max_old: 75.0,
            fire_res_max_new: 75.0,
            cold_res_max_new: 75.0,
            light_res_max_new: 75.0,
            chaos_res_max_new: 75.0,
            old_stun_thresh: 2500.0,
            new_stun_thresh: 2500.0,
            old_ailment_thresh: 1250.0,
            new_ailment_thresh: 1250.0,
            old_mana: 600.0,
            new_mana: 600.0,
            old_mana_cost: 20.0,
            new_mana_cost: 20.0,
            old_mana_regen: 45.0,
            new_mana_regen: 45.0,
            ..Default::default()
        }
    }

    #[test]
    fn symmetric_log_ratio_property() {
        let up = log_delta_pct(1000.0, 2000.0);
        let down = log_delta_pct(1000.0, 500.0);
        assert!(
            (up + down).abs() < 1e-9,
            "expected exact symmetry: {up} vs {down}"
        );
        assert!((up - 69.314718).abs() < 1e-4);

        // Safe against <= 0, NaN, inf
        assert_eq!(log_delta_pct(0.0, 0.0), 0.0);
        assert_eq!(log_delta_pct(0.0, 500.0), 150.0);
        assert_eq!(log_delta_pct(500.0, 0.0), -150.0);
        assert_eq!(log_delta_pct(f64::NAN, 100.0), 0.0);
        assert_eq!(log_delta_pct(100.0, f64::INFINITY), 0.0);
    }

    #[test]
    fn boss_slam_sigmoid_nonlinearity_rewards_surviving_oneshot_far_more_than_overtank() {
        let bench = encounter_bench_for_level(82);
        let slam = bench.pinnacle_slam_dmg; // level >= 78 uses pinnacle_slam_dmg
        let ch = CharacterInfo {
            level: 82,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // Case A: Crossing 0.7x -> 1.2x boss slam (one-shot -> survivable!)
        let mut fragile = baseline_deltas(50_000.0, 18_000.0, slam * 0.70);
        fragile.new_phys_max = slam * 1.20;
        fragile.new_chaos_max = slam * 1.20;
        fragile.new_worst_max_hit = slam * 1.20;
        fragile.new_ehp = 22_000.0;
        fragile.ehp_pct = 22.2;

        // Case B: Already immortal 3.0x -> 3.5x boss slam (same +0.5x slam gain!)
        let mut overtank = baseline_deltas(50_000.0, 60_000.0, slam * 3.00);
        overtank.new_phys_max = slam * 3.50;
        overtank.new_chaos_max = slam * 3.50;
        overtank.new_worst_max_hit = slam * 3.50;
        overtank.new_ehp = 70_000.0;
        overtank.ehp_pct = 16.7;

        let rep_fragile = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Body Armour",
            &fragile,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );
        let rep_overtank = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Body Armour",
            &overtank,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );

        assert!(
            rep_fragile.bossing.score > rep_overtank.bossing.score * 5.0,
            "expected huge bossing survival jump for 0.7x->1.2x ({}) vs 3.0x->3.5x ({})",
            rep_fragile.bossing.score,
            rep_overtank.bossing.score
        );
        assert!(
            rep_fragile.net_score > rep_overtank.net_score + 10.0,
            "expected fragile slam-saver ({}) to beat overtank ({}) by a wide margin",
            rep_fragile.net_score,
            rep_overtank.net_score
        );
    }

    #[test]
    fn real_slot_leverage_normalizes_warbringer_shield_vs_caster_ring() {
        let bench = encounter_bench_for_level(75);
        let ch = CharacterInfo {
            level: 75,
            ..Default::default()
        };
        let meta = ItemMeta::default();

        // Identical +12% DPS upgrade tested on two very different build slot leverages.
        let mut d = baseline_deltas(30_000.0, 25_000.0, bench.boss_slam_dmg * 1.4);
        d.new_dps = 33_600.0;
        d.dps_pct = 12.0;
        d.new_avg_hit = d.new_dps / 1.5;

        let mut warbringer_lev = HashMap::new();
        warbringer_lev.insert(
            "Weapon 2".to_string(),
            SlotLeverage {
                dps_share: 0.55,
                ehp_share: 0.45,
                max_hit_share: 0.42,
                sustain_share: 0.20,
            },
        );
        let mut caster_lev = HashMap::new();
        caster_lev.insert(
            "Ring 1".to_string(),
            SlotLeverage {
                dps_share: 0.08,
                ehp_share: 0.09,
                max_hit_share: 0.08,
                sustain_share: 0.12,
            },
        );

        let shield_rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 2",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &warbringer_lev,
        );
        let ring_rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Ring 1",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &caster_lev,
        );

        assert!(
            shield_rep.slot_leverage_pct > 45.0,
            "Warbringer Shield should reflect high measured leverage, got {}",
            shield_rep.slot_leverage_pct
        );
        assert!(
            ring_rep.slot_leverage_pct <= 20.0,
            "Caster Ring should reflect low measured leverage, got {}",
            ring_rep.slot_leverage_pct
        );
        assert!(
            ring_rep.net_score > shield_rep.net_score * 1.5,
            "+12% build DPS from an 8%-share ring ({}) should score significantly higher than from a 55%-share carry shield ({})",
            ring_rep.net_score,
            shield_rep.net_score
        );
    }

    #[test]
    fn smart_blocker_override_distinguishes_major_future_weapon_vs_unusable_brick() {
        let bench = encounter_bench_for_level(22);
        let ch = CharacterInfo {
            level: 22,
            ..Default::default()
        };
        let meta = ItemMeta {
            req_level: 26,
            ..Default::default()
        };
        let lev = HashMap::new();

        // Future +30% DPS weapon (req Lv 26 while Lv 22) -> locked MAJOR upgrade!
        let mut future_wep = baseline_deltas(500.0, 1200.0, bench.boss_slam_dmg * 1.3);
        future_wep.new_dps = 650.0;
        future_wep.dps_pct = 30.0;
        future_wep.new_avg_hit = 650.0 / 1.5;

        let rep_future = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &future_wep,
            &[],
            &["!Needs Lv 26 (you are Lv 22)".to_string()],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );
        assert_eq!(rep_future.tier_code, UpgradeTierCode::Blocked);
        assert_eq!(
            rep_future.label, "🔒 MAJOR · Req Lv 26",
            "expected smart locked upgrade label, got {} (net={})",
            rep_future.label, rep_future.net_score
        );

        // -20% DPS brick (also req Lv 26) -> plain ✕ UNUSABLE!
        let mut brick = baseline_deltas(500.0, 1200.0, bench.boss_slam_dmg * 1.3);
        brick.new_dps = 400.0;
        brick.dps_pct = -20.0;
        brick.new_avg_hit = 400.0 / 1.5;

        let rep_brick = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &brick,
            &[],
            &["!Needs Lv 26 (you are Lv 22)".to_string()],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );
        assert_eq!(rep_brick.tier_code, UpgradeTierCode::Blocked);
        assert_eq!(rep_brick.label, "✕ UNUSABLE");
    }

    #[test]
    fn mana_loop_break_is_flagged_and_penalized() {
        let bench = encounter_bench_for_level(70);
        let ch = CharacterInfo {
            level: 70,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // Sustainable before: regen 45/s >= cost 20 * 2.0/s = 40/s (net +5/s).
        // Broken after: +4 gem levels raises cost to 38 * 2.0/s = 76/s (net -31/s!).
        let mut broken = baseline_deltas(25_000.0, 20_000.0, bench.boss_slam_dmg * 1.3);
        broken.old_speed = 2.0;
        broken.new_speed = 2.0;
        broken.old_mana_cost = 20.0;
        broken.new_mana_cost = 38.0;
        broken.old_mana_regen = 45.0;
        broken.new_mana_regen = 45.0;

        let mut clean = broken.clone();
        clean.new_mana_cost = 20.0;

        let rep_broken = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Amulet",
            &broken,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );
        let rep_clean = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Amulet",
            &clean,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );

        assert!(
            rep_broken.mana_warning,
            "expected mana_warning=true on loop break"
        );
        assert!(!rep_clean.mana_warning);
        assert!(
            rep_broken.mapping.score < rep_clean.mapping.score - 5.0,
            "expected clear mapping penalty on broken mana loop: {} vs {}",
            rep_broken.mapping.score,
            rep_clean.mapping.score
        );
    }

    #[test]
    fn mapping_vs_bossing_vs_tank_presets_differentiate_mixed_item() {
        let bench = encounter_bench_for_level(78);
        let ch = CharacterInfo {
            level: 78,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // Classic mixed boots/gloves: +22% MoveSpeed & +15% AoE, +10% DPS, but -18% Max Hit & -15% EHP!
        let mut mixed = baseline_deltas(120_000.0, 30_000.0, bench.pinnacle_slam_dmg * 1.25);
        mixed.new_ms_pct = 22.0;
        mixed.move_speed_pct = 22.0;
        mixed.new_aoe_mod = 115.0;
        mixed.new_dps = 132_000.0;
        mixed.dps_pct = 10.0;
        mixed.new_avg_hit = mixed.new_dps / 1.5;
        mixed.new_phys_max = mixed.old_phys_max * 0.82;
        mixed.new_chaos_max = mixed.old_chaos_max * 0.82;
        mixed.new_worst_max_hit = mixed.old_worst_max_hit * 0.82;
        mixed.new_ehp = 25_500.0;
        mixed.ehp_pct = -15.0;

        let rep_map = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Boots",
            &mixed,
            &[],
            &[],
            None,
            "mapper",
            Some(&bench),
            &lev,
        );
        let rep_boss = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Boots",
            &mixed,
            &[],
            &[],
            None,
            "boss",
            Some(&bench),
            &lev,
        );
        let rep_tank = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Boots",
            &mixed,
            &[],
            &[],
            None,
            "tank",
            Some(&bench),
            &lev,
        );

        assert!(
            rep_map.mapping.score > 8.0,
            "mapping axis should strongly like +22% MS / +15% AoE: {}",
            rep_map.mapping.score
        );
        assert!(
            rep_tank.tankiness.score < -8.0,
            "tank axis should strongly penalize -18% Max Hit / -15% EHP: {}",
            rep_tank.tankiness.score
        );
        assert!(
            rep_map.net_score > rep_boss.net_score && rep_boss.net_score > rep_tank.net_score,
            "expected mapper ({}) > boss ({}) > tank ({}) on MS+DPS vs MaxHit tradeoff",
            rep_map.net_score,
            rep_boss.net_score,
            rep_tank.net_score
        );
        assert!(rep_map.net_score > 0.0 && rep_tank.net_score < 0.0);
        assert!(
            rep_map.tradeoff_note.is_some(),
            "mixed item with strong axis divergence should emit a tradeoff_note"
        );
    }

    #[test]
    fn potential_promotion_populates_potential_tier_label() {
        let bench = encounter_bench_for_level(70);
        let ch = CharacterInfo {
            level: 70,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // Uncrafted weapon is a modest +10% DPS upgrade (U1/U2), Q20 + Iron Runes pushes it to +32% DPS (U3 MAJOR)!
        let mut d = baseline_deltas(20_000.0, 18_000.0, bench.boss_slam_dmg * 1.4);
        d.new_dps = 22_000.0;
        d.dps_pct = 10.0;
        d.new_avg_hit = 22_000.0 / 1.5;

        let pot = PotentialSummary {
            label: "Q20 + 2× Iron Rune".to_string(),
            dps_pct: 32.0,
            ehp_pct: 0.0,
            armour_new: 0.0,
            phys_dps_new: 450.0,
        };

        let rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &d,
            &[],
            &[],
            Some(&pot),
            "balanced",
            Some(&bench),
            &lev,
        );
        assert_eq!(
            rep.potential_tier_label.as_deref(),
            Some("→ MAJOR w/ Q20+Runes")
        );
    }

    #[test]
    fn htk_one_shot_breakpoint_outweighs_deep_overkill() {
        let bench = encounter_bench_for_level(75);
        let ch = CharacterInfo {
            level: 75,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();
        let mob_hp = bench.map_mob_hp;

        // Crossing 2.3 hits -> 1.0 hit (exact 1-shot breakpoint!)
        let mut cross = baseline_deltas(mob_hp / 2.3 * 1.5, 20_000.0, bench.boss_slam_dmg * 1.4);
        cross.old_avg_hit = mob_hp / 2.3;
        cross.new_avg_hit = mob_hp / 1.0;
        cross.new_dps = cross.new_avg_hit * 1.5;
        cross.dps_pct = (cross.new_dps - cross.old_dps) / cross.old_dps * 100.0;

        // Same relative ratio? Test extreme overkill 0.15 hits -> 0.12 hits (+25% hit, deep overkill)
        let mut overkill =
            baseline_deltas(mob_hp / 0.15 * 1.5, 20_000.0, bench.boss_slam_dmg * 1.4);
        overkill.old_avg_hit = mob_hp / 0.15;
        overkill.new_avg_hit = mob_hp / 0.12;
        overkill.new_dps = overkill.new_avg_hit * 1.5;
        overkill.dps_pct = 25.0;

        let rep_cross = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &cross,
            &[],
            &[],
            None,
            "mapper",
            Some(&bench),
            &lev,
        );
        let rep_over = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &overkill,
            &[],
            &[],
            None,
            "mapper",
            Some(&bench),
            &lev,
        );

        assert!(
            rep_cross.mapping.summary.contains("1-shot"),
            "expected 1-shot breakpoint callout, got: {}",
            rep_cross.mapping.summary
        );
        assert!(
            rep_cross.mapping.score > rep_over.mapping.score * 2.5,
            "crossing 2.3->1.0 HTK ({}) should crush 0.15->0.12 overkill ({})",
            rep_cross.mapping.score,
            rep_over.mapping.score
        );
    }

    #[test]
    fn ci_archetype_ignores_chaos_max_hit_and_flags_resist_cap_and_spirit_cliffs() {
        let bench = encounter_bench_for_level(82);
        let ch = CharacterInfo {
            level: 82,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        let mut d = baseline_deltas(80_000.0, 45_000.0, 9_500.0);
        d.old_life = 1.0;
        d.new_life = 1.0;
        d.old_es = 6_500.0;
        d.new_es = 6_500.0;
        d.old_chaos_max = 0.0;
        d.new_chaos_max = 0.0;
        d.old_chaos_max_hit_inf = true;
        d.new_chaos_max_hit_inf = true;
        d.old_phys_max = 7_200.0;
        d.new_phys_max = 7_200.0;
        d.old_fire_max = 26_000.0;
        d.new_fire_max = 17_000.0;
        d.new_fire_res = 62.0; // Breaks 75% Fire cap!
        d.old_spirit_unreserved = 10.0;
        d.new_spirit_unreserved = -20.0; // Overflows Spirit!

        let rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Body Armour",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
        );
        assert_eq!(rep.archetype, "Pure ES / CI");
        assert!(
            rep.weakest_vector.contains("Fire Cap Broken"),
            "expected broken Fire cap in weakest_vector, got: {}",
            rep.weakest_vector
        );
        assert!(
            rep.tankiness.score < -15.0,
            "expected heavy tankiness penalty for cap break + spirit overflow, got {}",
            rep.tankiness.score
        );
    }

    #[test]
    fn heavy_stun_buildup_unit_scale_and_sign_in_boss_notes() {
        let bench = encounter_bench_for_level(82);
        let ch = CharacterInfo {
            level: 82,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // HeavyStunBuildupAvg is % of enemyPoiseThreshold per hit (e.g. 25% -> 65% per hit)
        let mut up = baseline_deltas(50_000.0, 25_000.0, bench.pinnacle_slam_dmg * 1.4);
        up.old_speed = 2.0;
        up.new_speed = 2.0;
        up.old_stun_buildup = 25.0;
        up.new_stun_buildup = 65.0;

        let mut down = up.clone();
        down.old_stun_buildup = 65.0;
        down.new_stun_buildup = 25.0;

        let rep_up = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &up,
            &[],
            &[],
            None,
            "boss",
            Some(&bench),
            &lev,
        );
        let rep_down = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &down,
            &[],
            &[],
            None,
            "boss",
            Some(&bench),
            &lev,
        );

        assert!(
            rep_up.bossing.score > 3.5,
            "25%->65% HeavyStun buildup should materially boost bossing score, got {}",
            rep_up.bossing.score
        );
        assert!(
            rep_down.bossing.score < -3.5,
            "65%->25% HeavyStun loss should materially penalize bossing score, got {}",
            rep_down.bossing.score
        );
        assert!(
            rep_up.bossing.summary.contains("Heavy Stun+"),
            "expected Heavy Stun+, got: {}",
            rep_up.bossing.summary
        );
        assert!(
            rep_down.bossing.summary.contains("Heavy Stun-"),
            "expected Heavy Stun-, got: {}",
            rep_down.bossing.summary
        );
    }

    #[test]
    fn mana_per_second_cost_and_on_hit_rate_and_blocked_potential_and_inf_ehp() {
        let bench = encounter_bench_for_level(75);
        let ch = CharacterInfo {
            level: 75,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // ManaCost * Speed would say 50 * 2 = 100/s (broken vs 45 regen),
        // but ManaPerSecondCost = 30/s (e.g. reload/cooldown) + ManaOnHitRate = 20/s -> sustainable!
        let mut d = baseline_deltas(40_000.0, 25_000.0, bench.boss_slam_dmg * 1.4);
        d.old_speed = 2.0;
        d.new_speed = 2.0;
        d.old_mana_cost = 20.0;
        d.new_mana_cost = 50.0;
        d.old_mana_regen = 45.0;
        d.new_mana_regen = 45.0;

        let mut old_raw = HashMap::new();
        old_raw.insert("ManaPerSecondCost".into(), 25.0);
        let mut new_raw = HashMap::new();
        new_raw.insert("ManaPerSecondCost".into(), 30.0);
        new_raw.insert("ManaOnHitRate".into(), 20.0);

        let rep_sustained = evaluate_upgrade_tier_with_stats(
            &ch,
            &meta,
            "Amulet",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
            Some(&old_raw),
            Some(&new_raw),
        );
        assert!(
            !rep_sustained.mana_warning,
            "ManaPerSecondCost=30/s with 45 regen + 20 on-hit must not trigger mana_warning"
        );

        // Potential promotion rejected when pot_report is BLOCKED
        let base_rep = UpgradeTierReport {
            tier_code: UpgradeTierCode::U1,
            label: "↗ SLIGHT UPGRADE".into(),
            net_score: 3.0,
            ..Default::default()
        };
        let blocked_pot = UpgradeTierReport {
            tier_code: UpgradeTierCode::Blocked,
            label: "🔒 MAJOR · Req Lv 50".into(),
            net_score: 18.0,
            ..Default::default()
        };
        assert!(
            compute_potential_tier_label(&base_rep, &blocked_pot, "Q20 + 2× Iron Rune").is_none()
        );

        // ∞ -> finite EHP formats cleanly as "EHP ∞ → finite" (not "-50.0% EHP")
        let mut drop_inf = baseline_deltas(40_000.0, 25_000.0, bench.boss_slam_dmg * 1.4);
        drop_inf.old_ehp_inf = true;
        drop_inf.new_ehp_inf = false;
        drop_inf.old_ehp = 0.0;
        drop_inf.new_ehp = 25_000.0;
        drop_inf.ehp_pct = -50.0;
        let rep_inf = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Body Armour",
            &drop_inf,
            &[],
            &[],
            None,
            "tank",
            Some(&bench),
            &lev,
        );
        assert!(
            rep_inf.tankiness.summary.contains("EHP ∞ → finite"),
            "expected clean EHP ∞ → finite summary, got: {}",
            rep_inf.tankiness.summary
        );

        // -100% rotation DPS collapse is detected (rotation_new_dps == 0.0)
        let mut rot_drop = baseline_deltas(40_000.0, 25_000.0, bench.boss_slam_dmg * 1.4);
        rot_drop.rotation_old_dps = 60_000.0;
        rot_drop.rotation_new_dps = 0.0;
        rot_drop.rotation_dps_pct = -100.0;
        let dummy_skills = vec![
            SkillDelta {
                in_rotation: true,
                ..Default::default()
            },
            SkillDelta {
                in_rotation: true,
                ..Default::default()
            },
        ];
        let rep_rot = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &rot_drop,
            &dummy_skills,
            &[],
            None,
            "boss",
            Some(&bench),
            &lev,
        );
        assert!(
            rep_rot.bossing.score < -40.0,
            "total rotation collapse should heavily penalize bossing, got {}",
            rep_rot.bossing.score
        );
    }

    #[test]
    fn average_damage_only_build_collapse_triggers_blocked_tier() {
        let bench = encounter_bench_for_level(75);
        let ch = CharacterInfo {
            level: 75,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        let mut old = HashMap::new();
        old.insert("AverageDamage".into(), 45_000.0);
        old.insert("TotalEHP".into(), 22_000.0);
        old.insert("PhysicalMaximumHitTaken".into(), bench.boss_slam_dmg * 1.4);
        old.insert("FireMaximumHitTaken".into(), bench.boss_slam_dmg * 1.6);
        old.insert("ColdMaximumHitTaken".into(), bench.boss_slam_dmg * 1.6);
        old.insert("LightningMaximumHitTaken".into(), bench.boss_slam_dmg * 1.6);
        old.insert("ChaosMaximumHitTaken".into(), bench.boss_slam_dmg * 1.4);

        let mut disabled = old.clone();
        disabled.insert("AverageDamage".into(), 0.0);

        let eval = crate::scoring::evaluate_slot(
            &ch,
            &meta,
            &poe2_core::config::ScoringWeights::default(),
            None,
            Vec::new(),
            "Weapon 1".into(),
            "Old Mace".into(),
            None,
            &old,
            disabled,
            vec![SkillDelta {
                name: "Hammer of the Gods".into(),
                is_main: true,
                base_dps: 45_000.0,
                new_dps: 0.0,
                ..Default::default()
            }],
        );
        let rep = evaluate_upgrade_tier_with_stats(
            &ch,
            &meta,
            &eval.slot,
            &eval.deltas,
            &eval.skills,
            &eval.blockers,
            None,
            "balanced",
            Some(&bench),
            &lev,
            Some(&old),
            Some(&eval.new_stats),
        );
        assert_eq!(rep.tier_code, UpgradeTierCode::Blocked);
        assert_eq!(rep.label, "✕ UNUSABLE");
        assert!(rep.net_score <= -50.0);
    }

    #[test]
    fn compute_potential_tier_label_never_emits_downgrade_promotions() {
        // D3 (-18.0) -> D2 (-8.0): still a downgrade -> MUST return None!
        let d3 = UpgradeTierReport {
            tier_code: UpgradeTierCode::D3,
            label: "▼▼ MAJOR DOWNGRADE".into(),
            net_score: -18.0,
            ..Default::default()
        };
        let d2 = UpgradeTierReport {
            tier_code: UpgradeTierCode::D2,
            label: "▼ DOWNGRADE".into(),
            net_score: -8.0,
            ..Default::default()
        };
        let d1 = UpgradeTierReport {
            tier_code: UpgradeTierCode::D1,
            label: "↘ SLIGHT DOWNGRADE".into(),
            net_score: -3.5,
            ..Default::default()
        };
        let side = UpgradeTierReport {
            tier_code: UpgradeTierCode::Side,
            label: "⇄ SIDEGRADE".into(),
            net_score: 0.0,
            ..Default::default()
        };
        let u2 = UpgradeTierReport {
            tier_code: UpgradeTierCode::U2,
            label: "▲ UPGRADE".into(),
            net_score: 8.0,
            ..Default::default()
        };

        assert!(compute_potential_tier_label(&d3, &d2, "Q20 + 2× Iron Rune").is_none());
        assert!(compute_potential_tier_label(&d3, &d1, "Q20 + 2× Iron Rune").is_none());
        assert!(compute_potential_tier_label(&d2, &d1, "Q20 + 2× Iron Rune").is_none());
        assert_eq!(
            compute_potential_tier_label(&d2, &side, "Q20 + 2× Iron Rune").as_deref(),
            Some("→ SIDEGRADE w/ Q20+Runes")
        );
        assert_eq!(
            compute_potential_tier_label(&d1, &u2, "Q20 + 2× Iron Rune").as_deref(),
            Some("→ UPGRADE w/ Q20+Runes")
        );
        assert!(compute_potential_tier_label(&side, &side, "Q20").is_none());
    }

    #[test]
    fn axis_focus_pill_formats_upgrades_and_skips_downgrades() {
        let boss_focus = crate::archetypes::UpgradeAxisFocus {
            primary_axis: "Boss / Single-Target".into(),
            matched_clear_keys: vec!["Area of Effect".into()],
            matched_boss_keys: vec![
                "Physical DPS".into(),
                "+Melee Skill Levels".into(),
                "Attack Speed".into(),
            ],
            summary: "Scales Single-Target Boss DPS".into(),
        };
        let u3 = UpgradeTierReport {
            tier_code: UpgradeTierCode::U3,
            label: "▲▲ MAJOR UPGRADE".into(),
            ..Default::default()
        };
        assert_eq!(
            format_axis_focus_pill(&u3, Some(&boss_focus)).as_deref(),
            Some("Boss / ST · Physical DPS, +Melee Skill Levels")
        );

        let locked = UpgradeTierReport {
            tier_code: UpgradeTierCode::Blocked,
            label: "🔒 MAJOR · Req Lv 78".into(),
            ..Default::default()
        };
        assert_eq!(
            format_axis_focus_pill(&locked, Some(&boss_focus)).as_deref(),
            Some("Boss / ST · Physical DPS, +Melee Skill Levels")
        );

        let d2 = UpgradeTierReport {
            tier_code: UpgradeTierCode::D2,
            label: "▼ DOWNGRADE".into(),
            ..Default::default()
        };
        let unusable = UpgradeTierReport {
            tier_code: UpgradeTierCode::Blocked,
            label: "✕ UNUSABLE".into(),
            ..Default::default()
        };
        assert!(format_axis_focus_pill(&d2, Some(&boss_focus)).is_none());
        assert!(format_axis_focus_pill(&unusable, Some(&boss_focus)).is_none());
        assert!(format_axis_focus_pill(&u3, None).is_none());
    }

    #[test]
    fn mana_loop_skips_es_protects_mana_and_cooldown_skills_and_tradeoff_uses_compact_labels() {
        let bench = encounter_bench_for_level(78);
        let ch = CharacterInfo {
            level: 78,
            ..Default::default()
        };
        let meta = ItemMeta::default();
        let lev = HashMap::new();

        // Speed upgrade that would look like a broken mana loop under naive ManaCost * Speed
        let mut d = baseline_deltas(50_000.0, 25_000.0, bench.pinnacle_slam_dmg * 1.4);
        d.old_speed = 1.5;
        d.new_speed = 3.0;
        d.old_mana_cost = 25.0;
        d.new_mana_cost = 25.0;
        d.old_mana_regen = 40.0;
        d.new_mana_regen = 40.0;

        // 1. EnergyShieldProtectsMana returns neutral (no false mana_warning)
        let mut eb_stats = HashMap::new();
        eb_stats.insert("EnergyShieldProtectsMana".into(), 1.0);
        let rep_eb = evaluate_upgrade_tier_with_stats(
            &ch,
            &meta,
            "Wand",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
            Some(&eb_stats),
            Some(&eb_stats),
        );
        assert!(
            !rep_eb.mana_warning,
            "EnergyShieldProtectsMana must not trigger mana_warning"
        );

        // 2. Cooldown skill without ManaPerSecondCost returns neutral (no false mana_warning)
        let mut cd_stats = HashMap::new();
        cd_stats.insert("Cooldown".into(), 6.0);
        let rep_cd = evaluate_upgrade_tier_with_stats(
            &ch,
            &meta,
            "Wand",
            &d,
            &[],
            &[],
            None,
            "balanced",
            Some(&bench),
            &lev,
            Some(&cd_stats),
            Some(&cd_stats),
        );
        assert!(
            !rep_cd.mana_warning,
            "Cooldown skill without ManaPerSecondCost must not trigger mana_warning"
        );

        // 3. Compact axis labels in tradeoff_note use "Map" / "Boss" / "Tank"
        let mut mixed = baseline_deltas(120_000.0, 30_000.0, bench.pinnacle_slam_dmg * 1.25);
        mixed.new_ms_pct = 25.0;
        mixed.move_speed_pct = 25.0;
        mixed.new_aoe_mod = 120.0;
        mixed.new_dps = 138_000.0;
        mixed.dps_pct = 15.0;
        mixed.new_avg_hit = mixed.new_dps / 1.5;
        mixed.new_phys_max = mixed.old_phys_max * 0.78;
        mixed.new_chaos_max = mixed.old_chaos_max * 0.78;
        mixed.new_worst_max_hit = mixed.old_worst_max_hit * 0.78;
        mixed.new_ehp = 23_000.0;
        mixed.ehp_pct = -23.3;
        let rep_mixed = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Boots",
            &mixed,
            &[],
            &[],
            None,
            "mapper",
            Some(&bench),
            &lev,
        );
        let note = rep_mixed
            .tradeoff_note
            .expect("mixed boots should emit tradeoff_note");
        assert!(
            note.contains("Map ") && !note.contains("Mapping") && !note.contains("Bossing"),
            "expected compact Map/Boss/Tank labels, got: {note}"
        );
    }

    #[test]
    fn r07_locked_future_upgrade_emits_tradeoff_note_and_inf_proj_sanitizes() {
        let bench = encounter_bench_for_level(78);
        let ch = CharacterInfo {
            level: 70,
            ..Default::default()
        };
        let meta = ItemMeta {
            req_level: 78,
            ..Default::default()
        };
        let mut d = baseline_deltas(40_000.0, 25_000.0, bench.boss_slam_dmg * 1.4);
        d.new_dps = 60_000.0;
        d.dps_pct = 50.0;
        d.new_avg_hit = 60_000.0 / 1.5;
        d.old_spirit_unreserved = 10.0;
        d.new_spirit_unreserved = -15.0;
        d.new_fire_max = 1e15;

        let pot = PotentialSummary {
            label: "Q20".into(),
            dps_pct: 55.0,
            ehp_pct: 10.0,
            ..Default::default()
        };
        let rep = evaluate_upgrade_tier(
            &ch,
            &meta,
            "Weapon 1",
            &d,
            &[],
            &["!Needs Lv 78 (you are Lv 70)".into()],
            Some(&pot),
            "boss",
            Some(&bench),
            &HashMap::new(),
        );
        assert!(
            rep.label.starts_with('🔒'),
            "expected locked upgrade, got {}",
            rep.label
        );
        assert!(
            rep.tradeoff_note
                .as_deref()
                .is_some_and(|n| n.contains("Spirit") || n.contains("vs")),
            "locked future upgrade must emit upgrade tradeoff_note, got {:?}",
            rep.tradeoff_note
        );
    }
}
