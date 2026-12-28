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
        use std::ffi::c_int;

        let mut best: Option<u64> = None;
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
            best = Some(match best {
                Some(prev) if prev.abs_diff(ref_epoch) <= cand.abs_diff(ref_epoch) => prev,
                _ => cand,
            });
        }
        best.or_else(|| local_civil_to_utc_epoch(year, month, day, hour, min, sec))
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
