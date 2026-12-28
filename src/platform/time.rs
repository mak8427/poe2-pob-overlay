#![deny(unsafe_op_in_unsafe_fn)]

//! Civil calendar conversions and local timezone epoch helpers (`mktime`/`localtime_r` on 64-bit Unix).

use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(all(unix, target_pointer_width = "64"))]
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

#[cfg(all(unix, target_pointer_width = "64"))]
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

#[cfg(all(unix, target_pointer_width = "64"))]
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

#[cfg(not(all(unix, target_pointer_width = "64")))]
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

/// Converts a local civil wall-clock date/time (`YYYY-MM-DD HH:MM:SS`) into UTC Unix
/// seconds via POSIX `mktime` (`tm_isdst = -1`, DST-safe across all timezones UTC-12..UTC+14),
/// falling back to civil UTC via [`days_from_civil`] on non-64-bit-Unix targets.
pub fn local_civil_to_utc_epoch(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    min: u32,
    sec: u32,
) -> Option<u64> {
    if !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || min > 59
        || sec > 59
    {
        return None;
    }

    #[cfg(all(unix, target_pointer_width = "64"))]
    {
        use std::ffi::c_int;

        let mut tm = LibcTm {
            tm_sec: sec as c_int,
            tm_min: min as c_int,
            tm_hour: hour as c_int,
            tm_mday: day as c_int,
            tm_mon: (month - 1) as c_int,
            tm_year: (year - 1900) as c_int,
            tm_wday: 0,
            tm_yday: 0,
            tm_isdst: -1,
            tm_gmtoff: 0,
            tm_zone: std::ptr::null(),
        };
        // SAFETY: `tm` is a fully initialized POSIX `struct tm` with validated calendar ranges;
        // `mktime` writes only through `&mut tm` and returns `-1` on unrepresentable local times.
        let t = unsafe { mktime(&mut tm) };
        if t >= 0 { Some(t as u64) } else { None }
    }

    #[cfg(not(all(unix, target_pointer_width = "64")))]
    {
        let days = days_from_civil(i64::from(year), month, day);
        if days < 0 {
            return None;
        }
        Some(
            (days as u64) * 86_400
                + u64::from(hour) * 3600
                + u64::from(min) * 60
                + u64::from(sec),
        )
    }
}

/// Converts a UTC Unix timestamp into OS local civil date/time `(year, month, day, hour, min, sec)`
/// via POSIX `localtime_r`, falling back to UTC civil time on non-64-bit-Unix targets.
#[cfg_attr(not(test), allow(dead_code))]
pub fn utc_epoch_to_local_civil(epoch: u64) -> Option<(i32, u32, u32, u32, u32, u32)> {
    #[cfg(all(unix, target_pointer_width = "64"))]
    {
        let raw_t = std::ffi::c_long::try_from(epoch).ok()?;
        let mut tm = LibcTm::zeroed();
        // SAFETY: `raw_t` is a valid `time_t` value and `tm` is a writable `struct tm`;
        // `localtime_r` is thread-safe and returns null on failure.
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

    #[cfg(not(all(unix, target_pointer_width = "64")))]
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
