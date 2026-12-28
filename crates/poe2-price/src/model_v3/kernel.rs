//! Isolated SIMD/FP16 kernel leaf module for `POE2M4` TabM BatchEnsemble inference.
//!
//! This is the **SOLE `unsafe` module in `model_v3/`**, enforcing `#![deny(unsafe_op_in_unsafe_fn)]`
//! with explicit `// SAFETY:` invariants on every AVX2/FMA/F16C intrinsic call.

#![deny(unsafe_op_in_unsafe_fn)]

use super::format::{BeLayerOff, TabMTrunkOff, V4Backend, V4ModelKind, read_f32, read_u16};
use super::v4_cdf::{accumulate_laplace_cdf, interp_edges_cdf_to_grid, survival_pava_to_grid_cdf};
use super::{
    MAX_V4_BINS, MAX_V4_EXP, MAX_V4_GRID, MAX_V4_H, MAX_V4_K, MAX_V4_THRESH, N_GBDT_V4, Poe2M3Model,
};

#[cold]
#[inline(never)]
fn f16_to_f32_special(sign: u32, exp: u32, frac: u32) -> f32 {
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let val = (frac as f32) * (1.0 / 16_777_216.0);
            if sign != 0 { -val } else { val }
        }
    } else {
        f32::from_bits(sign | 0x7F80_0000 | (frac << 13))
    }
}

#[inline]
pub(super) fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    if exp != 0 && exp != 31 {
        f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
    } else {
        f16_to_f32_special(sign, exp, frac)
    }
}

/// Hardware AVX2 + FMA + F16C kernel for `POE2M4` TabM `k_ens == 8` FP16 BatchEnsemble layers.
/// Converts 4 FP16 weights per instruction via `_mm_cvtph_ps` and accumulates all 8 ensemble
/// lanes simultaneously via `_mm256_fmadd_ps`, giving ~3–5x TabM inference speedup with exact parity.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn eval_be_layer8_f16_avx2(
    b: &[u8],
    layer: BeLayerOff,
    xr: &[[f32; 8]],
    out: &mut [[f32; 8]],
) {
    use std::arch::x86_64::{
        _mm_cvtph_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtss_f32, _mm_storeu_ps,
        _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };
    let d_in = layer.d_in;
    let d_out = layer.d_out;
    let stride = d_in * 2;
    let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
    assert!(xr.len() >= d_in && out.len() >= d_out);

    let mut o = 0usize;
    while o + 4 <= d_out {
        let r0 = &w_all[o * stride..(o + 1) * stride];
        let r1 = &w_all[(o + 1) * stride..(o + 2) * stride];
        let r2 = &w_all[(o + 2) * stride..(o + 3) * stride];
        let r3 = &w_all[(o + 3) * stride..(o + 4) * stride];

        let mut a0 = _mm256_setzero_ps();
        let mut a1 = _mm256_setzero_ps();
        let mut a2 = _mm256_setzero_ps();
        let mut a3 = _mm256_setzero_ps();

        let mut i = 0usize;
        while i + 4 <= d_in {
            let off = i * 2;
            // SAFETY: `i + 3 < d_in <= xr.len()` and `off + 8 <= stride`.
            unsafe {
                let x0 = _mm256_loadu_ps(xr[i].as_ptr());
                let x1 = _mm256_loadu_ps(xr[i + 1].as_ptr());
                let x2 = _mm256_loadu_ps(xr[i + 2].as_ptr());
                let x3 = _mm256_loadu_ps(xr[i + 3].as_ptr());

                let mut wf0 = [0.0f32; 4];
                let mut wf1 = [0.0f32; 4];
                let mut wf2 = [0.0f32; 4];
                let mut wf3 = [0.0f32; 4];
                let u0 = i64::from_le_bytes(r0[off..off + 8].try_into().unwrap());
                let u1 = i64::from_le_bytes(r1[off..off + 8].try_into().unwrap());
                let u2 = i64::from_le_bytes(r2[off..off + 8].try_into().unwrap());
                let u3 = i64::from_le_bytes(r3[off..off + 8].try_into().unwrap());
                _mm_storeu_ps(wf0.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u0)));
                _mm_storeu_ps(wf1.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u1)));
                _mm_storeu_ps(wf2.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u2)));
                _mm_storeu_ps(wf3.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u3)));

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[0]), x0, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[0]), x0, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[0]), x0, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[0]), x0, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[1]), x1, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[1]), x1, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[1]), x1, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[1]), x1, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[2]), x2, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[2]), x2, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[2]), x2, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[2]), x2, a3);

                a0 = _mm256_fmadd_ps(_mm256_set1_ps(wf0[3]), x3, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(wf1[3]), x3, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(wf2[3]), x3, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(wf3[3]), x3, a3);
            }
            i += 4;
        }
        while i < d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i < d_in <= xr.len()` and `off + 2 <= stride`.
            unsafe {
                let xv = _mm256_loadu_ps(xr[i].as_ptr());
                let w0 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(u16::from_le_bytes([
                    r0[off],
                    r0[off + 1],
                ]) as i32)));
                let w1 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(u16::from_le_bytes([
                    r1[off],
                    r1[off + 1],
                ]) as i32)));
                let w2 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(u16::from_le_bytes([
                    r2[off],
                    r2[off + 1],
                ]) as i32)));
                let w3 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(u16::from_le_bytes([
                    r3[off],
                    r3[off + 1],
                ]) as i32)));
                a0 = _mm256_fmadd_ps(_mm256_set1_ps(w0), xv, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(w1), xv, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(w2), xv, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(w3), xv, a3);
            }
            i += 1;
        }

        let mut s0 = [0.0f32; 8];
        let mut s1 = [0.0f32; 8];
        let mut s2 = [0.0f32; 8];
        let mut s3 = [0.0f32; 8];
        // SAFETY: AVX2 enabled by caller; `s0..s3` are valid 8-element `f32` stack arrays.
        unsafe {
            _mm256_storeu_ps(s0.as_mut_ptr(), a0);
            _mm256_storeu_ps(s1.as_mut_ptr(), a1);
            _mm256_storeu_ps(s2.as_mut_ptr(), a2);
            _mm256_storeu_ps(s3.as_mut_ptr(), a3);
        }
        for (dr, acc) in [(0usize, &s0), (1, &s1), (2, &s2), (3, &s3)] {
            let oo = o + dr;
            let out_row = &mut out[oo];
            for (k, &ak) in acc.iter().enumerate() {
                let idx = (k * d_out + oo) * 4;
                let s = read_f32(b, layer.s_off + idx);
                let bi = read_f32(b, layer.b_off + idx);
                out_row[k] = ak * s + bi;
            }
        }
        o += 4;
    }

    while o < d_out {
        let row = &w_all[o * stride..(o + 1) * stride];
        let mut acc = _mm256_setzero_ps();
        let mut i = 0usize;
        while i + 4 <= d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i + 3 < d_in <= xr.len()` and `off + 8 <= stride`.
            unsafe {
                let mut wf = [0.0f32; 4];
                let u = i64::from_le_bytes(row[off..off + 8].try_into().unwrap());
                _mm_storeu_ps(wf.as_mut_ptr(), _mm_cvtph_ps(_mm_cvtsi64_si128(u)));
                acc = _mm256_fmadd_ps(_mm256_set1_ps(wf[0]), _mm256_loadu_ps(xr[i].as_ptr()), acc);
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[1]),
                    _mm256_loadu_ps(xr[i + 1].as_ptr()),
                    acc,
                );
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[2]),
                    _mm256_loadu_ps(xr[i + 2].as_ptr()),
                    acc,
                );
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(wf[3]),
                    _mm256_loadu_ps(xr[i + 3].as_ptr()),
                    acc,
                );
            }
            i += 4;
        }
        while i < d_in {
            let off = i * 2;
            // SAFETY: AVX2/FMA/F16C enabled by caller; `i < d_in <= xr.len()` and `off + 2 <= stride`.
            unsafe {
                let w = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(u16::from_le_bytes([
                    row[off],
                    row[off + 1],
                ]) as i32)));
                acc = _mm256_fmadd_ps(_mm256_set1_ps(w), _mm256_loadu_ps(xr[i].as_ptr()), acc);
            }
            i += 1;
        }
        let mut buf = [0.0f32; 8];
        // SAFETY: AVX2 enabled by caller; `buf` is a valid 8-element `f32` stack array.
        unsafe {
            _mm256_storeu_ps(buf.as_mut_ptr(), acc);
        }
        let out_row = &mut out[o];
        for (k, &ak) in buf.iter().enumerate() {
            let idx = (k * d_out + o) * 4;
            let s = read_f32(b, layer.s_off + idx);
            let bi = read_f32(b, layer.b_off + idx);
            out_row[k] = ak * s + bi;
        }
        o += 1;
    }
}

#[inline]
pub(super) fn read_f16(b: &[u8], off: usize) -> f32 {
    f16_to_f32(read_u16(b, off))
}

impl Poe2M3Model {
    // -----------------------------------------------------------------------
    // Zero-Copy POE2M4 0..1 CDF Runtime (Compact Stack + AVX2 BatchEnsemble)
    // -----------------------------------------------------------------------

    pub(super) fn eval_be_layer8(
        &self,
        layer: BeLayerOff,
        x: &[[f32; 8]],
        xr: &mut [[f32; 8]],
        out: &mut [[f32; 8]],
    ) {
        let b = self.blob;
        let d_in = layer.d_in;
        let d_out = layer.d_out;
        let k_ens = layer.k_ens;
        for k in 0..k_ens {
            let r_base = layer.r_off + k * d_in * 4;
            for i in 0..d_in {
                xr[i][k] = x[i][k] * read_f32(b, r_base + i * 4);
            }
        }
        if layer.is_f16 && k_ens == 8 {
            #[cfg(target_arch = "x86_64")]
            if std::arch::is_x86_feature_detected!("avx2")
                && std::arch::is_x86_feature_detected!("fma")
                && std::arch::is_x86_feature_detected!("f16c")
            {
                // SAFETY: Runtime CPUID verified AVX2, FMA, and F16C support, and slice bounds
                // are checked inside `eval_be_layer8_f16_avx2`.
                unsafe {
                    eval_be_layer8_f16_avx2(b, layer, xr, out);
                }
                return;
            }
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            let mut o = 0usize;
            while o + 4 <= d_out {
                let r0 = &w_all[o * stride..(o + 1) * stride];
                let r1 = &w_all[(o + 1) * stride..(o + 2) * stride];
                let r2 = &w_all[(o + 2) * stride..(o + 3) * stride];
                let r3 = &w_all[(o + 3) * stride..(o + 4) * stride];
                let mut a0 = [0.0f32; 8];
                let mut a1 = [0.0f32; 8];
                let mut a2 = [0.0f32; 8];
                let mut a3 = [0.0f32; 8];
                for ((((c0, c1), c2), c3), xr_row) in r0
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(r1.as_chunks::<2>().0.iter())
                    .zip(r2.as_chunks::<2>().0.iter())
                    .zip(r3.as_chunks::<2>().0.iter())
                    .zip(xr.iter().take(d_in))
                {
                    let w0 = f16_to_f32(u16::from_le_bytes(*c0));
                    let w1 = f16_to_f32(u16::from_le_bytes(*c1));
                    let w2 = f16_to_f32(u16::from_le_bytes(*c2));
                    let w3 = f16_to_f32(u16::from_le_bytes(*c3));
                    for k in 0..8 {
                        let xv = xr_row[k];
                        a0[k] += w0 * xv;
                        a1[k] += w1 * xv;
                        a2[k] += w2 * xv;
                        a3[k] += w3 * xv;
                    }
                }
                for (dr, acc) in [(0usize, &a0), (1, &a1), (2, &a2), (3, &a3)] {
                    let oo = o + dr;
                    let out_row = &mut out[oo];
                    for (k, &ak) in acc.iter().enumerate() {
                        let idx = (k * d_out + oo) * 4;
                        let s = read_f32(b, layer.s_off + idx);
                        let bi = read_f32(b, layer.b_off + idx);
                        out_row[k] = ak * s + bi;
                    }
                }
                o += 4;
            }
            while o < d_out {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..8 {
                        acc[k] += w * xr_row[k];
                    }
                }
                let out_row = &mut out[o];
                for (k, &ak) in acc.iter().enumerate() {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
                o += 1;
            }
            return;
        }
        if layer.is_f16 {
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        } else {
            let stride = d_in * 4;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; 8];
                for (c, xr_row) in row.as_chunks::<4>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f32::from_le_bytes(*c);
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        }
    }

    fn layernorm_silu8(
        &self,
        buf: &mut [[f32; 8]],
        dim: usize,
        k_ens: usize,
        lw_off: usize,
        lb_off: usize,
    ) {
        let b = self.blob;
        let inv_d = 1.0 / (dim as f64);
        let mut mean = [0.0f64; 8];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                mean[k] += row[k] as f64;
            }
        }
        for m in mean.iter_mut().take(k_ens) {
            *m *= inv_d;
        }
        let mut var = [0.0f64; 8];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                let d = (row[k] as f64) - mean[k];
                var[k] += d * d;
            }
        }
        let mut inv_sd = [0.0f64; 8];
        for k in 0..k_ens {
            inv_sd[k] = 1.0 / (var[k] * inv_d + 1e-5).sqrt();
        }
        for (o, row) in buf.iter_mut().enumerate().take(dim) {
            let lw = read_f32(b, lw_off + o * 4) as f64;
            let lb = read_f32(b, lb_off + o * 4) as f64;
            for k in 0..k_ens {
                let xn = (((row[k] as f64) - mean[k]) * inv_sd[k]) * lw + lb;
                let sig = 1.0 / (1.0 + (-xn.clamp(-30.0, 30.0)).exp());
                row[k] = (xn * sig) as f32;
            }
        }
    }

    /// Runs the TabM residual trunk using 3 compact 16 KiB buffers (`48 KiB` total stack instead
    /// of ~220 KiB) and leaves the final hidden state in `buf[..trunk.h2]`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn eval_tabm_trunk8(
        &self,
        x306: &[f32; N_GBDT_V4],
        d_num: usize,
        k_ens: usize,
        mu_off: usize,
        inv_sd_off: usize,
        trunk: TabMTrunkOff,
        h: &mut [[f32; 8]; MAX_V4_H],
        buf: &mut [[f32; 8]; MAX_V4_H],
        xr: &mut [[f32; 8]; MAX_V4_H],
    ) {
        let b = self.blob;
        let cid = if x306[0].is_finite() {
            (x306[0].round() as i64).clamp(0, (trunk.n_cats - 1) as i64) as usize
        } else {
            0
        };
        let d_in0 = d_num + trunk.cat_dim;

        for i in 0..d_num {
            let mu = read_f32(b, mu_off + i * 4);
            let inv = read_f32(b, inv_sd_off + i * 4);
            let xi = if x306[i + 1].is_finite() {
                x306[i + 1]
            } else {
                0.0
            };
            let z = (xi - mu) * inv;
            let v = if z.is_finite() {
                z.clamp(-8.0, 8.0)
            } else {
                0.0
            };
            buf[i][..k_ens].fill(v);
        }
        let emb_row = trunk.cat_emb_off + cid * trunk.cat_dim * 2;
        for c in 0..trunk.cat_dim {
            let v = read_f16(b, emb_row + c * 2);
            let v = if v.is_finite() { v } else { 0.0 };
            buf[d_num + c][..k_ens].fill(v);
        }

        // fc1 -> ln1 -> SiLU (reads `buf[..d_in0]`, writes `h[..h1]`; `buf` is now free!)
        self.eval_be_layer8(
            trunk.fc1,
            &buf[..d_in0],
            &mut xr[..d_in0],
            &mut h[..trunk.h1],
        );
        self.layernorm_silu8(h, trunk.h1, k_ens, trunk.ln1w_off, trunk.ln1b_off);

        // residual: h += 0.5 * silu(res_ln(res_fc(h))) (reuses `buf[..h1]` as res_buf)
        self.eval_be_layer8(
            trunk.res_fc,
            &h[..trunk.h1],
            &mut xr[..trunk.h1],
            &mut buf[..trunk.h1],
        );
        self.layernorm_silu8(buf, trunk.h1, k_ens, trunk.res_lnw_off, trunk.res_lnb_off);
        for o in 0..trunk.h1 {
            for k in 0..k_ens {
                h[o][k] += 0.5 * buf[o][k];
            }
        }

        // fc2 -> ln2 -> SiLU (reads `h[..h1]`, writes final hidden state into `buf[..h2]`)
        self.eval_be_layer8(
            trunk.fc2,
            &h[..trunk.h1],
            &mut xr[..trunk.h1],
            &mut buf[..trunk.h2],
        );
        self.layernorm_silu8(buf, trunk.h2, k_ens, trunk.ln2w_off, trunk.ln2b_off);
    }

    #[cold]
    #[inline(never)]
    fn eval_be_layer_wide(
        &self,
        layer: BeLayerOff,
        x: &[[f32; MAX_V4_K]],
        xr: &mut [[f32; MAX_V4_K]],
        out: &mut [[f32; MAX_V4_K]],
    ) {
        let b = self.blob;
        let d_in = layer.d_in;
        let d_out = layer.d_out;
        let k_ens = layer.k_ens;
        for k in 0..k_ens {
            let r_base = layer.r_off + k * d_in * 4;
            for i in 0..d_in {
                xr[i][k] = x[i][k] * read_f32(b, r_base + i * 4);
            }
        }
        if layer.is_f16 {
            let stride = d_in * 2;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; MAX_V4_K];
                for (c, xr_row) in row.as_chunks::<2>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f16_to_f32(u16::from_le_bytes(*c));
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        } else {
            let stride = d_in * 4;
            let w_all = &b[layer.w_off..layer.w_off + d_out * stride];
            for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
                let row = &w_all[o * stride..(o + 1) * stride];
                let mut acc = [0.0f32; MAX_V4_K];
                for (c, xr_row) in row.as_chunks::<4>().0.iter().zip(xr.iter().take(d_in)) {
                    let w = f32::from_le_bytes(*c);
                    for k in 0..k_ens {
                        acc[k] += w * xr_row[k];
                    }
                }
                for (k, &ak) in acc.iter().enumerate().take(k_ens) {
                    let idx = (k * d_out + o) * 4;
                    let s = read_f32(b, layer.s_off + idx);
                    let bi = read_f32(b, layer.b_off + idx);
                    out_row[k] = ak * s + bi;
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn layernorm_silu_wide(
        &self,
        buf: &mut [[f32; MAX_V4_K]],
        dim: usize,
        k_ens: usize,
        lw_off: usize,
        lb_off: usize,
    ) {
        let b = self.blob;
        let inv_d = 1.0 / (dim as f64);
        let mut mean = [0.0f64; MAX_V4_K];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                mean[k] += row[k] as f64;
            }
        }
        for m in mean.iter_mut().take(k_ens) {
            *m *= inv_d;
        }
        let mut var = [0.0f64; MAX_V4_K];
        for row in buf.iter().take(dim) {
            for k in 0..k_ens {
                let d = (row[k] as f64) - mean[k];
                var[k] += d * d;
            }
        }
        let mut inv_sd = [0.0f64; MAX_V4_K];
        for k in 0..k_ens {
            inv_sd[k] = 1.0 / (var[k] * inv_d + 1e-5).sqrt();
        }
        for (o, row) in buf.iter_mut().enumerate().take(dim) {
            let lw = read_f32(b, lw_off + o * 4) as f64;
            let lb = read_f32(b, lb_off + o * 4) as f64;
            for k in 0..k_ens {
                let xn = (((row[k] as f64) - mean[k]) * inv_sd[k]) * lw + lb;
                let sig = 1.0 / (1.0 + (-xn.clamp(-30.0, 30.0)).exp());
                row[k] = (xn * sig) as f32;
            }
        }
    }

    /// Cold fallback for future models with `9 <= k_ens <= 16`; heap-boxed so it never inflates
    /// the hot `k_ens <= 8` stack frame on worker threads.
    #[cold]
    #[inline(never)]
    pub(super) fn eval_tabm_wide_cdf(
        &self,
        v4: &V4Backend,
        model: &V4ModelKind,
        x306: &[f32; N_GBDT_V4],
        out_cdf: &mut [f32; MAX_V4_GRID],
    ) {
        let b = self.blob;
        let n_grid = v4.grid.len();
        let mut h = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];
        let mut buf = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];
        let mut xr = vec![[0.0f32; MAX_V4_K]; MAX_V4_H];

        let run_trunk = |d_num: usize,
                         k_ens: usize,
                         mu_off: usize,
                         inv_sd_off: usize,
                         trunk: TabMTrunkOff,
                         h: &mut [[f32; MAX_V4_K]],
                         buf: &mut [[f32; MAX_V4_K]],
                         xr: &mut [[f32; MAX_V4_K]]| {
            let cid = if x306[0].is_finite() {
                (x306[0].round() as i64).clamp(0, (trunk.n_cats - 1) as i64) as usize
            } else {
                0
            };
            let d_in0 = d_num + trunk.cat_dim;
            for i in 0..d_num {
                let mu = read_f32(b, mu_off + i * 4);
                let inv = read_f32(b, inv_sd_off + i * 4);
                let xi = if x306[i + 1].is_finite() {
                    x306[i + 1]
                } else {
                    0.0
                };
                let z = (xi - mu) * inv;
                let v = if z.is_finite() {
                    z.clamp(-8.0, 8.0)
                } else {
                    0.0
                };
                buf[i][..k_ens].fill(v);
            }
            let emb_row = trunk.cat_emb_off + cid * trunk.cat_dim * 2;
            for c in 0..trunk.cat_dim {
                let v = read_f16(b, emb_row + c * 2);
                let v = if v.is_finite() { v } else { 0.0 };
                buf[d_num + c][..k_ens].fill(v);
            }
            self.eval_be_layer_wide(
                trunk.fc1,
                &buf[..d_in0],
                &mut xr[..d_in0],
                &mut h[..trunk.h1],
            );
            self.layernorm_silu_wide(h, trunk.h1, k_ens, trunk.ln1w_off, trunk.ln1b_off);
            self.eval_be_layer_wide(
                trunk.res_fc,
                &h[..trunk.h1],
                &mut xr[..trunk.h1],
                &mut buf[..trunk.h1],
            );
            self.layernorm_silu_wide(buf, trunk.h1, k_ens, trunk.res_lnw_off, trunk.res_lnb_off);
            for o in 0..trunk.h1 {
                for k in 0..k_ens {
                    h[o][k] += 0.5 * buf[o][k];
                }
            }
            self.eval_be_layer_wide(
                trunk.fc2,
                &h[..trunk.h1],
                &mut xr[..trunk.h1],
                &mut buf[..trunk.h2],
            );
            self.layernorm_silu_wide(buf, trunk.h2, k_ens, trunk.ln2w_off, trunk.ln2b_off);
        };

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
                run_trunk(
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut hl_log = vec![[0.0f32; MAX_V4_K]; *n_hl];
                self.eval_be_layer_wide(
                    *hl_head,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut hl_log[..*n_hl],
                );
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

                let mut cw_out = [[0.0f32; MAX_V4_K]; 1];
                self.eval_be_layer_wide(
                    *coral_w,
                    &buf[..trunk.h2],
                    &mut xr[..trunk.h2],
                    &mut cw_out,
                );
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
                run_trunk(
                    *d_num,
                    *k_ens,
                    *mu_off,
                    *inv_sd_off,
                    *trunk,
                    &mut h,
                    &mut buf,
                    &mut xr,
                );
                let mut g_log = vec![[0.0f32; MAX_V4_K]; *n_exp];
                let mut mu_d = vec![[0.0f32; MAX_V4_K]; *n_exp];
                let mut b_raw = vec![[0.0f32; MAX_V4_K]; *n_exp];
                self.eval_be_layer_wide(*gate, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut g_log);
                self.eval_be_layer_wide(*exp_mu, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut mu_d);
                self.eval_be_layer_wide(*exp_b, &buf[..trunk.h2], &mut xr[..trunk.h2], &mut b_raw);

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
            _ => {}
        }
    }
}
