//! Maps to: npm `@alcalzone/ansi-tokenize` 0.2.2 — `build/tokenize.js`,
//! `reduce.js`, `undo.js` and `ansiCodes.js`, as far as `utils/sliceAnsi.ts`
//! uses them.
//!
//! Only SGR sequences (`ESC [ … m`) and OSC 8 links ended by BEL are escapes
//! here; any other sequence comes out as its characters.

/// `ansiCodes.js` `ESCAPES`.
const ESCAPES: [char; 2] = ['\u{1b}', '\u{9b}'];
/// `ansiCodes.js` `linkStartCodePrefix`.
const LINK_START_CODE_PREFIX: &str = "\x1b]8;;";
/// `ansiCodes.js` `linkEndCode`.
const LINK_END_CODE: &str = "\x1b]8;;\x07";
/// `ansiStyles.reset.open`.
const RESET: &str = "\x1b[0m";
/// `ansiCodes.js` `endCodesSet`: the close codes of npm `ansi-styles` 6.2.1.
const END_CODES: [&str; 10] = [
    RESET, "\x1b[22m", "\x1b[23m", "\x1b[24m", "\x1b[55m", "\x1b[27m", "\x1b[28m", "\x1b[29m",
    "\x1b[39m", "\x1b[49m",
];

/// An `ansi` token: the sequence and the one that ends it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnsiCode {
    pub code: String,
    pub end_code: String,
}

impl AnsiCode {
    fn new(code: String) -> Self {
        let end_code = get_end_code(&code);
        Self { code, end_code }
    }
}

/// `tokenize.js`'s tokens. A `char` token's `fullWidth` is left out: it says
/// 2 where Node's `stringWidth` of the character does. Bun's says 0 for a few
/// combining marks it calls full-width (U+3099, U+309A, U+302A–302D,
/// U+16FE4), and a slice of decomposed kana loses its end there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    Ansi(AnsiCode),
    Char(char),
}

/// What follows a code's two-character introducer (`code.slice(2)`).
fn after_introducer(code: &str) -> &str {
    let mut chars = code.chars();
    chars.next();
    chars.next();
    chars.as_str()
}

/// npm `ansi-styles` 6.2.1 `codes`: a style's open code to its close code.
fn close_code(open: u32) -> Option<u32> {
    Some(match open {
        0 => 0,
        1 | 2 => 22,
        3 => 23,
        4 => 24,
        53 => 55,
        7 => 27,
        8 => 28,
        9 => 29,
        30..=37 | 90..=97 => 39,
        40..=47 | 100..=107 => 49,
        _ => return None,
    })
}

/// Maps to: `ansiCodes.js` `getEndCode`. Its map from open to close codes is
/// the number lookup it falls back to.
fn get_end_code(code: &str) -> String {
    if END_CODES.contains(&code) {
        return code.to_string();
    }
    if code.starts_with(LINK_START_CODE_PREFIX) {
        return LINK_END_CODE.to_string();
    }
    let parameters = after_introducer(code);
    // 8-bit/24-bit colors
    if parameters.starts_with("38") {
        return "\x1b[39m".to_string();
    }
    if parameters.starts_with("48") {
        return "\x1b[49m".to_string();
    }
    let digits = parameters
        .find(|ch: char| !ch.is_ascii_digit())
        .map_or(parameters, |end| &parameters[..end]);
    match digits.parse().ok().and_then(close_code) {
        Some(close) if close != 0 => format!("\x1b[{close}m"),
        _ => RESET.to_string(),
    }
}

/// Maps to: `tokenize.js` `parseLinkCode`: the link code `text` starts with,
/// with or without the URL, up to its BEL.
fn parse_link_code(text: &str) -> Option<&str> {
    let mut chars = text.chars();
    chars.next();
    let start = chars.as_str().strip_prefix(&LINK_START_CODE_PREFIX[1..])?;
    let end = start.find('\x07')?;
    Some(&text[..text.len() - start.len() + end + 1])
}

/// Maps to: `tokenize.js` `parseSGRSequence`: digits and semicolons up to an
/// `m`.
fn parse_sgr_sequence(text: &str) -> Option<&str> {
    let parameters = after_introducer(text);
    let end = parameters.find(|ch: char| !(ch.is_ascii_digit() || ch == ';'))?;
    parameters[end..]
        .starts_with('m')
        .then(|| &text[..text.len() - parameters.len() + end + 1])
}

/// Maps to: `tokenize.js` `splitCompoundSGRSequences`: `ESC [1;3;31m` as its
/// codes, an 8-bit or 24-bit color kept whole.
fn split_compound_sgr_sequences(code: &str) -> Vec<String> {
    if !code.contains(';') {
        return vec![code.to_string()];
    }
    let parameters = after_introducer(code);
    let parts = parameters[..parameters.len() - 1]
        .split(';')
        .collect::<Vec<_>>();
    let mut codes = Vec::new();
    let mut index = 0;
    while index < parts.len() {
        let length = match (parts[index], parts.get(index + 1)) {
            ("38" | "48", Some(&"5")) if index + 2 < parts.len() => 3,
            ("38" | "48", Some(&"2")) if index + 4 < parts.len() => 5,
            _ => 1,
        };
        codes.push(format!("\x1b[{}m", parts[index..index + length].join(";")));
        index += length;
    }
    codes
}

/// Maps to: `tokenize.js` `tokenize`, without `endChar` (sliceAnsi passes
/// none).
pub fn tokenize(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if ESCAPES.contains(&character) {
            // Peek the next code point to determine the type of ANSI sequence
            let code = match rest.chars().nth(1) {
                Some(']') => parse_link_code(rest).map(|code| (code, vec![code.to_string()])),
                Some('[') => {
                    parse_sgr_sequence(rest).map(|code| (code, split_compound_sgr_sequences(code)))
                }
                _ => None,
            };
            if let Some((code, codes)) = code {
                tokens.extend(codes.into_iter().map(AnsiCode::new).map(Token::Ansi));
                rest = &rest[code.len()..];
                continue;
            }
        }
        tokens.push(Token::Char(character));
        rest = &rest[character.len_utf8()..];
    }
    tokens
}

/// Maps to: `reduce.js` `reduceAnsiCodes`: the fewest codes that render the
/// same style.
pub fn reduce_ansi_codes(codes: &[AnsiCode]) -> Vec<AnsiCode> {
    let mut reduced: Vec<AnsiCode> = Vec::new();
    for code in codes {
        if code.code == RESET {
            // Reset code, disable all codes
            reduced.clear();
        } else if END_CODES.contains(&code.code.as_str()) {
            // This is an end code, disable all matching start codes
            reduced.retain(|start| start.end_code != code.code);
        } else if matches!(code.code.as_str(), "\x1b[1m" | "\x1b[2m") {
            // Intensity codes (1m, 2m) can coexist (both end with 22m)
            if !reduced.contains(code) {
                reduced.push(code.clone());
            }
        } else {
            // A start code overrides the ones with the same end code
            reduced.retain(|start| start.end_code != code.end_code);
            reduced.push(code.clone());
        }
    }
    reduced
}

/// Maps to: `undo.js` `undoAnsiCodes`: the codes that undo `codes`.
pub fn undo_ansi_codes(codes: &[AnsiCode]) -> Vec<AnsiCode> {
    reduce_ansi_codes(codes)
        .into_iter()
        .rev()
        .map(|code| AnsiCode {
            code: code.end_code.clone(),
            end_code: code.end_code,
        })
        .collect()
}

/// Maps to: `ansiCodes.js` `ansiCodesToString`.
pub fn ansi_codes_to_string(codes: &[AnsiCode]) -> String {
    codes.iter().map(|code| code.code.as_str()).collect()
}
