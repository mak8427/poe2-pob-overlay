use super::features::N_NONLINEAR_FEATS;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(super) static METRIC_KNN_MODEL_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/pricing/metric_knn_v051.json"
));

// =============================================================================
// Zero-Dependency Embedded Learned-Huber-Metric k-NN + Split-CQR Model (v0.5.1)
// =============================================================================

pub(super) const N_CANONICAL_CATS: usize = 29;
const BUCKLER_CAT_IDX: usize = 4;
const SHIELD_CAT_IDX: usize = 10;

#[inline]
fn canonical_cat_index(key_lower: &str) -> Option<usize> {
    match key_lower {
        "accessory.amulet" => Some(0),
        "accessory.belt" => Some(1),
        "accessory.ring" => Some(2),
        "armour.boots" => Some(3),
        "armour.buckler" => Some(BUCKLER_CAT_IDX),
        "armour.chest" => Some(5),
        "armour.focus" => Some(6),
        "armour.gloves" => Some(7),
        "armour.helmet" => Some(8),
        "armour.quiver" => Some(9),
        "armour.shield" => Some(SHIELD_CAT_IDX),
        "jewel" => Some(11),
        "weapon.bow" => Some(12),
        "weapon.crossbow" => Some(13),
        "weapon.dagger" => Some(14),
        "weapon.onemace" => Some(15),
        "weapon.onesword" => Some(16),
        "weapon.sceptre" => Some(17),
        "weapon.spear" => Some(18),
        "weapon.staff" => Some(19),
        "weapon.talisman" => Some(20),
        "weapon.twomace" => Some(21),
        "weapon.twosword" => Some(22),
        "weapon.wand" => Some(23),
        "weapon.warstaff" | "weapon.quarterstaff" => Some(24),
        "weapon.oneaxe" => Some(25),
        "weapon.twoaxe" => Some(26),
        "weapon.flail" => Some(27),
        "weapon.claw" => Some(28),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
struct CompactCategoryPayload {
    b: f64,
    s: f64,
    d: f64,
    #[serde(default)]
    m: Option<u64>,
    #[serde(default)]
    w: Vec<(usize, f64)>,
}

#[derive(Debug, Deserialize)]
struct CompactMetricModelPayload {
    #[serde(default = "default_ref_divine_ex")]
    ref_divine_ex: f64,
    p: Vec<f64>,
    sd: Vec<f64>,
    g: CompactCategoryPayload,
    #[serde(default)]
    c: HashMap<String, CompactCategoryPayload>,
}

fn default_ref_divine_ex() -> f64 {
    100.0
}

#[derive(Debug, Clone)]
pub(super) struct CategoryMetricModel {
    pub(super) intercept: f64,
    pub(super) beta_raw: [f64; N_NONLINEAR_FEATS],
    pub(super) metric_norm: [f64; N_NONLINEAR_FEATS],
    pub(super) sigma_res: f64,
}

impl CategoryMetricModel {
    #[inline]
    pub(super) fn score(&self, x: &[f64; N_NONLINEAR_FEATS]) -> f64 {
        let mut s = self.intercept;
        for (&xk, &bk) in x.iter().zip(self.beta_raw.iter()) {
            s += xk * bk;
        }
        s
    }

    #[inline]
    pub(super) fn score_and_mahal_d2(
        &self,
        x_t: &[f64; N_NONLINEAR_FEATS],
        x_c: &[f64; N_NONLINEAR_FEATS],
    ) -> (f64, f64) {
        let mut s = self.intercept;
        let mut d2 = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            let xc = x_c[k];
            s += xc * self.beta_raw[k];
            let diff = x_t[k] - xc;
            d2 += diff * diff * self.metric_norm[k];
        }
        (s, d2)
    }
}

#[derive(Debug, Clone)]
pub(super) struct LearnedMetricModel {
    pub(super) ref_divine_ex: f64,
    pub(super) sim_sigma: f64,
    pub(super) prior_c: f64,
    pub(super) ts_shrink: f64,
    pub(super) iqr_blend: f64,
    pub(super) cqr_margin: f64,
    pub(super) kappa_shift: f64,
    pub(super) global: CategoryMetricModel,
    pub(super) categories: [Option<CategoryMetricModel>; N_CANONICAL_CATS],
}

impl LearnedMetricModel {
    fn parse_json(raw: &str) -> Option<Self> {
        let payload: CompactMetricModelPayload = serde_json::from_str(raw).ok()?;
        if payload.sd.len() != N_NONLINEAR_FEATS || payload.p.len() < 5 {
            return None;
        }
        let all_feats_mask: u64 = (1u64 << N_NONLINEAR_FEATS) - 1;
        let mut g_std = [1.0f64; N_NONLINEAR_FEATS];
        for (k, &v) in payload.sd.iter().enumerate() {
            g_std[k] = if v.is_finite() && v > 1e-6 { v } else { 1.0 };
        }

        let mut g_beta = [0.0f64; N_NONLINEAR_FEATS];
        for &(k, val) in &payload.g.w {
            if k < N_NONLINEAR_FEATS && val.is_finite() {
                g_beta[k] = val;
            }
        }
        let g_mask = payload.g.m.unwrap_or(all_feats_mask);
        let mut g_metric_raw = [0.0f64; N_NONLINEAR_FEATS];
        let mut g_denom_calc = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            if ((g_mask >> k) & 1) != 0 {
                g_metric_raw[k] = g_beta[k].abs() / g_std[k];
                g_denom_calc += g_beta[k].abs() * g_std[k];
            }
        }
        let g_metric_denom = if g_denom_calc.is_finite() && g_denom_calc > 1e-6 {
            g_denom_calc
        } else if payload.g.d.is_finite() && payload.g.d > 1e-6 {
            payload.g.d
        } else {
            1.0
        };
        let mut g_metric_norm = [0.0f64; N_NONLINEAR_FEATS];
        for k in 0..N_NONLINEAR_FEATS {
            g_metric_norm[k] = g_metric_raw[k] / g_metric_denom;
        }
        let global = CategoryMetricModel {
            intercept: if payload.g.b.is_finite() {
                payload.g.b
            } else {
                0.0
            },
            beta_raw: g_beta,
            metric_norm: g_metric_norm,
            sigma_res: if payload.g.s.is_finite() && payload.g.s > 0.15 {
                payload.g.s
            } else {
                1.0
            },
        };

        let mut categories: [Option<CategoryMetricModel>; N_CANONICAL_CATS] =
            std::array::from_fn(|_| None);
        for (cat, cp) in payload.c {
            let norm_key = normalize_category_key(&cat);
            let Some(cat_idx) = canonical_cat_index(&norm_key) else {
                continue;
            };
            let mut c_beta = g_beta;
            for &(k, dv) in &cp.w {
                if k < N_NONLINEAR_FEATS && dv.is_finite() {
                    c_beta[k] += dv;
                }
            }
            let c_mask = cp.m.unwrap_or(all_feats_mask);
            let mut c_metric_raw = [0.0f64; N_NONLINEAR_FEATS];
            let mut c_denom_calc = 0.0f64;
            for k in 0..N_NONLINEAR_FEATS {
                if ((c_mask >> k) & 1) != 0 {
                    c_metric_raw[k] = c_beta[k].abs() / g_std[k];
                    c_denom_calc += c_beta[k].abs() * g_std[k];
                }
            }
            let final_metric_norm = if c_denom_calc.is_finite() && c_denom_calc > 1e-6 {
                let mut m_norm = [0.0f64; N_NONLINEAR_FEATS];
                for k in 0..N_NONLINEAR_FEATS {
                    m_norm[k] = c_metric_raw[k] / c_denom_calc;
                }
                m_norm
            } else {
                global.metric_norm
            };
            categories[cat_idx] = Some(CategoryMetricModel {
                intercept: if cp.b.is_finite() {
                    cp.b
                } else {
                    global.intercept
                },
                beta_raw: c_beta,
                metric_norm: final_metric_norm,
                sigma_res: if cp.s.is_finite() && cp.s > 0.15 {
                    cp.s
                } else {
                    global.sigma_res
                },
            });
        }

        let ref_divine_ex = if payload.ref_divine_ex.is_finite() && payload.ref_divine_ex > 1.0 {
            payload.ref_divine_ex
        } else {
            100.0
        };
        let sim_sigma = payload.p[0].clamp(0.25, 3.0);
        let prior_c = payload.p[1].clamp(1.0, 60.0);
        let ts_shrink = payload.p[2].clamp(0.0, 0.65);
        let iqr_blend = payload.p[3].clamp(0.15, 0.85);
        let cqr_margin = payload.p[4].clamp(-0.35, 1.25);
        let kappa_shift = payload.p.get(5).copied().unwrap_or(2.8).clamp(0.0, 12.0);

        Some(Self {
            ref_divine_ex,
            sim_sigma,
            prior_c,
            ts_shrink,
            iqr_blend,
            cqr_margin,
            kappa_shift,
            global,
            categories,
        })
    }

    #[inline]
    pub(super) fn category_model(&self, category: &str) -> &CategoryMetricModel {
        let trimmed = category.trim();
        if trimmed.is_empty() {
            return &self.global;
        }
        // Fast exact match for canonical lowercase slugs (zero copy, zero hash).
        let idx = if let Some(idx) = canonical_cat_index(trimmed) {
            Some(idx)
        } else if trimmed.is_ascii()
            && trimmed.len() <= 64
            && trimmed.bytes().any(|b| b.is_ascii_uppercase())
        {
            let mut buf = [0u8; 64];
            let bytes = trimmed.as_bytes();
            let len = bytes.len();
            for i in 0..len {
                buf[i] = bytes[i].to_ascii_lowercase();
            }
            let low = std::str::from_utf8(&buf[..len]).unwrap_or("");
            canonical_cat_index(low)
        } else {
            None
        };
        if let Some(cat_idx) = idx {
            if let Some(m) = self.categories[cat_idx].as_ref() {
                return m;
            }
            if cat_idx == BUCKLER_CAT_IDX
                && let Some(m) = self.categories[SHIELD_CAT_IDX].as_ref()
            {
                return m;
            }
        }
        &self.global
    }
}

pub(super) fn normalize_category_key(category: &str) -> String {
    let trimmed = category.trim();
    if trimmed.eq_ignore_ascii_case("weapon.quarterstaff") {
        return "weapon.warstaff".to_string();
    }
    trimmed.to_lowercase()
}

pub(super) fn learned_metric_model() -> Option<&'static LearnedMetricModel> {
    static MODEL: OnceLock<Option<LearnedMetricModel>> = OnceLock::new();
    MODEL
        .get_or_init(|| LearnedMetricModel::parse_json(METRIC_KNN_MODEL_JSON))
        .as_ref()
}
