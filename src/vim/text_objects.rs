//! Maps to: CC `vim/textObjects.ts`. Offsets are bytes here; CC's are the
//! same positions in UTF-16 units.

use crate::utils::cursor::{is_vim_punctuation, is_vim_whitespace, is_vim_word_char};
use crate::utils::intl::get_grapheme_segmenter;
use std::ops::Range;

/// Maps to: CC `PAIRS` (`:19-33`).
fn delimiters(object_type: &str) -> Option<(char, char)> {
    Some(match object_type {
        "(" | ")" | "b" => ('(', ')'),
        "[" | "]" => ('[', ']'),
        "{" | "}" | "B" => ('{', '}'),
        "<" | ">" => ('<', '>'),
        "\"" => ('"', '"'),
        "'" => ('\'', '\''),
        "`" => ('`', '`'),
        _ => return None,
    })
}

/// Maps to: CC `findTextObject` (`:38-58`).
pub fn find_text_object(
    text: &str,
    offset: usize,
    object_type: &str,
    is_inner: bool,
) -> Option<Range<usize>> {
    match object_type {
        "w" => return find_word_object(text, offset, is_inner, is_vim_word_char),
        "W" => {
            return find_word_object(text, offset, is_inner, |grapheme| {
                !is_vim_whitespace(grapheme)
            });
        }
        _ => {}
    }
    let (open, close) = delimiters(object_type)?;
    if open == close {
        find_quote_object(text, offset, open, is_inner)
    } else {
        find_bracket_object(text, offset, open, close, is_inner)
    }
}

/// Maps to: CC `findWordObject` (`:60-116`). An empty text has no word; CC
/// throws there.
fn find_word_object(
    text: &str,
    offset: usize,
    is_inner: bool,
    is_word_char: fn(&str) -> bool,
) -> Option<Range<usize>> {
    let graphemes = get_grapheme_segmenter().segment(text);
    // The grapheme the offset falls in; past the end, the last one.
    let grapheme_idx = graphemes
        .iter()
        .rposition(|grapheme| grapheme.index <= offset)?;

    let is = |idx: usize, kind: fn(&str) -> bool| {
        graphemes
            .get(idx)
            .is_some_and(|grapheme| kind(grapheme.segment))
    };
    let run_start = |mut idx: usize, kind: fn(&str) -> bool| {
        while idx > 0 && is(idx - 1, kind) {
            idx -= 1;
        }
        idx
    };
    let run_end = |mut idx: usize, kind: fn(&str) -> bool| {
        while is(idx, kind) {
            idx += 1;
        }
        idx
    };
    let range = |start: usize, end: usize| {
        let offset_at = |idx: usize| {
            graphemes
                .get(idx)
                .map_or(text.len(), |grapheme| grapheme.index)
        };
        offset_at(start)..offset_at(end)
    };

    let kind = if is(grapheme_idx, is_word_char) {
        is_word_char
    } else if is(grapheme_idx, is_vim_whitespace) {
        return Some(range(
            run_start(grapheme_idx, is_vim_whitespace),
            run_end(grapheme_idx, is_vim_whitespace),
        ));
    } else {
        is_vim_punctuation
    };
    let mut start_idx = run_start(grapheme_idx, kind);
    let mut end_idx = run_end(grapheme_idx, kind);

    if !is_inner {
        // Include surrounding whitespace
        if is(end_idx, is_vim_whitespace) {
            end_idx = run_end(end_idx, is_vim_whitespace);
        } else {
            start_idx = run_start(start_idx, is_vim_whitespace);
        }
    }
    Some(range(start_idx, end_idx))
}

/// Maps to: CC `findQuoteObject` (`:118-147`): the quotes of the line, paired
/// from its start.
fn find_quote_object(
    text: &str,
    offset: usize,
    quote: char,
    is_inner: bool,
) -> Option<Range<usize>> {
    let line_start = text[..offset].rfind('\n').map_or(0, |newline| newline + 1);
    let line_end = text[offset..]
        .find('\n')
        .map_or(text.len(), |newline| offset + newline);
    let positions = text[line_start..line_end]
        .match_indices(quote)
        .map(|(position, _)| line_start + position)
        .collect::<Vec<_>>();
    // Pair quotes correctly: 0-1, 2-3, 4-5, etc.
    positions
        .chunks_exact(2)
        .find(|pair| (pair[0]..=pair[1]).contains(&offset))
        .map(|pair| {
            if is_inner {
                pair[0] + 1..pair[1]
            } else {
                pair[0]..pair[1] + 1
            }
        })
}

/// Maps to: CC `findBracketObject` (`:149-186`).
fn find_bracket_object(
    text: &str,
    offset: usize,
    open: char,
    close: char,
    is_inner: bool,
) -> Option<Range<usize>> {
    let mut depth = 0usize;
    let under_cursor = text[offset..].chars().next().map_or(0, char::len_utf8);
    let start = text[..offset + under_cursor]
        .char_indices()
        .rev()
        .find(|&(position, ch)| {
            if ch == close && position != offset {
                depth += 1;
            } else if ch == open {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })?
        .0;

    depth = 0;
    let end = text[start + 1..]
        .char_indices()
        .find(|&(_, ch)| {
            if ch == open {
                depth += 1;
            } else if ch == close {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            false
        })
        .map(|(position, _)| start + 1 + position)?;

    Some(if is_inner {
        start + 1..end
    } else {
        start..end + 1
    })
}
