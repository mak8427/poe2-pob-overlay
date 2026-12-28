use super::query::build_trade_listing_web_url;
use crate::estimator::{ItemFeatures, MarketListing, format_age_hours, format_price_ex};
use serde::Deserialize;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;

// =============================================================================
// Typed Streaming DTOs for `/fetch` Response Parsing (Zero `serde_json::Value` DOM!)
// =============================================================================

pub(super) fn de_opt_cow_str<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Cow<'de, str>>, D::Error> {
    struct OptCowVis;
    impl<'de> serde::de::Visitor<'de> for OptCowVis {
        type Value = Option<Cow<'de, str>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional string")
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            d.deserialize_str(OptCowVis)
        }
        fn visit_borrowed_str<E: serde::de::Error>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Borrowed(v)))
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v.to_owned())))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(Cow::Owned(v)))
        }
    }
    deserializer.deserialize_option(OptCowVis)
}

/// Zero-allocation status check for `online.status` (`"afk"` / `"dnd"` -> `true`, anything else -> `false`).
struct IsAfkStatus(bool);

impl<'de> Deserialize<'de> for IsAfkStatus {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AfkVis;
        impl<'de> serde::de::Visitor<'de> for AfkVis {
            type Value = IsAfkStatus;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a status string or ignorable non-string value")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(
                    v.eq_ignore_ascii_case("afk") || v.eq_ignore_ascii_case("dnd"),
                ))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(IsAfkStatus(false))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(IsAfkStatus(false))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(IsAfkStatus(false))
            }
        }
        deserializer.deserialize_any(AfkVis)
    }
}

#[derive(Deserialize)]
pub(super) struct TradeFetchResponseDto<'a> {
    #[serde(default, borrow, deserialize_with = "crate::model_v3::de_vec_or_null")]
    result: Vec<TradeFetchEntryDto<'a>>,
}

#[derive(Deserialize)]
struct TradeFetchEntryDto<'a> {
    #[serde(
        default,
        borrow,
        deserialize_with = "crate::model_v3::de_opt_map_or_php_empty"
    )]
    listing: Option<TradeFetchListingDto<'a>>,
    #[serde(default, deserialize_with = "crate::model_v3::de_opt_map_or_php_empty")]
    item: Option<crate::model_v3::TradeFetchItemDto>,
}

#[derive(Deserialize)]
struct TradeFetchPriceDto<'a> {
    #[serde(default)]
    amount: Option<f64>,
    #[serde(default, borrow, deserialize_with = "de_opt_cow_str")]
    currency: Option<Cow<'a, str>>,
}

#[derive(Default)]
struct TradeFetchOnlineDto {
    is_online: bool,
    is_afk: bool,
}

impl<'de> Deserialize<'de> for TradeFetchOnlineDto {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OnlineVis;
        impl<'de> serde::de::Visitor<'de> for OnlineVis {
            type Value = TradeFetchOnlineDto;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("null, bool, [], or online status object")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto::default())
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto::default())
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(TradeFetchOnlineDto {
                    is_online: v,
                    is_afk: false,
                })
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(TradeFetchOnlineDto {
                    is_online: true,
                    is_afk: false,
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let mut is_afk = false;
                while let Some(k) = map.next_key::<Cow<'de, str>>()? {
                    if k.as_ref() == "status" {
                        if map.next_value::<IsAfkStatus>()?.0 {
                            is_afk = true;
                        }
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(TradeFetchOnlineDto {
                    is_online: true,
                    is_afk,
                })
            }
        }
        deserializer.deserialize_any(OnlineVis)
    }
}

#[derive(Default, Deserialize)]
struct TradeFetchAccountDto<'a> {
    #[serde(default, borrow, deserialize_with = "de_opt_cow_str")]
    name: Option<Cow<'a, str>>,
    #[serde(default)]
    online: Option<TradeFetchOnlineDto>,
}

#[derive(Deserialize)]
struct TradeFetchListingDto<'a> {
    #[serde(default, borrow, deserialize_with = "de_opt_cow_str")]
    indexed: Option<Cow<'a, str>>,
    #[serde(default)]
    fee: Option<u64>,
    #[serde(default, borrow, deserialize_with = "de_opt_cow_str")]
    method: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "crate::model_v3::de_bool_or_null")]
    instant_buyout: bool,
    #[serde(
        default,
        borrow,
        deserialize_with = "crate::model_v3::de_opt_map_or_php_empty"
    )]
    price: Option<TradeFetchPriceDto<'a>>,
    #[serde(
        default,
        borrow,
        deserialize_with = "crate::model_v3::de_opt_map_or_php_empty"
    )]
    account: Option<TradeFetchAccountDto<'a>>,
}

fn parse_trade_fetch_entry_dto(
    entry: &TradeFetchEntryDto<'_>,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
) -> Option<MarketListing> {
    let listing = entry.listing.as_ref()?;
    let item = entry.item.as_ref()?;

    let price_obj = listing.price.as_ref()?;
    let amount = price_obj.amount?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let currency_raw = price_obj.currency.as_deref().unwrap_or("exalted").trim();
    let mut cur_stack = [0u8; 32];
    let cur_owned: String;
    let currency: &str =
        if currency_raw.bytes().all(|b| !b.is_ascii_uppercase()) && currency_raw.is_ascii() {
            currency_raw
        } else if currency_raw.is_ascii() && currency_raw.len() <= cur_stack.len() {
            for (dst, &src) in cur_stack.iter_mut().zip(currency_raw.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            std::str::from_utf8(&cur_stack[..currency_raw.len()]).unwrap_or(currency_raw)
        } else {
            cur_owned = currency_raw.to_lowercase();
            &cur_owned
        };

    let unit_ex = currency_to_exalted(currency, rates_in_ex, divine_ex)?;
    let price_ex = amount * unit_ex;
    if !price_ex.is_finite() || price_ex <= 0.0 {
        return None;
    }
    let price_display = format_raw_trade_price(amount, currency, price_ex, divine_ex);

    let has_gold_fee = listing.fee.is_some_and(|f| f > 0);
    let is_securable_method = listing
        .method
        .as_deref()
        .is_some_and(|m| m.eq_ignore_ascii_case("securable") || m.eq_ignore_ascii_case("instant"));
    let is_instant = has_gold_fee || is_securable_method || listing.instant_buyout;

    let account = listing.account.as_ref();
    let account_name = account.and_then(|a| a.name.as_deref()).unwrap_or("");
    let seller_hash = if account_name.is_empty() {
        String::new()
    } else {
        sha256_hex_prefix16(account_name.as_bytes())
    };

    let (is_online, is_afk) = account
        .and_then(|a| a.online.as_ref())
        .map_or((false, false), |o| (o.is_online, o.is_afk));

    let age_hours = listing
        .indexed
        .as_deref()
        .and_then(parse_iso8601_utc_epoch)
        .map_or(1.0, |idx_ep| {
            ((now_epoch_secs - idx_ep).max(0) as f64) / 3600.0
        });
    let age_label = format_age_hours(age_hours);

    let features = ItemFeatures::from_trade_item_dto(item, fallback_category);
    let summary = features.summarize();
    let unique_name = if features.is_unique {
        item.name.as_deref()
    } else {
        None
    };
    let raw_base = item
        .base_type
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&features.base_type);
    let listing_url = league.and_then(|lg| {
        build_trade_listing_web_url(
            lg,
            account_name,
            raw_base,
            unique_name,
            features.ilvl,
            features.corrupted,
            amount,
            currency,
        )
    });

    Some(MarketListing {
        price_ex,
        price_display,
        seller_hash,
        is_instant,
        is_online,
        is_afk,
        age_hours,
        age_label,
        features,
        summary,
        listing_url,
    })
}

pub(super) fn parse_trade_fetch_body_into_in_league(
    body: &str,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
    out: &mut Vec<MarketListing>,
) {
    if let Ok(dto) = serde_json::from_str::<TradeFetchResponseDto<'_>>(body) {
        for entry in dto.result {
            if let Some(m) = parse_trade_fetch_entry_dto(
                &entry,
                fallback_category,
                rates_in_ex,
                divine_ex,
                now_epoch_secs,
                league,
            ) {
                out.push(m);
            }
        }
    } else if let Ok(v) = serde_json::from_str::<Value>(body)
        && let Some(arr) = v.get("result").and_then(Value::as_array)
    {
        for entry in arr {
            if let Some(m) = parse_trade_listing_in_league(
                entry,
                fallback_category,
                rates_in_ex,
                divine_ex,
                now_epoch_secs,
                league,
            ) {
                out.push(m);
            }
        }
    }
}

/// Converts a single GGG Trade2 `/fetch` result entry into a normalized [`MarketListing`].
#[allow(dead_code)]
pub fn parse_trade_listing(
    entry: &Value,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
) -> Option<MarketListing> {
    parse_trade_listing_in_league(
        entry,
        fallback_category,
        rates_in_ex,
        divine_ex,
        now_epoch_secs,
        None,
    )
}

fn parse_trade_listing_in_league(
    entry: &Value,
    fallback_category: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
    now_epoch_secs: i64,
    league: Option<&str>,
) -> Option<MarketListing> {
    let listing = entry.get("listing")?;
    let item = entry.get("item")?;

    let price_obj = listing.get("price")?;
    let amount = price_obj.get("amount").and_then(Value::as_f64)?;
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    let currency_raw = price_obj
        .get("currency")
        .and_then(Value::as_str)
        .unwrap_or("exalted")
        .trim();
    let mut cur_stack = [0u8; 32];
    let cur_owned: String;
    let currency: &str =
        if currency_raw.bytes().all(|b| !b.is_ascii_uppercase()) && currency_raw.is_ascii() {
            currency_raw
        } else if currency_raw.is_ascii() && currency_raw.len() <= cur_stack.len() {
            for (dst, &src) in cur_stack.iter_mut().zip(currency_raw.as_bytes()) {
                *dst = src.to_ascii_lowercase();
            }
            std::str::from_utf8(&cur_stack[..currency_raw.len()]).unwrap_or(currency_raw)
        } else {
            cur_owned = currency_raw.to_lowercase();
            &cur_owned
        };

    let unit_ex = currency_to_exalted(currency, rates_in_ex, divine_ex)?;
    let price_ex = amount * unit_ex;
    if !price_ex.is_finite() || price_ex <= 0.0 {
        return None;
    }
    let price_display = format_raw_trade_price(amount, currency, price_ex, divine_ex);

    // Instant Buyout (securable / merchant gold fee) detection
    let has_gold_fee = listing
        .get("fee")
        .and_then(Value::as_u64)
        .is_some_and(|f| f > 0);
    let is_securable_method = listing
        .get("method")
        .and_then(Value::as_str)
        .is_some_and(|m| m.eq_ignore_ascii_case("securable") || m.eq_ignore_ascii_case("instant"));
    let is_instant_flag = listing
        .get("instant_buyout")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_instant = has_gold_fee || is_securable_method || is_instant_flag;

    let account = listing.get("account");
    let account_name = account
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let seller_hash = if account_name.is_empty() {
        String::new()
    } else {
        sha256_hex_prefix16(account_name.as_bytes())
    };

    let online_val = account.and_then(|a| a.get("online"));
    let is_online = online_val.is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
    let is_afk = online_val
        .and_then(|v| v.get("status"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("afk") || s.eq_ignore_ascii_case("dnd"));

    let age_hours = listing
        .get("indexed")
        .and_then(Value::as_str)
        .and_then(parse_iso8601_utc_epoch)
        .map_or(1.0, |idx_ep| {
            ((now_epoch_secs - idx_ep).max(0) as f64) / 3600.0
        });
    let age_label = format_age_hours(age_hours);

    let features = ItemFeatures::from_trade_json(item, fallback_category);
    let summary = features.summarize();
    let unique_name = if features.is_unique {
        item.get("name").and_then(Value::as_str)
    } else {
        None
    };
    let raw_base = item
        .get("baseType")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&features.base_type);
    let listing_url = league.and_then(|lg| {
        build_trade_listing_web_url(
            lg,
            account_name,
            raw_base,
            unique_name,
            features.ilvl,
            features.corrupted,
            amount,
            currency,
        )
    });

    Some(MarketListing {
        price_ex,
        price_display,
        seller_hash,
        is_instant,
        is_online,
        is_afk,
        age_hours,
        age_label,
        features,
        summary,
        listing_url,
    })
}

fn currency_to_exalted(
    currency_id: &str,
    rates_in_ex: &HashMap<String, f64>,
    divine_ex: f64,
) -> Option<f64> {
    let div = if divine_ex.is_finite() && divine_ex > 0.0 {
        divine_ex
    } else {
        rates_in_ex
            .get("divine")
            .copied()
            .filter(|r| r.is_finite() && *r > 0.0)
            .unwrap_or(100.0)
    };
    match currency_id {
        "exalted" | "exalt" | "ex" => return Some(1.0),
        "divine" | "div" => return Some(div),
        _ => {}
    }
    if let Some(&r) = rates_in_ex.get(currency_id)
        && r.is_finite()
        && r > 0.0
    {
        return Some(r);
    }
    match currency_id {
        "chaos" | "c" => Some(
            rates_in_ex
                .get("chaos")
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(3.0),
        ),
        "alch" | "alchemy" => Some(
            rates_in_ex
                .get("alch")
                .or_else(|| rates_in_ex.get("alchemy"))
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(1.0),
        ),
        "regal" => Some(0.5),
        "vaal" => Some(1.5),
        "annul" | "annulment" => Some(
            rates_in_ex
                .get("annul")
                .copied()
                .filter(|r| r.is_finite() && *r > 0.0)
                .unwrap_or(div * 0.15),
        ),
        "chance" => Some(2.0),
        "transmute" => Some(0.15),
        "aug" | "augment" => Some(0.15),
        "wisdom" => Some(0.05),
        "scrap" | "whetstone" => Some(0.25),
        "artificers" | "artificer" => Some(0.5),
        "mirror" => Some(div * 1000.0),
        _ => None,
    }
}

fn format_raw_trade_price(amount: f64, currency: &str, price_ex: f64, divine_ex: f64) -> String {
    let unit = match currency {
        "exalted" | "exalt" | "ex" => "Ex",
        "divine" | "div" => "Div",
        "chaos" | "c" => "Chaos",
        "alch" => "Alch",
        "regal" => "Regal",
        "vaal" => "Vaal",
        "annul" => "Annul",
        "chance" => "Chance",
        "transmute" => "Transmute",
        "aug" => "Aug",
        "artificers" => "Artificer",
        "mirror" => "Mirror",
        _ => return format_price_ex(price_ex, divine_ex),
    };
    if (amount - amount.round()).abs() < 1e-6 {
        format!("{} {unit}", amount.round() as i64)
    } else {
        format!("{amount:.1} {unit}")
    }
}

// =============================================================================
// Pure-Rust ISO-8601 UTC Parser & FIPS 180-4 SHA-256 (zero extra crates!)
// =============================================================================

#[inline]
fn parse_ascii_digits(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }
    let mut acc: i64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + i64::from(b - b'0');
    }
    Some(acc)
}

/// Parses an ISO-8601 UTC timestamp (e.g. `"2026-12-22T12:34:56Z"` or with fractional seconds /
/// timezone offset) into Unix epoch seconds.
pub fn parse_iso8601_utc_epoch(ts: &str) -> Option<i64> {
    let s = ts.trim();
    if !s.is_ascii() || s.len() < 19 {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_ascii_digits(&b[0..4])?;
    let month = parse_ascii_digits(&b[5..7])?;
    let day = parse_ascii_digits(&b[8..10])?;
    let hour = parse_ascii_digits(&b[11..13])?;
    let minute = parse_ascii_digits(&b[14..16])?;
    let second = parse_ascii_digits(&b[17..19])?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    // Parse optional fractional seconds and timezone offset (`Z`, `+HH`, `+HHMM`, `+HH:MM`)
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest.eq_ignore_ascii_case("z") {
        0
    } else if let Some(&sign_b) = rest.as_bytes().first()
        && (sign_b == b'+' || sign_b == b'-')
    {
        let sign: i64 = if sign_b == b'+' { 1 } else { -1 };
        let tz = &rest.as_bytes()[1..];
        let (tz_h, tz_m) = match tz.len() {
            2 => (parse_ascii_digits(tz)?, 0),
            4 => (
                parse_ascii_digits(&tz[0..2])?,
                parse_ascii_digits(&tz[2..4])?,
            ),
            5 if tz[2] == b':' => (
                parse_ascii_digits(&tz[0..2])?,
                parse_ascii_digits(&tz[3..5])?,
            ),
            _ => return None,
        };
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let month_u32 = u32::try_from(month).ok()?;
    let day_u32 = u32::try_from(day).ok()?;
    let days = poe2_core::platform::time::days_from_civil(year, month_u32, day_u32);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs)
}

pub(crate) fn sha256_digest(input: &[u8]) -> [u32; 8] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let compress = |h: &mut [u32; 8], chunk: &[u8; 64]| {
        let mut w = [0u32; 64];
        for (slot, word) in w[..16].iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for (&ki, &wi) in K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    };

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let (full_chunks, rem) = input.as_chunks::<64>();
    for chunk in full_chunks {
        compress(&mut h, chunk);
    }

    // Zero-allocation stack padding for the final 1 or 2 blocks
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_tail = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail - 8..total_tail].copy_from_slice(&bit_len.to_be_bytes());
    for chunk in tail[..total_tail].as_chunks::<64>().0 {
        compress(&mut h, chunk);
    }
    h
}

fn encode_u32_hex(words: &[u32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(words.len() * 8);
    for &w in words {
        for shift in (0..8).rev() {
            let nibble = ((w >> (shift * 4)) & 0x0f) as usize;
            out.push(HEX[nibble] as char);
        }
    }
    out
}

fn sha256_hex_prefix16(input: &[u8]) -> String {
    let h = sha256_digest(input);
    encode_u32_hex(&h[..2])
}

/// Pure-Rust FIPS 180-4 SHA-256 returning a 64-char lowercase hex digest.
pub fn sha256_hex(input: &[u8]) -> String {
    let h = sha256_digest(input);
    encode_u32_hex(&h)
}
