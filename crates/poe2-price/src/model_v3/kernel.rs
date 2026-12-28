//! Isolated SIMD/FP16 kernel leaf module for `POE2M4` TabM BatchEnsemble, `OrdCatBoost`,
//! and `OrdLgbm` inference.
//!
//! This is the **SOLE `unsafe` module in `model_v3/`**, enforcing `#![deny(unsafe_op_in_unsafe_fn)]`
//! with explicit `// SAFETY:` invariants on every AVX2/FMA/F16C intrinsic and raw-pointer op.

#![deny(unsafe_op_in_unsafe_fn)]

use std::sync::OnceLock;

use super::format::{
    BeLayerOff, LgbFastKind, OrdCbSub, OrdLgbSub, TabMTrunkOff, V4Backend, V4ModelKind, read_f32,
    read_i32, read_u16, read_u32, validate_oblivious_splits, validate_ord_lgb_subs,
};
use super::v4_cdf::{accumulate_laplace_cdf, interp_edges_cdf_to_grid, survival_pava_to_grid_cdf};
use super::{
    MAX_V4_BINS, MAX_V4_EXP, MAX_V4_GRID, MAX_V4_H, MAX_V4_K, MAX_V4_THRESH, N_GBDT_V4, Poe2M3Model,
};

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
#[inline]
fn has_byte_range(buf_len: usize, off: usize, count: usize, elem_bytes: usize) -> bool {
    count
        .checked_mul(elem_bytes)
        .and_then(|bytes| off.checked_add(bytes))
        .is_some_and(|end| end <= buf_len)
}

/// # Safety
/// `p.add(off)` must be valid for a 2-byte read.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn ptr_u16(p: *const u8, off: usize) -> u16 {
    // SAFETY: Caller guarantees `p.add(off..off+2)` is readable.
    u16::from_le_bytes(unsafe { core::ptr::read_unaligned(p.add(off) as *const [u8; 2]) })
}

/// # Safety
/// `p.add(off)` must be valid for a 4-byte read.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn ptr_u32(p: *const u8, off: usize) -> u32 {
    // SAFETY: Caller guarantees `p.add(off..off+4)` is readable.
    u32::from_le_bytes(unsafe { core::ptr::read_unaligned(p.add(off) as *const [u8; 4]) })
}

/// # Safety
/// `p.add(off)` must be valid for a 4-byte read.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn ptr_i32(p: *const u8, off: usize) -> i32 {
    // SAFETY: Caller guarantees `p.add(off..off+4)` is readable.
    i32::from_le_bytes(unsafe { core::ptr::read_unaligned(p.add(off) as *const [u8; 4]) })
}

/// # Safety
/// `p.add(off)` must be valid for a 4-byte read.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn ptr_f32(p: *const u8, off: usize) -> f32 {
    // SAFETY: Caller guarantees `p.add(off..off+4)` is readable.
    f32::from_le_bytes(unsafe { core::ptr::read_unaligned(p.add(off) as *const [u8; 4]) })
}

/// # Safety
/// `p.add(off)` must be valid for an 8-byte read.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn ptr_i64(p: *const u8, off: usize) -> i64 {
    // SAFETY: Caller guarantees `p.add(off..off+8)` is readable.
    i64::from_le_bytes(unsafe { core::ptr::read_unaligned(p.add(off) as *const [u8; 8]) })
}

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

/// In-register 8x8 `f32` matrix transpose on AVX2 (`__m256`).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
#[allow(clippy::too_many_arguments)]
unsafe fn transpose8x8_ps(
    r0: &mut std::arch::x86_64::__m256,
    r1: &mut std::arch::x86_64::__m256,
    r2: &mut std::arch::x86_64::__m256,
    r3: &mut std::arch::x86_64::__m256,
    r4: &mut std::arch::x86_64::__m256,
    r5: &mut std::arch::x86_64::__m256,
    r6: &mut std::arch::x86_64::__m256,
    r7: &mut std::arch::x86_64::__m256,
) {
    use std::arch::x86_64::{
        _mm256_permute2f128_ps, _mm256_shuffle_ps, _mm256_unpackhi_ps, _mm256_unpacklo_ps,
    };
    let t0 = _mm256_unpacklo_ps(*r0, *r1);
    let t1 = _mm256_unpackhi_ps(*r0, *r1);
    let t2 = _mm256_unpacklo_ps(*r2, *r3);
    let t3 = _mm256_unpackhi_ps(*r2, *r3);
    let t4 = _mm256_unpacklo_ps(*r4, *r5);
    let t5 = _mm256_unpackhi_ps(*r4, *r5);
    let t6 = _mm256_unpacklo_ps(*r6, *r7);
    let t7 = _mm256_unpackhi_ps(*r6, *r7);

    let s0 = _mm256_shuffle_ps::<0x44>(t0, t2);
    let s1 = _mm256_shuffle_ps::<0xEE>(t0, t2);
    let s2 = _mm256_shuffle_ps::<0x44>(t1, t3);
    let s3 = _mm256_shuffle_ps::<0xEE>(t1, t3);
    let s4 = _mm256_shuffle_ps::<0x44>(t4, t6);
    let s5 = _mm256_shuffle_ps::<0xEE>(t4, t6);
    let s6 = _mm256_shuffle_ps::<0x44>(t5, t7);
    let s7 = _mm256_shuffle_ps::<0xEE>(t5, t7);

    *r0 = _mm256_permute2f128_ps::<0x20>(s0, s4);
    *r1 = _mm256_permute2f128_ps::<0x20>(s1, s5);
    *r2 = _mm256_permute2f128_ps::<0x20>(s2, s6);
    *r3 = _mm256_permute2f128_ps::<0x20>(s3, s7);
    *r4 = _mm256_permute2f128_ps::<0x31>(s0, s4);
    *r5 = _mm256_permute2f128_ps::<0x31>(s1, s5);
    *r6 = _mm256_permute2f128_ps::<0x31>(s2, s6);
    *r7 = _mm256_permute2f128_ps::<0x31>(s3, s7);
}

/// 8-wide AVX2 + FMA ~1-ULP `exp(x)` for `x in [-30.0, 30.0]`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn exp_ps_avx2(x: std::arch::x86_64::__m256) -> std::arch::x86_64::__m256 {
    use std::arch::x86_64::{
        _MM_FROUND_NO_EXC, _MM_FROUND_TO_NEAREST_INT, _mm256_add_epi32, _mm256_castsi256_ps,
        _mm256_cvtps_epi32, _mm256_fmadd_ps, _mm256_fnmadd_ps, _mm256_mul_ps, _mm256_round_ps,
        _mm256_set1_epi32, _mm256_set1_ps, _mm256_slli_epi32,
    };
    let log2e = _mm256_set1_ps(std::f32::consts::LOG2_E);
    // Cody-Waite split of ln(2): LN2_HI has exact 16-bit mantissa (0.693145751953125).
    let ln2_hi = _mm256_set1_ps(f32::from_bits(0x3F31_7200));
    let ln2_lo = _mm256_set1_ps(f32::from_bits(0x35BF_BE8E));

    let n = _mm256_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(_mm256_mul_ps(
        x, log2e,
    ));
    let r = _mm256_fnmadd_ps(n, ln2_hi, x);
    let r = _mm256_fnmadd_ps(n, ln2_lo, r);

    // Degree-6 Taylor polynomial on |r| <= ln(2)/2 ≈ 0.3466 (max err < 1.2e-7 < 1 ULP).
    let one = _mm256_set1_ps(1.0);
    let mut p = _mm256_fmadd_ps(_mm256_set1_ps(1.0 / 720.0), r, _mm256_set1_ps(1.0 / 120.0));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(1.0 / 24.0));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(1.0 / 6.0));
    p = _mm256_fmadd_ps(p, r, _mm256_set1_ps(0.5));
    p = _mm256_fmadd_ps(p, r, one);
    p = _mm256_fmadd_ps(p, r, one);

    // For x in [-30, 30], n is in [-43, 43], so ni + 127 is strictly normal in [84, 170].
    let ni = _mm256_cvtps_epi32(n);
    let pow2n = _mm256_castsi256_ps(_mm256_slli_epi32::<23>(_mm256_add_epi32(
        ni,
        _mm256_set1_epi32(127),
    )));
    _mm256_mul_ps(p, pow2n)
}

/// 8-wide AVX2 + FMA ~1-ULP `ln(x)` for positive normal `x` (used in MetaCDF fusion).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[inline]
unsafe fn log_ps_avx2(x: std::arch::x86_64::__m256) -> std::arch::x86_64::__m256 {
    use std::arch::x86_64::{
        _mm256_add_epi32, _mm256_add_ps, _mm256_and_si256, _mm256_castps_si256,
        _mm256_castsi256_ps, _mm256_cvtepi32_ps, _mm256_div_ps, _mm256_fmadd_ps, _mm256_mul_ps,
        _mm256_set1_epi32, _mm256_set1_ps, _mm256_srai_epi32, _mm256_sub_epi32, _mm256_sub_ps,
    };
    let magic = _mm256_set1_epi32(0x3F35_04F3); // sqrt(0.5)
    let xi = _mm256_sub_epi32(_mm256_castps_si256(x), magic);
    let e = _mm256_cvtepi32_ps(_mm256_srai_epi32::<23>(xi));
    let m = _mm256_castsi256_ps(_mm256_add_epi32(
        _mm256_and_si256(xi, _mm256_set1_epi32(0x007F_FFFF)),
        magic,
    ));
    let one = _mm256_set1_ps(1.0);
    // m in [sqrt(0.5), sqrt(2)] => |u| <= 0.17157; 2*u*(1 + u^2/3 + u^4/5 + u^6/7 + u^8/9) < 0.5 ULP.
    let u = _mm256_div_ps(_mm256_sub_ps(m, one), _mm256_add_ps(m, one));
    let u2 = _mm256_mul_ps(u, u);
    let mut p = _mm256_fmadd_ps(_mm256_set1_ps(2.0 / 9.0), u2, _mm256_set1_ps(2.0 / 7.0));
    p = _mm256_fmadd_ps(p, u2, _mm256_set1_ps(2.0 / 5.0));
    p = _mm256_fmadd_ps(p, u2, _mm256_set1_ps(2.0 / 3.0));
    p = _mm256_fmadd_ps(p, u2, _mm256_set1_ps(2.0));
    _mm256_fmadd_ps(
        e,
        _mm256_set1_ps(std::f32::consts::LN_2),
        _mm256_mul_ps(u, p),
    )
}

/// Vectorized AVX2 + FMA MetaCDF temperature-calibrated logit accumulation for both `cdf_raw`
/// and `cdf_nat` (or a single target CDF), replacing ~2,000-4,000 scalar `log`/`exp` calls/item.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
#[allow(clippy::too_many_arguments)]
unsafe fn fuse_metacdf_both_avx2(
    m_cdf: &[f32],
    cdf_raw: &mut [f32],
    cdf_nat: &mut [f32],
    wr: f32,
    tr: f32,
    wn: f32,
    tn: f32,
) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_div_ps, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };
    let n = m_cdf.len();
    assert!(cdf_raw.len() >= n && cdf_nat.len() >= n);
    let mp = m_cdf.as_ptr();
    let rp = cdf_raw.as_mut_ptr();
    let np = cdf_nat.as_mut_ptr();

    let eps = _mm256_set1_ps(1e-5);
    let one_m_eps = _mm256_set1_ps(1.0 - 1e-5);
    let one = _mm256_set1_ps(1.0);
    let zero = _mm256_set1_ps(0.0);
    let neg30 = _mm256_set1_ps(-30.0);
    let pos30 = _mm256_set1_ps(30.0);
    let wr_v = _mm256_set1_ps(wr);
    let tr_v = _mm256_set1_ps(tr);
    let wn_v = _mm256_set1_ps(wn);
    let tn_v = _mm256_set1_ps(tn);

    let mut g = 0usize;
    while g + 8 <= n {
        // SAFETY: `g + 8 <= n <= m_cdf.len(), cdf_raw.len(), cdf_nat.len()`.
        unsafe {
            let c = _mm256_min_ps(_mm256_max_ps(_mm256_loadu_ps(mp.add(g)), eps), one_m_eps);
            let lg0 = log_ps_avx2(_mm256_div_ps(c, _mm256_sub_ps(one, c)));

            let lgr = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(lg0, tr_v), neg30), pos30);
            let sr = _mm256_div_ps(
                wr_v,
                _mm256_add_ps(one, exp_ps_avx2(_mm256_sub_ps(zero, lgr))),
            );
            _mm256_storeu_ps(rp.add(g), _mm256_add_ps(_mm256_loadu_ps(rp.add(g)), sr));

            let lgn = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(lg0, tn_v), neg30), pos30);
            let sn = _mm256_div_ps(
                wn_v,
                _mm256_add_ps(one, exp_ps_avx2(_mm256_sub_ps(zero, lgn))),
            );
            _mm256_storeu_ps(np.add(g), _mm256_add_ps(_mm256_loadu_ps(np.add(g)), sn));
        }
        g += 8;
    }
    while g < n {
        let c = (m_cdf[g] as f64).clamp(1e-5, 1.0 - 1e-5);
        let lg0 = (c / (1.0 - c)).ln();
        let lgr = (lg0 * tr as f64).clamp(-30.0, 30.0);
        let lgn = (lg0 * tn as f64).clamp(-30.0, 30.0);
        cdf_raw[g] += ((wr as f64) / (1.0 + (-lgr).exp())) as f32;
        cdf_nat[g] += ((wn as f64) / (1.0 + (-lgn).exp())) as f32;
        g += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn fuse_metacdf_one_avx2(m_cdf: &[f32], dst: &mut [f32], w: f32, t: f32) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_div_ps, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_ps,
        _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };
    let n = m_cdf.len();
    assert!(dst.len() >= n);
    let mp = m_cdf.as_ptr();
    let dp = dst.as_mut_ptr();

    let eps = _mm256_set1_ps(1e-5);
    let one_m_eps = _mm256_set1_ps(1.0 - 1e-5);
    let one = _mm256_set1_ps(1.0);
    let zero = _mm256_set1_ps(0.0);
    let neg30 = _mm256_set1_ps(-30.0);
    let pos30 = _mm256_set1_ps(30.0);
    let w_v = _mm256_set1_ps(w);
    let t_v = _mm256_set1_ps(t);

    let mut g = 0usize;
    while g + 8 <= n {
        // SAFETY: `g + 8 <= n <= m_cdf.len(), dst.len()`.
        unsafe {
            let c = _mm256_min_ps(_mm256_max_ps(_mm256_loadu_ps(mp.add(g)), eps), one_m_eps);
            let lg0 = log_ps_avx2(_mm256_div_ps(c, _mm256_sub_ps(one, c)));
            let lg = _mm256_min_ps(_mm256_max_ps(_mm256_mul_ps(lg0, t_v), neg30), pos30);
            let s = _mm256_div_ps(
                w_v,
                _mm256_add_ps(one, exp_ps_avx2(_mm256_sub_ps(zero, lg))),
            );
            _mm256_storeu_ps(dp.add(g), _mm256_add_ps(_mm256_loadu_ps(dp.add(g)), s));
        }
        g += 8;
    }
    while g < n {
        let c = (m_cdf[g] as f64).clamp(1e-5, 1.0 - 1e-5);
        let lg = ((c / (1.0 - c)).ln() * t as f64).clamp(-30.0, 30.0);
        dst[g] += ((w as f64) / (1.0 + (-lg).exp())) as f32;
        g += 1;
    }
}

pub(super) fn fuse_metacdf_both(
    m_cdf: &[f32],
    cdf_raw: &mut [f32],
    cdf_nat: &mut [f32],
    wr: f32,
    tr: f32,
    wn: f32,
    tn: f32,
) {
    #[cfg(target_arch = "x86_64")]
    if has_avx2_fma_f16c() {
        // SAFETY: Cached CPUID verified AVX2 + FMA; slice lengths asserted inside kernel.
        unsafe {
            fuse_metacdf_both_avx2(m_cdf, cdf_raw, cdf_nat, wr, tr, wn, tn);
        }
        return;
    }
    let tr = tr as f64;
    let wr = wr as f64;
    let tn = tn as f64;
    let wn = wn as f64;
    const LG0_LO: f64 = -11.512915464920228;
    const LG0_HI: f64 = 11.512915464920228;
    let lo_r = (wr / (1.0 + (-(LG0_LO * tr).clamp(-30.0, 30.0)).exp())) as f32;
    let hi_r = (wr / (1.0 + (-(LG0_HI * tr).clamp(-30.0, 30.0)).exp())) as f32;
    let lo_n = (wn / (1.0 + (-(LG0_LO * tn).clamp(-30.0, 30.0)).exp())) as f32;
    let hi_n = (wn / (1.0 + (-(LG0_HI * tn).clamp(-30.0, 30.0)).exp())) as f32;
    for g in 0..m_cdf.len() {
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
}

pub(super) fn fuse_metacdf_one(m_cdf: &[f32], dst: &mut [f32], w: f32, t: f32) {
    #[cfg(target_arch = "x86_64")]
    if has_avx2_fma_f16c() {
        // SAFETY: Cached CPUID verified AVX2 + FMA; slice lengths asserted inside kernel.
        unsafe {
            fuse_metacdf_one_avx2(m_cdf, dst, w, t);
        }
        return;
    }
    let t = t as f64;
    let w = w as f64;
    const LG0_LO: f64 = -11.512915464920228;
    const LG0_HI: f64 = 11.512915464920228;
    let lo = (w / (1.0 + (-(LG0_LO * t).clamp(-30.0, 30.0)).exp())) as f32;
    let hi = (w / (1.0 + (-(LG0_HI * t).clamp(-30.0, 30.0)).exp())) as f32;
    for g in 0..m_cdf.len() {
        let raw_c = m_cdf[g] as f64;
        if raw_c <= 1e-5 {
            dst[g] += lo;
        } else if raw_c >= 1.0 - 1e-5 {
            dst[g] += hi;
        } else {
            let lg = ((raw_c / (1.0 - raw_c)).ln() * t).clamp(-30.0, 30.0);
            dst[g] += (w / (1.0 + (-lg).exp())) as f32;
        }
    }
}

/// Vectorized AVX2 + FMA `HL-Gauss` softmax across `k_ens == 8` ensemble members
/// (replaces 1,024 scalar `f64::exp()` calls per item across M0/M1).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn eval_hl_softmax8_avx2(hl_log: &[[f32; 8]], n_hl: usize, p_hl: &mut [f64; MAX_V4_BINS]) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_div_ps, _mm256_loadu_ps, _mm256_max_ps, _mm256_mul_ps,
        _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };
    assert!(n_hl <= MAX_V4_BINS && hl_log.len() >= n_hl);
    let ptr = hl_log.as_ptr() as *const f32;
    let mut exps = [[0.0f32; 8]; MAX_V4_BINS];
    let exp_ptr = exps.as_mut_ptr() as *mut f32;

    // SAFETY: `n_hl <= MAX_V4_BINS` and `hl_log.len() >= n_hl`.
    unsafe {
        let mut mx = _mm256_set1_ps(f32::NEG_INFINITY);
        for j in 0..n_hl {
            mx = _mm256_max_ps(mx, _mm256_loadu_ps(ptr.add(j * 8)));
        }
        let neg30 = _mm256_set1_ps(-30.0);
        let mut sum_e = _mm256_setzero_ps();
        for j in 0..n_hl {
            let d = _mm256_max_ps(_mm256_sub_ps(_mm256_loadu_ps(ptr.add(j * 8)), mx), neg30);
            let e = exp_ps_avx2(d);
            _mm256_storeu_ps(exp_ptr.add(j * 8), e);
            sum_e = _mm256_add_ps(sum_e, e);
        }
        let inv_s = _mm256_div_ps(
            _mm256_set1_ps(0.125),
            _mm256_max_ps(sum_e, _mm256_set1_ps(1e-12)),
        );
        let mut row_buf = [0.0f32; 8];
        for (j, slot) in p_hl.iter_mut().enumerate().take(n_hl) {
            let p = _mm256_mul_ps(_mm256_loadu_ps(exp_ptr.add(j * 8)), inv_s);
            _mm256_storeu_ps(row_buf.as_mut_ptr(), p);
            *slot = ((row_buf[0] as f64 + row_buf[1] as f64)
                + (row_buf[2] as f64 + row_buf[3] as f64))
                + ((row_buf[4] as f64 + row_buf[5] as f64)
                    + (row_buf[6] as f64 + row_buf[7] as f64));
        }
    }
}

/// Vectorized AVX2 + FMA `CORAL-36` survival probabilities across `k_ens == 8` ensemble members
/// (replaces 576 scalar `f64::exp()` calls per item across M0/M1).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn eval_coral_surv8_avx2(
    b: &[u8],
    coral_b_off: usize,
    n_coral: usize,
    cw_out: &[f32; 8],
    surv: &mut [f64; MAX_V4_THRESH],
) {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_div_ps, _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_set_ps,
        _mm256_set1_ps, _mm256_storeu_ps, _mm256_sub_ps,
    };
    assert!(n_coral <= MAX_V4_THRESH && has_byte_range(b.len(), coral_b_off, n_coral, 8 * 4));
    let cb_base = b.as_ptr().wrapping_add(coral_b_off);

    // SAFETY: Upfront `assert!` proved `cb_base` covers `8 * n_coral * 4` bytes.
    unsafe {
        let cw_v = _mm256_loadu_ps(cw_out.as_ptr());
        let neg30 = _mm256_set1_ps(-30.0);
        let pos30 = _mm256_set1_ps(30.0);
        let zero = _mm256_set1_ps(0.0);
        let one = _mm256_set1_ps(1.0);
        let mut s_buf = [0.0f32; 8];
        for (c, s_slot) in surv.iter_mut().enumerate().take(n_coral) {
            let cb_v = _mm256_set_ps(
                ptr_f32(cb_base, (7 * n_coral + c) * 4),
                ptr_f32(cb_base, (6 * n_coral + c) * 4),
                ptr_f32(cb_base, (5 * n_coral + c) * 4),
                ptr_f32(cb_base, (4 * n_coral + c) * 4),
                ptr_f32(cb_base, (3 * n_coral + c) * 4),
                ptr_f32(cb_base, (2 * n_coral + c) * 4),
                ptr_f32(cb_base, (n_coral + c) * 4),
                ptr_f32(cb_base, c * 4),
            );
            let lg = _mm256_min_ps(_mm256_max_ps(_mm256_add_ps(cw_v, cb_v), neg30), pos30);
            let sig = _mm256_div_ps(
                one,
                _mm256_add_ps(one, exp_ps_avx2(_mm256_sub_ps(zero, lg))),
            );
            _mm256_storeu_ps(s_buf.as_mut_ptr(), sig);
            let sum = ((s_buf[0] as f64 + s_buf[1] as f64) + (s_buf[2] as f64 + s_buf[3] as f64))
                + ((s_buf[4] as f64 + s_buf[5] as f64) + (s_buf[6] as f64 + s_buf[7] as f64));
            *s_slot = sum * 0.125;
        }
    }
}

pub(super) fn eval_hl_softmax8(
    hl_log: &[[f32; 8]],
    n_hl: usize,
    k_ens: usize,
    p_hl: &mut [f64; MAX_V4_BINS],
) {
    #[cfg(target_arch = "x86_64")]
    if k_ens == 8 && has_avx2_fma_f16c() {
        // SAFETY: Cached CPUID verified AVX2 + FMA; bounds asserted inside kernel.
        unsafe {
            eval_hl_softmax8_avx2(hl_log, n_hl, p_hl);
        }
        return;
    }
    let inv_k = 1.0 / (k_ens as f64);
    for k in 0..k_ens {
        let mut mx = f64::NEG_INFINITY;
        for row in hl_log.iter().take(n_hl) {
            mx = mx.max(row[k] as f64);
        }
        let mut sum_e = 0.0f64;
        let mut exps = [0.0f64; MAX_V4_BINS];
        for j in 0..n_hl {
            let e = ((hl_log[j][k] as f64) - mx).exp();
            exps[j] = e;
            sum_e += e;
        }
        let inv_s = inv_k / sum_e.max(1e-12);
        for j in 0..n_hl {
            p_hl[j] += exps[j] * inv_s;
        }
    }
}

pub(super) fn eval_coral_surv8(
    b: &[u8],
    coral_b_off: usize,
    n_coral: usize,
    k_ens: usize,
    cw_out: &[f32; 8],
    surv: &mut [f64; MAX_V4_THRESH],
) {
    #[cfg(target_arch = "x86_64")]
    if k_ens == 8 && has_avx2_fma_f16c() {
        // SAFETY: Cached CPUID verified AVX2 + FMA; bounds asserted inside kernel.
        unsafe {
            eval_coral_surv8_avx2(b, coral_b_off, n_coral, cw_out, surv);
        }
        return;
    }
    let inv_k = 1.0 / (k_ens as f64);
    for (c, s_slot) in surv.iter_mut().enumerate().take(n_coral) {
        let mut acc = 0.0f64;
        for (k, &cw_k) in cw_out.iter().enumerate().take(k_ens) {
            let cb = read_f32(b, coral_b_off + (k * n_coral + c) * 4) as f64;
            let lg = ((cw_k as f64) + cb).clamp(-30.0, 30.0);
            acc += 1.0 / (1.0 + (-lg).exp());
        }
        *s_slot = acc * inv_k;
    }
}

/// Vectorized AVX2 4-wide `f64` Laplace CDF accumulation (2-`exp`, `const_diff` right-tail).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn accumulate_laplace_cdf_avx2(
    grid: &[f32],
    g_lo: f64,
    dg: f64,
    inv_dg: f64,
    mu_e: f64,
    inv_be: f64,
    w_ke: f64,
    cdf_acc: &mut [f64; MAX_V4_GRID],
    const_diff: &mut [f64; MAX_V4_GRID],
) {
    use std::arch::x86_64::{
        _mm256_add_pd, _mm256_cvtsd_f64, _mm256_loadu_pd, _mm256_mul_pd, _mm256_set_pd,
        _mm256_set1_pd, _mm256_storeu_pd, _mm256_sub_pd,
    };
    let n_grid = grid.len();
    assert!(n_grid <= MAX_V4_GRID);
    let step = (-dg * inv_be).exp();
    let step2 = step * step;
    let step3 = step2 * step;
    let step4 = step2 * step2;
    let cutoff = w_ke * 1e-11;

    let mid_f = ((mu_e - g_lo) * inv_dg).ceil();
    let mid = if mid_f <= 0.0 {
        0usize
    } else if mid_f >= (n_grid as f64) {
        n_grid
    } else {
        mid_f as usize
    };

    let (val_left_init, val_right_init) = if mid > 0 && mid < n_grid {
        let d_r = (grid[mid] as f64) - mu_e;
        let vr = 0.5 * (-(d_r * inv_be)).clamp(-25.0, 0.0).exp();
        let vl = if d_r >= 0.0 && d_r <= dg * 1.01 && vr > 1e-9 {
            (0.25 * step) / vr
        } else {
            0.5 * (((grid[mid - 1] as f64) - mu_e) * inv_be)
                .clamp(-25.0, 0.0)
                .exp()
        };
        (vl, vr)
    } else if mid > 0 {
        let vl = 0.5
            * (((grid[mid - 1] as f64) - mu_e) * inv_be)
                .clamp(-25.0, 0.0)
                .exp();
        (vl, 0.0)
    } else {
        let vr = 0.5
            * (-(((grid[0] as f64) - mu_e) * inv_be))
                .clamp(-25.0, 0.0)
                .exp();
        (0.0, vr)
    };

    let acc_ptr = cdf_acc.as_mut_ptr();
    let step4_v = _mm256_set1_pd(step4);

    if mid > 0 {
        let wv0 = w_ke * val_left_init;
        let mut g = mid;
        // Left tail decays going downwards: lanes [g-4, g-3, g-2, g-1] hold [wv*s^3, wv*s^2, wv*s, wv].
        let mut wv_v = _mm256_set_pd(wv0, wv0 * step, wv0 * step2, wv0 * step3);
        let mut wv_hi = wv0;
        while g >= 4 && wv_hi >= cutoff {
            g -= 4;
            // SAFETY: `g + 4 <= mid <= n_grid <= MAX_V4_GRID`.
            unsafe {
                let p = acc_ptr.add(g);
                _mm256_storeu_pd(p, _mm256_add_pd(_mm256_loadu_pd(p), wv_v));
            }
            wv_v = _mm256_mul_pd(wv_v, step4_v);
            wv_hi *= step4;
        }
        let mut wv = wv_hi;
        while g > 0 && wv >= cutoff {
            g -= 1;
            cdf_acc[g] += wv;
            wv *= step;
        }
    }
    if mid < n_grid {
        const_diff[mid] += w_ke;
        let wv0 = w_ke * val_right_init;
        let mut g = mid;
        // Right tail decays going upwards: lanes [g, g+1, g+2, g+3] hold [wv, wv*s, wv*s^2, wv*s^3].
        let mut wv_v = _mm256_set_pd(wv0 * step3, wv0 * step2, wv0 * step, wv0);
        while g + 4 <= n_grid && _mm256_cvtsd_f64(wv_v) >= cutoff {
            // SAFETY: `g + 4 <= n_grid <= MAX_V4_GRID`.
            unsafe {
                let p = acc_ptr.add(g);
                _mm256_storeu_pd(p, _mm256_sub_pd(_mm256_loadu_pd(p), wv_v));
            }
            wv_v = _mm256_mul_pd(wv_v, step4_v);
            g += 4;
        }
        let mut wv = _mm256_cvtsd_f64(wv_v);
        while g < n_grid && wv >= cutoff {
            cdf_acc[g] -= wv;
            wv *= step;
            g += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
pub(super) fn accumulate_laplace_cdf_fast(
    grid: &[f32],
    g_lo: f64,
    dg: f64,
    inv_dg: f64,
    mu_e: f64,
    inv_be: f64,
    w_ke: f64,
    cdf_acc: &mut [f64; MAX_V4_GRID],
    const_diff: &mut [f64; MAX_V4_GRID],
) {
    #[cfg(target_arch = "x86_64")]
    if has_avx2_fma_f16c() {
        // SAFETY: Cached CPUID verified AVX2; `n_grid <= MAX_V4_GRID` asserted inside kernel.
        unsafe {
            accumulate_laplace_cdf_avx2(
                grid, g_lo, dg, inv_dg, mu_e, inv_be, w_ke, cdf_acc, const_diff,
            );
        }
        return;
    }
    accumulate_laplace_cdf(
        grid, g_lo, dg, inv_dg, mu_e, inv_be, w_ke, cdf_acc, const_diff,
    );
}

/// Vectorized `xr[i][k] = x[i][k] * r[k][i]` prologue for `k_ens == 8` using 8x8 transpose.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn eval_be_xr8_avx2(
    b: &[u8],
    r_off: usize,
    d_in: usize,
    x: &[[f32; 8]],
    xr: &mut [[f32; 8]],
) {
    use std::arch::x86_64::{_mm256_loadu_ps, _mm256_mul_ps, _mm256_storeu_ps};
    assert!(x.len() >= d_in && xr.len() >= d_in && has_byte_range(b.len(), r_off, d_in, 8 * 4));
    let r_base = b.as_ptr().wrapping_add(r_off);
    let x_ptr = x.as_ptr() as *const f32;
    let xr_ptr = xr.as_mut_ptr() as *mut f32;

    let mut i = 0usize;
    while i + 8 <= d_in {
        // SAFETY: `i + 8 <= d_in`, `r_off + 8*d_in*4 <= b.len()`, `x`/`xr` have `>= d_in` rows.
        unsafe {
            let mut r0 = _mm256_loadu_ps(r_base.add(i * 4) as *const f32);
            let mut r1 = _mm256_loadu_ps(r_base.add((d_in + i) * 4) as *const f32);
            let mut r2 = _mm256_loadu_ps(r_base.add((2 * d_in + i) * 4) as *const f32);
            let mut r3 = _mm256_loadu_ps(r_base.add((3 * d_in + i) * 4) as *const f32);
            let mut r4 = _mm256_loadu_ps(r_base.add((4 * d_in + i) * 4) as *const f32);
            let mut r5 = _mm256_loadu_ps(r_base.add((5 * d_in + i) * 4) as *const f32);
            let mut r6 = _mm256_loadu_ps(r_base.add((6 * d_in + i) * 4) as *const f32);
            let mut r7 = _mm256_loadu_ps(r_base.add((7 * d_in + i) * 4) as *const f32);
            transpose8x8_ps(
                &mut r0, &mut r1, &mut r2, &mut r3, &mut r4, &mut r5, &mut r6, &mut r7,
            );

            _mm256_storeu_ps(
                xr_ptr.add(i * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add(i * 8)), r0),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 1) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 1) * 8)), r1),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 2) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 2) * 8)), r2),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 3) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 3) * 8)), r3),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 4) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 4) * 8)), r4),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 5) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 5) * 8)), r5),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 6) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 6) * 8)), r6),
            );
            _mm256_storeu_ps(
                xr_ptr.add((i + 7) * 8),
                _mm256_mul_ps(_mm256_loadu_ps(x_ptr.add((i + 7) * 8)), r7),
            );
        }
        i += 8;
    }
    while i < d_in {
        for k in 0..8 {
            // SAFETY: `i < d_in` and `k < 8`.
            let rv = unsafe { ptr_f32(r_base, (k * d_in + i) * 4) };
            xr[i][k] = x[i][k] * rv;
        }
        i += 1;
    }
}

/// Hardware AVX2 + FMA + F16C kernel for `POE2M4` TabM `k_ens == 8` FP16 BatchEnsemble layers.
/// Uses 8-row × 32-col panel conversion (`_mm256_cvtph_ps` converting 8 weights/instr into a
/// 1 KiB L1-resident panel) followed by a pure FMA + memory-operand `vbroadcastss` microkernel
/// (zero Port-5 shuffle bottleneck and zero store-to-load forwarding stalls), plus an 8x8
/// vectorized `s`/`b` epilogue.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma,f16c")]
unsafe fn eval_be_layer8_f16_avx2(
    b: &[u8],
    layer: BeLayerOff,
    xr: &[[f32; 8]],
    out: &mut [[f32; 8]],
) {
    use std::arch::x86_64::{
        __m128i, _mm_cvtph_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtss_f32,
        _mm_loadu_si128, _mm256_broadcast_ss, _mm256_castps128_ps256, _mm256_cvtph_ps,
        _mm256_fmadd_ps, _mm256_insertf128_ps, _mm256_loadu_ps, _mm256_permute_ps, _mm256_set1_ps,
        _mm256_setzero_ps, _mm256_storeu_ps,
    };
    // 36-float row stride (144 bytes, NOT a power of 2) prevents L1D set/bank conflicts
    // when broadcasting `&panel.0[0..8][c]` for the same column `c`.
    #[repr(C, align(32))]
    struct Panel8x36([[f32; 36]; 8]);

    #[inline]
    #[target_feature(enable = "avx2,fma,f16c")]
    unsafe fn fma4_row(
        row: *const u8,
        off: usize,
        x0: std::arch::x86_64::__m256,
        x1: std::arch::x86_64::__m256,
        x2: std::arch::x86_64::__m256,
        x3: std::arch::x86_64::__m256,
        acc: std::arch::x86_64::__m256,
    ) -> std::arch::x86_64::__m256 {
        // SAFETY: Caller guarantees `row.add(off..off+8)` is readable.
        unsafe {
            let w = _mm_cvtph_ps(_mm_cvtsi64_si128(ptr_i64(row, off)));
            let ww = _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(w), w);
            let acc = _mm256_fmadd_ps(_mm256_permute_ps::<0x00>(ww), x0, acc);
            let acc = _mm256_fmadd_ps(_mm256_permute_ps::<0x55>(ww), x1, acc);
            let acc = _mm256_fmadd_ps(_mm256_permute_ps::<0xAA>(ww), x2, acc);
            _mm256_fmadd_ps(_mm256_permute_ps::<0xFF>(ww), x3, acc)
        }
    }

    let d_in = layer.d_in;
    let d_out = layer.d_out;
    let stride = d_in.checked_mul(2).expect("d_in * 2 overflow");
    assert!(
        xr.len() >= d_in
            && out.len() >= d_out
            && has_byte_range(b.len(), layer.w_off, d_out, stride)
            && has_byte_range(b.len(), layer.s_off, d_out, 8 * 4)
            && has_byte_range(b.len(), layer.b_off, d_out, 8 * 4)
    );

    let w_base = b.as_ptr().wrapping_add(layer.w_off);
    let s_base = b.as_ptr().wrapping_add(layer.s_off);
    let b_base = b.as_ptr().wrapping_add(layer.b_off);
    let xr_ptr = xr.as_ptr() as *const f32;
    let out_ptr = out.as_mut_ptr() as *mut f32;

    let mut panel = Panel8x36([[0.0f32; 36]; 8]);
    let mut o = 0usize;
    while o + 8 <= d_out {
        // SAFETY: Upfront `assert!` guarantees `o + 8 <= d_out` and all weight/s/b/xr/out pointers
        // are within bounds for the entire 8-row block.
        unsafe {
            let r0 = w_base.add(o * stride);
            let r1 = w_base.add((o + 1) * stride);
            let r2 = w_base.add((o + 2) * stride);
            let r3 = w_base.add((o + 3) * stride);
            let r4 = w_base.add((o + 4) * stride);
            let r5 = w_base.add((o + 5) * stride);
            let r6 = w_base.add((o + 6) * stride);
            let r7 = w_base.add((o + 7) * stride);
            let rows = [r0, r1, r2, r3, r4, r5, r6, r7];

            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();
            let mut a4 = _mm256_setzero_ps();
            let mut a5 = _mm256_setzero_ps();
            let mut a6 = _mm256_setzero_ps();
            let mut a7 = _mm256_setzero_ps();

            let mut i = 0usize;
            while i + 32 <= d_in {
                let off = i * 2;
                for (r_idx, &row) in rows.iter().enumerate() {
                    let dst = panel.0[r_idx].as_mut_ptr();
                    _mm256_storeu_ps(
                        dst,
                        _mm256_cvtph_ps(_mm_loadu_si128(row.add(off) as *const __m128i)),
                    );
                    _mm256_storeu_ps(
                        dst.add(8),
                        _mm256_cvtph_ps(_mm_loadu_si128(row.add(off + 16) as *const __m128i)),
                    );
                    _mm256_storeu_ps(
                        dst.add(16),
                        _mm256_cvtph_ps(_mm_loadu_si128(row.add(off + 32) as *const __m128i)),
                    );
                    _mm256_storeu_ps(
                        dst.add(24),
                        _mm256_cvtph_ps(_mm_loadu_si128(row.add(off + 48) as *const __m128i)),
                    );
                }
                for c in 0..32 {
                    let xc = _mm256_loadu_ps(xr_ptr.add((i + c) * 8));
                    a0 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[0][c]), xc, a0);
                    a1 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[1][c]), xc, a1);
                    a2 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[2][c]), xc, a2);
                    a3 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[3][c]), xc, a3);
                    a4 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[4][c]), xc, a4);
                    a5 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[5][c]), xc, a5);
                    a6 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[6][c]), xc, a6);
                    a7 = _mm256_fmadd_ps(_mm256_broadcast_ss(&panel.0[7][c]), xc, a7);
                }
                i += 32;
            }
            while i + 4 <= d_in {
                let off = i * 2;
                let x0 = _mm256_loadu_ps(xr_ptr.add(i * 8));
                let x1 = _mm256_loadu_ps(xr_ptr.add((i + 1) * 8));
                let x2 = _mm256_loadu_ps(xr_ptr.add((i + 2) * 8));
                let x3 = _mm256_loadu_ps(xr_ptr.add((i + 3) * 8));

                a0 = fma4_row(r0, off, x0, x1, x2, x3, a0);
                a1 = fma4_row(r1, off, x0, x1, x2, x3, a1);
                a2 = fma4_row(r2, off, x0, x1, x2, x3, a2);
                a3 = fma4_row(r3, off, x0, x1, x2, x3, a3);
                a4 = fma4_row(r4, off, x0, x1, x2, x3, a4);
                a5 = fma4_row(r5, off, x0, x1, x2, x3, a5);
                a6 = fma4_row(r6, off, x0, x1, x2, x3, a6);
                a7 = fma4_row(r7, off, x0, x1, x2, x3, a7);

                i += 4;
            }
            while i < d_in {
                let off = i * 2;
                let xv = _mm256_loadu_ps(xr_ptr.add(i * 8));
                let w0 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r0, off) as i32)));
                let w1 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r1, off) as i32)));
                let w2 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r2, off) as i32)));
                let w3 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r3, off) as i32)));
                let w4 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r4, off) as i32)));
                let w5 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r5, off) as i32)));
                let w6 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r6, off) as i32)));
                let w7 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r7, off) as i32)));
                a0 = _mm256_fmadd_ps(_mm256_set1_ps(w0), xv, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(w1), xv, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(w2), xv, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(w3), xv, a3);
                a4 = _mm256_fmadd_ps(_mm256_set1_ps(w4), xv, a4);
                a5 = _mm256_fmadd_ps(_mm256_set1_ps(w5), xv, a5);
                a6 = _mm256_fmadd_ps(_mm256_set1_ps(w6), xv, a6);
                a7 = _mm256_fmadd_ps(_mm256_set1_ps(w7), xv, a7);
                i += 1;
            }

            // Vectorized `out[o+dr][k] = a[dr][k] * s[k][o+dr] + b[k][o+dr]` via 8x8 transpose.
            transpose8x8_ps(
                &mut a0, &mut a1, &mut a2, &mut a3, &mut a4, &mut a5, &mut a6, &mut a7,
            );
            a0 = _mm256_fmadd_ps(
                a0,
                _mm256_loadu_ps(s_base.add(o * 4) as *const f32),
                _mm256_loadu_ps(b_base.add(o * 4) as *const f32),
            );
            a1 = _mm256_fmadd_ps(
                a1,
                _mm256_loadu_ps(s_base.add((d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((d_out + o) * 4) as *const f32),
            );
            a2 = _mm256_fmadd_ps(
                a2,
                _mm256_loadu_ps(s_base.add((2 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((2 * d_out + o) * 4) as *const f32),
            );
            a3 = _mm256_fmadd_ps(
                a3,
                _mm256_loadu_ps(s_base.add((3 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((3 * d_out + o) * 4) as *const f32),
            );
            a4 = _mm256_fmadd_ps(
                a4,
                _mm256_loadu_ps(s_base.add((4 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((4 * d_out + o) * 4) as *const f32),
            );
            a5 = _mm256_fmadd_ps(
                a5,
                _mm256_loadu_ps(s_base.add((5 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((5 * d_out + o) * 4) as *const f32),
            );
            a6 = _mm256_fmadd_ps(
                a6,
                _mm256_loadu_ps(s_base.add((6 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((6 * d_out + o) * 4) as *const f32),
            );
            a7 = _mm256_fmadd_ps(
                a7,
                _mm256_loadu_ps(s_base.add((7 * d_out + o) * 4) as *const f32),
                _mm256_loadu_ps(b_base.add((7 * d_out + o) * 4) as *const f32),
            );
            transpose8x8_ps(
                &mut a0, &mut a1, &mut a2, &mut a3, &mut a4, &mut a5, &mut a6, &mut a7,
            );

            _mm256_storeu_ps(out_ptr.add(o * 8), a0);
            _mm256_storeu_ps(out_ptr.add((o + 1) * 8), a1);
            _mm256_storeu_ps(out_ptr.add((o + 2) * 8), a2);
            _mm256_storeu_ps(out_ptr.add((o + 3) * 8), a3);
            _mm256_storeu_ps(out_ptr.add((o + 4) * 8), a4);
            _mm256_storeu_ps(out_ptr.add((o + 5) * 8), a5);
            _mm256_storeu_ps(out_ptr.add((o + 6) * 8), a6);
            _mm256_storeu_ps(out_ptr.add((o + 7) * 8), a7);
        }
        o += 8;
    }

    while o + 4 <= d_out {
        // SAFETY: `o + 4 <= d_out`, upfront `assert!` checked all buffers.
        unsafe {
            let r0 = w_base.add(o * stride);
            let r1 = w_base.add((o + 1) * stride);
            let r2 = w_base.add((o + 2) * stride);
            let r3 = w_base.add((o + 3) * stride);

            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut a2 = _mm256_setzero_ps();
            let mut a3 = _mm256_setzero_ps();

            let mut i = 0usize;
            while i + 4 <= d_in {
                let off = i * 2;
                let x0 = _mm256_loadu_ps(xr_ptr.add(i * 8));
                let x1 = _mm256_loadu_ps(xr_ptr.add((i + 1) * 8));
                let x2 = _mm256_loadu_ps(xr_ptr.add((i + 2) * 8));
                let x3 = _mm256_loadu_ps(xr_ptr.add((i + 3) * 8));

                a0 = fma4_row(r0, off, x0, x1, x2, x3, a0);
                a1 = fma4_row(r1, off, x0, x1, x2, x3, a1);
                a2 = fma4_row(r2, off, x0, x1, x2, x3, a2);
                a3 = fma4_row(r3, off, x0, x1, x2, x3, a3);
                i += 4;
            }
            while i < d_in {
                let off = i * 2;
                let xv = _mm256_loadu_ps(xr_ptr.add(i * 8));
                let w0 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r0, off) as i32)));
                let w1 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r1, off) as i32)));
                let w2 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r2, off) as i32)));
                let w3 = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(r3, off) as i32)));
                a0 = _mm256_fmadd_ps(_mm256_set1_ps(w0), xv, a0);
                a1 = _mm256_fmadd_ps(_mm256_set1_ps(w1), xv, a1);
                a2 = _mm256_fmadd_ps(_mm256_set1_ps(w2), xv, a2);
                a3 = _mm256_fmadd_ps(_mm256_set1_ps(w3), xv, a3);
                i += 1;
            }

            let mut s0 = [0.0f32; 8];
            let mut s1 = [0.0f32; 8];
            let mut s2 = [0.0f32; 8];
            let mut s3 = [0.0f32; 8];
            _mm256_storeu_ps(s0.as_mut_ptr(), a0);
            _mm256_storeu_ps(s1.as_mut_ptr(), a1);
            _mm256_storeu_ps(s2.as_mut_ptr(), a2);
            _mm256_storeu_ps(s3.as_mut_ptr(), a3);
            for (dr, acc) in [(0usize, &s0), (1, &s1), (2, &s2), (3, &s3)] {
                let oo = o + dr;
                let out_row = &mut out[oo];
                for (k, &ak) in acc.iter().enumerate() {
                    let idx = (k * d_out + oo) * 4;
                    out_row[k] = ak * ptr_f32(s_base, idx) + ptr_f32(b_base, idx);
                }
            }
        }
        o += 4;
    }

    while o < d_out {
        // SAFETY: `o < d_out`, upfront `assert!` checked all buffers.
        unsafe {
            let row = w_base.add(o * stride);
            let mut acc = _mm256_setzero_ps();
            let mut i = 0usize;
            while i + 4 <= d_in {
                let off = i * 2;
                let x0 = _mm256_loadu_ps(xr_ptr.add(i * 8));
                let x1 = _mm256_loadu_ps(xr_ptr.add((i + 1) * 8));
                let x2 = _mm256_loadu_ps(xr_ptr.add((i + 2) * 8));
                let x3 = _mm256_loadu_ps(xr_ptr.add((i + 3) * 8));
                acc = fma4_row(row, off, x0, x1, x2, x3, acc);
                i += 4;
            }
            while i < d_in {
                let w = _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(ptr_u16(row, i * 2) as i32)));
                acc = _mm256_fmadd_ps(_mm256_set1_ps(w), _mm256_loadu_ps(xr_ptr.add(i * 8)), acc);
                i += 1;
            }
            let mut buf = [0.0f32; 8];
            _mm256_storeu_ps(buf.as_mut_ptr(), acc);
            let out_row = &mut out[o];
            for (k, &ak) in buf.iter().enumerate() {
                let idx = (k * d_out + o) * 4;
                out_row[k] = ak * ptr_f32(s_base, idx) + ptr_f32(b_base, idx);
            }
        }
        o += 1;
    }
}

/// Hardware AVX2 + FMA kernel for `POE2M4` TabM `k_ens == 8` FP32 BatchEnsemble layers (e.g. `coral_w`).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn eval_be_layer8_f32_avx2(
    b: &[u8],
    layer: BeLayerOff,
    xr: &[[f32; 8]],
    out: &mut [[f32; 8]],
) {
    use std::arch::x86_64::{
        _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_set1_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };
    let d_in = layer.d_in;
    let d_out = layer.d_out;
    let stride = d_in.checked_mul(4).expect("d_in * 4 overflow");
    assert!(
        xr.len() >= d_in
            && out.len() >= d_out
            && has_byte_range(b.len(), layer.w_off, d_out, stride)
            && has_byte_range(b.len(), layer.s_off, d_out, 8 * 4)
            && has_byte_range(b.len(), layer.b_off, d_out, 8 * 4)
    );
    let w_base = b.as_ptr().wrapping_add(layer.w_off);
    let s_base = b.as_ptr().wrapping_add(layer.s_off);
    let b_base = b.as_ptr().wrapping_add(layer.b_off);
    let xr_ptr = xr.as_ptr() as *const f32;

    for (o, out_row) in out.iter_mut().enumerate().take(d_out) {
        // SAFETY: `o < d_out`, upfront `assert!` validated all slice lengths.
        unsafe {
            let row = w_base.add(o * stride);
            let mut a0 = _mm256_setzero_ps();
            let mut a1 = _mm256_setzero_ps();
            let mut i = 0usize;
            while i + 4 <= d_in {
                a0 = _mm256_fmadd_ps(
                    _mm256_set1_ps(ptr_f32(row, i * 4)),
                    _mm256_loadu_ps(xr_ptr.add(i * 8)),
                    a0,
                );
                a1 = _mm256_fmadd_ps(
                    _mm256_set1_ps(ptr_f32(row, (i + 1) * 4)),
                    _mm256_loadu_ps(xr_ptr.add((i + 1) * 8)),
                    a1,
                );
                a0 = _mm256_fmadd_ps(
                    _mm256_set1_ps(ptr_f32(row, (i + 2) * 4)),
                    _mm256_loadu_ps(xr_ptr.add((i + 2) * 8)),
                    a0,
                );
                a1 = _mm256_fmadd_ps(
                    _mm256_set1_ps(ptr_f32(row, (i + 3) * 4)),
                    _mm256_loadu_ps(xr_ptr.add((i + 3) * 8)),
                    a1,
                );
                i += 4;
            }
            let mut acc = std::arch::x86_64::_mm256_add_ps(a0, a1);
            while i < d_in {
                acc = _mm256_fmadd_ps(
                    _mm256_set1_ps(ptr_f32(row, i * 4)),
                    _mm256_loadu_ps(xr_ptr.add(i * 8)),
                    acc,
                );
                i += 1;
            }
            let mut buf = [0.0f32; 8];
            _mm256_storeu_ps(buf.as_mut_ptr(), acc);
            for (k, &ak) in buf.iter().enumerate() {
                let idx = (k * d_out + o) * 4;
                out_row[k] = ak * ptr_f32(s_base, idx) + ptr_f32(b_base, idx);
            }
        }
    }
}

/// Vectorized AVX2 + FMA `LayerNorm + SiLU` for `k_ens == 8` using 8-wide 1-ULP `exp_ps_avx2`
/// (eliminates 26,624 scalar `libm::exp(f64)` calls per item!).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn layernorm_silu8_avx2(
    b: &[u8],
    buf: &mut [[f32; 8]],
    dim: usize,
    lw_off: usize,
    lb_off: usize,
) {
    use std::arch::x86_64::{
        _mm256_add_pd, _mm256_add_ps, _mm256_castps256_ps128, _mm256_cvtpd_ps, _mm256_cvtps_pd,
        _mm256_div_pd, _mm256_div_ps, _mm256_extractf128_ps, _mm256_fmadd_pd, _mm256_fmadd_ps,
        _mm256_loadu_ps, _mm256_max_ps, _mm256_min_ps, _mm256_mul_pd, _mm256_mul_ps,
        _mm256_set_m128, _mm256_set1_pd, _mm256_set1_ps, _mm256_setzero_pd, _mm256_sqrt_pd,
        _mm256_storeu_ps, _mm256_sub_pd, _mm256_sub_ps,
    };
    assert!(
        buf.len() >= dim
            && has_byte_range(b.len(), lw_off, dim, 4)
            && has_byte_range(b.len(), lb_off, dim, 4)
    );
    let buf_ptr = buf.as_mut_ptr() as *mut f32;
    let lw_base = b.as_ptr().wrapping_add(lw_off);
    let lb_base = b.as_ptr().wrapping_add(lb_off);

    // SAFETY: Upfront `assert!` proves `buf_ptr..buf_ptr+dim*8`, `lw_base..+dim*4`, `lb_base..+dim*4` valid.
    unsafe {
        let mut sum_lo = _mm256_setzero_pd();
        let mut sum_hi = _mm256_setzero_pd();
        for o in 0..dim {
            let v = _mm256_loadu_ps(buf_ptr.add(o * 8));
            sum_lo = _mm256_add_pd(sum_lo, _mm256_cvtps_pd(_mm256_castps256_ps128(v)));
            sum_hi = _mm256_add_pd(sum_hi, _mm256_cvtps_pd(_mm256_extractf128_ps::<1>(v)));
        }
        let inv_d = _mm256_set1_pd(1.0 / (dim as f64));
        let mean_lo = _mm256_mul_pd(sum_lo, inv_d);
        let mean_hi = _mm256_mul_pd(sum_hi, inv_d);

        let mut var_lo = _mm256_setzero_pd();
        let mut var_hi = _mm256_setzero_pd();
        for o in 0..dim {
            let v = _mm256_loadu_ps(buf_ptr.add(o * 8));
            let d_lo = _mm256_sub_pd(_mm256_cvtps_pd(_mm256_castps256_ps128(v)), mean_lo);
            let d_hi = _mm256_sub_pd(_mm256_cvtps_pd(_mm256_extractf128_ps::<1>(v)), mean_hi);
            var_lo = _mm256_fmadd_pd(d_lo, d_lo, var_lo);
            var_hi = _mm256_fmadd_pd(d_hi, d_hi, var_hi);
        }
        let eps = _mm256_set1_pd(1e-5);
        let one_pd = _mm256_set1_pd(1.0);
        let inv_sd_lo = _mm256_div_pd(one_pd, _mm256_sqrt_pd(_mm256_fmadd_pd(var_lo, inv_d, eps)));
        let inv_sd_hi = _mm256_div_pd(one_pd, _mm256_sqrt_pd(_mm256_fmadd_pd(var_hi, inv_d, eps)));

        let mean_ps = _mm256_set_m128(_mm256_cvtpd_ps(mean_hi), _mm256_cvtpd_ps(mean_lo));
        let inv_sd_ps = _mm256_set_m128(_mm256_cvtpd_ps(inv_sd_hi), _mm256_cvtpd_ps(inv_sd_lo));
        let neg30 = _mm256_set1_ps(-30.0);
        let pos30 = _mm256_set1_ps(30.0);
        let zero = _mm256_set1_ps(0.0);
        let one = _mm256_set1_ps(1.0);

        for o in 0..dim {
            let p = buf_ptr.add(o * 8);
            let v = _mm256_loadu_ps(p);
            let lw = _mm256_set1_ps(ptr_f32(lw_base, o * 4));
            let lb = _mm256_set1_ps(ptr_f32(lb_base, o * 4));
            let xn = _mm256_fmadd_ps(_mm256_mul_ps(_mm256_sub_ps(v, mean_ps), inv_sd_ps), lw, lb);
            let neg_clamped = _mm256_sub_ps(zero, _mm256_min_ps(_mm256_max_ps(xn, neg30), pos30));
            let e = exp_ps_avx2(neg_clamped);
            let out_v = _mm256_div_ps(xn, _mm256_add_ps(one, e));
            _mm256_storeu_ps(p, out_v);
        }
    }
}

/// Hardware AVX2 + F16C depth-7 `OrdCatBoost` kernel: 4-tree batching, branchless
/// `_mm256_cmp_ps::<_CMP_GT_OQ>` + `_mm256_movemask_ps` index synthesis, prefetch, and
/// 4-leaf hardware `_mm_cvtph_ps` decode.
///
/// # Safety
/// Caller must verify AVX2 + F16C support and that every split feature index in `subs`
/// has been validated `< N_GBDT_V4`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,f16c")]
unsafe fn eval_ord_catboost_d7_avx2(
    b: &[u8],
    subs: &[OrdCbSub],
    x306: &[f32; N_GBDT_V4],
    surv: &mut [f64; MAX_V4_THRESH],
) {
    use std::arch::x86_64::{
        _CMP_GT_OQ, _MM_HINT_T0, _mm_cvtph_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtss_f32,
        _mm_prefetch, _mm256_add_pd, _mm256_cmp_ps, _mm256_cvtps_pd, _mm256_movemask_ps,
        _mm256_set_ps, _mm256_setzero_pd, _mm256_storeu_pd,
    };
    assert!(subs.len() <= MAX_V4_THRESH);
    let x_ptr = x306.as_ptr();

    for (j, sub) in subs.iter().enumerate() {
        let n_trees = sub.n_trees;
        assert!(
            has_byte_range(b.len(), sub.splits_off, n_trees, 56)
                && has_byte_range(b.len(), sub.leaves_off, n_trees, 256)
        );
        let sp_base = b.as_ptr().wrapping_add(sub.splits_off);
        let lv_base = b.as_ptr().wrapping_add(sub.leaves_off);

        let mut acc_pd = _mm256_setzero_pd();
        let mut t = 0usize;

        // SAFETY: Caller proved all split `feat < N_GBDT_V4`, upfront `assert!` proved `sp_base`
        // and `lv_base` cover all `n_trees` trees, and `& 0x7F` bounds `idx < 128`.
        // Macro expansion stays inside this `#[target_feature(enable = "avx2,fma,f16c")]` fn,
        // avoiding both target-feature mismatch and out-of-line call overhead in the hot loop.
        unsafe {
            macro_rules! tree_idx_d7 {
                ($sp:expr) => {{
                    let sp: *const u8 = $sp;
                    let v0 = *x_ptr.add(ptr_u16(sp, 0) as usize);
                    let v1 = *x_ptr.add(ptr_u16(sp, 8) as usize);
                    let v2 = *x_ptr.add(ptr_u16(sp, 16) as usize);
                    let v3 = *x_ptr.add(ptr_u16(sp, 24) as usize);
                    let v4 = *x_ptr.add(ptr_u16(sp, 32) as usize);
                    let v5 = *x_ptr.add(ptr_u16(sp, 40) as usize);
                    let v6 = *x_ptr.add(ptr_u16(sp, 48) as usize);
                    let vx = _mm256_set_ps(0.0, v6, v5, v4, v3, v2, v1, v0);
                    let vb = _mm256_set_ps(
                        0.0,
                        ptr_f32(sp, 52),
                        ptr_f32(sp, 44),
                        ptr_f32(sp, 36),
                        ptr_f32(sp, 28),
                        ptr_f32(sp, 20),
                        ptr_f32(sp, 12),
                        ptr_f32(sp, 4),
                    );
                    (_mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GT_OQ>(vx, vb)) & 0x7F) as usize
                }};
            }

            // 2-stage software-pipelined 4-tree batching: prefetch leaves of batch `t`
            // while computing split indices for batch `t + 4` to hide L3 leaf latency.
            if n_trees >= 4 {
                let mut prev_l0 = tree_idx_d7!(sp_base);
                let mut prev_l1 = 128 + tree_idx_d7!(sp_base.add(56));
                let mut prev_l2 = 256 + tree_idx_d7!(sp_base.add(112));
                let mut prev_l3 = 384 + tree_idx_d7!(sp_base.add(168));
                _mm_prefetch::<_MM_HINT_T0>(lv_base.add(prev_l0 * 2) as *const i8);
                _mm_prefetch::<_MM_HINT_T0>(lv_base.add(prev_l1 * 2) as *const i8);
                _mm_prefetch::<_MM_HINT_T0>(lv_base.add(prev_l2 * 2) as *const i8);
                _mm_prefetch::<_MM_HINT_T0>(lv_base.add(prev_l3 * 2) as *const i8);
                t = 4;

                while t + 4 <= n_trees {
                    if t + 8 < n_trees {
                        _mm_prefetch::<_MM_HINT_T0>(sp_base.add((t + 8) * 56) as *const i8);
                    }
                    if t + 10 < n_trees {
                        _mm_prefetch::<_MM_HINT_T0>(sp_base.add((t + 10) * 56) as *const i8);
                    }
                    let cur_l0 = t * 128 + tree_idx_d7!(sp_base.add(t * 56));
                    let cur_l1 = (t + 1) * 128 + tree_idx_d7!(sp_base.add((t + 1) * 56));
                    let cur_l2 = (t + 2) * 128 + tree_idx_d7!(sp_base.add((t + 2) * 56));
                    let cur_l3 = (t + 3) * 128 + tree_idx_d7!(sp_base.add((t + 3) * 56));
                    _mm_prefetch::<_MM_HINT_T0>(lv_base.add(cur_l0 * 2) as *const i8);
                    _mm_prefetch::<_MM_HINT_T0>(lv_base.add(cur_l1 * 2) as *const i8);
                    _mm_prefetch::<_MM_HINT_T0>(lv_base.add(cur_l2 * 2) as *const i8);
                    _mm_prefetch::<_MM_HINT_T0>(lv_base.add(cur_l3 * 2) as *const i8);

                    let h0 = ptr_u16(lv_base, prev_l0 * 2) as u64;
                    let h1 = ptr_u16(lv_base, prev_l1 * 2) as u64;
                    let h2 = ptr_u16(lv_base, prev_l2 * 2) as u64;
                    let h3 = ptr_u16(lv_base, prev_l3 * 2) as u64;
                    let packed = h0 | (h1 << 16) | (h2 << 32) | (h3 << 48);
                    let lf = _mm_cvtph_ps(_mm_cvtsi64_si128(packed as i64));
                    acc_pd = _mm256_add_pd(acc_pd, _mm256_cvtps_pd(lf));

                    prev_l0 = cur_l0;
                    prev_l1 = cur_l1;
                    prev_l2 = cur_l2;
                    prev_l3 = cur_l3;
                    t += 4;
                }

                let h0 = ptr_u16(lv_base, prev_l0 * 2) as u64;
                let h1 = ptr_u16(lv_base, prev_l1 * 2) as u64;
                let h2 = ptr_u16(lv_base, prev_l2 * 2) as u64;
                let h3 = ptr_u16(lv_base, prev_l3 * 2) as u64;
                let packed = h0 | (h1 << 16) | (h2 << 32) | (h3 << 48);
                let lf = _mm_cvtph_ps(_mm_cvtsi64_si128(packed as i64));
                acc_pd = _mm256_add_pd(acc_pd, _mm256_cvtps_pd(lf));
            }

            let mut acc_lanes = [0.0f64; 4];
            _mm256_storeu_pd(acc_lanes.as_mut_ptr(), acc_pd);
            let mut acc = (acc_lanes[0] + acc_lanes[1]) + (acc_lanes[2] + acc_lanes[3]);

            while t < n_trees {
                let idx = tree_idx_d7!(sp_base.add(t * 56));
                let h = ptr_u16(lv_base, (t * 128 + idx) * 2) as i32;
                acc += _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(h))) as f64;
                t += 1;
            }
            let logit = ((sub.bias as f64) + (sub.scale as f64) * acc).clamp(-30.0, 30.0);
            surv[j] = 1.0 / (1.0 + (-logit).exp());
        }
    }
}

/// Hardware AVX2 + F16C 6-way register-resident interleaved `OrdLgbm` kernel with
/// `(c0 | c1 | c2 | c3 | c4 | c5) >= 0` lockstep loop, branchless `core::hint::select_unpredictable`
/// child selection, branchless `NumericLeCat0` categorical/numeric dispatch, hoisted `cat0_bit`,
/// `ALL_FINITE` specialization, and 4-leaf hardware `_mm_cvtph_ps` decode.
///
/// `KIND`: `0 = NumericLt`, `1 = NumericLeCat0`, `2 = Generic`.
///
/// # Safety
/// Caller must verify AVX2 + F16C support and that `validate_ord_lgb_subs` succeeded on `subs`
/// with a kind compatible with `KIND`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,f16c")]
unsafe fn eval_ord_lgbm_avx2<const KIND: u8, const ALL_FINITE: bool>(
    b: &[u8],
    subs: &[OrdLgbSub],
    x306: &[f32; N_GBDT_V4],
    cat0_bit: u32,
    surv: &mut [f64; MAX_V4_THRESH],
) {
    use std::arch::x86_64::{
        _MM_HINT_T0, _mm_cvtph_ps, _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtss_f32,
        _mm_prefetch, _mm256_add_pd, _mm256_cvtps_pd, _mm256_setzero_pd, _mm256_storeu_pd,
    };

    #[inline(always)]
    unsafe fn step_node<const KIND: u8, const ALL_FINITE: bool>(
        tree_sp: *const u8,
        cur: i32,
        x_ptr: *const f32,
        bm_ptr: *const u8,
        has_bm: bool,
        cat0_bit: u32,
    ) -> i32 {
        // SAFETY: Caller guarantees `cur >= 0`, `validate_ord_lgb_subs` proved all offsets in
        // bounds, and when `has_bm` is true `bm_ptr` has at least 4 readable bytes (`n_bitmasks >= 1`).
        unsafe {
            let s_ptr = tree_sp.add((cur as usize) * 16);
            if KIND == 0 {
                let feat = ptr_u16(s_ptr, 0) as usize;
                let thr_f = ptr_f32(s_ptr, 4);
                let lref = ptr_i32(s_ptr, 8);
                let rref = ptr_i32(s_ptr, 12);
                let v = *x_ptr.add(feat);
                let go_l = if ALL_FINITE {
                    v < thr_f
                } else {
                    v.is_finite() && v < thr_f
                };
                core::hint::select_unpredictable(go_l, lref, rref)
            } else if KIND == 1 {
                let feat = ptr_u16(s_ptr, 0) as usize;
                let flags = *s_ptr.add(2);
                let thr_u32 = ptr_u32(s_ptr, 4);
                let lref = ptr_i32(s_ptr, 8);
                let rref = ptr_i32(s_ptr, 12);
                let v = *x_ptr.add(feat);
                let num_go = if ALL_FINITE {
                    v <= f32::from_bits(thr_u32)
                } else if !v.is_finite() {
                    (flags & 2) != 0
                } else {
                    v <= f32::from_bits(thr_u32)
                };
                let go_l = if has_bm {
                    // 100% branchless categorical vs numeric select (eliminates ~6,000 mispredicts/item in M6).
                    let is_cat = (flags & 1) != 0;
                    let bm_idx = core::hint::select_unpredictable(is_cat, thr_u32 as usize, 0);
                    let cat_go = (ptr_u32(bm_ptr, bm_idx * 4) & cat0_bit) != 0;
                    core::hint::select_unpredictable(is_cat, cat_go, num_go)
                } else {
                    num_go
                };
                core::hint::select_unpredictable(go_l, lref, rref)
            } else {
                let feat = ptr_u16(s_ptr, 0) as usize;
                let flags = *s_ptr.add(2);
                let cw = *s_ptr.add(3) as usize;
                let thr_u32 = ptr_u32(s_ptr, 4);
                let lref = ptr_i32(s_ptr, 8);
                let rref = ptr_i32(s_ptr, 12);
                let v = *x_ptr.add(feat);
                let go_l = if (flags & 1) != 0 {
                    let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                    if iv >= 0 {
                        let wi = (iv as usize) >> 5;
                        let bi = (iv as usize) & 31;
                        wi < cw && ((ptr_u32(bm_ptr, (thr_u32 as usize + wi) * 4) >> bi) & 1) != 0
                    } else {
                        false
                    }
                } else if !ALL_FINITE && !v.is_finite() {
                    (flags & 2) != 0
                } else {
                    let thr_f = f32::from_bits(thr_u32);
                    if (flags & 4) != 0 {
                        v < thr_f
                    } else {
                        v <= thr_f
                    }
                };
                core::hint::select_unpredictable(go_l, lref, rref)
            }
        }
    }

    assert!(subs.len() <= MAX_V4_THRESH);
    let x_ptr = x306.as_ptr();

    for (j, sub) in subs.iter().enumerate() {
        let n_trees = sub.n_trees;
        assert!(
            has_byte_range(b.len(), sub.meta_off, n_trees, 12)
                && has_byte_range(b.len(), sub.splits_off, sub.n_splits, 16)
                && has_byte_range(b.len(), sub.leaves_off, sub.n_leaves, 2)
                && has_byte_range(b.len(), sub.bitmasks_off, sub.n_bitmasks, 4)
        );
        let meta_ptr = b.as_ptr().wrapping_add(sub.meta_off);
        let splits_ptr = b.as_ptr().wrapping_add(sub.splits_off);
        let leaves_ptr = b.as_ptr().wrapping_add(sub.leaves_off);
        let bm_ptr = b.as_ptr().wrapping_add(sub.bitmasks_off);
        let has_bm = sub.n_bitmasks > 0;

        // SAFETY: `validate_ord_lgb_subs` proved every `sp_base + cur < n_splits`,
        // `lv_base + leaf_idx < n_leaves`, `feat < N_GBDT_V4`, DAG acyclicity, and bitmask bounds;
        // upfront `assert!` proved every base pointer covers its full section in `b`.
        unsafe {
            let mut acc_pd = _mm256_setzero_pd();
            let mut leaf_offs = [0usize; 4];
            let mut leaf_n = 0usize;
            let mut next_t = 0usize;

            macro_rules! push_leaf_off {
                ($off_b:expr) => {{
                    let off_b: usize = $off_b;
                    _mm_prefetch::<_MM_HINT_T0>(leaves_ptr.add(off_b) as *const i8);
                    if leaf_n == 4 {
                        let packed = (ptr_u16(leaves_ptr, leaf_offs[0]) as u64)
                            | ((ptr_u16(leaves_ptr, leaf_offs[1]) as u64) << 16)
                            | ((ptr_u16(leaves_ptr, leaf_offs[2]) as u64) << 32)
                            | ((ptr_u16(leaves_ptr, leaf_offs[3]) as u64) << 48);
                        acc_pd = _mm256_add_pd(
                            acc_pd,
                            _mm256_cvtps_pd(_mm_cvtph_ps(_mm_cvtsi64_si128(packed as i64))),
                        );
                        leaf_n = 0;
                    }
                    leaf_offs[leaf_n] = off_b;
                    leaf_n += 1;
                }};
            }

            macro_rules! grab_tree {
                ($sp:ident, $lv:ident, $c:ident) => {{
                    $lv = usize::MAX;
                    $c = -1;
                    while next_t < n_trees {
                        let m_off = next_t * 12;
                        let sp_base = ptr_u32(meta_ptr, m_off) as usize;
                        let lv_base = ptr_u32(meta_ptr, m_off + 4) as usize;
                        let n_sp = ptr_u16(meta_ptr, m_off + 8);
                        next_t += 1;
                        if n_sp == 0 {
                            push_leaf_off!(lv_base * 2);
                            continue;
                        }
                        $sp = splits_ptr.add(sp_base * 16);
                        $lv = lv_base;
                        $c = 0;
                        _mm_prefetch::<_MM_HINT_T0>($sp as *const i8);
                        break;
                    }
                }};
            }

            let (mut sp0, mut lv0, mut c0);
            let (mut sp1, mut lv1, mut c1);
            let (mut sp2, mut lv2, mut c2);
            let (mut sp3, mut lv3, mut c3);
            let (mut sp4, mut lv4, mut c4);
            let (mut sp5, mut lv5, mut c5);
            sp0 = splits_ptr;
            sp1 = splits_ptr;
            sp2 = splits_ptr;
            sp3 = splits_ptr;
            sp4 = splits_ptr;
            sp5 = splits_ptr;
            grab_tree!(sp0, lv0, c0);
            grab_tree!(sp1, lv1, c1);
            grab_tree!(sp2, lv2, c2);
            grab_tree!(sp3, lv3, c3);
            grab_tree!(sp4, lv4, c4);
            grab_tree!(sp5, lv5, c5);

            // Fast 6-way register-resident lockstep loop while all 6 lanes are active.
            if (c0 | c1 | c2 | c3 | c4 | c5) >= 0 {
                loop {
                    while (c0 | c1 | c2 | c3 | c4 | c5) >= 0 {
                        c0 =
                            step_node::<KIND, ALL_FINITE>(sp0, c0, x_ptr, bm_ptr, has_bm, cat0_bit);
                        c1 =
                            step_node::<KIND, ALL_FINITE>(sp1, c1, x_ptr, bm_ptr, has_bm, cat0_bit);
                        c2 =
                            step_node::<KIND, ALL_FINITE>(sp2, c2, x_ptr, bm_ptr, has_bm, cat0_bit);
                        c3 =
                            step_node::<KIND, ALL_FINITE>(sp3, c3, x_ptr, bm_ptr, has_bm, cat0_bit);
                        c4 =
                            step_node::<KIND, ALL_FINITE>(sp4, c4, x_ptr, bm_ptr, has_bm, cat0_bit);
                        c5 =
                            step_node::<KIND, ALL_FINITE>(sp5, c5, x_ptr, bm_ptr, has_bm, cat0_bit);
                    }
                    if c0 < 0 {
                        push_leaf_off!((lv0 + (-(c0 + 1)) as usize) * 2);
                        grab_tree!(sp0, lv0, c0);
                    }
                    if c1 < 0 {
                        push_leaf_off!((lv1 + (-(c1 + 1)) as usize) * 2);
                        grab_tree!(sp1, lv1, c1);
                    }
                    if c2 < 0 {
                        push_leaf_off!((lv2 + (-(c2 + 1)) as usize) * 2);
                        grab_tree!(sp2, lv2, c2);
                    }
                    if c3 < 0 {
                        push_leaf_off!((lv3 + (-(c3 + 1)) as usize) * 2);
                        grab_tree!(sp3, lv3, c3);
                    }
                    if c4 < 0 {
                        push_leaf_off!((lv4 + (-(c4 + 1)) as usize) * 2);
                        grab_tree!(sp4, lv4, c4);
                    }
                    if c5 < 0 {
                        push_leaf_off!((lv5 + (-(c5 + 1)) as usize) * 2);
                        grab_tree!(sp5, lv5, c5);
                    }
                    if (c0 | c1 | c2 | c3 | c4 | c5) < 0 {
                        break;
                    }
                }
            }

            for (sp, lv, mut c) in [
                (sp0, lv0, c0),
                (sp1, lv1, c1),
                (sp2, lv2, c2),
                (sp3, lv3, c3),
                (sp4, lv4, c4),
                (sp5, lv5, c5),
            ] {
                if lv == usize::MAX {
                    continue;
                }
                while c >= 0 {
                    c = step_node::<KIND, ALL_FINITE>(sp, c, x_ptr, bm_ptr, has_bm, cat0_bit);
                }
                push_leaf_off!((lv + (-(c + 1)) as usize) * 2);
            }

            let mut acc_lanes = [0.0f64; 4];
            _mm256_storeu_pd(acc_lanes.as_mut_ptr(), acc_pd);
            let mut acc = (sub.init_score as f64)
                + (acc_lanes[0] + acc_lanes[1])
                + (acc_lanes[2] + acc_lanes[3]);
            for &off_b in &leaf_offs[..leaf_n] {
                let h = ptr_u16(leaves_ptr, off_b) as i32;
                acc += _mm_cvtss_f32(_mm_cvtph_ps(_mm_cvtsi32_si128(h))) as f64;
            }
            let logit = acc.clamp(-30.0, 30.0);
            surv[j] = 1.0 / (1.0 + (-logit).exp());
        }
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

    pub(super) fn eval_ord_catboost(
        &self,
        depth: usize,
        subs: &[OrdCbSub],
        splits_ok: &OnceLock<bool>,
        x306: &[f32; N_GBDT_V4],
        surv: &mut [f64; MAX_V4_THRESH],
    ) -> bool {
        let b = self.blob;
        let ok = *splits_ok.get_or_init(|| {
            subs.iter().all(|s| {
                validate_oblivious_splits(b, s.n_trees, depth, s.splits_off, N_GBDT_V4).is_some()
            })
        });
        if !ok {
            return false;
        }
        #[cfg(target_arch = "x86_64")]
        if depth == 7 && has_avx2_fma_f16c() {
            // SAFETY: CPUID verified AVX2 + F16C, `splits_ok` verified all `feat < N_GBDT_V4`,
            // and `eval_ord_catboost_d7_avx2` asserts all slice bounds upfront.
            unsafe {
                eval_ord_catboost_d7_avx2(b, subs, x306, surv);
            }
            return true;
        }
        let stride = 1usize << depth;
        for (j, sub) in subs.iter().enumerate() {
            let sp_slice = &b[sub.splits_off..sub.splits_off + sub.n_trees * depth * 8];
            let lv_slice = &b[sub.leaves_off..sub.leaves_off + sub.n_trees * stride * 2];
            let mut acc = 0.0f64;
            for t in 0..sub.n_trees {
                let mut idx = 0usize;
                let sp_tree = &sp_slice[t * depth * 8..(t + 1) * depth * 8];
                for (d, chunk) in sp_tree.as_chunks::<8>().0.iter().enumerate() {
                    let feat = u16::from_le_bytes([chunk[0], chunk[1]]) as usize;
                    let border = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                    idx |= usize::from(x306[feat] > border) << d;
                }
                let lo = (t * stride + idx) * 2;
                acc += f16_to_f32(u16::from_le_bytes([lv_slice[lo], lv_slice[lo + 1]])) as f64;
            }
            let logit = ((sub.bias as f64) + (sub.scale as f64) * acc).clamp(-30.0, 30.0);
            surv[j] = 1.0 / (1.0 + (-logit).exp());
        }
        true
    }

    pub(super) fn eval_ord_lgbm(
        &self,
        subs: &[OrdLgbSub],
        fast_kind: &OnceLock<Option<LgbFastKind>>,
        x306: &[f32; N_GBDT_V4],
        surv: &mut [f64; MAX_V4_THRESH],
    ) -> bool {
        let b = self.blob;
        let Some(kind) = *fast_kind.get_or_init(|| validate_ord_lgb_subs(b, subs)) else {
            return false;
        };
        let all_finite = x306.iter().all(|v| v.is_finite());
        let cat0_bit: u32 = if x306[0].is_finite() {
            let iv = x306[0].round() as i32;
            if (0..32).contains(&iv) {
                1u32 << (iv as u32)
            } else {
                0
            }
        } else {
            0
        };

        #[cfg(target_arch = "x86_64")]
        if has_avx2_fma_f16c() {
            // SAFETY: CPUID verified AVX2 + F16C, `validate_ord_lgb_subs` proved structural,
            // acyclicity, feature, leaf, and bitmask invariants for `kind`, and slice bounds are
            // asserted upfront in `eval_ord_lgbm_avx2`.
            unsafe {
                match (kind, all_finite) {
                    (LgbFastKind::NumericLt, true) => {
                        eval_ord_lgbm_avx2::<0, true>(b, subs, x306, cat0_bit, surv);
                    }
                    (LgbFastKind::NumericLt, false) => {
                        eval_ord_lgbm_avx2::<0, false>(b, subs, x306, cat0_bit, surv);
                    }
                    (LgbFastKind::NumericLeCat0, true) => {
                        eval_ord_lgbm_avx2::<1, true>(b, subs, x306, cat0_bit, surv);
                    }
                    (LgbFastKind::NumericLeCat0, false) => {
                        eval_ord_lgbm_avx2::<1, false>(b, subs, x306, cat0_bit, surv);
                    }
                    (LgbFastKind::Generic, true) => {
                        eval_ord_lgbm_avx2::<2, true>(b, subs, x306, cat0_bit, surv);
                    }
                    (LgbFastKind::Generic, false) => {
                        eval_ord_lgbm_avx2::<2, false>(b, subs, x306, cat0_bit, surv);
                    }
                }
            }
            return true;
        }

        // Safe scalar fallback (still benefits from hoisted `cat0_bit` + `select_unpredictable`).
        for (j, sub) in subs.iter().enumerate() {
            let meta_slice = &b[sub.meta_off..sub.meta_off + sub.n_trees * 12];
            let mut acc = sub.init_score as f64;
            for m_chunk in meta_slice.as_chunks::<12>().0 {
                let sp_base =
                    u32::from_le_bytes([m_chunk[0], m_chunk[1], m_chunk[2], m_chunk[3]]) as usize;
                let lv_base =
                    u32::from_le_bytes([m_chunk[4], m_chunk[5], m_chunk[6], m_chunk[7]]) as usize;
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
                    let go_l = match kind {
                        LgbFastKind::NumericLt => {
                            let v = x306[feat];
                            if all_finite {
                                v < f32::from_bits(thr_u32)
                            } else {
                                v.is_finite() && v < f32::from_bits(thr_u32)
                            }
                        }
                        LgbFastKind::NumericLeCat0 => {
                            if (flags & 1) == 0 {
                                let v = x306[feat];
                                if all_finite {
                                    v <= f32::from_bits(thr_u32)
                                } else if !v.is_finite() {
                                    (flags & 2) != 0
                                } else {
                                    v <= f32::from_bits(thr_u32)
                                }
                            } else {
                                (read_u32(b, sub.bitmasks_off + (thr_u32 as usize) * 4) & cat0_bit)
                                    != 0
                            }
                        }
                        LgbFastKind::Generic => {
                            let v = x306[feat];
                            if (flags & 1) != 0 {
                                let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                                if iv >= 0 {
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
                                }
                            } else if !all_finite && !v.is_finite() {
                                (flags & 2) != 0
                            } else {
                                let thr_f = f32::from_bits(thr_u32);
                                if (flags & 4) != 0 {
                                    v < thr_f
                                } else {
                                    v <= thr_f
                                }
                            }
                        }
                    };
                    cur = core::hint::select_unpredictable(go_l, lref, rref);
                }
                let leaf_idx = (-(cur + 1)) as usize;
                acc += read_f16(b, sub.leaves_off + (lv_base + leaf_idx) * 2) as f64;
            }
            let logit = acc.clamp(-30.0, 30.0);
            surv[j] = 1.0 / (1.0 + (-logit).exp());
        }
        true
    }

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

        #[cfg(target_arch = "x86_64")]
        if k_ens == 8 && has_avx2_fma_f16c() {
            // SAFETY: Cached CPUID verified AVX2 + FMA + F16C; slice bounds asserted inside kernels.
            unsafe {
                eval_be_xr8_avx2(b, layer.r_off, d_in, x, xr);
                if layer.is_f16 {
                    eval_be_layer8_f16_avx2(b, layer, xr, out);
                } else {
                    eval_be_layer8_f32_avx2(b, layer, xr, out);
                }
            }
            return;
        }

        for k in 0..k_ens {
            let r_base = layer.r_off + k * d_in * 4;
            for i in 0..d_in {
                xr[i][k] = x[i][k] * read_f32(b, r_base + i * 4);
            }
        }
        if layer.is_f16 && k_ens == 8 {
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
        #[cfg(target_arch = "x86_64")]
        if k_ens == 8 && has_avx2_fma_f16c() {
            // SAFETY: Cached CPUID verified AVX2 + FMA; slice bounds asserted inside `layernorm_silu8_avx2`.
            unsafe {
                layernorm_silu8_avx2(b, buf, dim, lw_off, lb_off);
            }
            return;
        }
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
                let mut const_diff = [0.0f64; MAX_V4_GRID];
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
            _ => {}
        }
    }
}
