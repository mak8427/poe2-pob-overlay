#![deny(unsafe_op_in_unsafe_fn)]

//! Civil calendar conversions and local timezone epoch helpers (`mktime`/`localtime_r` on verified LP64 Unix).

use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(
    target_pointer_width = "64",
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "android"
    )
))]
#[repr(C)]
struct LibcTm {
    tm_sec: std::ffi::c_int,
    tm_min: std::ffi::c_int,
    tm_hour: std::ffi::c_int,
    tm_mday: std::ffi::c_int,
    tm_mon: std::ffi::c_int,
    tm_year: std::ffi::c_int,
    tm_wday: std::ffi::c_int,
    tm_yday: std::ffi::c_int,
    tm_isdst: std::ffi::c_int,
    tm_gmtoff: std::ffi::c_long,
    tm_zone: *const std::ffi::c_char,
}

#[cfg(all(
    target_pointer_width = "64",
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "android"
    )
))]
impl LibcTm {
    const fn zeroed() -> Self {
        Self {
            tm_sec: 0,
            tm_min: 0,
            tm_hour: 0,
            tm_mday: 0,
            tm_mon: 0,
            tm_year: 0,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: 0,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        }
    }
}

#[cfg(all(
    target_pointer_width = "64",
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "android"
    )
))]
unsafe extern "C" {
    fn mktime(tm: *mut LibcTm) -> std::ffi::c_long;
    fn localtime_r(timep: *const std::ffi::c_long, result: *mut LibcTm) -> *mut LibcTm;
}

/// Howard Hinnant's civil-to-days algorithm (`1970-01-01` -> `0`).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(not(all(
    target_pointer_width = "64",
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "android"
    )
)))]
fn civil_from_days(z: i64) -> Option<(i32, u32, u32)> {
    let z = z.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = i32::try_from(y + i64::from(m <= 2)).ok()?;
    Some((year, m as u32, d as u32))
}

/// Returns the current wall-clock Unix timestamp in whole seconds (or `0` before the epoch).
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[inline]
fn valid_civil_bounds(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> bool {
    (1970..=2100).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
        && hour <= 23
        && min <= 59
        && sec <= 59
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds via POSIX `mktime` (`tm_isdst = -1`, DST-safe across all timezones UTC-12..UTC+14),
/// falling back to civil UTC via [`days_from_civil`] on non-LP64-Unix targets.
pub fn local_civil_to_utc_epoch(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
) -> Option<u64> {
    if !valid_civil_bounds(year, month, day, hour, min, sec) {
        return None;
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    ))]
    {
        use std::ffi::c_int;

        let mut tm = LibcTm {
            tm_sec: sec as c_int,
            tm_min: min as c_int,
            tm_hour: hour as c_int,
            tm_mday: day as c_int,
            tm_mon: (month - 1) as c_int,
            tm_year: year - 1900,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: -1,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        // SAFETY: `tm` is a fully initialized POSIX `struct tm` on a verified LP64 target with
        // validated calendar ranges; `mktime` writes only through `&mut tm` and returns `-1` on
        // unrepresentable local times. Because `mktime` invokes `tzset()` (which reads
        // `getenv("TZ")`), callers must not mutate process environment variables concurrently.
        let t = unsafe { mktime(&mut tm) };
        if t >= 0 { Some(t as u64) } else { None }
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )))]
    {
        let days = days_from_civil(i64::from(year), month, day);
        if days < 0 {
            return None;
        }
        Some((days as u64) * 86_400 + u64::from(hour) * 3600 + u64::from(min) * 60 + u64::from(sec))
    }
}

/// Maximum forward window (24 hours) for preferring a monotonic `>= min_epoch` candidate
/// during DST fall-back disambiguation before falling back to symmetric proximity.
const MONOTONIC_FORWARD_WINDOW_SECS: u64 = 86_400;

/// Selects the valid candidate closest to `ref_epoch` (breaking ties toward the earlier instant).
#[inline]
#[cfg_attr(
    not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )),
    allow(dead_code)
)]
fn select_candidate_near(candidates: &[u64], ref_epoch: u64) -> Option<u64> {
    candidates
        .iter()
        .copied()
        .min_by_key(|&c| (c.abs_diff(ref_epoch), c))
}

/// Selects a valid candidate monotonically relative to `min_epoch`: prefers the earliest
/// candidate `c` with `min_epoch <= c <= min_epoch.saturating_add(MONOTONIC_FORWARD_WINDOW_SECS)`
/// so DST fall-back repeated hours with >30m gaps never jump backward in time; falls back to
/// [`select_candidate_near`] otherwise.
#[inline]
#[cfg_attr(
    not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )),
    allow(dead_code)
)]
fn select_candidate_after(candidates: &[u64], min_epoch: u64) -> Option<u64> {
    let max_forward = min_epoch.saturating_add(MONOTONIC_FORWARD_WINDOW_SECS);
    candidates
        .iter()
        .copied()
        .filter(|&c| c >= min_epoch && c <= max_forward)
        .min()
        .or_else(|| select_candidate_near(candidates, min_epoch))
}

#[cfg(all(
    target_pointer_width = "64",
    any(
        target_os = "linux",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "android"
    )
))]
fn local_civil_candidates(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
) -> ([u64; 2], usize) {
    use std::ffi::c_int;

    let mut out = [0u64; 2];
    let mut len = 0usize;
    for isdst in [1, 0] {
        let mut tm = LibcTm {
            tm_sec: sec as c_int,
            tm_min: min as c_int,
            tm_hour: hour as c_int,
            tm_mday: day as c_int,
            tm_mon: (month - 1) as c_int,
            tm_year: year - 1900,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: isdst,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        // SAFETY: `tm` is a fully initialized POSIX `struct tm` on a verified LP64 target with
        // validated calendar ranges; `mktime` writes only through `&mut tm` and returns `-1` on
        // unrepresentable local times. Because `mktime` invokes `tzset()` (which reads
        // `getenv("TZ")`), callers must not mutate process environment variables concurrently.
        let t = unsafe { mktime(&mut tm) };
        if t < 0 {
            continue;
        }
        let round_trips = tm.tm_year == year - 1900
            && tm.tm_mon == (month - 1) as c_int
            && tm.tm_mday == day as c_int
            && tm.tm_hour == hour as c_int
            && tm.tm_min == min as c_int
            && tm.tm_sec == sec as c_int;
        if !round_trips {
            continue;
        }
        let cand = t as u64;
        if len == 0 || out[0] != cand {
            out[len] = cand;
            len += 1;
        }
    }
    (out, len)
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds, disambiguating DST fall-back repeated hours by trying both `tm_isdst = 1`
/// and `tm_isdst = 0`, keeping only candidates whose civil fields round-trip, and
/// selecting the instant closest to `ref_epoch`.
pub fn local_civil_to_utc_epoch_near(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    ref_epoch: u64,
) -> Option<u64> {
    if !valid_civil_bounds(year, month, day, hour, min, sec) {
        return None;
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    ))]
    {
        let (candidates, len) = local_civil_candidates(year, month, day, hour, min, sec);
        select_candidate_near(&candidates[..len], ref_epoch)
            .or_else(|| local_civil_to_utc_epoch(year, month, day, hour, min, sec))
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )))]
    {
        let _ = ref_epoch;
        local_civil_to_utc_epoch(year, month, day, hour, min, sec)
    }
}

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds for a monotonic event stream anchored at `min_epoch`: when DST fall-back
/// produces two valid round-tripping candidates, prefers the earliest candidate
/// `>= min_epoch` (within 24 hours) before falling back to symmetric proximity.
pub fn local_civil_to_utc_epoch_after(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
    min_epoch: u64,
) -> Option<u64> {
    if !valid_civil_bounds(year, month, day, hour, min, sec) {
        return None;
    }

    #[cfg(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    ))]
    {
        let (candidates, len) = local_civil_candidates(year, month, day, hour, min, sec);
        select_candidate_after(&candidates[..len], min_epoch)
            .or_else(|| local_civil_to_utc_epoch(year, month, day, hour, min, sec))
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )))]
    {
        let _ = min_epoch;
        local_civil_to_utc_epoch(year, month, day, hour, min, sec)
    }
}

/// Converts a UTC Unix timestamp into OS local civil date/time `(year, month, day, hour, min, sec)`
/// via POSIX `localtime_r`, falling back to UTC civil time on non-LP64-Unix targets.
pub fn utc_epoch_to_local_civil(epoch: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    #[cfg(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    ))]
    {
        let raw_t = std::ffi::c_long::try_from(epoch).ok()?;
        let mut tm = LibcTm::zeroed();
        // SAFETY: `raw_t` is a valid 64-bit `time_t` value and `tm` is a writable `struct tm` on a
        // verified LP64 target; `localtime_r` is reentrant with respect to the output buffer and
        // returns null on failure. Because libc timezone initialization may consult `getenv("TZ")`
        // via `tzset()`, callers must not mutate process environment variables concurrently.
        let ptr = unsafe { localtime_r(&raw_t, &mut tm) };
        if ptr.is_null() {
            return None;
        }
        let year = tm.tm_year.checked_add(1900)?;
        let month = u32::try_from(tm.tm_mon.checked_add(1)?).ok()?;
        let day = u32::try_from(tm.tm_mday).ok()?;
        let hour = u32::try_from(tm.tm_hour).ok()?;
        let min = u32::try_from(tm.tm_min).ok()?;
        let sec = u32::try_from(tm.tm_sec).ok()?;
        Some((year, month, day, hour, min, sec))
    }

    #[cfg(not(all(
        target_pointer_width = "64",
        any(
            target_os = "linux",
            target_os = "macos",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "android"
        )
    )))]
    {
        let days = i64::try_from(epoch / 86_400).ok()?;
        let rem = (epoch % 86_400) as u32;
        let (year, month, day) = civil_from_days(days)?;
        let hour = rem / 3600;
        let min = (rem % 3600) / 60;
        let sec = rem % 60;
        Some((year, month, day, hour, min, sec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dst_fallback_monotonic_selection_prefers_forward_candidate_over_backward_gap() {
        // Simulated Europe/Berlin DST fall-back on 2024-10-27 (CEST UTC+2 -> CET UTC+1).
        // Repeated local wall-clock hour: 02:00:00..02:59:59.
        // 02:00:00 CEST = 2024-10-27 00:00:00 UTC = 1_729_987_200.
        let dst_0200: u64 = 1_729_987_200;

        // Case 1 (R9-3 >30m gap across fall-back): 02:55 CEST -> 02:50 CET (+55m forward).
        // Ambiguous candidates for `02:50`: 02:50 CEST (-5m) and 02:50 CET (+55m).
        // Symmetric `near` jumps 5m backward; monotonic `after` picks +55m forward.
        let prev_0255_cest = dst_0200 + 55 * 60;
        let cand_0250_cest = dst_0200 + 50 * 60;
        let cand_0250_cet = cand_0250_cest + 3600;
        assert_eq!(
            select_candidate_near(&[cand_0250_cest, cand_0250_cet], prev_0255_cest),
            Some(cand_0250_cest)
        );
        assert_eq!(
            select_candidate_after(&[cand_0250_cest, cand_0250_cet], prev_0255_cest),
            Some(cand_0250_cet)
        );

        // Case 2: 02:20 CEST -> 02:05 CET (+45m forward vs -15m backward).
        let prev_0220_cest = dst_0200 + 20 * 60;
        let cand_0205_cest = dst_0200 + 5 * 60;
        let cand_0205_cet = cand_0205_cest + 3600;
        assert_eq!(
            select_candidate_after(&[cand_0205_cest, cand_0205_cet], prev_0220_cest),
            Some(cand_0205_cet)
        );

        // Case 3: 02:55 CEST -> 02:10 CET (+15m forward vs -45m backward).
        let cand_0210_cest = dst_0200 + 10 * 60;
        let cand_0210_cet = cand_0210_cest + 3600;
        assert_eq!(
            select_candidate_after(&[cand_0210_cest, cand_0210_cet], prev_0255_cest),
            Some(cand_0210_cet)
        );

        // Case 4: Same-second events on first pass and second pass stay on their respective pass.
        let cand_0255_cet = prev_0255_cest + 3600;
        assert_eq!(
            select_candidate_after(&[prev_0255_cest, cand_0255_cet], prev_0255_cest),
            Some(prev_0255_cest)
        );
        assert_eq!(
            select_candidate_after(&[prev_0255_cest, cand_0255_cet], cand_0255_cet),
            Some(cand_0255_cet)
        );

        // Case 5: Both candidates >= min_epoch (01:55 CEST -> 02:35): picks earliest >= min_epoch.
        let prev_0155_cest = dst_0200 - 5 * 60;
        let cand_0235_cest = dst_0200 + 35 * 60;
        let cand_0235_cet = cand_0235_cest + 3600;
        assert_eq!(
            select_candidate_after(&[cand_0235_cest, cand_0235_cet], prev_0155_cest),
            Some(cand_0235_cest)
        );

        // Case 6: Fallback to symmetric `near` when both candidates are < min_epoch
        // or beyond the 24h monotonic window.
        let after_both = cand_0250_cet + 600;
        assert_eq!(
            select_candidate_after(&[cand_0250_cest, cand_0250_cet], after_both),
            Some(cand_0250_cet)
        );
        let far_before = dst_0200 - 2 * 86_400;
        assert_eq!(
            select_candidate_after(&[cand_0250_cest, cand_0250_cet], far_before),
            Some(cand_0250_cest)
        );

        // Out-of-range civil bounds still return None.
        assert_eq!(
            local_civil_to_utc_epoch_after(1969, 12, 31, 23, 59, 59, 0),
            None
        );
        assert_eq!(
            local_civil_to_utc_epoch_after(2025, 13, 1, 0, 0, 0, 1_700_000_000),
            None
        );
    }
}
