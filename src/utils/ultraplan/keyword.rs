//! Maps to CC `utils/ultraplan/keyword.ts` (complete file).
//!
//! Positions are UTF-16 code-unit indices, as the JS string indices CC
//! returns (`PromptInput.tsx` highlights by them).

use crate::utils::string_utils::JsTrim;
use regex::Regex;
use std::sync::LazyLock;

/// Maps to CC `TriggerPosition` (`:1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerPosition {
    pub word: String,
    pub start: usize,
    pub end: usize,
}

/// Maps to CC `OPEN_TO_CLOSE` (`:3-11`).
fn open_to_close(ch: u16) -> Option<u16> {
    let close = match char::from_u32(u32::from(ch))? {
        '`' => '`',
        '"' => '"',
        '<' => '>',
        '{' => '}',
        '[' => ']',
        '(' => ')',
        '\'' => '\'',
        _ => return None,
    };
    Some(close as u16)
}

static WORD_CHAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_]$").expect("valid word-char regex"));

/// CC `:52` `isWord`: `/[\p{L}\p{N}_]/u` on one code unit; a lone surrogate
/// (or no unit) is not a word character.
fn is_word(unit: Option<u16>) -> bool {
    unit.and_then(|unit| char::from_u32(u32::from(unit)))
        .is_some_and(|ch| WORD_CHAR.is_match(ch.encode_utf8(&mut [0; 4])))
}

fn unit_is(unit: Option<u16>, ch: char) -> bool {
    unit == Some(ch as u16)
}

/// Maps to CC `findKeywordTriggerPositions` (`:45-94`): keyword positions,
/// skipping occurrences inside paired delimiters, in path/identifier-like
/// context, followed by `?`, or in slash-command input. `keyword` is ASCII.
fn find_keyword_trigger_positions(text: &str, keyword: &str) -> Vec<TriggerPosition> {
    // `new RegExp(keyword, 'i').test(text)` and the `\b…\b` `gi` matcher:
    // without the `u` flag, `\b` and the case folding are ASCII.
    let Ok(any) = Regex::new(&format!("(?i-u){keyword}")) else {
        return Vec::new();
    };
    if !any.is_match(text) {
        return Vec::new();
    }
    if text.starts_with('/') {
        return Vec::new();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let at = |index: isize| -> Option<u16> {
        usize::try_from(index)
            .ok()
            .and_then(|index| units.get(index).copied())
    };

    let mut quoted_ranges: Vec<(usize, usize)> = Vec::new();
    let mut open_quote: Option<u16> = None;
    let mut open_at = 0usize;
    for i in 0..units.len() {
        let ch = units[i];
        if let Some(open) = open_quote {
            if open == u16::from(b'[') && ch == u16::from(b'[') {
                open_at = i;
                continue;
            }
            if Some(ch) != open_to_close(open) {
                continue;
            }
            if open == u16::from(b'\'') && is_word(at(i as isize + 1)) {
                continue;
            }
            quoted_ranges.push((open_at, i + 1));
            open_quote = None;
        } else if (ch == u16::from(b'<')
            && i + 1 < units.len()
            && char::from_u32(u32::from(units[i + 1]))
                .is_some_and(|next| next.is_ascii_alphabetic() || next == '/'))
            || (ch == u16::from(b'\'') && !is_word(at(i as isize - 1)))
            || (ch != u16::from(b'<') && ch != u16::from(b'\'') && open_to_close(ch).is_some())
        {
            open_quote = Some(ch);
            open_at = i;
        }
    }

    let Ok(word_re) = Regex::new(&format!(r"(?i-u)\b{keyword}\b")) else {
        return Vec::new();
    };
    let mut positions = Vec::new();
    for matched in word_re.find_iter(text) {
        let start = text[..matched.start()].encode_utf16().count();
        let end = start + matched.as_str().encode_utf16().count();
        if quoted_ranges
            .iter()
            .any(|(range_start, range_end)| start >= *range_start && start < *range_end)
        {
            continue;
        }
        let before = at(start as isize - 1);
        let after = at(end as isize);
        if unit_is(before, '/') || unit_is(before, '\\') || unit_is(before, '-') {
            continue;
        }
        if unit_is(after, '/') || unit_is(after, '\\') || unit_is(after, '-') || unit_is(after, '?')
        {
            continue;
        }
        if unit_is(after, '.') && is_word(at(end as isize + 1)) {
            continue;
        }
        positions.push(TriggerPosition {
            word: matched.as_str().to_string(),
            start,
            end,
        });
    }
    positions
}

/// Maps to CC `findUltraplanTriggerPositions` (`:96-98`).
pub fn find_ultraplan_trigger_positions(text: &str) -> Vec<TriggerPosition> {
    find_keyword_trigger_positions(text, "ultraplan")
}

/// Maps to CC `findUltrareviewTriggerPositions` (`:100-104`).
pub fn find_ultrareview_trigger_positions(text: &str) -> Vec<TriggerPosition> {
    find_keyword_trigger_positions(text, "ultrareview")
}

/// Maps to CC `hasUltraplanKeyword` (`:106-108`).
pub fn has_ultraplan_keyword(text: &str) -> bool {
    !find_ultraplan_trigger_positions(text).is_empty()
}

/// Maps to CC `hasUltrareviewKeyword` (`:110-112`).
pub fn has_ultrareview_keyword(text: &str) -> bool {
    !find_ultrareview_trigger_positions(text).is_empty()
}

/// Maps to CC `replaceUltraplanKeyword` (`:114-127`): the first triggerable
/// "ultraplan" becomes "plan", keeping the user's casing of the suffix.
pub fn replace_ultraplan_keyword(text: &str) -> String {
    let Some(trigger) = find_ultraplan_trigger_positions(text).into_iter().next() else {
        return text.to_string();
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let before = String::from_utf16_lossy(&units[..trigger.start]);
    let after = String::from_utf16_lossy(&units[trigger.end..]);
    if format!("{before}{after}").js_trim().is_empty() {
        return String::new();
    }
    format!("{before}{}{after}", &trigger.word["ultra".len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(text: &str) -> Vec<usize> {
        find_ultrareview_trigger_positions(text)
            .into_iter()
            .map(|trigger| trigger.start)
            .collect()
    }

    /// CC `:13-44`: what counts as a directive and what does not.
    #[test]
    fn keyword_positions_skip_quotes_paths_questions_and_commands() {
        assert_eq!(starts("please ultrareview this"), [7]);
        assert_eq!(starts("UltraReview."), [0]);
        assert_eq!(starts("let's ultrareview it's fine"), [6]);
        assert!(starts("`ultrareview`").is_empty());
        assert!(starts("say \"ultrareview\" now").is_empty());
        assert!(starts("(ultrareview)").is_empty());
        // Only the tag itself is a range: the word between tags triggers.
        assert!(starts("<ultrareview>").is_empty());
        assert_eq!(starts("<b>ultrareview</b>"), [3]);
        assert_eq!(starts("n < 5 ultrareview n > 10"), [6]);
        assert!(starts("src/ultrareview/foo.ts").is_empty());
        assert!(starts("ultrareview.tsx").is_empty());
        assert!(starts("--ultrareview-mode").is_empty());
        assert!(starts("what is ultrareview?").is_empty());
        assert!(starts("/rename ultrareview foo").is_empty());
        assert!(starts("ultrareviews").is_empty());
    }

    /// Indices are UTF-16 code units, as JS string indices.
    #[test]
    fn keyword_positions_are_utf16_indices() {
        let trigger = find_ultrareview_trigger_positions("😀 ultrareview")
            .into_iter()
            .next()
            .expect("a trigger");
        assert_eq!((trigger.start, trigger.end), (3, 14));
    }

    /// JS without the `u` flag: `é` is no word character, so it borders the
    /// keyword, and the context check (`:86-91`) looks only for path and
    /// flag characters.
    #[test]
    fn keyword_word_boundaries_are_ascii_like_a_js_regex_without_the_u_flag() {
        assert_eq!(starts("éultrareview"), [1]);
        assert_eq!(starts("ultrareviewé"), [0]);
    }

    #[test]
    fn replace_ultraplan_keyword_keeps_the_suffix_case() {
        assert_eq!(
            replace_ultraplan_keyword("please ultraplan this"),
            "please plan this"
        );
        assert_eq!(replace_ultraplan_keyword("ULTRAPLAN it"), "PLAN it");
        assert_eq!(replace_ultraplan_keyword(" ultraplan "), "");
        assert_eq!(replace_ultraplan_keyword("no keyword"), "no keyword");
    }
}
