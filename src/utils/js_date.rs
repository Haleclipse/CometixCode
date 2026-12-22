//! Maps to: ECMAScript's `Date`, for `new Date(ms).toISOString()` of a time
//! value that is not now — an id_token's expiry, which CC writes this way
//! (`services/mcp/xaaIdpLogin.ts:483`, `commands/mcp/xaaIdpCommand.ts:183`).
//! The time value comes from outside (a JWT's `exp`), so it can be past what
//! chrono represents, and JS's range and year format are what is written.
//! Also the short time zone name `Intl` puts in an en-US date text
//! (`components/mcp/ElicitationDialog.tsx:91-99`).

/// `new Date(ms).toISOString()`: a time value outside ±8.64e15 ms is a
/// `RangeError: Invalid time value`; years past 9999 or before 0 are
/// written with a sign and six digits.
pub(crate) fn date_to_iso_string(ms: f64) -> anyhow::Result<String> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        anyhow::bail!("Invalid time value");
    }
    // TimeClip, then the civil date of the day (proleptic Gregorian; the
    // range reaches past chrono's years).
    let ms = ms.trunc() as i64;
    let (days, ms_of_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{}{:06}", if year < 0 { '-' } else { '+' }, year.abs())
    };
    Ok(format!(
        "{year}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000
    ))
}

/// `new Date(text)` for the numeric forms: `YYYY[-MM[-DD]]`, which is UTC, or
/// one of them with a time, local unless an offset follows. A day the month
/// does not have runs on into the next, up to a 31st. V8 and JavaScriptCore
/// agree on these; the looser forms their legacy parsers take as well
/// (`march 5`, `2024-3-5`) are `None` here.
pub(crate) fn parse_date(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    use chrono::{NaiveDate, TimeDelta, TimeZone as _};

    static DATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^([0-9]{4})(?:-([0-9]{2})(?:-([0-9]{2}))?)?",
            r"(?:[Tt ]([0-9]{2}):([0-9]{2})(?::([0-9]{2})(?:\.([0-9]+))?)?",
            r"([Zz]|[+-][0-9]{2}:?[0-9]{2})?)?$",
        ))
        .expect("date pattern")
    });
    let captures = DATE.captures(text)?;
    let field = |index: usize, default: i64| {
        captures
            .get(index)
            .map_or(Some(default), |digits| digits.as_str().parse::<i64>().ok())
    };
    let (month, day) = (field(2, 1)?, field(3, 1)?);
    let (hour, minute, second) = (field(4, 0)?, field(5, 0)?, field(6, 0)?);
    let millisecond = captures.get(7).map_or(0, |fraction| {
        format!("{:0<3}", fraction.as_str())[..3]
            .parse::<i64>()
            .unwrap_or(0)
    });
    if !(1..=31).contains(&day)
        || minute > 59
        || second > 59
        || hour > 24
        || hour == 24 && (minute, second, millisecond) != (0, 0, 0)
    {
        return None;
    }
    let date_time = NaiveDate::from_ymd_opt(
        i32::try_from(field(1, 0)?).ok()?,
        u32::try_from(month).ok()?,
        1,
    )?
    .and_hms_opt(0, 0, 0)?
        + TimeDelta::days(day - 1)
        + TimeDelta::hours(hour)
        + TimeDelta::minutes(minute)
        + TimeDelta::seconds(second)
        + TimeDelta::milliseconds(millisecond);

    if captures.get(4).is_none() {
        return Some(date_time.and_utc());
    }
    let Some(zone) = captures.get(8) else {
        // Of a time that comes twice, the first; one the clocks skip is an
        // hour later.
        let local = chrono::Local
            .from_local_datetime(&date_time)
            .earliest()
            .or_else(|| {
                chrono::Local
                    .from_local_datetime(&(date_time + TimeDelta::hours(1)))
                    .earliest()
            })?;
        return Some(local.to_utc());
    };
    let zone = zone.as_str();
    if zone.eq_ignore_ascii_case("z") {
        return Some(date_time.and_utc());
    }
    let digits = zone[1..].replace(':', "");
    let (hours, minutes) = (
        digits[..2].parse::<i64>().ok()?,
        digits[2..].parse::<i64>().ok()?,
    );
    if hours > 23 || minutes > 59 {
        return None;
    }
    let offset = TimeDelta::minutes(hours * 60 + minutes);
    let utc = if zone.starts_with('-') {
        date_time + offset
    } else {
        date_time - offset
    };
    Some(utc.and_utc())
}

/// The `timeZoneName: 'short'` part of an en-US `Intl` date text at a local
/// time. en-US names the North American zones (`PST`, `EDT`) and writes any
/// other as its offset, `GMT+8`, `GMT-3:30`. The system's abbreviation tells
/// a named zone from one that shares its offset, and the offset a
/// `CST` in Chicago from one in Shanghai; without an abbreviation (Windows)
/// every zone is written as its offset. Five zones whose abbreviation and
/// offset are another's read as that one: Adak as Honolulu, and Dawson,
/// Whitehorse, Hermosillo and Mazatlan (`GMT-7` in `Intl`) as Phoenix.
pub(crate) fn short_time_zone_name(time: &chrono::DateTime<chrono::Local>) -> String {
    /// The names en-US has, with the offset each stands for, in minutes.
    const NAMED: [(&str, i32); 13] = [
        ("HST", -600),
        ("AKST", -540),
        ("AKDT", -480),
        ("PST", -480),
        ("PDT", -420),
        ("MST", -420),
        ("MDT", -360),
        ("CST", -360),
        ("CDT", -300),
        ("EST", -300),
        ("EDT", -240),
        ("AST", -240),
        ("ADT", -180),
    ];
    let offset = time.offset().local_minus_utc() / 60;
    let abbreviation = time_zone_abbreviation(time.timestamp()).unwrap_or_default();
    if abbreviation == "UTC" && offset == 0 || NAMED.contains(&(abbreviation.as_str(), offset)) {
        return abbreviation;
    }
    if offset == 0 {
        return "GMT".to_string();
    }
    let (hours, minutes) = (offset.abs() / 60, offset.abs() % 60);
    let sign = if offset < 0 { '-' } else { '+' };
    if minutes == 0 {
        format!("GMT{sign}{hours}")
    } else {
        format!("GMT{sign}{hours}:{minutes:02}")
    }
}

/// The local zone's abbreviation at `timestamp`, `tm_zone`.
#[cfg(unix)]
fn time_zone_abbreviation(timestamp: i64) -> Option<String> {
    let timestamp = libc::time_t::try_from(timestamp).ok()?;
    let mut local = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the call, and a non-null return
    // means `local` was filled in; its `tm_zone` then points at the C
    // library's own zone name.
    unsafe {
        if libc::localtime_r(&timestamp, local.as_mut_ptr()).is_null() {
            return None;
        }
        let zone = local.assume_init().tm_zone;
        (!zone.is_null()).then(|| {
            std::ffi::CStr::from_ptr(zone)
                .to_string_lossy()
                .into_owned()
        })
    }
}

#[cfg(not(unix))]
fn time_zone_abbreviation(_timestamp: i64) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `new Date(ms).toISOString()` (Node 24): six-digit years past 9999,
    /// and a `RangeError` past ±8.64e15 ms.
    #[test]
    fn dates_are_written_as_to_iso_string_writes_them() {
        assert_eq!(date_to_iso_string(1.5).unwrap(), "1970-01-01T00:00:00.001Z");
        assert_eq!(
            date_to_iso_string(-1.0).unwrap(),
            "1969-12-31T23:59:59.999Z"
        );
        assert_eq!(
            date_to_iso_string(8.64e15).unwrap(),
            "+275760-09-13T00:00:00.000Z"
        );
        assert_eq!(
            date_to_iso_string(8.64e15 + 1.0).unwrap_err().to_string(),
            "Invalid time value"
        );
        for (ms, iso) in [
            (-8.64e15, "-271821-04-20T00:00:00.000Z"),
            (-62_167_219_200_000.0, "0000-01-01T00:00:00.000Z"),
            (-62_167_219_200_001.0, "-000001-12-31T23:59:59.999Z"),
            (253_402_300_799_999.0, "9999-12-31T23:59:59.999Z"),
            (253_402_300_800_000.0, "+010000-01-01T00:00:00.000Z"),
            (951_782_400_000.0, "2000-02-29T00:00:00.000Z"),
            (1_867_219_061_000.9, "2029-03-03T07:57:41.000Z"),
            (-0.5, "1970-01-01T00:00:00.000Z"),
        ] {
            assert_eq!(date_to_iso_string(ms).unwrap(), iso, "{ms}");
        }
    }
}
