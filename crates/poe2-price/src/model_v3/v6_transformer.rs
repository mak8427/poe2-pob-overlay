//! Zero-copy 100% safe Rust `POE2M6` `ModSetTransformer` (`KIND_MOD_TRANSFORMER_V6 = 30`)
//! evaluator with row-wise FP16 decode reuse and active-token compaction.

use super::format::read_f32;
use super::kernel::f16_to_f32;
use super::kernel_v6::{linear_f16_tokens_fast, linear_f16_vec_fast};
use super::v4_cdf::{cdf_quantile, interp_edges_cdf_to_grid};
use super::v5_blocks::{MAX_DEEPSETS_MODS, MAX_PLE_OUT, ModSetTensor, PleBlockOff, eval_ple};
use super::{MAX_V4_BINS, MAX_V4_GRID, N_GBDT_V5};

pub(super) const MAX_TR_CAT_DIM: usize = 64;
pub(super) const MAX_TR_MOD_EMB: usize = 64;
pub(super) const MAX_TR_D_MODEL: usize = 128;
pub(super) const MAX_TR_HEADS: usize = 16;
pub(super) const MAX_TR_LAYERS: usize = 8;
pub(super) const MAX_TR_D_FF: usize = 512;
pub(super) const MAX_TR_D_TAB: usize = 768;
pub(super) const MAX_TR_MOD_IN: usize = 128;
pub(super) const MAX_TR_FUSE_IN: usize = 1024;
pub(super) const MAX_TR_SEQ: usize = 1 + MAX_DEEPSETS_MODS;
pub(super) const V6_N_REGIMES: usize = 6;
pub(super) const V6_N_TAILS: usize = 4;

#[derive(Debug, Clone, Copy)]
pub(super) struct TransformerBlockOff {
    pub(super) ln1_w: usize,
    pub(super) ln1_b: usize,
    pub(super) qkv_w: usize,
    pub(super) qkv_b: usize,
    pub(super) proj_w: usize,
    pub(super) proj_b: usize,
    pub(super) ln2_w: usize,
    pub(super) ln2_b: usize,
    pub(super) ff1_w: usize,
    pub(super) ff1_b: usize,
    pub(super) ff2_w: usize,
    pub(super) ff2_b: usize,
}

#[derive(Debug)]
pub(super) struct ModSetTransformerOff {
    pub(super) d_num: usize,
    pub(super) n_cats: usize,
    pub(super) cat_dim: usize,
    pub(super) mod_vocab: usize,
    pub(super) mod_emb_dim: usize,
    pub(super) d_model: usize,
    pub(super) n_heads: usize,
    pub(super) d_ff: usize,
    pub(super) n_hl: usize,
    pub(super) d_tab: usize,
    pub(super) mu_off: usize,
    pub(super) inv_sd_off: usize,
    pub(super) edges_off: usize,
    pub(super) ple: PleBlockOff,
    pub(super) cat_emb_off: usize,
    pub(super) te0_w: usize,
    pub(super) te0_b: usize,
    pub(super) te1_w: usize,
    pub(super) te1_b: usize,
    pub(super) te4_w: usize,
    pub(super) te4_b: usize,
    pub(super) te5_w: usize,
    pub(super) te5_b: usize,
    pub(super) cls_w: usize,
    pub(super) cls_b: usize,
    pub(super) mod_emb_off: usize,
    pub(super) mp0_w: usize,
    pub(super) mp0_b: usize,
    pub(super) mp1_w: usize,
    pub(super) mp1_b: usize,
    pub(super) blocks: Vec<TransformerBlockOff>,
    pub(super) tr_ln_w: usize,
    pub(super) tr_ln_b: usize,
    pub(super) fu0_w: usize,
    pub(super) fu0_b: usize,
    pub(super) fu1_w: usize,
    pub(super) fu1_b: usize,
    pub(super) fu4_w: usize,
    pub(super) fu4_b: usize,
    pub(super) fu5_w: usize,
    pub(super) fu5_b: usize,
    pub(super) hl_w: usize,
    pub(super) hl_b: usize,
    pub(super) l1_w: usize,
    pub(super) l1_b: usize,
    pub(super) reg_w: usize,
    pub(super) reg_b: usize,
    pub(super) tail_w: usize,
    pub(super) tail_b: usize,
}

#[derive(Debug, Clone)]
pub(super) struct ModTransformerOut {
    pub(super) cdf: [f32; MAX_V4_GRID],
    pub(super) q50_cdf: f32,
    pub(super) q50_l1: f32,
    pub(super) reg_p: [f32; V6_N_REGIMES],
    pub(super) tail_p: [f32; V6_N_TAILS],
}

#[inline]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

#[inline]
fn decode_f16_row(blob: &[u8], off: usize, dst: &mut [f32]) {
    let (pairs, _) = blob[off..off + dst.len() * 2].as_chunks::<2>();
    for (slot, &pair) in dst.iter_mut().zip(pairs.iter()) {
        *slot = f16_to_f32(u16::from_le_bytes(pair));
    }
}

fn linear_f16_vec(
    blob: &[u8],
    w_off: usize,
    b_off: usize,
    x: &[f32],
    out: &mut [f32],
    _w_row: &mut [f32],
) {
    linear_f16_vec_fast(blob, w_off, b_off, x, out);
}

/// Multiplies `t_len` token vectors (`xs[0..t_len][0..d_in]`) by the same FP16 matrix
/// `W[d_out, d_in]`, decoding each FP16 weight row ONCE across all active tokens.
#[allow(clippy::too_many_arguments)]
fn linear_f16_tokens<const IN_CAP: usize, const OUT_CAP: usize>(
    blob: &[u8],
    w_off: usize,
    b_off: usize,
    xs: &[[f32; IN_CAP]],
    t_len: usize,
    d_in: usize,
    d_out: usize,
    outs: &mut [[f32; OUT_CAP]],
    add_residual: bool,
    w_row: &mut [f32],
) {
    linear_f16_tokens_fast(
        blob,
        w_off,
        b_off,
        xs,
        t_len,
        d_in,
        d_out,
        outs,
        add_residual,
        w_row,
    );
}

fn linear_f32_vec(blob: &[u8], w_off: usize, b_off: usize, x: &[f32], out: &mut [f32]) {
    let d_in = x.len();
    for (r, slot) in out.iter_mut().enumerate() {
        let base = w_off + r * d_in * 4;
        let mut acc = read_f32(blob, b_off + r * 4) as f64;
        for (c, &xv) in x.iter().enumerate() {
            acc += (read_f32(blob, base + c * 4) as f64) * (xv as f64);
        }
        *slot = acc as f32;
    }
}

#[inline]
fn layernorm_inplace(blob: &[u8], w_off: usize, b_off: usize, x: &mut [f32], apply_silu: bool) {
    let n = x.len();
    let inv_n = 1.0 / (n as f64);
    let mut sum = 0.0f64;
    for &v in x.iter() {
        sum += v as f64;
    }
    let mu = sum * inv_n;
    let mut var = 0.0f64;
    for &v in x.iter() {
        let d = (v as f64) - mu;
        var += d * d;
    }
    let inv_sd = 1.0 / (var * inv_n + 1e-5).sqrt();
    for (i, slot) in x.iter_mut().enumerate() {
        let w = read_f32(blob, w_off + i * 4) as f64;
        let b = read_f32(blob, b_off + i * 4) as f64;
        let y = ((*slot as f64) - mu) * inv_sd * w + b;
        *slot = if apply_silu {
            (y / (1.0 + (-y.clamp(-30.0, 30.0)).exp())) as f32
        } else {
            y as f32
        };
    }
}

#[inline]
fn softmax_f64(logits: &[f32], probs: &mut [f64]) {
    let mut mx = f64::NEG_INFINITY;
    for &v in logits {
        mx = mx.max(v as f64);
    }
    let mut sum = 0.0f64;
    for (p, &v) in probs.iter_mut().zip(logits.iter()) {
        let e = ((v as f64) - mx).exp();
        *p = e;
        sum += e;
    }
    let inv_s = 1.0 / sum.max(1e-12);
    for p in probs.iter_mut() {
        *p *= inv_s;
    }
}

fn eval_tab_and_mod_tokens(
    blob: &[u8],
    m: &ModSetTransformerOff,
    x320: &[f32; N_GBDT_V5],
    mods: &ModSetTensor,
    th: &mut [f32; 256],
    seq: &mut [[f32; MAX_TR_D_MODEL]; MAX_TR_SEQ],
    w_row: &mut [f32; MAX_TR_FUSE_IN],
) -> usize {
    let cid = if x320[0].is_finite() {
        (x320[0].round() as i64).clamp(0, (m.n_cats - 1) as i64) as usize
    } else {
        0
    };
    let mut tab_in = [0.0f32; MAX_TR_D_TAB];
    for (i, slot) in tab_in.iter_mut().enumerate().take(m.d_num) {
        let xi = if x320[i + 1].is_finite() {
            x320[i + 1]
        } else {
            0.0
        };
        let z = (xi - read_f32(blob, m.mu_off + i * 4)) * read_f32(blob, m.inv_sd_off + i * 4);
        *slot = if z.is_finite() {
            z.clamp(-8.0, 8.0)
        } else {
            0.0
        };
    }
    let mut cat_vec = [0.0f32; MAX_TR_CAT_DIM];
    decode_f16_row(
        blob,
        m.cat_emb_off + cid * m.cat_dim * 2,
        &mut cat_vec[..m.cat_dim],
    );
    tab_in[m.d_num..m.d_num + m.cat_dim].copy_from_slice(&cat_vec[..m.cat_dim]);

    let mut ple_buf = [0.0f32; MAX_PLE_OUT];
    let n_ple = eval_ple(blob, m.ple, &x320[1..], &mut ple_buf);
    tab_in[m.d_num + m.cat_dim..m.d_num + m.cat_dim + n_ple].copy_from_slice(&ple_buf[..n_ple]);

    let mut th0 = [0.0f32; 256];
    linear_f16_vec(blob, m.te0_w, m.te0_b, &tab_in[..m.d_tab], &mut th0, w_row);
    layernorm_inplace(blob, m.te1_w, m.te1_b, &mut th0, true);
    linear_f16_vec(blob, m.te4_w, m.te4_b, &th0, th, w_row);
    layernorm_inplace(blob, m.te5_w, m.te5_b, th, true);

    linear_f16_vec(blob, m.cls_w, m.cls_b, th, &mut seq[0][..m.d_model], w_row);

    // Compact strictly valid mod tokens (`mask > 0.5`); masked-out keys have exact 0.0 weight.
    let d_mod_in = m.mod_emb_dim + 6 + m.cat_dim;
    let mut mod_ins = [[0.0f32; MAX_TR_MOD_IN]; MAX_DEEPSETS_MODS];
    let mut n_valid = 0usize;
    for j in 0..MAX_DEEPSETS_MODS {
        if mods.feats[j][5] <= 0.5 {
            continue;
        }
        let mid = (mods.ids[j] as usize).min(m.mod_vocab - 1);
        decode_f16_row(
            blob,
            m.mod_emb_off + mid * m.mod_emb_dim * 2,
            &mut mod_ins[n_valid][..m.mod_emb_dim],
        );
        mod_ins[n_valid][m.mod_emb_dim..m.mod_emb_dim + 6].copy_from_slice(&mods.feats[j]);
        mod_ins[n_valid][m.mod_emb_dim + 6..d_mod_in].copy_from_slice(&cat_vec[..m.cat_dim]);
        n_valid += 1;
    }
    if n_valid > 0 {
        linear_f16_tokens(
            blob,
            m.mp0_w,
            m.mp0_b,
            &mod_ins[..n_valid],
            n_valid,
            d_mod_in,
            m.d_model,
            &mut seq[1..1 + n_valid],
            false,
            w_row,
        );
        for tok in seq.iter_mut().skip(1).take(n_valid) {
            layernorm_inplace(blob, m.mp1_w, m.mp1_b, &mut tok[..m.d_model], true);
        }
    }
    n_valid
}

#[allow(clippy::too_many_arguments)]
fn eval_transformer_block(
    blob: &[u8],
    blk: &TransformerBlockOff,
    d_model: usize,
    n_heads: usize,
    d_ff: usize,
    t_len: usize,
    seq: &mut [[f32; MAX_TR_D_MODEL]; MAX_TR_SEQ],
    w_row: &mut [f32; MAX_TR_FUSE_IN],
) {
    let d_head = d_model / n_heads;
    let scale = 1.0f32 / (d_head as f32).sqrt();

    let mut norm_buf = [[0.0f32; MAX_TR_D_MODEL]; MAX_TR_SEQ];
    for t in 0..t_len {
        norm_buf[t][..d_model].copy_from_slice(&seq[t][..d_model]);
        layernorm_inplace(
            blob,
            blk.ln1_w,
            blk.ln1_b,
            &mut norm_buf[t][..d_model],
            false,
        );
    }

    let mut qkv = [[0.0f32; 3 * MAX_TR_D_MODEL]; MAX_TR_SEQ];
    linear_f16_tokens(
        blob,
        blk.qkv_w,
        blk.qkv_b,
        &norm_buf[..t_len],
        t_len,
        d_model,
        3 * d_model,
        &mut qkv[..t_len],
        false,
        w_row,
    );

    let mut att_out = [[0.0f32; MAX_TR_D_MODEL]; MAX_TR_SEQ];
    let mut scores = [0.0f32; MAX_TR_SEQ];
    let mut weights = [0.0f64; MAX_TR_SEQ];
    for h in 0..n_heads {
        let h_off = h * d_head;
        let k_off = d_model + h_off;
        let v_off = 2 * d_model + h_off;
        for tq in 0..t_len {
            let q_vec = &qkv[tq][h_off..h_off + d_head];
            for tk in 0..t_len {
                scores[tk] = dot_f32(q_vec, &qkv[tk][k_off..k_off + d_head]) * scale;
            }
            softmax_f64(&scores[..t_len], &mut weights[..t_len]);
            let dst = &mut att_out[tq][h_off..h_off + d_head];
            dst.fill(0.0);
            for tk in 0..t_len {
                let w = weights[tk] as f32;
                let v_vec = &qkv[tk][v_off..v_off + d_head];
                for d in 0..d_head {
                    dst[d] += w * v_vec[d];
                }
            }
        }
    }

    linear_f16_tokens(
        blob,
        blk.proj_w,
        blk.proj_b,
        &att_out[..t_len],
        t_len,
        d_model,
        d_model,
        &mut seq[..t_len],
        true,
        w_row,
    );

    for t in 0..t_len {
        norm_buf[t][..d_model].copy_from_slice(&seq[t][..d_model]);
        layernorm_inplace(
            blob,
            blk.ln2_w,
            blk.ln2_b,
            &mut norm_buf[t][..d_model],
            false,
        );
    }
    let mut ff_hidden = [[0.0f32; MAX_TR_D_FF]; MAX_TR_SEQ];
    linear_f16_tokens(
        blob,
        blk.ff1_w,
        blk.ff1_b,
        &norm_buf[..t_len],
        t_len,
        d_model,
        d_ff,
        &mut ff_hidden[..t_len],
        false,
        w_row,
    );
    for tok in ff_hidden.iter_mut().take(t_len) {
        for slot in tok.iter_mut().take(d_ff) {
            let x = *slot as f64;
            *slot = (x / (1.0 + (-x.clamp(-30.0, 30.0)).exp())) as f32;
        }
    }
    linear_f16_tokens(
        blob,
        blk.ff2_w,
        blk.ff2_b,
        &ff_hidden[..t_len],
        t_len,
        d_ff,
        d_model,
        &mut seq[..t_len],
        true,
        w_row,
    );
}

#[allow(clippy::too_many_arguments)]
fn eval_fuse_and_heads(
    blob: &[u8],
    m: &ModSetTransformerOff,
    th: &[f32; 256],
    seq: &[[f32; MAX_TR_D_MODEL]; MAX_TR_SEQ],
    n_valid: usize,
    grid: &[f32],
    w_row: &mut [f32; MAX_TR_FUSE_IN],
) -> ModTransformerOut {
    let d = m.d_model;
    let d_fuse = 256 + 3 * d;
    let mut fuse_in = [0.0f32; MAX_TR_FUSE_IN];
    fuse_in[..256].copy_from_slice(th);
    fuse_in[256..256 + d].copy_from_slice(&seq[0][..d]);

    if n_valid > 0 {
        let inv_v = 1.0f32 / (n_valid as f32);
        let init_max = if n_valid < MAX_DEEPSETS_MODS {
            -1e4f32
        } else {
            f32::NEG_INFINITY
        };
        for j in 0..d {
            let mut sum = 0.0f32;
            let mut mx = init_max;
            for tok in seq.iter().skip(1).take(n_valid) {
                let v = tok[j];
                sum += v;
                mx = mx.max(v);
            }
            fuse_in[256 + d + j] = sum * inv_v;
            fuse_in[256 + 2 * d + j] = mx;
        }
    }

    let mut f0 = [0.0f32; 256];
    linear_f16_vec(blob, m.fu0_w, m.fu0_b, &fuse_in[..d_fuse], &mut f0, w_row);
    layernorm_inplace(blob, m.fu1_w, m.fu1_b, &mut f0, true);
    let mut fh = [0.0f32; 192];
    linear_f16_vec(blob, m.fu4_w, m.fu4_b, &f0, &mut fh, w_row);
    layernorm_inplace(blob, m.fu5_w, m.fu5_b, &mut fh, true);

    let mut hl_logits = [0.0f32; MAX_V4_BINS];
    linear_f32_vec(blob, m.hl_w, m.hl_b, &fh, &mut hl_logits[..m.n_hl]);
    let mut p_hl = [0.0f64; MAX_V4_BINS];
    softmax_f64(&hl_logits[..m.n_hl], &mut p_hl[..m.n_hl]);

    let mut edges = [0.0f32; MAX_V4_BINS + 1];
    for (j, slot) in edges.iter_mut().enumerate().take(m.n_hl + 1) {
        *slot = read_f32(blob, m.edges_off + j * 4);
    }
    let mut cdf = [0.0f32; MAX_V4_GRID];
    interp_edges_cdf_to_grid(&edges[..=m.n_hl], &p_hl[..m.n_hl], grid, &mut cdf);
    let q50_cdf = cdf_quantile(&cdf[..grid.len()], grid, 0.50) as f32;

    let mut l1_out = [0.0f32; 1];
    linear_f32_vec(blob, m.l1_w, m.l1_b, &fh, &mut l1_out);

    let mut reg_logits = [0.0f32; V6_N_REGIMES];
    linear_f32_vec(blob, m.reg_w, m.reg_b, &fh, &mut reg_logits);
    let mut reg_p64 = [0.0f64; V6_N_REGIMES];
    softmax_f64(&reg_logits, &mut reg_p64);
    let mut reg_p = [0.0f32; V6_N_REGIMES];
    for i in 0..V6_N_REGIMES {
        reg_p[i] = reg_p64[i] as f32;
    }

    let mut tail_logits = [0.0f32; V6_N_TAILS];
    linear_f32_vec(blob, m.tail_w, m.tail_b, &fh, &mut tail_logits);
    let mut tail_p = [0.0f32; V6_N_TAILS];
    for i in 0..V6_N_TAILS {
        let z = (tail_logits[i] as f64).clamp(-30.0, 30.0);
        tail_p[i] = (1.0 / (1.0 + (-z).exp())) as f32;
    }

    ModTransformerOut {
        cdf,
        q50_cdf,
        q50_l1: l1_out[0],
        reg_p,
        tail_p,
    }
}

pub(super) fn eval_mod_transformer(
    blob: &[u8],
    m: &ModSetTransformerOff,
    x320: &[f32; N_GBDT_V5],
    mods: &ModSetTensor,
    grid: &[f32],
) -> ModTransformerOut {
    let mut th = [0.0f32; 256];
    let mut seq = [[0.0f32; MAX_TR_D_MODEL]; MAX_TR_SEQ];
    let mut w_row = [0.0f32; MAX_TR_FUSE_IN];
    let n_valid = eval_tab_and_mod_tokens(blob, m, x320, mods, &mut th, &mut seq, &mut w_row);
    let t_len = 1 + n_valid;

    for blk in &m.blocks {
        eval_transformer_block(
            blob, blk, m.d_model, m.n_heads, m.d_ff, t_len, &mut seq, &mut w_row,
        );
    }
    for tok in seq.iter_mut().take(t_len) {
        layernorm_inplace(blob, m.tr_ln_w, m.tr_ln_b, &mut tok[..m.d_model], false);
    }
    eval_fuse_and_heads(blob, m, &th, &seq, n_valid, grid, &mut w_row)
}
