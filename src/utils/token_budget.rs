//! Token budget prompt helpers.
//! Maps to: CC `utils/tokenBudget.ts`.

use crate::utils::string_utils::{JS_WHITESPACE_CLASS, JsTrim, js_parse_float};
use std::sync::LazyLock;

// CC `tokenBudget.ts:3-9`, with JS's classes: `\d` is ASCII digits, `\s` is
// JS whitespace and `\b` an ASCII word boundary. JS's non-Unicode `/i` folds
// these letters only within ASCII (`ſ` is not `s`, the Kelvin sign not `k`),
// hence `(?i-u:…)` around the letters instead of a pattern-wide `(?i)`.
static SHORTHAND_START_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r"^[{JS_WHITESPACE_CLASS}]*\+([0-9]+(?:\.[0-9]+)?)[{JS_WHITESPACE_CLASS}]*((?i-u:k|m|b))(?-u:\b)"
    ))
    .unwrap()
});
static SHORTHAND_END_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r"[{JS_WHITESPACE_CLASS}]\+([0-9]+(?:\.[0-9]+)?)[{JS_WHITESPACE_CLASS}]*((?i-u:k|m|b))[{JS_WHITESPACE_CLASS}]*[.!?]?[{JS_WHITESPACE_CLASS}]*$"
    ))
    .unwrap()
});
static VERBOSE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(&format!(
        r"(?-u:\b)(?i-u:use|spend)[{JS_WHITESPACE_CLASS}]+([0-9]+(?:\.[0-9]+)?)[{JS_WHITESPACE_CLASS}]*((?i-u:k|m|b))[{JS_WHITESPACE_CLASS}]*(?i-u:tokens?)(?-u:\b)"
    ))
    .unwrap()
});
static VERBOSE_RE_G: LazyLock<regex::Regex> = LazyLock::new(|| VERBOSE_RE.clone());

/// Maps to CC `utils/tokenBudget.ts` `parseTokenBudget(...)`.
pub fn parse_token_budget(text: &str) -> Option<i64> {
    SHORTHAND_START_RE
        .captures(text)
        .or_else(|| SHORTHAND_END_RE.captures(text))
        .or_else(|| VERBOSE_RE.captures(text))
        .and_then(|captures| parse_budget_match(&captures[1], &captures[2]))
}

fn parse_budget_match(value: &str, suffix: &str) -> Option<i64> {
    let multiplier = match suffix.to_ascii_lowercase().as_str() {
        "k" => 1_000.0,
        "m" => 1_000_000.0,
        "b" => 1_000_000_000.0,
        _ => return None,
    };
    // CC `parseFloat(value) * MULTIPLIERS[...]`. The budget is carried as a
    // whole token count, so a fractional product (`+1.0005k` is 1000.5 in CC)
    // keeps only its integer part: one below 1 (`+0.0005k`) becomes 0, which
    // `checkTokenBudget`'s `budget <= 0` treats as no budget. Past i64 it
    // saturates.
    Some((js_parse_float(value) * multiplier) as i64)
}

/// Maps to CC `utils/tokenBudget.ts` `findTokenBudgetPositions(...)`.
/// Positions are byte offsets into `text` (CC's are UTF-16 indices).
pub fn find_token_budget_positions(text: &str) -> Vec<(usize, usize)> {
    let mut positions = Vec::new();

    if let Some(start_match) = SHORTHAND_START_RE.find(text) {
        let matched = start_match.as_str();
        let leading_ws = matched.len().saturating_sub(matched.js_trim_start().len());
        let start = start_match.start() + leading_ws;
        positions.push((start, start_match.end()));
    }

    if let Some(end_match) = SHORTHAND_END_RE.find(text) {
        // CC `+1` skips the leading `\s`, one UTF-16 unit; here its UTF-8
        // length.
        let leading_ws = end_match.as_str().chars().next().map_or(0, char::len_utf8);
        let end_start = end_match.start() + leading_ws;
        let already_covered = positions
            .iter()
            .any(|(start, end)| end_start >= *start && end_start < *end);
        if !already_covered {
            positions.push((end_start, end_match.end()));
        }
    }

    for verbose_match in VERBOSE_RE_G.find_iter(text) {
        positions.push((verbose_match.start(), verbose_match.end()));
    }

    positions
}

/// Maps to CC `utils/tokenBudget.ts` `getBudgetContinuationMessage(...)`.
pub fn get_budget_continuation_message(pct: i64, turn_tokens: i64, budget: i64) -> String {
    format!(
        "Stopped at {pct}% of token target ({} / {}). Keep working — do not summarize.",
        format_number(turn_tokens),
        format_number(budget)
    )
}

fn format_number(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let formatted = out.chars().rev().collect::<String>();
    if n < 0 {
        format!("-{formatted}")
    } else {
        formatted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_token_budget_matches_official_shorthand_and_verbose_forms() {
        assert_eq!(parse_token_budget("+500k keep going"), Some(500_000));
        assert_eq!(parse_token_budget("keep going +1.5m"), Some(1_500_000));
        assert_eq!(parse_token_budget("please use 2m tokens"), Some(2_000_000));
        assert_eq!(parse_token_budget("natural language only"), None);
    }

    #[test]
    fn parse_token_budget_uses_js_regex_classes() {
        // Expected values from CC `parseTokenBudget` under Node and Bun.
        assert_eq!(parse_token_budget("\u{feff}+5k go"), Some(5_000));
        assert_eq!(parse_token_budget("\u{85}+5k go"), None);
        assert_eq!(parse_token_budget("go\u{feff}+2m"), Some(2_000_000));
        assert_eq!(parse_token_budget("go\u{85}+2m"), None);
        assert_eq!(parse_token_budget("+5\u{212a} go"), None);
        assert_eq!(parse_token_budget("u\u{17f}e 3k tokens"), None);
        assert_eq!(parse_token_budget("use 3k token\u{17f}"), Some(3_000));
        assert_eq!(parse_token_budget("USE 1.25K TOKENS"), Some(1_250));
        assert_eq!(parse_token_budget("\u{e9}+5k"), None);
        assert_eq!(parse_token_budget("x +5kb"), None);
        assert_eq!(parse_token_budget("+5k\u{e9}"), Some(5_000));
        // CC 1000.5; the integer part here.
        assert_eq!(parse_token_budget("+1.0005k x"), Some(1_000));
        // The BOM is leading whitespace to trimStart (3 bytes here), and the
        // end match's leading `\s` is skipped by its full width.
        assert_eq!(find_token_budget_positions("\u{feff}+5k go"), vec![(3, 6)]);
        assert_eq!(find_token_budget_positions("go\u{3000}+2m"), vec![(5, 8)]);
    }

    #[test]
    fn find_token_budget_positions_matches_official_anchors() {
        assert_eq!(
            find_token_budget_positions("  +500k keep going"),
            vec![(2, 7)]
        );
        assert_eq!(
            find_token_budget_positions("keep going +1.5m"),
            vec![(11, 16)]
        );
        assert_eq!(
            find_token_budget_positions("please use 2m tokens"),
            vec![(7, 20)]
        );
    }

    #[test]
    fn get_budget_continuation_message_matches_official_copy() {
        assert_eq!(
            get_budget_continuation_message(12, 12_345, 100_000),
            "Stopped at 12% of token target (12,345 / 100,000). Keep working — do not summarize."
        );
    }
}
