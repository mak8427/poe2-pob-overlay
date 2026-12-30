//! Isolated AVX2+FMA+F16C linear-projection leaf kernels for `POE2M6` `ModSetTransformer`.
//!
//! Enforces `#![deny(unsafe_op_in_unsafe_fn)]` with explicit `// SAFETY:` bounds proofs and
//! bit-compatible safe scalar fallbacks on non-AVX2 targets.

#![deny(unsafe_op_in_unsafe_fn)]

use std::sync::OnceLock;

use super::format::read_f32;
use super::kernel::f16_to_f32;

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn has_avx2_fma_f16c() -> bool {
    static DETECTED: OnceLock<bool> = OnceLock::new();
    *DETECTED.get_or_init(|| {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
    })
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn hsum256_ps(v: std::arch::x86_64::__m256) -> f32 {
    use std::arch::x86_64::{
        _mm_add_ps, _mm_add_ss, _mm_cvtss_f32, _mm_movehl_ps, _mm_shuffle_ps,
        _mm256_castps256_ps128, _mm256_extractf128_ps,
    };
    let hi = _mm256_extractf128_ps::<1>(v);
    let lo = _mm256_castps256_ps128(v);
    let s128 = _mm_add_ps(lo, hi);
    let shuf = _mm_movehl_ps(s128, s128);
    let sums = _mm_add_ps(s128, shuf);
    let shuf2 = _mm_shuffle_ps::<0x55>(sums, sums);
    _mm_cvtss_f32(_mm_add_ss(sums, shuf2))
}

/// # Safety
/// Caller must ensure `w_ptr` has at least `d_in` `u16` elements (`2 * d_in` bytes) and
/// `x_ptr` has at least `d_in` `f32` elements readable, and AVX2+FMA+F16C are available.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
#[inline]
unsafe fn dot_f16_f32_avx2(w_ptr: *const u8, x_ptr: *const f32, d_in: usize) -> f32 {
    use std::arch::x86_64::{
        __m128i, _mm_loadu_si128, _mm256_add_ps, _mm256_cvtph_ps, _mm256_fmadd_ps, _mm256_loadu_ps,
        _mm256_setzero_ps,
    };
    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut c = 0usize;
    while c + 16 <= d_in {
        // SAFETY: `c + 16 <= d_in` guarantees 32 bytes at `w_ptr + 2*c` and 16 f32s at `x_ptr + c`.
        let h0 = unsafe { _mm_loadu_si128(w_ptr.add(c * 2) as *const __m128i) };
        let h1 = unsafe { _mm_loadu_si128(w_ptr.add((c + 8) * 2) as *const __m128i) };
        let w0 = _mm256_cvtph_ps(h0);
        let w1 = _mm256_cvtph_ps(h1);
        let x0 = unsafe { _mm256_loadu_ps(x_ptr.add(c)) };
        let x1 = unsafe { _mm256_loadu_ps(x_ptr.add(c + 8)) };
        acc0 = _mm256_fmadd_ps(w0, x0, acc0);
        acc1 = _mm256_fmadd_ps(w1, x1, acc1);
        c += 16;
    }
    while c + 8 <= d_in {
        // SAFETY: `c + 8 <= d_in` guarantees 16 bytes at `w_ptr + 2*c` and 8 f32s at `x_ptr + c`.
        let h0 = unsafe { _mm_loadu_si128(w_ptr.add(c * 2) as *const __m128i) };
        let w0 = _mm256_cvtph_ps(h0);
        let x0 = unsafe { _mm256_loadu_ps(x_ptr.add(c)) };
        acc0 = _mm256_fmadd_ps(w0, x0, acc0);
        c += 8;
    }
    // SAFETY: AVX2+FMA are enabled on this target_feature function.
    let mut sum = unsafe { hsum256_ps(_mm256_add_ps(acc0, acc1)) };
    while c < d_in {
        // SAFETY: `c < d_in` guarantees 2 bytes at `w_ptr + 2*c` and 1 f32 at `x_ptr + c`.
        let bits = u16::from_le_bytes(unsafe {
            core::ptr::read_unaligned(w_ptr.add(c * 2) as *const [u8; 2])
        });
        sum += f16_to_f32(bits) * unsafe { *x_ptr.add(c) };
        c += 1;
    }
    sum
}

/// # Safety
/// Caller must ensure `a` and `b` both have length `>= n` and AVX2+FMA are available.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn dot_f32_avx2(a: *const f32, b: *const f32, n: usize) -> f32 {
    use std::arch::x86_64::{_mm256_add_ps, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps};
    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut c = 0usize;
    while c + 16 <= n {
        // SAFETY: `c + 16 <= n` guarantees 16 readable f32s at both `a + c` and `b + c`.
        let a0 = unsafe { _mm256_loadu_ps(a.add(c)) };
        let b0 = unsafe { _mm256_loadu_ps(b.add(c)) };
        let a1 = unsafe { _mm256_loadu_ps(a.add(c + 8)) };
        let b1 = unsafe { _mm256_loadu_ps(b.add(c + 8)) };
        acc0 = _mm256_fmadd_ps(a0, b0, acc0);
        acc1 = _mm256_fmadd_ps(a1, b1, acc1);
        c += 16;
    }
    while c + 8 <= n {
        // SAFETY: `c + 8 <= n` guarantees 8 readable f32s at both `a + c` and `b + c`.
        let a0 = unsafe { _mm256_loadu_ps(a.add(c)) };
        let b0 = unsafe { _mm256_loadu_ps(b.add(c)) };
        acc0 = _mm256_fmadd_ps(a0, b0, acc0);
        c += 8;
    }
    // SAFETY: AVX2+FMA are enabled on this target_feature function.
    let mut sum = unsafe { hsum256_ps(_mm256_add_ps(acc0, acc1)) };
    while c < n {
        // SAFETY: `c < n` guarantees both elements are in bounds.
        sum += unsafe { *a.add(c) * *b.add(c) };
        c += 1;
    }
    sum
}

/// # Safety
/// Caller must ensure `src` has at least `n * 2` readable bytes and `dst` has at least `n`
/// writable `f32` elements, and AVX2+F16C are available.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,f16c")]
#[inline]
unsafe fn decode_f16_row_avx2(src: *const u8, dst: *mut f32, n: usize) {
    use std::arch::x86_64::{__m128i, _mm_loadu_si128, _mm256_cvtph_ps, _mm256_storeu_ps};
    let mut c = 0usize;
    while c + 8 <= n {
        // SAFETY: `c + 8 <= n` guarantees 16 readable bytes at `src + 2*c` and 8 writable f32s at `dst + c`.
        let h = unsafe { _mm_loadu_si128(src.add(c * 2) as *const __m128i) };
        let v = _mm256_cvtph_ps(h);
        unsafe { _mm256_storeu_ps(dst.add(c), v) };
        c += 8;
    }
    while c < n {
        // SAFETY: `c < n` guarantees 2 readable bytes and 1 writable f32.
        let bits = u16::from_le_bytes(unsafe {
            core::ptr::read_unaligned(src.add(c * 2) as *const [u8; 2])
        });
        unsafe { *dst.add(c) = f16_to_f32(bits) };
        c += 1;
    }
}

/// Computes `out[r] = bias[r] + dot(W_f16[r], x)` using hardware AVX2+FMA+F16C when available.
pub(super) fn linear_f16_vec_fast(
    blob: &[u8],
    w_off: usize,
    b_off: usize,
    x: &[f32],
    out: &mut [f32],
) {
    let d_in = x.len();
    let d_out = out.len();
    let row_bytes = d_in * 2;
    let w_end = w_off.saturating_add(d_out.saturating_mul(row_bytes));
    let b_end = b_off.saturating_add(d_out.saturating_mul(4));
    assert!(w_end <= blob.len() && b_end <= blob.len());

    #[cfg(target_arch = "x86_64")]
    if has_avx2_fma_f16c() {
        let base_ptr = blob.as_ptr();
        let x_ptr = x.as_ptr();
        for (r, slot) in out.iter_mut().enumerate() {
            let bias = read_f32(blob, b_off + r * 4);
            // SAFETY: `w_end <= blob.len()` guarantees `w_off + r * row_bytes + 2 * d_in <= blob.len()`.
            let dot = unsafe { dot_f16_f32_avx2(base_ptr.add(w_off + r * row_bytes), x_ptr, d_in) };
            *slot = bias + dot;
        }
        return;
    }

    for (r, slot) in out.iter_mut().enumerate() {
        let off = w_off + r * row_bytes;
        let mut acc = read_f32(blob, b_off + r * 4);
        let (pairs, _) = blob[off..off + row_bytes].as_chunks::<2>();
        for (&pair, &xv) in pairs.iter().zip(x.iter()) {
            acc += f16_to_f32(u16::from_le_bytes(pair)) * xv;
        }
        *slot = acc;
    }
}

/// Multiplies `t_len` active token vectors by FP16 matrix `W[d_out, d_in]`, decoding each row once
/// via hardware F16C and FMA-dotting across all tokens via AVX2+FMA.
#[allow(clippy::too_many_arguments)]
pub(super) fn linear_f16_tokens_fast<const IN_CAP: usize, const OUT_CAP: usize>(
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
    let row_bytes = d_in * 2;
    let w_end = w_off.saturating_add(d_out.saturating_mul(row_bytes));
    let b_end = b_off.saturating_add(d_out.saturating_mul(4));
    assert!(
        w_end <= blob.len()
            && b_end <= blob.len()
            && d_in <= IN_CAP
            && d_out <= OUT_CAP
            && w_row.len() >= d_in
            && t_len <= xs.len()
            && t_len <= outs.len()
    );

    #[cfg(target_arch = "x86_64")]
    if has_avx2_fma_f16c() {
        let base_ptr = blob.as_ptr();
        let wr_ptr = w_row.as_mut_ptr();
        for r in 0..d_out {
            // SAFETY: Bounds asserted above guarantee `w_off + r * row_bytes + 2 * d_in <= blob.len()` and `w_row.len() >= d_in`.
            unsafe { decode_f16_row_avx2(base_ptr.add(w_off + r * row_bytes), wr_ptr, d_in) };
            let bias = read_f32(blob, b_off + r * 4);
            for (x_tok, out_tok) in xs.iter().zip(outs.iter_mut()).take(t_len) {
                // SAFETY: `d_in <= IN_CAP` and `w_row.len() >= d_in` asserted above.
                let v = bias + unsafe { dot_f32_avx2(wr_ptr, x_tok.as_ptr(), d_in) };
                if add_residual {
                    out_tok[r] += v;
                } else {
                    out_tok[r] = v;
                }
            }
        }
        return;
    }

    let wr = &mut w_row[..d_in];
    for r in 0..d_out {
        let off = w_off + r * row_bytes;
        let (pairs, _) = blob[off..off + row_bytes].as_chunks::<2>();
        for (slot, &pair) in wr.iter_mut().zip(pairs.iter()) {
            *slot = f16_to_f32(u16::from_le_bytes(pair));
        }
        let bias = read_f32(blob, b_off + r * 4);
        for (x_tok, out_tok) in xs.iter().zip(outs.iter_mut()).take(t_len) {
            let mut sum = bias;
            for (&wv, &xv) in wr.iter().zip(x_tok[..d_in].iter()) {
                sum += wv * xv;
            }
            if add_residual {
                out_tok[r] += sum;
            } else {
                out_tok[r] = sum;
            }
        }
    }
}
