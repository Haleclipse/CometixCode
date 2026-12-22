//! Maps to: CC `utils/sliceAnsi.ts`.

use super::ansi_tokenize::{
    AnsiCode, Token, ansi_codes_to_string, reduce_ansi_codes, tokenize, undo_ansi_codes,
};
use super::truncate::char_width;

/// Maps to: `filterStartCodes` (`:16-18`) over `reduceAnsiCodes`: the start
/// codes still active after `codes`. A code that is its own end code (a
/// hyperlink's close) is no start code (`isEndCode`, `:11-13`).
pub(crate) fn active_start_codes(codes: &[AnsiCode]) -> Vec<AnsiCode> {
    let mut active = reduce_ansi_codes(codes);
    active.retain(|code| code.code != code.end_code);
    active
}

/// Maps to: `sliceAnsi` (`:26-91`): the columns `start..end` of `text`, with
/// the styles active in them opened before and undone after. It goes code
/// point by code point, so a wide character that begins before `end` stays
/// whole, and zero-width marks stay with the character before them.
pub fn slice_ansi(text: &str, start: usize, end: Option<usize>) -> String {
    let mut active_codes: Vec<AnsiCode> = Vec::new();
    let mut position = 0usize;
    let mut result = String::new();
    let mut include = false;

    for token in tokenize(text) {
        let width = match &token {
            Token::Ansi(_) => 0,
            Token::Char(character) => char_width(*character),
        };

        // Break AFTER trailing zero-width marks, but never take an escape
        // past `end`: it opens a style run that would leak into the undo
        // sequence. `!include` keeps an empty slice empty.
        if end.is_some_and(|end| position >= end)
            && (matches!(token, Token::Ansi(_)) || width > 0 || !include)
        {
            break;
        }

        match token {
            Token::Ansi(code) => {
                if include {
                    // Emit all ANSI codes during the slice
                    result.push_str(&code.code);
                }
                active_codes.push(code);
            }
            Token::Char(character) => {
                if !include && position >= start {
                    // Leading zero-width marks at the start boundary belong
                    // to the character before, in the left half.
                    if start > 0 && width == 0 {
                        continue;
                    }
                    include = true;
                    // Reduce and filter to only active start codes
                    active_codes = active_start_codes(&active_codes);
                    result = ansi_codes_to_string(&active_codes);
                }
                if include {
                    result.push(character);
                }
                position += width;
            }
        }
    }

    // Only undo start codes that are still active
    result.push_str(&ansi_codes_to_string(&undo_ansi_codes(
        &active_start_codes(&active_codes),
    )));
    result
}
