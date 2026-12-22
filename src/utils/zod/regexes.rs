//! Maps to: zod/v4 `core/regexes.ts` — the string formats a caller checks
//! with a message of its own. JS's `\d` is ASCII, so the digits are spelled
//! out.

use regex::Regex;
use std::sync::LazyLock;

/// `dateSource` (`:81`): a day the calendar has, leap years included.
const DATE_SOURCE: &str = concat!(
    r"(?:(?:[0-9][0-9][2468][048]|[0-9][0-9][13579][26]|[0-9][0-9]0[48]|[02468][048]00|[13579][26]00)-02-29",
    r"|[0-9]{4}-(?:(?:0[13578]|1[02])-(?:0[1-9]|[12][0-9]|3[01])",
    r"|(?:0[469]|11)-(?:0[1-9]|[12][0-9]|30)",
    r"|(?:02)-(?:0[1-9]|1[0-9]|2[0-8])))",
);

/// `timeSource` without a precision (`:84-95`).
const TIME_SOURCE: &str = r"(?:[01][0-9]|2[0-3]):[0-5][0-9](?::[0-5][0-9](?:\.[0-9]+)?)?";

/// `email` (`:34`). Its two lookaheads, `(?!\.)(?!.*\.\.)`, are the checks
/// ahead of the match, as the `regex` crate has none.
pub fn is_email(value: &str) -> bool {
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^[A-Za-z0-9_'+\-.]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\-]*\.)+[A-Za-z]{2,}$",
        )
        .expect("zod's email pattern")
    });
    !value.starts_with('.') && !value.contains("..") && EMAIL.is_match(value)
}

/// `date` (`:82`).
pub fn is_date(value: &str) -> bool {
    static DATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!("^{DATE_SOURCE}$")).expect("zod's date pattern"));
    DATE.is_match(value)
}

/// `datetime({ offset: true })` (`:104-116`): `Z` or `±HH:MM` is required, the
/// seconds are not.
pub fn is_datetime_with_offset(value: &str) -> bool {
    static DATETIME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"^{DATE_SOURCE}T(?:{TIME_SOURCE}(?:Z|(?:[+-][0-9]{{2}}:[0-9]{{2}})))$"
        ))
        .expect("zod's datetime pattern")
    });
    DATETIME.is_match(value)
}
