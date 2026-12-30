//! Zero-copy 100% safe Rust `POE2M6` two-stage hybrid inference (`predict_v6`):
//! Stage-1 (`ModSetTransformer`, `TabM-V5`, `Ord-CatBoost`) -> 16-dim semantic summary `sem_16`
//! -> Stage-2 Direct & Residual L1/Huber GBDTs on `x336` -> 6-regime probability-gated combiner
//! -> shifted Stage-1 MetaCDF + locally-scaled Split-CQR.

use super::features_pass1::ParsedMod;
use super::format::read_f32;
use super::kernel::{fuse_metacdf_both, fuse_metacdf_one};
use super::v4_cdf::{TabmScratch8, cdf_quantile, normalize_cdf_inplace, survival_pava_to_grid_cdf};
use super::v5_blocks::{ModSetTensor, apply_cqr_v5, build_mod_set_tensor_from_vocab};
use super::v5_cdf::{V5_PAVA_EDGE_HI, V5_PAVA_EDGE_LO, assemble_x320, compute_family_sigma};
use super::v6_format::{MAX_V6_CAND, V6Backend, V6S1Model};
use super::v6_transformer::{ModTransformerOut, V6_N_REGIMES, V6_N_TAILS, eval_mod_transformer};
use super::{
    MAX_V4_GRID, MAX_V4_H, MAX_V4_THRESH, N_GBDT_V3, N_GBDT_V5, N_GBDT_V6, N_SEM_V6, Poe2M3Model,
    V3EvalMode,
};

struct V6S1Outputs {
    cdf_raw: [f32; MAX_V4_GRID],
    cdf_nat: [f32; MAX_V4_GRID],
    tr_a: Option<ModTransformerOut>,
    tr_b: Option<ModTransformerOut>,
    tm_moe_q: [f64; 3],
    q_hl: f64,
    nat_family_sigma: f64,
}

fn average_transformer_outs(
    a: ModTransformerOut,
    b: Option<ModTransformerOut>,
    n_grid: usize,
) -> ModTransformerOut {
    let Some(tb) = b else {
        return a;
    };
    let mut out = a;
    for g in 0..n_grid {
        out.cdf[g] = 0.5 * (out.cdf[g] + tb.cdf[g]);
    }
    out.q50_cdf = 0.5 * (out.q50_cdf + tb.q50_cdf);
    out.q50_l1 = 0.5 * (out.q50_l1 + tb.q50_l1);
    for i in 0..V6_N_REGIMES {
        out.reg_p[i] = 0.5 * (out.reg_p[i] + tb.reg_p[i]);
    }
    for i in 0..V6_N_TAILS {
        out.tail_p[i] = 0.5 * (out.tail_p[i] + tb.tail_p[i]);
    }
    out
}

fn build_sem16(tr_avg: &ModTransformerOut, tm_moe_q: [f64; 3], grid: &[f32]) -> [f32; N_SEM_V6] {
    let n_grid = grid.len();
    let tr_q25 = cdf_quantile(&tr_avg.cdf[..n_grid], grid, 0.25);
    let tr_q75 = cdf_quantile(&tr_avg.cdf[..n_grid], grid, 0.75);
    let mut sem = [0.0f32; N_SEM_V6];
    sem[0] = tr_avg.q50_l1;
    sem[1] = tr_avg.q50_cdf;
    sem[2] = (tr_q75 - tr_q25) as f32;
    sem[3] = tm_moe_q[1] as f32;
    sem[4] = (tm_moe_q[2] - tm_moe_q[0]) as f32;
    sem[5] = sem[0] - sem[3];
    sem[6..12].copy_from_slice(&tr_avg.reg_p);
    sem[12..16].copy_from_slice(&tr_avg.tail_p);
    sem
}

impl Poe2M3Model {
    #[allow(clippy::too_many_arguments)]
    fn eval_v6_s1_model(
        &self,
        v6: &V6Backend,
        model: &V6S1Model,
        x320: &[f32; N_GBDT_V5],
        mods: &ModSetTensor,
        scratch: &mut TabmScratch8,
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) -> Option<ModTransformerOut> {
        let n_grid = v6.grid.len();
        match model {
            V6S1Model::ModTransformer(tr) => {
                let tout = eval_mod_transformer(self.blob, tr, x320, mods, &v6.grid);
                out_cdf[..n_grid].copy_from_slice(&tout.cdf[..n_grid]);
                Some(tout)
            }
            V6S1Model::TabMHlCoral(m) => {
                self.eval_v5_hl_coral(&v6.grid, m, x320, mods, scratch, out_cdf);
                None
            }
            V6S1Model::TabMAutoMoE(m) => {
                self.eval_v5_automoe(
                    &v6.grid, v6.grid_lo, v6.grid_hi, m, x320, mods, scratch, out_cdf,
                );
                None
            }
            V6S1Model::OrdCatBoost {
                depth,
                thresh_off,
                subs,
                splits_ok,
            } => {
                let n_th = subs.len();
                let mut surv = [0.0f64; MAX_V4_THRESH];
                if !self.eval_ord_catboost(*depth, subs, splits_ok, x320, &mut surv) {
                    out_cdf[..n_grid].fill(0.5);
                    return None;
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
                    &v6.grid,
                    out_cdf,
                );
                None
            }
        }
    }

    fn eval_v6_s1_stage(
        &self,
        v6: &V6Backend,
        x320: &[f32; N_GBDT_V5],
        mods: &ModSetTensor,
        mode: V3EvalMode,
    ) -> V6S1Outputs {
        let n_grid = v6.grid.len();
        let need_raw = mode != V3EvalMode::NatOnly;
        let need_raw_cdf = matches!(mode, V3EvalMode::Full | V3EvalMode::RawPointOnly);
        let need_nat = mode != V3EvalMode::RawPointOnly;
        let mut cdf_raw = [0.0f32; MAX_V4_GRID];
        let mut cdf_nat = [0.0f32; MAX_V4_GRID];
        let mut m_cdf = [0.0f32; MAX_V4_GRID];
        let mut scratch = TabmScratch8 {
            h: [[0.0f32; 8]; MAX_V4_H],
            buf: [[0.0f32; 8]; MAX_V4_H],
            xr: [[0.0f32; 8]; MAX_V4_H],
        };
        let mut tr_a = None;
        let mut tr_b = None;
        let mut tm_moe_q = [0.0f64; 3];
        let mut q_hl = 0.0f64;
        let mut nat_meds = [(0.0f64, 0.0f64); 16];
        let mut n_nat_meds = 0usize;

        for (idx, model) in v6.s1_models.iter().enumerate() {
            let rw = v6.raw_w[idx];
            let nw = v6.nat_w[idx];
            let use_raw = need_raw_cdf && rw > 1e-6;
            let use_nat = need_nat && nw > 1e-6;
            let need_sem = need_raw
                && (idx == v6.tr_a
                    || v6.tr_b == Some(idx)
                    || idx == v6.tabm_moe_idx
                    || idx == v6.tabm_hl_idx);
            if !use_raw && !use_nat && !need_sem {
                continue;
            }
            let tout = self.eval_v6_s1_model(v6, model, x320, mods, &mut scratch, &mut m_cdf);
            if idx == v6.tr_a {
                tr_a = tout;
            } else if v6.tr_b == Some(idx) {
                tr_b = tout;
            }
            if need_raw && idx == v6.tabm_moe_idx {
                tm_moe_q = [
                    cdf_quantile(&m_cdf[..n_grid], &v6.grid, 0.25),
                    cdf_quantile(&m_cdf[..n_grid], &v6.grid, 0.50),
                    cdf_quantile(&m_cdf[..n_grid], &v6.grid, 0.75),
                ];
            }
            if need_raw && idx == v6.tabm_hl_idx {
                q_hl = cdf_quantile(&m_cdf[..n_grid], &v6.grid, 0.50);
            }
            if !need_raw && use_nat && n_nat_meds < nat_meds.len() {
                let mq = cdf_quantile(&m_cdf[..n_grid], &v6.grid, 0.50);
                if mq.is_finite() {
                    nat_meds[n_nat_meds] = (nw as f64, mq);
                    n_nat_meds += 1;
                }
            }
            if use_raw && use_nat {
                fuse_metacdf_both(
                    &m_cdf[..n_grid],
                    &mut cdf_raw[..n_grid],
                    &mut cdf_nat[..n_grid],
                    rw,
                    v6.raw_temp[idx],
                    nw,
                    v6.nat_temp[idx],
                );
            } else if use_raw {
                fuse_metacdf_one(
                    &m_cdf[..n_grid],
                    &mut cdf_raw[..n_grid],
                    rw,
                    v6.raw_temp[idx],
                );
            } else if use_nat {
                fuse_metacdf_one(
                    &m_cdf[..n_grid],
                    &mut cdf_nat[..n_grid],
                    nw,
                    v6.nat_temp[idx],
                );
            }
        }
        V6S1Outputs {
            cdf_raw,
            cdf_nat,
            tr_a,
            tr_b,
            tm_moe_q,
            q_hl,
            nat_family_sigma: compute_family_sigma(&nat_meds[..n_nat_meds]),
        }
    }

    fn eval_v6_s2_and_gate(
        &self,
        v6: &V6Backend,
        x320: &[f32; N_GBDT_V5],
        tr_avg: &ModTransformerOut,
        tm_moe_q: [f64; 3],
        q_hl: f64,
    ) -> (f64, f64) {
        let sem16 = build_sem16(tr_avg, tm_moe_q, &v6.grid);
        let y_anc = 0.5 * sem16[0] + 0.5 * sem16[3];
        let mut x336 = [0.0f32; N_GBDT_V6];
        x336[..N_GBDT_V5].copy_from_slice(x320);
        x336[N_GBDT_V5..].copy_from_slice(&sem16);

        let mut p_cand = [0.0f32; MAX_V6_CAND];
        p_cand[0] = sem16[0];
        p_cand[1] = sem16[1];
        p_cand[2] = sem16[3];
        p_cand[3] = q_hl as f32;

        let mut spread = [(0.0f64, 0.0f64); MAX_V6_CAND];
        let mut n_sp = 0usize;
        for &val in &[sem16[0] as f64, sem16[3] as f64, q_hl] {
            if val.is_finite() && n_sp < spread.len() {
                spread[n_sp] = (1.0, val);
                n_sp += 1;
            }
        }
        for (i, s2) in v6.s2_models.iter().enumerate() {
            let mut p = self.eval_booster(s2.booster, &x336) as f32;
            if (s2.flags & 1) != 0 {
                p += y_anc;
            }
            p_cand[4 + i] = p;
            let pf = p as f64;
            if pf.is_finite() && n_sp < spread.len() {
                spread[n_sp] = (1.0, pf);
                n_sp += 1;
            }
        }

        let mut q50_raw = 0.0f64;
        for r in 0..v6.n_reg {
            let mut pr = v6.gate_b[r] as f64;
            let row_off = r * v6.n_cand;
            for m in 0..v6.n_cand {
                pr += (v6.gate_w[row_off + m] as f64) * (p_cand[m] as f64);
            }
            q50_raw += (tr_avg.reg_p[r] as f64) * pr;
        }
        (q50_raw, compute_family_sigma(&spread[..n_sp]))
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_v6_quantiles(
        &self,
        v6: &V6Backend,
        cdf_raw: &mut [f32],
        q50_raw: f64,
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
            V3EvalMode::PointOnly => {
                let half50 = (0.6745 * sigma).max(0.08);
                let half80 = (1.2816 * sigma).max(half50);
                (
                    q50_raw,
                    q50_raw - half50,
                    q50_raw + half50,
                    q50_raw - half80,
                    q50_raw + half80,
                    nat_q50,
                    family_sigma,
                )
            }
            V3EvalMode::RawPointOnly => {
                normalize_cdf_inplace(cdf_raw);
                let qr25 = cdf_quantile(cdf_raw, &v6.grid, 0.25);
                let qr50 = cdf_quantile(cdf_raw, &v6.grid, 0.50);
                let qr75 = cdf_quantile(cdf_raw, &v6.grid, 0.75);
                let delta = q50_raw - qr50;
                let (_, q25, q50, q75, _) = apply_cqr_v5(
                    [
                        qr25 + delta,
                        qr25 + delta,
                        q50_raw,
                        qr75 + delta,
                        qr75 + delta,
                    ],
                    ilvl,
                    ref_div,
                    &v6.cqr,
                );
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
            V3EvalMode::Full => {
                normalize_cdf_inplace(cdf_raw);
                let qr_cdf = [
                    cdf_quantile(cdf_raw, &v6.grid, 0.10),
                    cdf_quantile(cdf_raw, &v6.grid, 0.25),
                    cdf_quantile(cdf_raw, &v6.grid, 0.50),
                    cdf_quantile(cdf_raw, &v6.grid, 0.75),
                    cdf_quantile(cdf_raw, &v6.grid, 0.90),
                ];
                let delta = q50_raw - qr_cdf[2];
                let qr_shifted = [
                    qr_cdf[0] + delta,
                    qr_cdf[1] + delta,
                    q50_raw,
                    qr_cdf[3] + delta,
                    qr_cdf[4] + delta,
                ];
                let (q10, q25, q50, q75, q90) = apply_cqr_v5(qr_shifted, ilvl, ref_div, &v6.cqr);
                (q50, q25, q75, q10, q90, nat_q50, family_sigma)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn predict_v6(
        &self,
        v6: &V6Backend,
        x282: &[f32; N_GBDT_V3],
        extra10: &[f32; 10],
        cat: &str,
        parsed_mods: &[ParsedMod],
        sigma: f64,
        mode: V3EvalMode,
    ) -> (f64, f64, f64, f64, f64, f64, f64) {
        let x320 = assemble_x320(x282, extra10);
        let mods = build_mod_set_tensor_from_vocab(
            self,
            v6.mod_vocab_off,
            v6.mod_vocab_count,
            cat,
            parsed_mods,
        );
        let n_grid = v6.grid.len();
        let mut s1 = self.eval_v6_s1_stage(v6, &x320, &mods, mode);
        let nat_q50 = if mode != V3EvalMode::RawPointOnly {
            normalize_cdf_inplace(&mut s1.cdf_nat[..n_grid]);
            cdf_quantile(&s1.cdf_nat[..n_grid], &v6.grid, 0.50)
        } else {
            0.0
        };
        if mode == V3EvalMode::NatOnly {
            return self.finalize_v6_quantiles(
                v6,
                &mut s1.cdf_raw[..n_grid],
                nat_q50,
                nat_q50,
                x320[6] as f64,
                sigma,
                s1.nat_family_sigma,
                mode,
            );
        }
        let tr_avg = average_transformer_outs(
            s1.tr_a.expect("validated ModSetTransformer tr_a"),
            s1.tr_b,
            n_grid,
        );
        let (q50_raw, family_sigma) =
            self.eval_v6_s2_and_gate(v6, &x320, &tr_avg, s1.tm_moe_q, s1.q_hl);
        self.finalize_v6_quantiles(
            v6,
            &mut s1.cdf_raw[..n_grid],
            q50_raw,
            nat_q50,
            x320[6] as f64,
            sigma,
            family_sigma,
            mode,
        )
    }
}
