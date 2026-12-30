//! Binary-search table lookups (`lookup_base`, `lookup_mod_meta`, `roll_pct_and_z`,
//! `lookup_token`, `lookup_te`), legacy `POE2M3` GBDT/ResMLP booster evaluation, and top-level
//! `Poe2M3Model::predict` orchestration.

use super::features_pass1::{ParsedMod, canonical_cat_id, cat_to_slot_group};
use super::format::{
    BaseInfo, BoosterKind, ModelBackend, fnv1a_32_parts, fnv1a_32_salted, read_f32, read_i32,
    read_u16, read_u32,
};
use super::v4_cdf::append_v4_interactions;
use super::{
    N_CATS, N_GBDT_V3, N_LIN_V3, N_ROLL_V3, N_STATIC_V3, N_TE_V3, Poe2M3Model, TK_BASE, TK_CAT_MOD,
    TK_MOD_MAG, TK_MOD_PRES, TK_MOD_TIER, TK_PAIR, TK_SPEC, TK_STATE, V3EvalMode, V3Prediction,
};

/// Data-driven per-modifier signal queried directly from the embedded `price_model_v4.bin`
/// roll quantile tables, PoB 2 slot max-roll metadata, and learned sparse linear weights.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModFilterSignal {
    pub(crate) roll_pct: Option<f64>,
    pub(crate) roll_pct_is_cat: bool,
    pub(crate) pob_ratio: Option<f64>,
    pub(crate) market_weight: f64,
}

#[inline]
fn interp_roll_q(q: [f32; 6], val: f64) -> f64 {
    let mut xs = [
        0.0f64,
        q[0] as f64,
        q[1] as f64,
        q[2] as f64,
        q[3] as f64,
        q[4] as f64,
        q[5] as f64,
        ((q[5] as f64) * 1.25).max((q[5] as f64) + 1.0),
    ];
    let ys = [0.0f64, 0.10, 0.25, 0.50, 0.75, 0.90, 0.95, 1.0];
    for j in 1..8 {
        if xs[j] <= xs[j - 1] {
            xs[j] = xs[j - 1] + 1e-5;
        }
    }
    if val <= xs[0] {
        ys[0]
    } else if val >= xs[7] {
        ys[7]
    } else {
        for j in 1..8 {
            if val <= xs[j] {
                return ys[j - 1] + ((val - xs[j - 1]) / (xs[j] - xs[j - 1])) * (ys[j] - ys[j - 1]);
            }
        }
        0.5
    }
}

impl Poe2M3Model {
    #[inline]
    fn bsearch_entry(
        &self,
        base: usize,
        count: usize,
        stride: usize,
        target: u32,
    ) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let mut lo = 0usize;
        let mut len = count;
        while len > 1 {
            let half = len >> 1;
            let mid = lo + half;
            let k = read_u32(self.blob, base + mid * stride);
            lo = core::hint::select_unpredictable(k <= target, mid, lo);
            len -= half;
        }
        let off = base + lo * stride;
        if read_u32(self.blob, off) == target {
            Some(off)
        } else {
            None
        }
    }

    #[inline]
    pub(super) fn lookup_base(&self, base_low: &str) -> Option<BaseInfo> {
        let h = fnv1a_32_salted(base_low, self.hash_seed);
        let off = self.bsearch_entry(self.base_off, self.base_count, 56, h)?;
        let b = self.blob;
        Some(BaseInfo {
            req_level: read_f32(b, off + 4),
            req_str: read_f32(b, off + 8),
            req_dex: read_f32(b, off + 12),
            req_int: read_f32(b, off + 16),
            base_ar: read_f32(b, off + 20),
            base_ev: read_f32(b, off + 24),
            base_es: read_f32(b, off + 28),
            base_block: read_f32(b, off + 32),
            base_pdps: read_f32(b, off + 36),
            base_aps: read_f32(b, off + 40),
            base_crit: read_f32(b, off + 44),
            base_spirit: read_f32(b, off + 48),
            base_rank: read_f32(b, off + 52),
        })
    }

    /// Resolves Magic (`Cruel Gemini Bow of the Lynx`) & Normal (`Superior/Exceptional Gemini Bow`)
    /// clipboard base names back to canonical lowercase PoB 2 base name + `BaseInfo` in a single lookup.
    pub(super) fn resolve_base_name_and_info(&self, raw_base: &str) -> (String, Option<BaseInfo>) {
        let trimmed = raw_base.trim();
        if trimmed.is_empty() {
            return (String::new(), None);
        }
        let mut s = trimmed.to_lowercase();
        let mut cur = s.as_str();
        for pref in ["superior ", "exceptional ", "synthesised ", "corrupted "] {
            if let Some(rest) = cur.strip_prefix(pref) {
                cur = rest.trim();
            }
        }
        if cur.len() != s.len() {
            s = cur.to_string();
        }
        if let Some(bi) = self.lookup_base(&s) {
            return (s, Some(bi));
        }
        if !self.base_names_blob.is_empty() {
            for slice in self.base_names_blob.split(|&b| b == 0) {
                if slice.is_empty() {
                    continue;
                }
                if let Ok(bn) = std::str::from_utf8(slice)
                    && s.contains(bn)
                {
                    let bi = self.lookup_base(bn);
                    return (bn.to_string(), bi);
                }
            }
        }
        (s, None)
    }

    /// Resolves Magic (`Cruel Gemini Bow of the Lynx`) & Normal (`Superior/Exceptional Gemini Bow`)
    /// clipboard base names back to canonical lowercase PoB 2 base name using longest-first scan.
    #[cfg(test)]
    pub(super) fn normalize_base_name(&self, raw_base: &str) -> String {
        self.resolve_base_name_and_info(raw_base).0
    }

    #[inline]
    pub(super) fn lookup_mod_meta(&self, slot_g: &str, skel: &str) -> Option<(u8, u8, f32)> {
        let h = fnv1a_32_parts(&[slot_g.as_bytes(), b"::", skel.as_bytes()], self.hash_seed);
        let off = self.bsearch_entry(self.mod_meta_off, self.mod_meta_count, 12, h)?;
        Some((
            self.blob[off + 4],
            self.blob[off + 5],
            read_f32(self.blob, off + 8),
        ))
    }

    #[inline]
    fn lookup_roll_q_scoped(&self, cat: &str, skel: &str) -> Option<([f32; 6], bool)> {
        let h_cm = fnv1a_32_parts(
            &[b"cm::", cat.as_bytes(), b"::", skel.as_bytes()],
            self.hash_seed,
        );
        let (off, is_cat) =
            if let Some(o) = self.bsearch_entry(self.roll_q_off, self.roll_q_count, 28, h_cm) {
                (o, true)
            } else {
                let h_gm = fnv1a_32_parts(&[b"gm::", skel.as_bytes()], self.hash_seed);
                (
                    self.bsearch_entry(self.roll_q_off, self.roll_q_count, 28, h_gm)?,
                    false,
                )
            };
        let b = self.blob;
        Some((
            [
                read_f32(b, off + 4),
                read_f32(b, off + 8),
                read_f32(b, off + 12),
                read_f32(b, off + 16),
                read_f32(b, off + 20),
                read_f32(b, off + 24),
            ],
            is_cat,
        ))
    }

    #[inline]
    fn lookup_roll_q(&self, cat: &str, skel: &str) -> Option<[f32; 6]> {
        self.lookup_roll_q_scoped(cat, skel).map(|(q, _)| q)
    }

    #[inline]
    fn lookup_roll_ms(&self, skel: &str) -> Option<(f32, f32)> {
        let h = fnv1a_32_salted(skel, self.hash_seed);
        let off = self.bsearch_entry(self.roll_ms_off, self.roll_ms_count, 12, h)?;
        Some((read_f32(self.blob, off + 4), read_f32(self.blob, off + 8)))
    }

    #[inline]
    pub(super) fn roll_pct_and_z(&self, cat: &str, skel: &str, val: f64) -> (f64, f64) {
        if val <= 0.0 {
            return (0.5, 0.0);
        }
        let pct = if let Some(q) = self.lookup_roll_q(cat, skel) {
            let mut xs = [
                0.0f64,
                q[0] as f64,
                q[1] as f64,
                q[2] as f64,
                q[3] as f64,
                q[4] as f64,
                q[5] as f64,
                ((q[5] as f64) * 1.25).max((q[5] as f64) + 1.0),
            ];
            let ys = [0.0f64, 0.10, 0.25, 0.50, 0.75, 0.90, 0.95, 1.0];
            for j in 1..8 {
                if xs[j] <= xs[j - 1] {
                    xs[j] = xs[j - 1] + 1e-5;
                }
            }
            if val <= xs[0] {
                ys[0]
            } else if val >= xs[7] {
                ys[7]
            } else {
                let mut out = 0.5;
                for j in 1..8 {
                    if val <= xs[j] {
                        out = ys[j - 1]
                            + ((val - xs[j - 1]) / (xs[j] - xs[j - 1])) * (ys[j] - ys[j - 1]);
                        break;
                    }
                }
                out
            }
        } else {
            0.5
        };
        let z = if let Some((m, s)) = self.lookup_roll_ms(skel) {
            ((val - (m as f64)) / (s as f64)).clamp(-4.0, 4.0)
        } else {
            0.0
        };
        (pct, z)
    }

    #[inline]
    fn lookup_token(&self, h: u32) -> Option<(u8, f32, f32, f32, f32)> {
        let off = self.bsearch_entry(self.tok_off, self.tok_count, 24, h)?;
        let b = self.blob;
        Some((
            b[off + 4],
            read_f32(b, off + 8),
            read_f32(b, off + 12),
            read_f32(b, off + 16),
            read_f32(b, off + 20),
        ))
    }

    #[inline]
    fn lookup_te(&self, h: u32) -> Option<(f32, f32, f32)> {
        let off = self.bsearch_entry(self.te_off, self.te_count, 16, h)?;
        let b = self.blob;
        Some((
            read_f32(b, off + 4),
            read_f32(b, off + 8),
            read_f32(b, off + 12),
        ))
    }

    /// Returns the empirical `[0.0, 1.0]` roll percentile from `price_model_v4.bin` ONLY when
    /// `cat` is a canonical model category and `lookup_roll_q(cat, skel)` contains this skeleton.
    pub(crate) fn stat_roll_pct(&self, cat: &str, skel: &str, val: f64) -> Option<f64> {
        if !val.is_finite() || val <= 0.0 || skel.is_empty() {
            return None;
        }
        let (cat_id, canon_cat) = canonical_cat_id(cat);
        if cat_id < 0 {
            return None;
        }
        let q = self.lookup_roll_q(canon_cat, skel)?;
        Some(interp_roll_q(q, val))
    }

    /// Zero-allocation query returning empirical roll percentile, PoB 2 slot max-roll ratio,
    /// and learned sparse linear `w_all` weight sum for a normalized mod skeleton on `cat`.
    pub(crate) fn mod_filter_signal(
        &self,
        cat: &str,
        skel: &str,
        val: Option<f64>,
    ) -> Option<ModFilterSignal> {
        if skel.is_empty() {
            return None;
        }
        let (cat_id, canon_cat) = canonical_cat_id(cat);
        if cat_id < 0 {
            return None;
        }
        let slot_g = cat_to_slot_group(canon_cat);
        let clean_val = val.filter(|v| v.is_finite() && *v > 0.0);

        let (roll_pct, roll_pct_is_cat) = match clean_val.and_then(|v| {
            self.lookup_roll_q_scoped(canon_cat, skel)
                .map(|(q, is_cat)| (interp_roll_q(q, v), is_cat))
        }) {
            Some((pct, is_cat)) => (Some(pct), is_cat),
            None => (None, false),
        };
        let pob_ratio = clean_val.and_then(|v| {
            let (_, _, pob_max) = self.lookup_mod_meta(slot_g, skel)?;
            (pob_max > 0.0).then_some((v / (pob_max as f64)).min(2.0))
        });

        let pct = if roll_pct_is_cat {
            roll_pct.unwrap_or(0.5)
        } else {
            roll_pct
                .unwrap_or(0.5)
                .max(pob_ratio.unwrap_or(0.0).min(1.0))
        };
        let tbin: usize = if pct >= 0.88 {
            3
        } else if pct >= 0.65 {
            2
        } else if pct >= 0.35 || pob_ratio.is_some_and(|pr| pr >= 0.65) {
            1
        } else {
            0
        };
        const TBIN_TAGS: [&[u8]; 4] = [b"::b0", b"::b1", b"::b2", b"::b3"];
        let seed = self.hash_seed;
        let cat_b = canon_cat.as_bytes();
        let skel_b = skel.as_bytes();

        let mut market_weight = 0.0f64;
        let mut matched_any_tok = false;
        let mut add_tok = |h: u32, mult: f64| {
            if let Some((_, wh, _, _, _)) = self.lookup_token(h) {
                market_weight += (wh as f64) * mult;
                matched_any_tok = true;
            }
        };

        add_tok(fnv1a_32_parts(&[b"mp::", skel_b], seed), 1.0);
        add_tok(
            fnv1a_32_parts(&[b"mt::", skel_b, TBIN_TAGS[tbin]], seed),
            1.0,
        );
        if clean_val.is_some() {
            add_tok(fnv1a_32_parts(&[b"mv::", skel_b], seed), pct);
        }
        add_tok(fnv1a_32_parts(&[b"cm::", cat_b, b"::", skel_b], seed), 1.0);
        if tbin == 3 {
            add_tok(
                fnv1a_32_parts(&[b"ct::", cat_b, b"::t1::", skel_b], seed),
                1.0,
            );
        } else if tbin == 0 {
            add_tok(
                fnv1a_32_parts(&[b"ct::", cat_b, b"::lo::", skel_b], seed),
                1.0,
            );
        }

        if roll_pct.is_none() && pob_ratio.is_none() && !matched_any_tok {
            return None;
        }
        Some(ModFilterSignal {
            roll_pct,
            roll_pct_is_cat,
            pob_ratio,
            market_weight,
        })
    }

    pub(super) fn eval_booster(&self, booster: BoosterKind, x: &[f32]) -> f64 {
        let b = self.blob;
        match booster {
            BoosterKind::Standard {
                init_score,
                n_trees,
                meta_off,
                splits_off,
                leaves_off,
                bitmasks_off,
            } => {
                let mut acc = init_score as f64;
                for t in 0..n_trees {
                    let m_off = meta_off + t * 12;
                    let sp_base = read_u32(b, m_off) as usize;
                    let lv_base = read_u32(b, m_off + 4) as usize;
                    let n_sp = read_u16(b, m_off + 8);
                    if n_sp == 0 {
                        acc += read_f32(b, leaves_off + lv_base * 4) as f64;
                        continue;
                    }
                    let mut cur: i32 = 0;
                    while cur >= 0 {
                        let s_off = splits_off + (sp_base + (cur as usize)) * 16;
                        let feat = read_u16(b, s_off) as usize;
                        let flags = b[s_off + 2];
                        let cw = b[s_off + 3] as usize;
                        let thr_u32 = read_u32(b, s_off + 4);
                        let lref = read_i32(b, s_off + 8);
                        let rref = read_i32(b, s_off + 12);
                        let v = x[feat];
                        if (flags & 1) != 0 {
                            let iv = if v.is_finite() { v.round() as i32 } else { -1 };
                            let go_l = if iv >= 0 {
                                let wi = (iv as usize) >> 5;
                                let bi = (iv as usize) & 31;
                                wi < cw
                                    && ((read_u32(b, bitmasks_off + (thr_u32 as usize + wi) * 4)
                                        >> bi)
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
                    acc += read_f32(b, leaves_off + (lv_base + leaf_idx) * 4) as f64;
                }
                acc
            }
            BoosterKind::Oblivious {
                bias,
                scale,
                n_trees,
                depth,
                splits_off,
                leaves_off,
            } => {
                let mut acc = 0.0f64;
                let stride = 1usize << depth;
                for t in 0..n_trees {
                    let mut idx = 0usize;
                    let sb = t * depth;
                    for d in 0..depth {
                        let s_off = splits_off + (sb + d) * 8;
                        let feat = read_u16(b, s_off) as usize;
                        let border = read_f32(b, s_off + 4);
                        if x[feat] > border {
                            idx |= 1usize << d;
                        }
                    }
                    acc += read_f32(b, leaves_off + (t * stride + idx) * 4) as f64;
                }
                (bias as f64) + (scale as f64) * acc
            }
            BoosterKind::ResMlp {
                d_in,
                h1,
                h2,
                skip_col,
                data_off,
            } => {
                let mut off = data_off;
                let mu_off = off;
                off += d_in * 4;
                let inv_off = off;
                off += d_in * 4;
                let w1_off = off;
                off += h1 * d_in * 4;
                let b1_off = off;
                off += h1 * 4;
                let ln1w_off = off;
                off += h1 * 4;
                let ln1b_off = off;
                off += h1 * 4;
                let w2_off = off;
                off += h2 * h1 * 4;
                let b2_off = off;
                off += h2 * 4;
                let ln2w_off = off;
                off += h2 * 4;
                let ln2b_off = off;
                off += h2 * 4;
                let w3_off = off;
                off += h2 * 4;
                let b3 = read_f32(b, off);

                let mut xs = [0.0f32; N_GBDT_V3];
                for i in 0..d_in {
                    let v = if x[i].is_finite() { x[i] } else { 0.0 };
                    let mu = read_f32(b, mu_off + i * 4);
                    let inv = read_f32(b, inv_off + i * 4);
                    xs[i] = ((v - mu) * inv).clamp(-8.0, 8.0);
                }

                // Layer 1: Linear -> LayerNorm -> SiLU
                let mut z1 = [0.0f32; 512];
                let mut m1 = 0.0f64;
                for (r, z1_slot) in z1.iter_mut().enumerate().take(h1) {
                    let row_off = w1_off + r * d_in * 4;
                    let mut sum = read_f32(b, b1_off + r * 4);
                    for (c, &xv) in xs.iter().enumerate().take(d_in) {
                        sum += read_f32(b, row_off + c * 4) * xv;
                    }
                    *z1_slot = sum;
                    m1 += sum as f64;
                }
                m1 /= h1 as f64;
                let mut v1 = 0.0f64;
                for &zv in z1.iter().take(h1) {
                    let d = (zv as f64) - m1;
                    v1 += d * d;
                }
                v1 /= h1 as f64;
                let inv_std1 = 1.0 / (v1 + 1e-5).sqrt();
                for (r, z1_slot) in z1.iter_mut().enumerate().take(h1) {
                    let norm = (((*z1_slot as f64) - m1) * inv_std1) as f32
                        * read_f32(b, ln1w_off + r * 4)
                        + read_f32(b, ln1b_off + r * 4);
                    *z1_slot = norm / (1.0 + (-norm.clamp(-30.0, 30.0)).exp());
                }

                // Layer 2: Linear -> LayerNorm -> SiLU
                let mut z2 = [0.0f32; 512];
                let mut m2 = 0.0f64;
                for (r, z2_slot) in z2.iter_mut().enumerate().take(h2) {
                    let row_off = w2_off + r * h1 * 4;
                    let mut sum = read_f32(b, b2_off + r * 4);
                    for (c, &hv) in z1.iter().enumerate().take(h1) {
                        sum += read_f32(b, row_off + c * 4) * hv;
                    }
                    *z2_slot = sum;
                    m2 += sum as f64;
                }
                m2 /= h2 as f64;
                let mut v2 = 0.0f64;
                for &zv in z2.iter().take(h2) {
                    let d = (zv as f64) - m2;
                    v2 += d * d;
                }
                v2 /= h2 as f64;
                let inv_std2 = 1.0 / (v2 + 1e-5).sqrt();
                let mut dot3 = 0.0f64;
                for (r, &zv) in z2.iter().enumerate().take(h2) {
                    let norm = (((zv as f64) - m2) * inv_std2) as f32
                        * read_f32(b, ln2w_off + r * 4)
                        + read_f32(b, ln2b_off + r * 4);
                    let h_r = norm / (1.0 + (-norm.clamp(-30.0, 30.0)).exp());
                    dot3 += (read_f32(b, w3_off + r * 4) as f64) * (h_r as f64);
                }
                let sk = if x[skip_col].is_finite() {
                    x[skip_col] as f64
                } else {
                    3.0
                };
                sk + dot3 + (b3 as f64)
            }
        }
    }

    fn accumulate_sparse_linear(&self, tokens: &[(u32, f32)]) -> (f64, [f32; N_LIN_V3]) {
        type TokAcc = (u32, u8, f64, f32, f32, f32, f32);
        const STACK_CAP: usize = 192;
        let mut stack_buf: [TokAcc; STACK_CAP] = [(0, 0, 0.0, 0.0, 0.0, 0.0, 0.0); STACK_CAP];
        let mut stack_len = 0usize;
        let mut heap_buf: Vec<TokAcc> = Vec::new();
        for &(h, raw_v) in tokens {
            let Some((kd, wh, wl, wn, wr)) = self.lookup_token(h) else {
                continue;
            };
            let entry = (h, kd, (raw_v as f64).min(3.0), wh, wl, wn, wr);
            if heap_buf.is_empty() && stack_len < STACK_CAP {
                stack_buf[stack_len] = entry;
                stack_len += 1;
            } else {
                if heap_buf.is_empty() {
                    heap_buf.reserve(tokens.len().max(STACK_CAP + 16));
                    heap_buf.extend_from_slice(&stack_buf[..stack_len]);
                }
                heap_buf.push(entry);
            }
        }
        let slice: &mut [TokAcc] = if !heap_buf.is_empty() {
            &mut heap_buf
        } else {
            &mut stack_buf[..stack_len]
        };
        slice.sort_unstable_by_key(|e| e.0);
        let mut unique_len = 0usize;
        for i in 0..slice.len() {
            if unique_len > 0 && slice[unique_len - 1].0 == slice[i].0 {
                slice[unique_len - 1].2 += slice[i].2;
            } else {
                slice[unique_len] = slice[i];
                unique_len += 1;
            }
        }
        self.reduce_linear_tokens(&slice[..unique_len])
    }

    fn reduce_linear_tokens(
        &self,
        entries: &[(u32, u8, f64, f32, f32, f32, f32)],
    ) -> (f64, [f32; N_LIN_V3]) {
        let (mut s_base, mut s_state, mut s_pres, mut s_tier) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let (mut s_mag, mut s_spec, mut s_cm, mut s_pair) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let (mut l1_tot, mut l1_mod, mut l1_pair) = (0.0f64, 0.0f64, 0.0f64);
        let (mut nat_tot, mut ridge_tot) = (0.0f64, 0.0f64);
        let (mut top1, mut top2, mut top3, mut top1_pair, mut min1) =
            (-99.0f64, -99.0f64, -99.0f64, -99.0f64, 99.0f64);
        let (mut pos_sum, mut neg_sum, mut n_pos, mut n_neg, mut pair_pos) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);

        for &(_h, kd, v, wh, wl, wn, wr) in entries {
            let ch = (wh as f64) * v;
            let cl = (wl as f64) * v;
            nat_tot += (wn as f64) * v;
            ridge_tot += (wr as f64) * v;
            l1_tot += cl;
            match kd {
                TK_BASE => s_base += ch,
                TK_STATE => s_state += ch,
                TK_MOD_PRES => {
                    s_pres += ch;
                    l1_mod += cl;
                }
                TK_MOD_TIER => {
                    s_tier += ch;
                    l1_mod += cl;
                }
                TK_MOD_MAG => {
                    s_mag += ch;
                    l1_mod += cl;
                }
                TK_SPEC => s_spec += ch,
                TK_CAT_MOD => {
                    s_cm += ch;
                    l1_mod += cl;
                }
                TK_PAIR => {
                    s_pair += ch;
                    l1_pair += cl;
                    if ch > top1_pair {
                        top1_pair = ch;
                    }
                    if ch > 0.03 {
                        pair_pos += ch;
                    }
                }
                _ => {}
            }
            if matches!(
                kd,
                TK_MOD_PRES | TK_MOD_TIER | TK_MOD_MAG | TK_SPEC | TK_CAT_MOD
            ) {
                if ch > top1 {
                    top3 = top2;
                    top2 = top1;
                    top1 = ch;
                } else if ch > top2 {
                    top3 = top2;
                    top2 = ch;
                } else if ch > top3 {
                    top3 = ch;
                }
                if ch < min1 {
                    min1 = ch;
                }
                if ch > 0.04 {
                    pos_sum += ch;
                    n_pos += 1.0;
                } else if ch < -0.04 {
                    neg_sum += ch;
                    n_neg += 1.0;
                }
            }
        }
        let h_tot = (self.b_huber as f64)
            + s_base
            + s_state
            + s_pres
            + s_tier
            + s_mag
            + s_spec
            + s_cm
            + s_pair;
        let l1_full = (self.b_l1 as f64) + l1_tot;
        let nat_full = (self.b_nat as f64) + nat_tot;
        let ridge_full = (self.b_ridge as f64) + ridge_tot;
        let lin_vec: [f32; N_LIN_V3] = [
            h_tot as f32,
            s_base as f32,
            s_state as f32,
            s_pres as f32,
            s_tier as f32,
            s_mag as f32,
            s_spec as f32,
            s_cm as f32,
            s_pair as f32,
            if top1 < -90.0 { 0.0 } else { top1 as f32 },
            if top2 < -90.0 { 0.0 } else { top2 as f32 },
            if top3 < -90.0 { 0.0 } else { top3 as f32 },
            if min1 > 90.0 { 0.0 } else { min1 as f32 },
            if top1_pair < -90.0 {
                0.0
            } else {
                top1_pair as f32
            },
            pos_sum as f32,
            neg_sum as f32,
            n_pos as f32,
            n_neg as f32,
            pair_pos as f32,
            l1_full as f32,
            l1_mod as f32,
            l1_pair as f32,
            nat_full as f32,
            ridge_full as f32,
            (l1_full - h_tot) as f32,
            (nat_full - h_tot) as f32,
        ];
        (h_tot, lin_vec)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn predict(
        &self,
        dense_static: &[f32; N_STATIC_V3],
        extra10: &[f32; 10],
        roll_dense: &[f32; N_ROLL_V3],
        tokens: &[(u32, f32)],
        te_hashes: &[Option<u32>; 7],
        cat: &str,
        parsed_mods: &[ParsedMod],
        mode: V3EvalMode,
    ) -> V3Prediction {
        let (h_tot, lin_vec) = self.accumulate_sparse_linear(tokens);

        // 2. Empirical-Bayes TE lookup: [cat, base, cri, cstate, copen, ct1, bi]
        let (c_m, c_i, _) = te_hashes[0]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((self.med_g, self.iqr_g, 0.0));
        let (b_m, b_i, b_ln) = te_hashes[1]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (cri_m, cri_i, _) = te_hashes[2]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (cs_m, _, _) = te_hashes[3]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (co_m, co_i, _) = te_hashes[4]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (ct1_m, ct1_i, _) = te_hashes[5]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((c_m, c_i, 0.0));
        let (bi_m, bi_i, _) = te_hashes[6]
            .and_then(|h| self.lookup_te(h))
            .unwrap_or((b_m, b_i, 0.0));
        let te_vec: [f32; N_TE_V3] = [
            c_m, c_i, b_m, b_i, b_ln, cri_m, cri_i, cs_m, co_m, co_i, ct1_m, ct1_i, bi_m, bi_i,
        ];

        let mut x = [0.0f32; N_GBDT_V3];
        x[..N_STATIC_V3].copy_from_slice(dense_static);
        x[N_STATIC_V3..N_STATIC_V3 + N_ROLL_V3].copy_from_slice(roll_dense);
        x[N_STATIC_V3 + N_ROLL_V3..N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3].copy_from_slice(&lin_vec);
        x[N_STATIC_V3 + N_ROLL_V3 + N_LIN_V3..].copy_from_slice(&te_vec);

        let cid = dense_static[0].round() as i32;
        let sigma = if (0..N_CATS as i32).contains(&cid) {
            self.cat_sigma[cid as usize] as f64
        } else {
            self.cat_sigma[N_CATS] as f64
        };

        let (q50, q25, q75, q10, q90, nat_q50, family_sigma) = match &self.backend {
            ModelBackend::V6(v6) => self.predict_v6(v6, &x, extra10, cat, parsed_mods, sigma, mode),
            ModelBackend::V5(v5) => self.predict_v5(v5, &x, extra10, cat, parsed_mods, sigma, mode),
            ModelBackend::V4(v4) => {
                let x306 = append_v4_interactions(&x);
                self.predict_v4(v4, &x306, sigma, mode)
            }
            ModelBackend::V3 {
                blend_w,
                blend_bias,
                boosters,
            } => match mode {
                V3EvalMode::NatOnly => {
                    let nat = self.eval_booster(boosters[4], &x);
                    let half50 = (0.6745 * sigma).max(0.08);
                    let half80 = (1.2816 * sigma).max(half50);
                    (
                        nat,
                        nat - half50,
                        nat + half50,
                        nat - half80,
                        nat + half80,
                        nat,
                        0.0,
                    )
                }
                V3EvalMode::PointOnly | V3EvalMode::RawPointOnly => {
                    let mut ps = [0.0f64; 6];
                    for (i, slot) in ps.iter_mut().enumerate() {
                        *slot = self.eval_booster(boosters[i], &x);
                    }
                    let mut q50 = *blend_bias as f64;
                    for i in 0..6 {
                        q50 += (blend_w[i] as f64) * ps[i];
                    }
                    let half50 = (0.6745 * sigma).max(0.08);
                    let half80 = (1.2816 * sigma).max(half50);
                    (
                        q50,
                        q50 - half50,
                        q50 + half50,
                        q50 - half80,
                        q50 + half80,
                        ps[4],
                        0.0,
                    )
                }
                V3EvalMode::Full => {
                    let mut ps = [0.0f64; 6];
                    for (i, slot) in ps.iter_mut().enumerate() {
                        *slot = self.eval_booster(boosters[i], &x);
                    }
                    let mut q50 = *blend_bias as f64;
                    for i in 0..6 {
                        q50 += (blend_w[i] as f64) * ps[i];
                    }
                    let q25_r = self.eval_booster(boosters[6], &x).min(q50 - 0.12);
                    let q75_r = self.eval_booster(boosters[7], &x).max(q50 + 0.12);
                    let q25 = (q25_r - self.cqr_50 as f64).min(q50 - 0.08);
                    let q75 = (q75_r + self.cqr_50 as f64).max(q50 + 0.08);
                    let q10 = (q25_r - self.cqr_80 as f64).min(q25);
                    let q90 = (q75_r + self.cqr_80 as f64).max(q75);
                    (q50, q25, q75, q10, q90, ps[4], 0.0)
                }
            },
        };

        V3Prediction {
            ref_divine_ex: self.ref_divine_ex as f64,
            q50_ln: q50,
            q25_ln: q25,
            q75_ln: q75,
            q10_ln: q10,
            q90_ln: q90,
            nat_q50_ln: nat_q50,
            cat_sigma: sigma,
            family_sigma,
            lin_h_total: h_tot,
            fx_mu_ln: self.fx_mu_ln as f64,
            fx_scale: self.fx_scale as f64,
        }
    }
}
