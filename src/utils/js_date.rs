//! Maps to: ECMAScript's `Date`, for `new Date(ms).toISOString()` of a time
//! value that is not now — an id_token's expiry, which CC writes this way
//! (`services/mcp/xaaIdpLogin.ts:483`, `commands/mcp/xaaIdpCommand.ts:183`).
//! The time value comes from outside (a JWT's `exp`), so it can be past what
//! chrono represents, and JS's range and year format are what is written.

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
