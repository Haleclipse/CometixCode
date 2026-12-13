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
