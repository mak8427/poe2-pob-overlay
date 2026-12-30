//! Safe zero-copy `POE2M5` CDF ensemble evaluation (`predict_v5`) delegating AVX2
//! BatchEnsemble & LayerNorm+SiLU matmuls to `kernel.rs`.

use super::features_pass1::ParsedMod;
use super::format::{TabMTrunkOff, read_f32};
use super::kernel::{
    accumulate_laplace_cdf_fast, eval_coral_surv8, eval_hl_softmax8, fuse_metacdf_both,
    fuse_metacdf_one, read_f16,
};
use super::v4_cdf::{
    TabmScratch8, cdf_quantile, interp_edges_cdf_to_grid, normalize_cdf_inplace,
    survival_pava_to_grid_cdf,
};
use super::v5_blocks::{
    DeepSetsOff, MAX_DS_OUT, MAX_PLE_OUT, ModSetTensor, PleBlockOff, TabMV5AutoMoE, TabMV5HlCoral,
    V5Backend, V5ModelKind, append_v5_interactions, apply_cqr_v5, build_mod_set_tensor,
    eval_deepsets, eval_ple,
};
use super::{
    MAX_V4_BINS, MAX_V4_EXP, MAX_V4_GRID, MAX_V4_H, MAX_V4_THRESH, N_GBDT_V3, N_GBDT_V5,
    N_GBDT_V5_BASE, N_LIN_V3, N_ROLL_V3, N_STATIC_V3, N_STATIC_V5, N_TE_V3, Poe2M3Model,
    V3EvalMode,
};

/// `models_v5.py` & `train_pricing_v5.py` train/calibrate CORAL-36 and Ord-CatBoost survival heads
/// via `train_pricing_v4.py::survival_pava_to_grid_cdf`, which anchors outer PAVA edges at
/// `[-0.25, 12.60]` even when projecting onto `GRID_V5 = [-0.75, 13.60]`.
pub(super) const V5_PAVA_EDGE_LO: f32 = -0.25;
pub(super) const V5_PAVA_EDGE_HI: f32 = 12.60;

pub(super) fn assemble_x320(x282: &[f32; N_GBDT_V3], extra10: &[f32; 10]) -> [f32; N_GBDT_V5] {
    let mut x292 = [0.0f32; N_GBDT_V5_BASE];
    x292[..N_STATIC_V3].copy_from_slice(&x282[..N_STATIC_V3]);
    x292[N_STATIC_V3..N_STATIC_V5].copy_from_slice(extra10);
    x292[N_STATIC_V5..N_STATIC_V5 + N_ROLL_V3]
        .copy_from_slice(&x282[N_STATIC_V3..N_STATIC_V3 + N_ROLL_V3]);
    x292[N_STATIC_V5 + N_ROLL_V3..N_STATIC_V5 + N_ROLL_V3 + N_LIN_V3]
        .copy_from_slice(&x282[N_STATIC_V3 + N_ROLL_V3..N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3]);
    x292[N_STATIC_V5 + N_ROLL_V3 + N_LIN_V3..N_STATIC_V5 + N_ROLL_V3 + N_LIN_V3 + N_TE_V3]
        .copy_from_slice(&x282[N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3..]);
    append_v5_interactions(&x292)
}

#[allow(clippy::too_many_arguments)]
fn fill_v5_trunk_input(
    blob: &[u8],
    x320: &[f32; N_GBDT_V5],
    mods: &ModSetTensor,
    d_num: usize,
    k_ens: usize,
    mu_off: usize,
    inv_sd_off: usize,
    ple: Option<PleBlockOff>,
    deepsets: Option<DeepSetsOff>,
    trunk: TabMTrunkOff,
    buf: &mut [[f32; 8]; MAX_V4_H],
) {
    let cid = if x320[0].is_finite() {
        (x320[0].round() as i64).clamp(0, (trunk.n_cats - 1) as i64) as usize
    } else {
        0
    };
    for i in 0..d_num {
        let mu = read_f32(blob, mu_off + i * 4);
        let inv = read_f32(blob, inv_sd_off + i * 4);
        let xi = if x320[i + 1].is_finite() {
            x320[i + 1]
        } else {
            0.0
        };
        let z = (xi - mu) * inv;
        buf[i][..k_ens].fill(if z.is_finite() {
            z.clamp(-8.0, 8.0)
        } else {
            0.0
        });
    }
    let mut pos = d_num;
    let emb_row = trunk.cat_emb_off + cid * trunk.cat_dim * 2;
    for c in 0..trunk.cat_dim {
        let v = read_f16(blob, emb_row + c * 2);
        buf[pos + c][..k_ens].fill(if v.is_finite() { v } else { 0.0 });
    }
    pos += trunk.cat_dim;
    if let Some(p) = ple {
        let mut ple_buf = [0.0f32; MAX_PLE_OUT];
        let n_p = eval_ple(blob, p, &x320[1..], &mut ple_buf);
        for &v in &ple_buf[..n_p] {
            buf[pos][..k_ens].fill(if v.is_finite() { v } else { 0.0 });
            pos += 1;
        }
    }
    if let Some(ds) = deepsets {
        let mut ds_buf = [0.0f32; MAX_DS_OUT];
        let n_d = eval_deepsets(blob, ds, mods, &mut ds_buf);
        for &v in &ds_buf[..n_d] {
            buf[pos][..k_ens].fill(if v.is_finite() { v } else { 0.0 });
            pos += 1;
        }
    }
}

pub(super) fn compute_family_sigma(meds: &[(f64, f64)]) -> f64 {
    if meds.len() < 2 {
        return 0.0;
    }
    let w_sum: f64 = meds.iter().map(|(w, _)| *w).sum();
    if w_sum <= 0.0 {
        return 0.0;
    }
    let mean = meds.iter().map(|(w, q)| w * q).sum::<f64>() / w_sum;
    let var = meds
        .iter()
        .map(|(w, q)| {
            let d = q - mean;
            w * d * d
        })
        .sum::<f64>()
        / w_sum;
    var.max(0.0).sqrt()
}

impl Poe2M3Model {
    pub(super) fn eval_v5_hl_coral(
        &self,
        grid: &[f32],
        m: &TabMV5HlCoral,
        x320: &[f32; N_GBDT_V5],
        mods: &ModSetTensor,
        scratch: &mut TabmScratch8,
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = grid.len();
        fill_v5_trunk_input(
            b,
            x320,
            mods,
            m.d_num,
            m.k_ens,
            m.mu_off,
            m.inv_sd_off,
            m.ple,
            m.deepsets,
            m.trunk,
            &mut scratch.buf,
        );
        self.eval_tabm_trunk8_from_buf(
            m.k_ens,
            m.trunk,
            &mut scratch.h,
            &mut scratch.buf,
            &mut scratch.xr,
        );

        let mut hl_log = [[0.0f32; 8]; MAX_V4_BINS];
        self.eval_be_layer8(
            m.hl_head,
            &scratch.buf[..m.trunk.h2],
            &mut scratch.xr[..m.trunk.h2],
            &mut hl_log[..m.n_hl],
        );
        let mut p_hl = [0.0f64; MAX_V4_BINS];
        eval_hl_softmax8(&hl_log[..m.n_hl], m.n_hl, m.k_ens, &mut p_hl);

        let mut edges = [0.0f32; MAX_V4_BINS + 1];
        for (j, slot) in edges.iter_mut().enumerate().take(m.n_hl + 1) {
            *slot = read_f32(b, m.edges_off + j * 4);
        }
        let mut hl_cdf = [0.0f32; MAX_V4_GRID];
        interp_edges_cdf_to_grid(&edges[..=m.n_hl], &p_hl[..m.n_hl], grid, &mut hl_cdf);

        let mut cw_out = [[0.0f32; 8]; 1];
        self.eval_be_layer8(
            m.coral_w,
            &scratch.buf[..m.trunk.h2],
            &mut scratch.xr[..m.trunk.h2],
            &mut cw_out,
        );
        let mut surv = [0.0f64; MAX_V4_THRESH];
        eval_coral_surv8(b, m.coral_b_off, m.n_coral, m.k_ens, &cw_out[0], &mut surv);
        let mut thresh = [0.0f32; MAX_V4_THRESH];
        for (c, slot) in thresh.iter_mut().enumerate().take(m.n_coral) {
            *slot = read_f32(b, m.coral_thresh_off + c * 4);
        }
        let mut coral_cdf = [0.0f32; MAX_V4_GRID];
        survival_pava_to_grid_cdf(
            &mut surv[..m.n_coral],
            &thresh[..m.n_coral],
            V5_PAVA_EDGE_LO,
            V5_PAVA_EDGE_HI,
            grid,
            &mut coral_cdf,
        );
        let cw = 1.0 - m.hl_weight;
        for g in 0..n_grid {
            out_cdf[g] = m.hl_weight * hl_cdf[g] + cw * coral_cdf[g];
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_v5_automoe(
        &self,
        grid: &[f32],
        grid_lo: f32,
        grid_hi: f32,
        m: &TabMV5AutoMoE,
        x320: &[f32; N_GBDT_V5],
        mods: &ModSetTensor,
        scratch: &mut TabmScratch8,
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = grid.len();
        fill_v5_trunk_input(
            b,
            x320,
            mods,
            m.d_num,
            m.k_ens,
            m.mu_off,
            m.inv_sd_off,
            m.ple,
            m.deepsets,
            m.trunk,
            &mut scratch.buf,
        );
        self.eval_tabm_trunk8_from_buf(
            m.k_ens,
            m.trunk,
            &mut scratch.h,
            &mut scratch.buf,
            &mut scratch.xr,
        );

        let mut g_log = [[0.0f32; 8]; MAX_V4_EXP];
        let mut mu_d = [[0.0f32; 8]; MAX_V4_EXP];
        let mut b_raw = [[0.0f32; 8]; MAX_V4_EXP];
        self.eval_be_layer8(
            m.gate,
            &scratch.buf[..m.trunk.h2],
            &mut scratch.xr[..m.trunk.h2],
            &mut g_log[..m.n_exp],
        );
        self.eval_be_layer8(
            m.exp_mu,
            &scratch.buf[..m.trunk.h2],
            &mut scratch.xr[..m.trunk.h2],
            &mut mu_d[..m.n_exp],
        );
        self.eval_be_layer8(
            m.exp_b,
            &scratch.buf[..m.trunk.h2],
            &mut scratch.xr[..m.trunk.h2],
            &mut b_raw[..m.n_exp],
        );

        let mut cdf_acc = [0.0f64; MAX_V4_GRID];
        let mut const_diff = [0.0f64; MAX_V4_GRID];
        let inv_k = 1.0 / (m.k_ens as f64);
        let g_lo = grid_lo as f64;
        let dg = ((grid_hi as f64) - g_lo) / ((n_grid - 1) as f64);
        let inv_dg = 1.0 / dg;
        for k in 0..m.k_ens {
            let mut mx = f64::NEG_INFINITY;
            for row in g_log.iter().take(m.n_exp) {
                mx = mx.max(row[k] as f64);
            }
            let mut sum_e = 0.0f64;
            let mut exps = [0.0f64; MAX_V4_EXP];
            for e in 0..m.n_exp {
                let ev = ((g_log[e][k] as f64) - mx).exp();
                exps[e] = ev;
                sum_e += ev;
            }
            let inv_s = inv_k / sum_e.max(1e-12);
            for e in 0..m.n_exp {
                let w_ke = exps[e] * inv_s;
                if !w_ke.is_finite() || w_ke <= 1e-9 {
                    continue;
                }
                let off_ke = (k * m.n_exp + e) * 4;
                let mu_e = (read_f32(b, m.anchors_off + off_ke) as f64) + (mu_d[e][k] as f64);
                let rb = (b_raw[e][k] as f64) + (read_f32(b, m.exp_b_bias_off + off_ke) as f64);
                let sp = if rb > 20.0 {
                    rb
                } else {
                    rb.clamp(-30.0, 20.0).exp().ln_1p()
                };
                let min_s = if e == 0 {
                    m.min_scale_floor as f64
                } else {
                    m.min_scale_other as f64
                };
                let inv_be = 1.0 / (min_s + sp);
                if !mu_e.is_finite() || !inv_be.is_finite() {
                    continue;
                }
                accumulate_laplace_cdf_fast(
                    grid,
                    g_lo,
                    dg,
                    inv_dg,
                    mu_e,
                    inv_be,
                    w_ke,
                    &mut cdf_acc,
                    &mut const_diff,
                );
            }
        }
        let mut running = 0.0f64;
        for g in 0..n_grid {
            running += const_diff[g];
            out_cdf[g] = (cdf_acc[g] + running).clamp(0.0, 1.0) as f32;
        }
    }

    fn eval_v5_model_cdf(
        &self,
        v5: &V5Backend,
        model: &V5ModelKind,
        x320: &[f32; N_GBDT_V5],
        mods: &ModSetTensor,
        scratch: &mut TabmScratch8,
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let n_grid = v5.grid.len();
        match model {
            V5ModelKind::TabMHlCoral(m) => {
                self.eval_v5_hl_coral(&v5.grid, m, x320, mods, scratch, out_cdf)
            }
            V5ModelKind::TabMAutoMoE(m) => self.eval_v5_automoe(
                &v5.grid, v5.grid_lo, v5.grid_hi, m, x320, mods, scratch, out_cdf,
            ),
            V5ModelKind::OrdCatBoost {
                depth,
                thresh_off,
                subs,
                splits_ok,
            } => {
                let n_th = subs.len();
                let mut surv = [0.0f64; MAX_V4_THRESH];
                if !self.eval_ord_catboost(*depth, subs, splits_ok, x320, &mut surv) {
                    out_cdf[..n_grid].fill(0.5);
                    return;
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (j, slot) in thresh.iter_mut().enumerate().take(n_th) {
                    *slot = read_f32(self.blob, *thresh_off + j * 4);
                }
                survival_pava_to_grid_cdf(
                    &mut surv[..n_th],
                    &thresh[..n_th],
                    V5_PAVA_EDGE_LO,
                    V5_PAVA_EDGE_HI,
                    &v5.grid,
                    out_cdf,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_v5_quantiles(
        &self,
        v5: &V5Backend,
        cdf_raw: &mut [f32],
        nat_q50: f64,
        ilvl: f64,
        sigma: f64,
        family_sigma: f64,
        mode: V3EvalMode,
    ) -> (f64, f64, f64, f64, f64, f64, f64) {
        let ref_div = self.ref_divine_ex as f64;
        match mode {
            V3EvalMode::NatOnly => {
                let half50 = (0.6745 * sigma).max(0.08);
                let half80 = (1.2816 * sigma).max(half50);
                (
                    nat_q50,
                    nat_q50 - half50,
                    nat_q50 + half50,
                    nat_q50 - half80,
                    nat_q50 + half80,
                    nat_q50,
                    family_sigma,
                )
            }
            V3EvalMode::RawPointOnly => {
                normalize_cdf_inplace(cdf_raw);
                let qr25 = cdf_quantile(cdf_raw, &v5.grid, 0.25);
                let q50 = cdf_quantile(cdf_raw, &v5.grid, 0.50);
                let qr75 = cdf_quantile(cdf_raw, &v5.grid, 0.75);
                let (_, q25, q50, q75, _) =
                    apply_cqr_v5([qr25, qr25, q50, qr75, qr75], ilvl, ref_div, &v5.cqr);
                let half80 = (1.2816 * sigma).max((q75 - q50).max(q50 - q25));
                (
                    q50,
                    q25,
                    q75,
                    (q50 - half80).min(q25),
                    (q50 + half80).max(q75),
                    q50,
                    family_sigma,
                )
            }
            V3EvalMode::PointOnly => {
                normalize_cdf_inplace(cdf_raw);
                let q50 = cdf_quantile(cdf_raw, &v5.grid, 0.50);
                let half50 = (0.6745 * sigma).max(0.08);
                let half80 = (1.2816 * sigma).max(half50);
                (
                    q50,
                    q50 - half50,
                    q50 + half50,
                    q50 - half80,
                    q50 + half80,
                    nat_q50,
                    family_sigma,
                )
            }
            V3EvalMode::Full => {
                normalize_cdf_inplace(cdf_raw);
                let qr = [
                    cdf_quantile(cdf_raw, &v5.grid, 0.10),
                    cdf_quantile(cdf_raw, &v5.grid, 0.25),
                    cdf_quantile(cdf_raw, &v5.grid, 0.50),
                    cdf_quantile(cdf_raw, &v5.grid, 0.75),
                    cdf_quantile(cdf_raw, &v5.grid, 0.90),
                ];
                let (q10, q25, q50, q75, q90) = apply_cqr_v5(qr, ilvl, ref_div, &v5.cqr);
                (q50, q25, q75, q10, q90, nat_q50, family_sigma)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn predict_v5(
        &self,
        v5: &V5Backend,
        x282: &[f32; N_GBDT_V3],
        extra10: &[f32; 10],
        cat: &str,
        parsed_mods: &[ParsedMod],
        sigma: f64,
        mode: V3EvalMode,
    ) -> (f64, f64, f64, f64, f64, f64, f64) {
        let x320 = assemble_x320(x282, extra10);
        let mods = build_mod_set_tensor(self, v5, cat, parsed_mods);

        let n_grid = v5.grid.len();
        let need_raw = mode != V3EvalMode::NatOnly;
        let need_nat = mode != V3EvalMode::RawPointOnly;
        let mut cdf_raw = [0.0f32; MAX_V4_GRID];
        let mut cdf_nat = [0.0f32; MAX_V4_GRID];
        let mut m_cdf = [0.0f32; MAX_V4_GRID];
        let mut scratch = TabmScratch8 {
            h: [[0.0f32; 8]; MAX_V4_H],
            buf: [[0.0f32; 8]; MAX_V4_H],
            xr: [[0.0f32; 8]; MAX_V4_H],
        };
        const MAX_SPREAD_MODELS: usize = 16;
        let mut m_meds = [(0.0f64, 0.0f64); MAX_SPREAD_MODELS];
        let mut n_meds = 0usize;

        for (m, model) in v5.models.iter().enumerate() {
            let rw = v5.raw_w[m];
            let nw = v5.nat_w[m];
            let use_raw = need_raw && rw > 1e-6;
            let use_nat = need_nat && nw > 1e-6;
            if !use_raw && !use_nat {
                continue;
            }
            self.eval_v5_model_cdf(v5, model, &x320, &mods, &mut scratch, &mut m_cdf);
            let spread_w = if need_raw {
                if use_raw { rw as f64 } else { 0.0 }
            } else if use_nat {
                nw as f64
            } else {
                0.0
            };
            if spread_w > 0.0 && n_meds < MAX_SPREAD_MODELS {
                let mq = cdf_quantile(&m_cdf[..n_grid], &v5.grid, 0.50);
                if mq.is_finite() {
                    m_meds[n_meds] = (spread_w, mq);
                    n_meds += 1;
                }
            }
            if use_raw && use_nat {
                fuse_metacdf_both(
                    &m_cdf[..n_grid],
                    &mut cdf_raw[..n_grid],
                    &mut cdf_nat[..n_grid],
                    rw,
                    v5.raw_temp[m],
                    nw,
                    v5.nat_temp[m],
                );
            } else if use_raw {
                fuse_metacdf_one(&m_cdf[..n_grid], &mut cdf_raw[..n_grid], rw, v5.raw_temp[m]);
            } else {
                fuse_metacdf_one(&m_cdf[..n_grid], &mut cdf_nat[..n_grid], nw, v5.nat_temp[m]);
            }
        }

        let family_sigma = compute_family_sigma(&m_meds[..n_meds]);
        let nat_q50 = if need_nat {
            normalize_cdf_inplace(&mut cdf_nat[..n_grid]);
            cdf_quantile(&cdf_nat[..n_grid], &v5.grid, 0.50)
        } else {
            0.0
        };
        self.finalize_v5_quantiles(
            v5,
            &mut cdf_raw[..n_grid],
            nat_q50,
            x320[6] as f64,
            sigma,
            family_sigma,
            mode,
        )
    }
}
