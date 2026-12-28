use super::features::N_NONLINEAR_FEATS;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(super) const METRIC_KNN_MODEL_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/pricing/metric_knn_v051.json"
));

// =============================================================================
// Zero-Dependency Embedded Learned-Huber-Metric k-NN + Split-CQR Model (v0.5.1)
// =============================================================================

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
    #[serde(default)]
    v: u32,
    #[serde(default)]
    split: String,
    #[serde(default = "default_ref_divine_ex")]
    ref_divine_ex: f64,
    #[serde(default)]
    age_lambda: f64,
    #[serde(default)]
    beta_age: f64,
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
    pub(super) metric_raw: [f64; N_NONLINEAR_FEATS],
    pub(super) metric_denom: f64,
    pub(super) sigma_res: f64,
}

impl CategoryMetricModel {
    pub(super) fn score(&self, x: &[f64; N_NONLINEAR_FEATS]) -> f64 {
        let mut s = self.intercept;
        for (&xk, &bk) in x.iter().zip(self.beta_raw.iter()) {
            s += xk * bk;
        }
        s
    }

    pub(super) fn mahal_d2(
        &self,
        a: &[f64; N_NONLINEAR_FEATS],
        b: &[f64; N_NONLINEAR_FEATS],
    ) -> f64 {
        let mut acc = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            let diff = a[k] - b[k];
            acc += diff * diff * self.metric_raw[k];
        }
        acc / self.metric_denom
    }
}

#[derive(Debug, Clone)]
pub(super) struct LearnedMetricModel {
    #[allow(dead_code)]
    version: u32,
    #[allow(dead_code)]
    split: String,
    pub(super) ref_divine_ex: f64,
    #[allow(dead_code)]
    age_lambda: f64,
    #[allow(dead_code)]
    beta_age: f64,
    pub(super) sim_sigma: f64,
    pub(super) prior_c: f64,
    pub(super) ts_shrink: f64,
    pub(super) iqr_blend: f64,
    pub(super) cqr_margin: f64,
    pub(super) kappa_shift: f64,
    pub(super) global: CategoryMetricModel,
    pub(super) categories: HashMap<String, CategoryMetricModel>,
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
        let mut g_metric = [0.0f64; N_NONLINEAR_FEATS];
        let mut g_denom_calc = 0.0f64;
        for k in 0..N_NONLINEAR_FEATS {
            if ((g_mask >> k) & 1) != 0 {
                g_metric[k] = g_beta[k].abs() / g_std[k];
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
        let global = CategoryMetricModel {
            intercept: if payload.g.b.is_finite() {
                payload.g.b
            } else {
                0.0
            },
            beta_raw: g_beta,
            metric_raw: g_metric,
            metric_denom: g_metric_denom,
            sigma_res: if payload.g.s.is_finite() && payload.g.s > 0.15 {
                payload.g.s
            } else {
                1.0
            },
        };

        let mut categories = HashMap::with_capacity(payload.c.len());
        for (cat, cp) in payload.c {
            let mut c_beta = g_beta;
            for &(k, dv) in &cp.w {
                if k < N_NONLINEAR_FEATS && dv.is_finite() {
                    c_beta[k] += dv;
                }
            }
            let c_mask = cp.m.unwrap_or(all_feats_mask);
            let mut c_metric = [0.0f64; N_NONLINEAR_FEATS];
            let mut c_denom_calc = 0.0f64;
            for k in 0..N_NONLINEAR_FEATS {
                if ((c_mask >> k) & 1) != 0 {
                    c_metric[k] = c_beta[k].abs() / g_std[k];
                    c_denom_calc += c_beta[k].abs() * g_std[k];
                }
            }
            let (final_metric, final_denom) = if c_denom_calc.is_finite() && c_denom_calc > 1e-6 {
                (c_metric, c_denom_calc)
            } else {
                (global.metric_raw, global.metric_denom)
            };
            categories.insert(
                normalize_category_key(&cat),
                CategoryMetricModel {
                    intercept: if cp.b.is_finite() {
                        cp.b
                    } else {
                        global.intercept
                    },
                    beta_raw: c_beta,
                    metric_raw: final_metric,
                    metric_denom: final_denom,
                    sigma_res: if cp.s.is_finite() && cp.s > 0.15 {
                        cp.s
                    } else {
                        global.sigma_res
                    },
                },
            );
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
            version: payload.v,
            split: payload.split,
            ref_divine_ex,
            age_lambda: payload.age_lambda,
            beta_age: payload.beta_age,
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

    pub(super) fn category_model(&self, category: &str) -> &CategoryMetricModel {
        let trimmed = category.trim();
        if trimmed.is_empty() {
            return &self.global;
        }
        // Zero-allocation lookup via stack ASCII lowercasing (all fitted category keys are ASCII <= 24 B).
        if trimmed.is_ascii() && trimmed.len() <= 64 {
            let mut buf = [0u8; 64];
            let bytes = trimmed.as_bytes();
            let len = bytes.len();
            for i in 0..len {
                buf[i] = bytes[i].to_ascii_lowercase();
            }
            let low = std::str::from_utf8(&buf[..len]).unwrap_or("");
            let key = if low == "weapon.quarterstaff" {
                "weapon.warstaff"
            } else {
                low
            };
            if let Some(m) = self.categories.get(key) {
                return m;
            }
            if key == "armour.buckler"
                && let Some(m) = self.categories.get("armour.shield")
            {
                return m;
            }
            return &self.global;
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

pub(crate) fn warm_learned_metric_model() {
    let _ = learned_metric_model();
}

pub(super) fn learned_metric_model() -> Option<&'static LearnedMetricModel> {
    static MODEL: OnceLock<Option<LearnedMetricModel>> = OnceLock::new();
    MODEL
        .get_or_init(|| LearnedMetricModel::parse_json(METRIC_KNN_MODEL_JSON))
        .as_ref()
}
