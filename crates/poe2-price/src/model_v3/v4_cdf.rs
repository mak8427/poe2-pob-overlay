//! `POE2M4` 0..1 CDF ensemble evaluation (`eval_v4_model_cdf`, `predict_v4`) and
//! Laplace / PAVA / isotonic quantile math.

use super::format::{V4Backend, V4ModelKind, read_f32, read_i32, read_u16, read_u32};
use super::kernel::{f16_to_f32, read_f16};
use super::{
    MAX_V4_BINS, MAX_V4_EXP, MAX_V4_GRID, MAX_V4_H, MAX_V4_THRESH, N_GBDT_V3, N_GBDT_V4,
    N_V4_INTER, Poe2M3Model, V3EvalMode,
};

impl Poe2M3Model {
    fn eval_v4_model_cdf(
        &self,
        v4: &V4Backend,
        model: &V4ModelKind,
        x306: &[f32; N_GBDT_V4],
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = v4.grid.len();
        match model {
            V4ModelKind::TabMHlCoral {
                d_num,
                k_ens,
                n_hl,
                n_coral,
                hl_weight,
                mu_off,
                inv_sd_off,
                edges_off,
                coral_thresh_off,
                trunk,
                hl_head,
                coral_w,
                coral_b_off,
            } => {
                if *k_ens > 8 {
                    self.eval_tabm_wide_cdf(v4, model, x306, out_cdf);
                    return;
                }
                let mut h = [[0.0f32; 8]; MAX_V4_H];
                let mut buf = [[0.0f32; 8]; MAX_V4_H];
                let mut xr = [[0.0f32; 8]; MAX_V4_H];
                self.eval_tabm_trunk8(
                    x306,
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut hl_log = [[0.0f32; 8]; MAX_V4_BINS];
                self.eval_be_layer8(
                    *hl_head,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut hl_log[..*n_hl],
                );

                // Mean softmax across K ensemble members
                let mut p_hl = [0.0f64; MAX_V4_BINS];
                let inv_k = 1.0 / (*k_ens as f64);
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in hl_log.iter().take(*n_hl) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_BINS];
                    for j in 0..*n_hl {
                        let e = ((hl_log[j][k] as f64) - mx).exp();
                        exps[j] = e;
                        sum_e += e;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for j in 0..*n_hl {
                        p_hl[j] += exps[j] * inv_s;
                    }
                }

                let mut edges = [0.0f32; MAX_V4_BINS + 1];
                for (j, slot) in edges.iter_mut().enumerate().take(*n_hl + 1) {
                    *slot = read_f32(b, *edges_off + j * 4);
                }
                let mut hl_cdf = [0.0f32; MAX_V4_GRID];
                interp_edges_cdf_to_grid(&edges[..=*n_hl], &p_hl[..*n_hl], &v4.grid, &mut hl_cdf);

                // CORAL-36 survival head
                let mut cw_out = [[0.0f32; 8]; 1];
                self.eval_be_layer8(*coral_w, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut cw_out);
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (c, s_slot) in surv.iter_mut().enumerate().take(*n_coral) {
                    let mut acc = 0.0f64;
                    for (k, &cw_k) in cw_out[0].iter().enumerate().take(*k_ens) {
                        let cb = read_f32(b, *coral_b_off + (k * *n_coral + c) * 4) as f64;
                        let lg = ((cw_k as f64) + cb).clamp(-30.0, 30.0);
                        acc += 1.0 / (1.0 + (-lg).exp());
                    }
                    *s_slot = acc * inv_k;
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (c, slot) in thresh.iter_mut().enumerate().take(*n_coral) {
                    *slot = read_f32(b, *coral_thresh_off + c * 4);
                }
                let mut coral_cdf = [0.0f32; MAX_V4_GRID];
                survival_pava_to_grid_cdf(
                    &mut surv[..*n_coral],
                    &thresh[..*n_coral],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    &mut coral_cdf,
                );

                let hw = *hl_weight;
                let cw = 1.0 - hw;
                for g in 0..n_grid {
                    out_cdf[g] = hw * hl_cdf[g] + cw * coral_cdf[g];
                }
            }
            V4ModelKind::TabMAutoMoE {
                d_num,
                k_ens,
                n_exp,
                mu_off,
                inv_sd_off,
                trunk,
                gate,
                anchors_off,
                exp_mu,
                exp_b,
                exp_b_bias_off,
            } => {
                if *k_ens > 8 {
                    self.eval_tabm_wide_cdf(v4, model, x306, out_cdf);
                    return;
                }
                let mut h = [[0.0f32; 8]; MAX_V4_H];
                let mut buf = [[0.0f32; 8]; MAX_V4_H];
                let mut xr = [[0.0f32; 8]; MAX_V4_H];
                self.eval_tabm_trunk8(
                    x306,
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut g_log = [[0.0f32; 8]; MAX_V4_EXP];
                let mut mu_d = [[0.0f32; 8]; MAX_V4_EXP];
                let mut b_raw = [[0.0f32; 8]; MAX_V4_EXP];

                self.eval_be_layer8(
                    *gate,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut g_log[..*n_exp],
                );
                self.eval_be_layer8(
                    *exp_mu,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut mu_d[..*n_exp],
                );
                self.eval_be_layer8(
                    *exp_b,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut b_raw[..*n_exp],
                );

                let mut cdf_acc = [0.0f64; MAX_V4_GRID];
                let inv_k = 1.0 / (*k_ens as f64);
                let g_lo = v4.grid_lo as f64;
                let dg = ((v4.grid_hi as f64) - g_lo) / ((n_grid - 1) as f64);
                let inv_dg = 1.0 / dg;
                for k in 0..*k_ens {
                    let mut mx = f64::NEG_INFINITY;
                    for row in g_log.iter().take(*n_exp) {
                        mx = mx.max(row[k] as f64);
                    }
                    let mut sum_e = 0.0f64;
                    let mut exps = [0.0f64; MAX_V4_EXP];
                    for e in 0..*n_exp {
                        let ev = ((g_log[e][k] as f64) - mx).exp();
                        exps[e] = ev;
                        sum_e += ev;
                    }
                    let inv_s = inv_k / sum_e.max(1e-12);
                    for e in 0..*n_exp {
                        let w_ke = exps[e] * inv_s;
                        if !w_ke.is_finite() || w_ke <= 1e-9 {
                            continue;
                        }
                        let off_ke = (k * *n_exp + e) * 4;
                        let mu_e =
                            (read_f32(b, *anchors_off + off_ke) as f64) + (mu_d[e][k] as f64);
                        let rb =
                            (b_raw[e][k] as f64) + (read_f32(b, *exp_b_bias_off + off_ke) as f64);
                        let sp = if rb > 20.0 {
                            rb
                        } else {
                            rb.clamp(-30.0, 20.0).exp().ln_1p()
                        };
                        let inv_be = 1.0 / (0.22 + sp);
                        if !mu_e.is_finite() || !inv_be.is_finite() {
                            continue;
                        }
                        accumulate_laplace_cdf(
                            &v4.grid,
                            g_lo,
                            dg,
                            inv_dg,
                            mu_e,
                            inv_be,
                            w_ke,
                            &mut cdf_acc,
                        );
                    }
                }
                for g in 0..n_grid {
                    out_cdf[g] = cdf_acc[g].clamp(0.0, 1.0) as f32;
                }
            }
            V4ModelKind::OrdCatBoost {
                depth,
                thresh_off,
                subs,
            } => {
                let n_th = subs.len();
                let depth = *depth;
                let stride = 1usize << depth;
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (j, sub) in subs.iter().enumerate() {
                    let sp_slice = &b[sub.splits_off..sub.splits_off + sub.n_trees * depth * 8];
                    let lv_slice = &b[sub.leaves_off..sub.leaves_off + sub.n_trees * stride * 2];
                    let mut acc = 0.0f64;
                    for t in 0..sub.n_trees {
                        let mut idx = 0usize;
                        let sp_tree = &sp_slice[t * depth * 8..(t + 1) * depth * 8];
                        for (d, chunk) in sp_tree.as_chunks::<8>().0.iter().enumerate() {
                            let feat = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                            let border =
                                f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                            if x306[feat] > border {
                                idx |= 1usize << d;
                            }
                        }
                        let lo = (t * stride + idx) * 2;
                        acc +=
                            f16_to_f32(u16::from_le_bytes([lv_slice[lo], lv_slice[lo + 1]])) as f64;
                    }
                    let logit = ((sub.bias as f64) + (sub.scale as f64) * acc).clamp(-30.0, 30.0);
                    surv[j] = 1.0 / (1.0 + (-logit).exp());
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (j, slot) in thresh.iter_mut().enumerate().take(n_th) {
                    *slot = read_f32(b, *thresh_off + j * 4);
                }
                survival_pava_to_grid_cdf(
                    &mut surv[..n_th],
                    &thresh[..n_th],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    out_cdf,
                );
            }
            V4ModelKind::OrdLgbm { thresh_off, subs } => {
                let n_th = subs.len();
                let mut surv = [0.0f64; MAX_V4_THRESH];
                for (j, sub) in subs.iter().enumerate() {
                    let meta_slice = &b[sub.meta_off..sub.meta_off + sub.n_trees * 12];
                    let mut acc = sub.init_score as f64;
                    for m_chunk in meta_slice.as_chunks::<12>().0 {
                        let sp_base =
                            u32::from_le_bytes([m_chunk[0], m_chunk[1], m_chunk[2], m_chunk[3]])
                                as usize;
                        let lv_base =
                            u32::from_le_bytes([m_chunk[4], m_chunk[5], m_chunk[6], m_chunk[7]])
                                as usize;
                        let n_sp = u16::from_le_bytes([m_chunk[8], m_chunk[9]]);
                        if n_sp == 0 {
                            acc += read_f16(b, sub.leaves_off + lv_base * 2) as f64;
                            continue;
                        }
                        let mut cur: i32 = 0;
                        while cur >= 0 {
                            let s_off = sub.splits_off + (sp_base + (cur as usize)) * 16;
                            let feat = read_u16(b, s_off) as usize;
                            let flags = b[s_off + 2];
                            let cw = b[s_off + 3] as usize;
                            let thr_u32 = read_u32(b, s_off + 4);
                            let lref = read_i32(b, s_off + 8);
                            let rref = read_i32(b, s_off + 12);
                            let v = x306[feat];
                            if (flags & 1) != 0 {
                                let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                                let go_l = if iv >= 0 {
                                    let wi = (iv as usize) >> 5;
                                    let bi = (iv as usize) & 31;
                                    wi < cw
                                        && ((read_u32(
                                            b,
                                            sub.bitmasks_off + (thr_u32 as usize + wi) * 4,
                                        ) >> bi)
                                            & 1)
                                            != 0
                                } else {
                                    false
                                };
                                cur = if go_l { lref } else { rref };
                            } else if !v.is_finite() {
                                cur = if (flags & 2) != 0 { lref } else { rref };
                            } else {
                                let thr_f = f32::from_bits(thr_u32);
                                let go_l = if (flags & 4) != 0 {
                                    v < thr_f
                                } else {
                                    v <= thr_f
                                };
                                cur = if go_l { lref } else { rref };
                            }
                        }
                        let leaf_idx = (-(cur + 1)) as usize;
                        acc += read_f16(b, sub.leaves_off + (lv_base + leaf_idx) * 2) as f64;
                    }
                    let logit = acc.clamp(-30.0, 30.0);
                    surv[j] = 1.0 / (1.0 + (-logit).exp());
                }
                let mut thresh = [0.0f32; MAX_V4_THRESH];
                for (j, slot) in thresh.iter_mut().enumerate().take(n_th) {
                    *slot = read_f32(b, *thresh_off + j * 4);
                }
                survival_pava_to_grid_cdf(
                    &mut surv[..n_th],
                    &thresh[..n_th],
                    v4.grid_lo,
                    v4.grid_hi,
                    &v4.grid,
                    out_cdf,
                );
            }
        }
    }

    pub(super) fn predict_v4(
        &self,
        v4: &V4Backend,
        x306: &[f32; N_GBDT_V4],
        sigma: f64,
        mode: V3EvalMode,
    ) -> (f64, f64, f64, f64, f64, f64, f64) {
        let n_grid = v4.grid.len();
        let need_raw = mode != V3EvalMode::NatOnly;
        let need_nat = mode != V3EvalMode::RawPointOnly;
        let mut cdf_raw = [0.0f32; MAX_V4_GRID];
        let mut cdf_nat = [0.0f32; MAX_V4_GRID];
        let mut m_cdf = [0.0f32; MAX_V4_GRID];
        const MAX_SPREAD_MODELS: usize = 16;
        let mut m_meds = [(0.0f64, 0.0f64); MAX_SPREAD_MODELS];
        let mut n_meds = 0usize;

        for (m, model) in v4.models.iter().enumerate() {
            let rw = v4.raw_w[m];
            let nw = v4.nat_w[m];
            let use_raw = need_raw && rw > 1e-6;
            let use_nat = need_nat && nw > 1e-6;
            if !use_raw && !use_nat {
                continue;
            }
            self.eval_v4_model_cdf(v4, model, x306, &mut m_cdf);
            let spread_w = if need_raw {
                if use_raw { rw as f64 } else { 0.0 }
            } else if use_nat {
                nw as f64
            } else {
                0.0
            };
            if spread_w > 0.0 && n_meds < MAX_SPREAD_MODELS {
                let mq = cdf_quantile(&m_cdf[..n_grid], &v4.grid, 0.50);
                if mq.is_finite() {
                    m_meds[n_meds] = (spread_w, mq);
                    n_meds += 1;
                }
            }
            if use_raw && use_nat {
                let tr = v4.raw_temp[m] as f64;
                let wr = rw as f64;
                let tn = v4.nat_temp[m] as f64;
                let wn = nw as f64;
                const LG0_LO: f64 = -11.512915464920228; // ln(1e-5 / (1 - 1e-5))
                const LG0_HI: f64 = 11.512915464920228;
                let lo_r = (wr / (1.0 + (-(LG0_LO * tr).clamp(-30.0, 30.0)).exp())) as f32;
                let hi_r = (wr / (1.0 + (-(LG0_HI * tr).clamp(-30.0, 30.0)).exp())) as f32;
                let lo_n = (wn / (1.0 + (-(LG0_LO * tn).clamp(-30.0, 30.0)).exp())) as f32;
                let hi_n = (wn / (1.0 + (-(LG0_HI * tn).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_raw[g] += lo_r;
                        cdf_nat[g] += lo_n;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_raw[g] += hi_r;
                        cdf_nat[g] += hi_n;
                    } else {
                        let lg0 = (raw_c / (1.0 - raw_c)).ln();
                        let lgr = (lg0 * tr).clamp(-30.0, 30.0);
                        let lgn = (lg0 * tn).clamp(-30.0, 30.0);
                        cdf_raw[g] += (wr / (1.0 + (-lgr).exp())) as f32;
                        cdf_nat[g] += (wn / (1.0 + (-lgn).exp())) as f32;
                    }
                }
            } else if use_raw {
                let t = v4.raw_temp[m] as f64;
                let w = rw as f64;
                const LG0_LO: f64 = -11.512915464920228;
                const LG0_HI: f64 = 11.512915464920228;
                let lo = (w / (1.0 + (-(LG0_LO * t).clamp(-30.0, 30.0)).exp())) as f32;
                let hi = (w / (1.0 + (-(LG0_HI * t).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_raw[g] += lo;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_raw[g] += hi;
                    } else {
                        let lg = ((raw_c / (1.0 - raw_c)).ln() * t).clamp(-30.0, 30.0);
                        cdf_raw[g] += (w / (1.0 + (-lg).exp())) as f32;
                    }
                }
            } else {
                let t = v4.nat_temp[m] as f64;
                let w = nw as f64;
                const LG0_LO: f64 = -11.512915464920228;
                const LG0_HI: f64 = 11.512915464920228;
                let lo = (w / (1.0 + (-(LG0_LO * t).clamp(-30.0, 30.0)).exp())) as f32;
                let hi = (w / (1.0 + (-(LG0_HI * t).clamp(-30.0, 30.0)).exp())) as f32;
                for g in 0..n_grid {
                    let raw_c = m_cdf[g] as f64;
                    if raw_c <= 1e-5 {
                        cdf_nat[g] += lo;
                    } else if raw_c >= 1.0 - 1e-5 {
                        cdf_nat[g] += hi;
                    } else {
                        let lg = ((raw_c / (1.0 - raw_c)).ln() * t).clamp(-30.0, 30.0);
                        cdf_nat[g] += (w / (1.0 + (-lg).exp())) as f32;
                    }
                }
            }
        }

        let family_sigma = if n_meds >= 2 {
            let w_sum: f64 = m_meds[..n_meds].iter().map(|(w, _)| *w).sum();
            if w_sum > 0.0 {
                let mean = m_meds[..n_meds].iter().map(|(w, q)| w * q).sum::<f64>() / w_sum;
                let var = m_meds[..n_meds]
                    .iter()
                    .map(|(w, q)| {
                        let d = q - mean;
                        w * d * d
                    })
                    .sum::<f64>()
                    / w_sum;
                var.max(0.0).sqrt()
            } else {
                0.0
            }
        } else {
            0.0
        };

        let nat_q50 = if need_nat {
            normalize_cdf_inplace(&mut cdf_nat[..n_grid]);
            cdf_quantile(&cdf_nat[..n_grid], &v4.grid, 0.50)
        } else {
            0.0
        };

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
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let qr25 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.25);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
                let qr75 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.75);
                let q25 = (qr25.min(q50 - 0.10) - self.cqr_50 as f64).min(q50 - 0.08);
                let q75 = (qr75.max(q50 + 0.10) + self.cqr_50 as f64).max(q50 + 0.08);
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
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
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
                normalize_cdf_inplace(&mut cdf_raw[..n_grid]);
                let qr10 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.10);
                let qr25 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.25);
                let q50 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.50);
                let qr75 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.75);
                let qr90 = cdf_quantile(&cdf_raw[..n_grid], &v4.grid, 0.90);

                let q25_r = qr25.min(q50 - 0.10);
                let q75_r = qr75.max(q50 + 0.10);
                let q10_r = qr10.min(q25_r);
                let q90_r = qr90.max(q75_r);
                let q25 = (q25_r - self.cqr_50 as f64).min(q50 - 0.08);
                let q75 = (q75_r + self.cqr_50 as f64).max(q50 + 0.08);
                let q10 = (q10_r - self.cqr_80 as f64).min(q25);
                let q90 = (q90_r + self.cqr_80 as f64).max(q75);
                (q50, q25, q75, q10, q90, nat_q50, family_sigma)
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn accumulate_laplace_cdf(
    grid: &[f32],
    g_lo: f64,
    dg: f64,
    inv_dg: f64,
    mu_e: f64,
    inv_be: f64,
    w_ke: f64,
    cdf_acc: &mut [f64; MAX_V4_GRID],
) {
    let n_grid = grid.len();
    let step = (-dg * inv_be).exp();
    let mid_f = ((mu_e - g_lo) * inv_dg).ceil();
    let mid = if mid_f <= 0.0 {
        0usize
    } else if mid_f >= (n_grid as f64) {
        n_grid
    } else {
        mid_f as usize
    };
    if mid > 0 {
        let mut val = 0.5
            * (((grid[mid - 1] as f64) - mu_e) * inv_be)
                .clamp(-25.0, 0.0)
                .exp();
        for g in (0..mid).rev() {
            cdf_acc[g] += w_ke * val;
            val *= step;
            if val < 1e-11 {
                break;
            }
        }
    }
    if mid < n_grid {
        let mut val = 0.5
            * (-(((grid[mid] as f64) - mu_e) * inv_be))
                .clamp(-25.0, 0.0)
                .exp();
        let mut g = mid;
        while g < n_grid {
            cdf_acc[g] += w_ke * (1.0 - val);
            val *= step;
            g += 1;
            if val < 1e-11 {
                for slot in &mut cdf_acc[g..n_grid] {
                    *slot += w_ke;
                }
                break;
            }
        }
    }
}

/// Computes the 24 deterministic v4.1 interaction features purely from `x[0..282]`
/// (bit-exact mirror of `tests/train_pricing_v4.py::append_v4_interactions_row`).
pub(super) fn append_v4_interactions(x282: &[f32; N_GBDT_V3]) -> [f32; N_GBDT_V4] {
    const TE_MED_COLS: [usize; 7] = [268, 270, 273, 275, 276, 278, 280];
    let mut out = [0.0f32; N_GBDT_V4];
    for (dst, &src) in out.iter_mut().zip(x282.iter()) {
        *dst = if src.is_finite() { src } else { 0.0 };
    }
    let ilvl = out[6] as f64;
    let req_lv = out[11] as f64;
    let qual = out[18] as f64;
    let corrupted = out[23] as f64;
    let d_corrupt = out[24] as f64;
    let sanctified = out[25] as f64;
    let fractured = out[27] as f64;
    let desecrated = out[28] as f64;
    let n_exp = out[30] as f64;
    let n_imp = out[31] as f64;
    let n_rune = out[35] as f64;
    let open_aff = out[36] as f64;
    let plus_skills = out[63] as f64;
    let ar = out[70] as f64;
    let ev = out[72] as f64;
    let es = out[74] as f64;
    let is_norm = out[2] as f64;
    let is_magic = out[3] as f64;
    let forgemarked = out[206] as f64;
    let lin_h = out[242] as f64;
    let lin_nat = out[264] as f64;

    let mut te_max = f64::NEG_INFINITY;
    let mut te_sum = 0.0f64;
    for &c in &TE_MED_COLS {
        let vf = out[c] as f64;
        te_max = te_max.max(vf);
        te_sum += vf;
    }
    let te_mean = te_sum / (TE_MED_COLS.len() as f64);
    let mut te_var = 0.0f64;
    for &c in &TE_MED_COLS {
        let d = (out[c] as f64) - te_mean;
        te_var += d * d;
    }
    let te_std = (te_var / (TE_MED_COLS.len() as f64)).max(0.0).sqrt();

    let ilv_n = (ilvl / 84.0).clamp(0.0, 1.2);
    let req_n = (req_lv / 80.0).clamp(0.0, 1.2);
    let is_low_ilv = if ilvl > 0.0 && ilvl < 50.0 { 1.0 } else { 0.0 };
    let is_special = if fractured > 0.5
        || desecrated > 0.5
        || sanctified > 0.5
        || d_corrupt > 0.5
        || forgemarked > 0.5
    {
        1.0
    } else {
        0.0
    };
    let is_plain_low_ilv = is_low_ilv * (1.0 - is_special);
    let is_hi_ilv = if ilvl >= 80.0 { 1.0 } else { 0.0 };
    let def_w_ln = (ar + ev + 2.2 * es).max(0.0).ln_1p();

    let inter: [f32; N_V4_INTER] = [
        ilv_n as f32,
        req_n as f32,
        (ilv_n - req_n) as f32,
        is_low_ilv as f32,
        is_plain_low_ilv as f32,
        is_hi_ilv as f32,
        n_exp as f32,
        open_aff as f32,
        (open_aff * is_hi_ilv) as f32,
        (fractured * is_hi_ilv) as f32,
        desecrated as f32,
        def_w_ln as f32,
        (def_w_ln * ilv_n) as f32,
        plus_skills as f32,
        (plus_skills * ilv_n) as f32,
        (plus_skills * is_plain_low_ilv) as f32,
        (te_max * ilv_n) as f32,
        (te_max * is_plain_low_ilv) as f32,
        (te_mean * ilv_n) as f32,
        te_std as f32,
        (lin_h * ilv_n) as f32,
        ((lin_h - lin_nat) * is_plain_low_ilv) as f32,
        (is_magic + 2.0 * is_norm) as f32,
        ((qual / 20.0) + 0.25 * n_rune + 0.1 * n_imp + 0.5 * corrupted + 0.5 * sanctified) as f32,
    ];
    for (dst, v) in out[N_GBDT_V3..].iter_mut().zip(inter) {
        *dst = if v.is_finite() { v } else { 0.0 };
    }
    out
}

fn pava_nonincreasing_inplace(surv: &mut [f64]) {
    let mut sums = [0.0f64; MAX_V4_THRESH];
    let mut cnts = [0usize; MAX_V4_THRESH];
    let mut len = 0usize;
    for &raw in surv.iter() {
        let v = raw.clamp(1e-6, 1.0 - 1e-6);
        sums[len] = v;
        cnts[len] = 1;
        len += 1;
        while len >= 2
            && (sums[len - 2] / (cnts[len - 2] as f64)) < (sums[len - 1] / (cnts[len - 1] as f64))
        {
            sums[len - 2] += sums[len - 1];
            cnts[len - 2] += cnts[len - 1];
            len -= 1;
        }
    }
    let mut pos = 0usize;
    for b in 0..len {
        let avg = sums[b] / (cnts[b] as f64);
        let c = cnts[b];
        for slot in &mut surv[pos..pos + c] {
            *slot = avg;
        }
        pos += c;
    }
}

pub(super) fn survival_pava_to_grid_cdf(
    surv: &mut [f64],
    thresh: &[f32],
    grid_lo: f32,
    grid_hi: f32,
    grid: &[f32],
    out_cdf: &mut [f32; MAX_V4_GRID],
) {
    pava_nonincreasing_inplace(surv);
    let k = surv.len();
    let n_edges = k + 2;
    let mut edges = [0.0f32; MAX_V4_THRESH + 2];
    let mut cdf_e = [0.0f32; MAX_V4_THRESH + 2];
    edges[0] = grid_lo;
    cdf_e[0] = 0.0;
    for i in 0..k {
        edges[i + 1] = thresh[i];
        cdf_e[i + 1] = (1.0 - surv[i]) as f32;
    }
    edges[k + 1] = grid_hi;
    cdf_e[k + 1] = 1.0;

    let mut ei = 0usize;
    for (g, &gv) in grid.iter().enumerate() {
        while ei + 2 < n_edges && edges[ei + 1] <= gv {
            ei += 1;
        }
        let e0 = edges[ei];
        let e1 = edges[ei + 1];
        let frac = ((gv - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
        out_cdf[g] = cdf_e[ei] + frac * (cdf_e[ei + 1] - cdf_e[ei]);
    }
}

pub(super) fn interp_edges_cdf_to_grid(
    edges: &[f32],
    probs: &[f64],
    grid: &[f32],
    out_cdf: &mut [f32; MAX_V4_GRID],
) {
    let n_bins = probs.len();
    let n_edges = edges.len();
    let mut cdf_e = [0.0f32; MAX_V4_BINS + 1];
    let mut acc = 0.0f64;
    cdf_e[0] = 0.0;
    for i in 0..n_bins {
        acc += probs[i];
        cdf_e[i + 1] = acc as f32;
    }
    cdf_e[n_bins] = 1.0;

    let mut ei = 0usize;
    for (g, &gv) in grid.iter().enumerate() {
        while ei + 2 < n_edges && edges[ei + 1] <= gv {
            ei += 1;
        }
        let e0 = edges[ei];
        let e1 = edges[ei + 1];
        let frac = ((gv - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
        out_cdf[g] = cdf_e[ei] + frac * (cdf_e[ei + 1] - cdf_e[ei]);
    }
}

fn normalize_cdf_inplace(c: &mut [f32]) {
    if c.is_empty() {
        return;
    }
    let mut mx = 0.0f32;
    for v in c.iter_mut() {
        let cl = v.clamp(0.0, 1.0);
        if cl > mx {
            mx = cl;
        }
        *v = mx;
    }
    c[0] = 0.0;
    let last = c.len() - 1;
    c[last] = 1.0;
}

fn cdf_quantile(c: &[f32], grid: &[f32], q: f64) -> f64 {
    let qf = q as f32;
    let n_g = grid.len() - 1;
    let mut n_lt = 0usize;
    for &cv in c {
        if cv < qf {
            n_lt += 1;
        } else {
            break;
        }
    }
    let idx = n_lt.saturating_sub(1).min(n_g - 1);
    let c0 = c[idx] as f64;
    let c1 = c[idx + 1] as f64;
    let frac = ((q - c0) / (c1 - c0).max(1e-6)).clamp(0.0, 1.0);
    (grid[idx] as f64) + frac * ((grid[idx + 1] - grid[idx]) as f64)
}
