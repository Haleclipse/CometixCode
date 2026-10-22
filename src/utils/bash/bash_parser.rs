//! Bash parser: CC's pure-TypeScript `bashParser.ts`, ported, plus the
//! tree-sitter loader the callers still use until T10a-6b-2.
//!
//! Maps to: CC `utils/bash/bashParser.ts:1-4436`, from [`TsNode`] down. CC
//! 2.1.88 loads no native module: `parser.ts` takes this file's
//! `getParserModule()`, a recursive-descent parser that builds trees shaped
//! like tree-sitter-bash's, with UTF-8 byte offsets.
//!
//! The tree-sitter section right below is not CC's. `ast.rs`,
//! `parsed_command.rs`, `tree_sitter_analysis.rs` and `parser.rs` still call
//! it; it goes in T10a-6b-2 with the `tree-sitter` and `tree-sitter-bash`
//! crates, when they move to [`get_parser_module`].

use std::cell::Cell;
use std::collections::VecDeque;
use std::time::Instant;

use tree_sitter::{Node, Parser, Tree};

// ───────────── tree-sitter loader (removed in T10a-6b-2) ─────────────

/// The tree-sitter loader's deadline; the port uses `PARSE_TIMEOUT_MS`.
/// Removed in T10a-6b-2.
pub const PARSE_TIMEOUT_MICROS: u64 = 50_000;

/// Maps to: CC `bashParser.ts:31-32` `MAX_NODES`. The port counts it the way
/// CC does, once per `mk` call ([`check_budget`]); the tree-sitter loader
/// counts the final tree's nodes ([`exceeds_node_budget`]).
pub const MAX_NODES: usize = 50_000;

/// The tree-sitter loader's keyword list, which `ast.rs` still reads. It is
/// not CC's: CC's `SHELL_KEYWORDS` (`bashParser.ts:87-103`) has 15 words,
/// without `time` and `coproc`; the port keeps that value next to its one use
/// in [`parse_simple_command`], and T10a-6b-1 moves it here when `ast.rs` is
/// ported.
pub const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "function", "select", "in", "time", "coproc",
];

/// Removed in T10a-6b-2.
fn parser() -> Result<Parser, String> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .map_err(|error| format!("failed to initialize Bash parser: {error}"))?;
    // Production builds keep CC's deadline. Unit-test builds set none, as
    // CC's tests parse with `parse(src, Infinity)`: a wall-clock bound would
    // make a test's result depend on how loaded the machine is.
    if !cfg!(test) {
        #[allow(deprecated)]
        parser.set_timeout_micros(PARSE_TIMEOUT_MICROS);
    }
    Ok(parser)
}

/// Removed in T10a-6b-2.
fn exceeds_node_budget(root: Node<'_>) -> bool {
    let mut stack = vec![root];
    let mut count = 0usize;
    while let Some(node) = stack.pop() {
        count += 1;
        if count > MAX_NODES {
            return true;
        }
        let mut cursor = node.walk();
        stack.extend(node.children(&mut cursor));
    }
    false
}

/// Parses with tree-sitter-bash. Removed in T10a-6b-2, when the callers move
/// to [`get_parser_module`].
pub fn parse(command: &str) -> Result<Option<Tree>, String> {
    let mut parser = parser()?;
    let Some(tree) = parser.parse(command, None) else {
        return Ok(None);
    };
    if exceeds_node_budget(tree.root_node()) {
        return Ok(None);
    }
    Ok(Some(tree))
}

// ───────────────────── CC bashParser.ts, ported ─────────────────────
//
// Function for function as CC, in CC's order, under CC's names in
// snake_case. Three forms differ from TypeScript throughout:
//
// - JS strings are indexed by UTF-16 code unit. The lexer keeps the source's
//   code units (`Lexer::units`) and indexes them as CC does; `peek` and
//   `L.src[k]` become [`peek`] and [`char_at`], which give a code unit as the
//   parser compares it (every comparison in CC is with an ASCII character).
//   Byte offsets are kept alongside, as in CC.
// - CC's `throw` (node budget, deadline) and the JS `RangeError` of a too-deep
//   recursion all end in `parseSource`'s catch, which returns `null`. Here
//   they are `Err(ParseAbort)`, passed up with `?`.
// - `[a, ...b, c]` array literals are `nodes![a, ..b, c]`.
//
// The 15 regex literals are ASCII-only and tested on bytes. Without the `u`
// flag `\d` is `[0-9]` and `\w` is `[A-Za-z0-9_]`; a UTF-8 byte at or above
// 0x80 never matches an ASCII class, and an ASCII byte is always a whole
// character, so a test on the UTF-8 bytes of a string agrees with the test on
// its UTF-16 code units (anchors, adjacency and length checks included where
// the match needs ASCII characters to succeed).

/// `[a, ...b, c]`: `..` spreads a `Vec` into the list.
macro_rules! nodes {
    (@push $v:ident;) => {};
    (@push $v:ident; .. $e:expr $(, $($rest:tt)*)?) => {
        $v.extend($e);
        nodes!(@push $v; $($($rest)*)?);
    };
    (@push $v:ident; $e:expr $(, $($rest:tt)*)?) => {
        $v.push($e);
        nodes!(@push $v; $($($rest)*)?);
    };
    ($($t:tt)*) => {{
        let mut v = Vec::new();
        nodes!(@push v; $($t)*);
        v
    }};
}

/// Maps to: CC `bashParser.ts:12-18` `TsNode`.
///
/// `start_index`/`end_index` are UTF-8 byte offsets, as in CC; like CC's they
/// can run past the end of the source, by three bytes for each time the lexer
/// advances at the end (see [`advance`]). `text` borrows the source: CC's `mk`
/// sets it to `sliceBytes(start, end)` of the source, and its one later write
/// (the heredoc redirect, `:1378-1382`) slices the source again, so a borrowed
/// slice holds every value CC's `text` takes without an allocation per node.
/// `children` is a plain `Vec`: CC adds children to a node after building it
/// (`:1376`) and replaces nodes in place (`:3433`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TsNode<'a> {
    pub r#type: &'a str,
    pub text: &'a str,
    pub start_index: usize,
    pub end_index: usize,
    pub children: Vec<TsNode<'a>>,
}

/// Maps to: CC `bashParser.ts:20-22` `ParserModule`. `timeoutMs` is
/// `Option<f64>` milliseconds: `None` is CC's omitted argument and
/// `Some(f64::INFINITY)` its `parse(src, Infinity)`. CC's `null` is `Err`,
/// which also says why the parse stopped ([`ParseAbort`]); CC's callers turn
/// every `null` into `PARSE_ABORTED` (`parser.ts:114-133`).
pub struct ParserModule {
    pub parse: for<'a> fn(&'a str, Option<f64>) -> Result<TsNode<'a>, ParseAbort>,
}

/// Maps to: CC `bashParser.ts:24-29` `PARSE_TIMEOUT_MS`.
const PARSE_TIMEOUT_MS: f64 = 50.0;

/// Maps to: CC `bashParser.ts:34` `MODULE`.
static MODULE: ParserModule = ParserModule {
    parse: parse_source,
};

/// Maps to: CC `bashParser.ts:36-41` `ensureParserInitialized`, which
/// returns the already-resolved `READY`: the parser needs no initialization.
pub async fn ensure_parser_initialized() {}

/// Maps to: CC `bashParser.ts:43-46` `getParserModule`.
pub fn get_parser_module() -> Option<&'static ParserModule> {
    Some(&MODULE)
}

/// Maps to: CC `bashParser.ts:50-66` `TokenType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenType {
    Word,
    Number,
    Op,
    Newline,
    Comment,
    Dquote,
    Squote,
    AnsiC,
    Dollar,
    DollarParen,
    DollarBrace,
    DollarDparen,
    Backtick,
    LtParen,
    GtParen,
    Eof,
}

/// Maps to: CC `bashParser.ts:68-75` `Token`. `value` is CC's except for a
/// lone character outside ASCII (`:588-590`): CC takes one code unit, half of
/// a surrogate pair for a character above U+FFFF, and here it is the whole
/// character. The parser only compares `value` with ASCII words or uses it as
/// the type of an ASCII operator, so the two read alike.
#[derive(Debug, Clone, Copy)]
struct Token<'a> {
    r#type: TokenType,
    value: &'a str,
    /// UTF-8 byte offset of first char
    start: usize,
    /// UTF-8 byte offset one past last char
    end: usize,
}

/// `nextToken`'s and `parseWord`'s `ctx: 'cmd' | 'arg'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Cmd,
    Arg,
}

/// Maps to: CC `bashParser.ts:77` `SPECIAL_VARS`.
const SPECIAL_VARS: [u8; 8] = [b'?', b'$', b'@', b'*', b'#', b'-', b'!', b'_'];

/// Maps to: CC `bashParser.ts:79-85` `DECL_KEYWORDS`.
const DECL_KEYWORDS: [&str; 5] = ["export", "declare", "typeset", "readonly", "local"];

/// What `peek` and `L.src[k]` give past the end: JS `''` or `undefined`,
/// unequal to every character the parser compares with.
const NONE: u8 = 0xff;

/// A UTF-16 code unit above ASCII, as [`peek`] and [`char_at`] give it: CC
/// compares every unit with an ASCII character, so all of them read alike.
const NON_ASCII: u8 = 0x80;

/// Maps to: CC `bashParser.ts:105-121` `Lexer`.
struct Lexer<'a> {
    src: &'a str,
    /// The source's UTF-16 code units, which CC's `L.src[i]` and
    /// `charCodeAt(i)` index.
    units: Vec<u16>,
    len: usize,
    /// JS string index
    i: usize,
    /// UTF-8 byte offset
    b: usize,
    /// Pending heredoc delimiters awaiting body scan at next newline (CC's
    /// array, which `shift()`s from the front)
    heredocs: VecDeque<HeredocPending>,
    /// Precomputed byte offset for each char index (lazy for non-ASCII)
    byte_table: Option<Vec<u32>>,
}

/// Maps to: CC `bashParser.ts:123-132` `HeredocPending`. `delim` holds UTF-16
/// code units, which `scan_heredoc_bodies` compares with the source's.
struct HeredocPending {
    delim: Vec<u16>,
    strip_tabs: bool,
    quoted: bool,
    /// Filled after body scan
    body_start: usize,
    body_end: usize,
    end_start: usize,
    end_end: usize,
}

/// Maps to: CC `bashParser.ts:134-143` `makeLexer`.
fn make_lexer(src: &str) -> Lexer<'_> {
    let units: Vec<u16> = src.encode_utf16().collect();
    Lexer {
        src,
        len: units.len(),
        units,
        i: 0,
        b: 0,
        heredocs: VecDeque::new(),
        byte_table: None,
    }
}

/// Maps to: CC `bashParser.ts:145-160` `advance`.
///
/// At the end, `charCodeAt` gives NaN, which fails every comparison and takes
/// the last branch: CC adds three bytes for a unit that is not there, and the
/// offsets of the nodes built after it run past the end. That is kept.
fn advance(l: &mut Lexer) {
    let c = l.units.get(l.i).copied();
    l.i += 1;
    match c {
        Some(c) if c < 0x80 => l.b += 1,
        Some(c) if c < 0x800 => l.b += 2,
        Some(c) if (0xd800..=0xdbff).contains(&c) => {
            // High surrogate — next char completes the pair, total 4 UTF-8 bytes
            l.b += 4;
            l.i += 1;
        }
        _ => l.b += 3,
    }
}

/// Maps to: CC `bashParser.ts:162-164` `peek`; CC's `off = 0` default is
/// written out.
fn peek(l: &Lexer, off: usize) -> u8 {
    char_at(l, l.i + off)
}

/// CC's `L.src[k]`, as the parser compares it: an ASCII unit as itself,
/// any other unit as [`NON_ASCII`], past the end [`NONE`].
fn char_at(l: &Lexer, k: usize) -> u8 {
    match l.units.get(k) {
        Some(&u) if u < 0x80 => u as u8,
        Some(_) => NON_ASCII,
        None => NONE,
    }
}

/// Maps to: CC `bashParser.ts:166-194` `byteAt`.
fn byte_at(l: &mut Lexer, char_idx: usize) -> usize {
    // Fast path: ASCII-only prefix means char idx == byte idx
    if let Some(t) = &l.byte_table {
        return t[char_idx] as usize;
    }
    // Build table on first non-trivial lookup
    let mut t = vec![0u32; l.len + 1];
    let mut b = 0u32;
    let mut i = 0;
    while i < l.len {
        t[i] = b;
        let c = l.units[i];
        if c < 0x80 {
            b += 1;
            i += 1;
        } else if c < 0x800 {
            b += 2;
            i += 1;
        } else if (0xd800..=0xdbff).contains(&c) {
            t[i + 1] = b + 2;
            b += 4;
            i += 2;
        } else {
            b += 3;
            i += 1;
        }
    }
    t[l.len] = b;
    let byte = t[char_idx] as usize;
    l.byte_table = Some(t);
    byte
}

/// Maps to: CC `bashParser.ts:196-220` `isWordChar`.
fn is_word_char(c: u8) -> bool {
    // Bash word chars: alphanumeric + various punctuation that doesn't start operators
    c.is_ascii_lowercase()
        || c.is_ascii_uppercase()
        || c.is_ascii_digit()
        || matches!(
            c,
            b'_' | b'/'
                | b'.'
                | b'-'
                | b'+'
                | b':'
                | b'@'
                | b'%'
                | b','
                | b'~'
                | b'^'
                | b'?'
                | b'*'
                | b'!'
                | b'='
                | b'['
                | b']'
        )
}

/// Maps to: CC `bashParser.ts:222-224` `isWordStart`.
fn is_word_start(c: u8) -> bool {
    is_word_char(c) || c == b'\\'
}

/// Maps to: CC `bashParser.ts:226-228` `isIdentStart`.
fn is_ident_start(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_uppercase() || c == b'_'
}

/// Maps to: CC `bashParser.ts:230-232` `isIdentChar`.
fn is_ident_char(c: u8) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

/// Maps to: CC `bashParser.ts:234-236` `isDigit`.
fn is_digit(c: u8) -> bool {
    c.is_ascii_digit()
}

/// Maps to: CC `bashParser.ts:238-240` `isHexDigit`.
fn is_hex_digit(c: u8) -> bool {
    is_digit(c) || (b'a'..=b'f').contains(&c) || (b'A'..=b'F').contains(&c)
}

/// Maps to: CC `bashParser.ts:242-245` `isBaseDigit`.
fn is_base_digit(c: u8) -> bool {
    // Bash BASE#DIGITS: digits, letters, @ and _ (up to base 64)
    is_ident_char(c) || c == b'@'
}

/// Maps to: CC `bashParser.ts:247-270` `isHeredocDelimChar`.
///
/// Unquoted heredoc delimiter chars. Bash accepts most non-metacharacters —
/// not just identifiers. Stop at whitespace, redirects, pipe/list operators,
/// and structural tokens. Allows !, -, ., +, etc. (e.g. <<!HEREDOC!).
fn is_heredoc_delim_char(c: u8) -> bool {
    c != NONE
        && c != b' '
        && c != b'\t'
        && c != b'\n'
        && c != b'<'
        && c != b'>'
        && c != b'|'
        && c != b'&'
        && c != b';'
        && c != b'('
        && c != b')'
        && c != b'\''
        && c != b'"'
        && c != b'`'
        && c != b'\\'
}

/// Maps to: CC `bashParser.ts:272-296` `skipBlanks`.
fn skip_blanks(l: &mut Lexer) {
    while l.i < l.len {
        let c = char_at(l, l.i);
        if c == b' ' || c == b'\t' || c == b'\r' {
            // \r is whitespace per tree-sitter-bash extras /\s/ — handles CRLF inputs
            advance(l);
        } else if c == b'\\' {
            let nx = char_at(l, l.i + 1);
            if nx == b'\n' || (nx == b'\r' && char_at(l, l.i + 2) == b'\n') {
                // Line continuation — tree-sitter extras: /\\\r?\n/
                advance(l);
                advance(l);
                if nx == b'\r' {
                    advance(l);
                }
            } else if nx == b' ' || nx == b'\t' {
                // \<space> or \<tab> — tree-sitter's _whitespace is /\\?[ \t\v]+/
                advance(l);
                advance(l);
            } else {
                break;
            }
        } else {
            break;
        }
    }
}

/// CC's `L.src.slice(si, L.i)` in `nextToken`, for the token that starts at
/// byte `start` and ends at the lexer's byte offset: the lexer stops only on
/// code-point boundaries, so the units and the bytes cover the same text.
fn lexed<'a>(l: &Lexer<'a>, start: usize) -> &'a str {
    utf8_slice(l.src, start, l.b)
}

/// Maps to: CC `bashParser.ts:298-591` `nextToken`.
///
/// Scan next token. Context-sensitive: `cmd` mode treats [ as operator (test
/// command start), `arg` mode treats [ as word char (glob/subscript).
fn next_token<'a>(l: &mut Lexer<'a>, ctx: Ctx) -> Token<'a> {
    use TokenType::*;
    // CC's `{ type, value, start, end }` literals.
    let tok = |r#type: TokenType, value: &'a str, start: usize, end: usize| Token {
        r#type,
        value,
        start,
        end,
    };
    skip_blanks(l);
    let start = l.b;
    if l.i >= l.len {
        return tok(Eof, "", start, start);
    }

    let c = char_at(l, l.i);
    let c1 = peek(l, 1);
    let c2 = peek(l, 2);

    if c == b'\n' {
        advance(l);
        return tok(Newline, "\n", start, l.b);
    }

    if c == b'#' {
        while l.i < l.len && char_at(l, l.i) != b'\n' {
            advance(l);
        }
        return tok(Comment, lexed(l, start), start, l.b);
    }

    // Multi-char operators (longest match first)
    if c == b'&' && c1 == b'&' {
        advance(l);
        advance(l);
        return tok(Op, "&&", start, l.b);
    }
    if c == b'|' && c1 == b'|' {
        advance(l);
        advance(l);
        return tok(Op, "||", start, l.b);
    }
    if c == b'|' && c1 == b'&' {
        advance(l);
        advance(l);
        return tok(Op, "|&", start, l.b);
    }
    if c == b';' && c1 == b';' && c2 == b'&' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, ";;&", start, l.b);
    }
    if c == b';' && c1 == b';' {
        advance(l);
        advance(l);
        return tok(Op, ";;", start, l.b);
    }
    if c == b';' && c1 == b'&' {
        advance(l);
        advance(l);
        return tok(Op, ";&", start, l.b);
    }
    if c == b'>' && c1 == b'>' {
        advance(l);
        advance(l);
        return tok(Op, ">>", start, l.b);
    }
    if c == b'>' && c1 == b'&' && c2 == b'-' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, ">&-", start, l.b);
    }
    if c == b'>' && c1 == b'&' {
        advance(l);
        advance(l);
        return tok(Op, ">&", start, l.b);
    }
    if c == b'>' && c1 == b'|' {
        advance(l);
        advance(l);
        return tok(Op, ">|", start, l.b);
    }
    if c == b'&' && c1 == b'>' && c2 == b'>' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, "&>>", start, l.b);
    }
    if c == b'&' && c1 == b'>' {
        advance(l);
        advance(l);
        return tok(Op, "&>", start, l.b);
    }
    if c == b'<' && c1 == b'<' && c2 == b'<' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, "<<<", start, l.b);
    }
    if c == b'<' && c1 == b'<' && c2 == b'-' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, "<<-", start, l.b);
    }
    if c == b'<' && c1 == b'<' {
        advance(l);
        advance(l);
        return tok(Op, "<<", start, l.b);
    }
    if c == b'<' && c1 == b'&' && c2 == b'-' {
        advance(l);
        advance(l);
        advance(l);
        return tok(Op, "<&-", start, l.b);
    }
    if c == b'<' && c1 == b'&' {
        advance(l);
        advance(l);
        return tok(Op, "<&", start, l.b);
    }
    if c == b'<' && c1 == b'(' {
        advance(l);
        advance(l);
        return tok(LtParen, "<(", start, l.b);
    }
    if c == b'>' && c1 == b'(' {
        advance(l);
        advance(l);
        return tok(GtParen, ">(", start, l.b);
    }
    if c == b'(' && c1 == b'(' {
        advance(l);
        advance(l);
        return tok(Op, "((", start, l.b);
    }
    if c == b')' && c1 == b')' {
        advance(l);
        advance(l);
        return tok(Op, "))", start, l.b);
    }

    if c == b'|' || c == b'&' || c == b';' || c == b'>' || c == b'<' {
        advance(l);
        return tok(Op, ascii(c), start, l.b);
    }
    if c == b'(' || c == b')' {
        advance(l);
        return tok(Op, ascii(c), start, l.b);
    }

    // In cmd position, [ [[ { start test/group; in arg position they're word chars
    if ctx == Ctx::Cmd {
        if c == b'[' && c1 == b'[' {
            advance(l);
            advance(l);
            return tok(Op, "[[", start, l.b);
        }
        if c == b'[' {
            advance(l);
            return tok(Op, "[", start, l.b);
        }
        if c == b'{' && (c1 == b' ' || c1 == b'\t' || c1 == b'\n') {
            advance(l);
            return tok(Op, "{", start, l.b);
        }
        if c == b'}' {
            advance(l);
            return tok(Op, "}", start, l.b);
        }
        if c == b'!' && (c1 == b' ' || c1 == b'\t') {
            advance(l);
            return tok(Op, "!", start, l.b);
        }
    }

    if c == b'"' {
        advance(l);
        return tok(Dquote, "\"", start, l.b);
    }
    if c == b'\'' {
        advance(l);
        while l.i < l.len && char_at(l, l.i) != b'\'' {
            advance(l);
        }
        if l.i < l.len {
            advance(l);
        }
        return tok(Squote, lexed(l, start), start, l.b);
    }

    if c == b'$' {
        if c1 == b'(' && c2 == b'(' {
            advance(l);
            advance(l);
            advance(l);
            return tok(DollarDparen, "$((", start, l.b);
        }
        if c1 == b'(' {
            advance(l);
            advance(l);
            return tok(DollarParen, "$(", start, l.b);
        }
        if c1 == b'{' {
            advance(l);
            advance(l);
            return tok(DollarBrace, "${", start, l.b);
        }
        if c1 == b'\'' {
            // ANSI-C string $'...'
            advance(l);
            advance(l);
            while l.i < l.len && char_at(l, l.i) != b'\'' {
                if char_at(l, l.i) == b'\\' && l.i + 1 < l.len {
                    advance(l);
                }
                advance(l);
            }
            if l.i < l.len {
                advance(l);
            }
            return tok(AnsiC, lexed(l, start), start, l.b);
        }
        advance(l);
        return tok(Dollar, "$", start, l.b);
    }

    if c == b'`' {
        advance(l);
        return tok(Backtick, "`", start, l.b);
    }

    // File descriptor before redirect: digit+ immediately followed by > or <
    if is_digit(c) {
        let mut j = l.i;
        while j < l.len && is_digit(char_at(l, j)) {
            j += 1;
        }
        let after = if j < l.len { char_at(l, j) } else { NONE };
        if after == b'>' || after == b'<' {
            while l.i < j {
                advance(l);
            }
            return tok(Word, lexed(l, start), start, l.b);
        }
    }

    // Word / number
    if is_word_start(c) || c == b'{' || c == b'}' {
        let si = l.i;
        while l.i < l.len {
            let ch = char_at(l, l.i);
            if ch == b'\\' {
                if l.i + 1 >= l.len {
                    // Trailing `\` at EOF — tree-sitter excludes it from the word and
                    // emits a sibling ERROR. Stop here so the word ends before `\`.
                    break;
                }
                // Escape next char (including \n for line continuation mid-word)
                if char_at(l, l.i + 1) == b'\n' {
                    advance(l);
                    advance(l);
                    continue;
                }
                advance(l);
                advance(l);
                continue;
            }
            if !is_word_char(ch) && ch != b'{' && ch != b'}' {
                break;
            }
            advance(l);
        }
        if l.i > si {
            let v = lexed(l, start);
            // Number: optional sign then digits only
            if is_signed_number(v) {
                return tok(Number, v, start, l.b);
            }
            return tok(Word, v, start, l.b);
        }
        // Empty word (lone `\` at EOF) — fall through to single-char consumer
    }

    // Unknown char — consume as single-char word
    advance(l);
    tok(Word, lexed(l, start), start, l.b)
}

/// The JS one-character string of an ASCII code unit.
fn ascii(c: u8) -> &'static str {
    static TABLE: [u8; 128] = {
        let mut t = [0u8; 128];
        let mut i = 0;
        while i < 128 {
            t[i] = i as u8;
            i += 1;
        }
        t
    };
    let c = c as usize;
    std::str::from_utf8(&TABLE[c..c + 1]).expect("ASCII is UTF-8")
}

/// JS `s.slice(start, end)` on the UTF-8 bytes of `s`: offsets past the end
/// clamp to it, and an end at or before the start gives `''`. Every offset
/// the parser produces is on a code-point boundary or past the end; one
/// inside a character would round up to the next boundary.
fn utf8_slice(s: &str, start: usize, end: usize) -> &str {
    let (mut a, mut b) = (start.min(s.len()), end.min(s.len()));
    if b <= a {
        return "";
    }
    while !s.is_char_boundary(a) {
        a += 1;
    }
    while !s.is_char_boundary(b) {
        b += 1;
    }
    &s[a..b]
}

/// JS `/^-?\d+$/` (`:580`, `:2211`, `:2325`).
fn is_signed_number(s: &str) -> bool {
    let digits = s.strip_prefix('-').unwrap_or(s);
    is_digits(digits)
}

/// JS `/^\d+$/` (`:1568`, `:2246-2247`, `:3992`).
fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

/// JS `/^\$([a-zA-Z_]\w*)$/` (`:1569`; only whether it matches is used).
fn is_dollar_identifier(s: &str) -> bool {
    let Some(name) = s.strip_prefix('$') else {
        return false;
    };
    let mut bytes = name.bytes();
    bytes.next().is_some_and(is_ident_start) && bytes.all(is_ident_char)
}

/// JS `/^-?(0x)?[0-9]+#$/` (`:2141`).
fn is_base_prefix(s: &str) -> bool {
    let Some(body) = s.strip_suffix('#') else {
        return false;
    };
    let body = body.strip_prefix('-').unwrap_or(body);
    is_digits(body) || body.strip_prefix("0x").is_some_and(is_digits)
}

/// JS `/^[ \t]+$/` (`:2356`, `:3021`).
fn is_blank_run(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c == b' ' || c == b'\t')
}

/// JS `/^[-+?*@!][a-zA-Z]/` (`:3432`, `:3516`).
fn starts_with_extglob_operator(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2
        && matches!(b[0], b'-' | b'+' | b'?' | b'*' | b'@' | b'!')
        && b[1].is_ascii_alphabetic()
}

/// JS `/[*?(]/` (`:3432`).
fn has_glob_or_paren(s: &str) -> bool {
    s.bytes().any(|c| matches!(c, b'*' | b'?' | b'('))
}

/// JS `/[*?+@!]\(/` (`:3495`).
fn has_extglob_paren(s: &str) -> bool {
    s.as_bytes()
        .windows(2)
        .any(|w| matches!(w[0], b'*' | b'?' | b'+' | b'@' | b'!') && w[1] == b'(')
}

/// JS `/[*?]/` (`:3516`, `:3532`).
fn has_glob(s: &str) -> bool {
    s.bytes().any(|c| c == b'*' || c == b'?')
}

// ───────────────────────────── Parser ─────────────────────────────

/// Maps to: CC `bashParser.ts:595-608` `ParseState`.
///
/// CC's `isAscii` serves only `sliceBytes`'s fast path, which [`slice_bytes`]
/// does not need (see there). `deadline` is CC's `performance.now() +
/// timeoutMs` kept as its two terms, so that the comparison in
/// [`check_budget`] reads as CC's does for every `timeoutMs`: an infinite or NaN
/// timeout never passes and a negative one always has. `aborted` is CC's flag
/// with the reason it was set.
struct ParseState<'a> {
    l: Lexer<'a>,
    src: &'a str,
    src_bytes: usize,
    node_count: usize,
    deadline: (Instant, f64),
    aborted: Option<ParseAbort>,
    /// Depth of backtick nesting — inside `...`, ` terminates words
    in_backtick: usize,
    /// When set, parseSimpleCommand stops at this token (for `[` backtrack)
    stop_token: Option<&'static str>,
}

/// Why a parse returned CC's `null`. CC throws `new Error('budget')` and
/// `new Error('timeout')` in `checkBudget` (`:647-657`), and the JS stack
/// throws a `RangeError` on a recursion too deep for it; `parseSource`'s catch
/// turns each into `null` and keeps no reason. The reason is Rust-only, kept
/// because a [`ParseAbort::Depth`] abort is this port's own bound (see
/// [`MAX_PARSE_DEPTH`]) and its callers treat it apart from CC's two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseAbort {
    /// More than [`MAX_NODES`] `mk` calls (CC's `'budget'`).
    Budget,
    /// The wall clock passed the deadline (CC's `'timeout'`).
    Timeout,
    /// More than [`MAX_PARSE_DEPTH`] nested calls, where CC runs until the
    /// JS stack throws `RangeError`.
    Depth,
}

type PResult<T> = Result<T, ParseAbort>;

/// DEVIATION: a bound on the parser's recursion, which CC does not have.
/// CC recurses once per nesting level, bounded only by the JS stack: a
/// `RangeError` there ends in `parseSource`'s catch, which returns `null`, and
/// `parser.ts:114-133` turns that into `PARSE_ABORTED` (too complex, which
/// asks). A Rust stack overflow cannot be caught and aborts the process, so
/// past this depth the parse returns CC's `null`, as [`ParseAbort::Depth`].
///
/// The depth counts the live calls of the parser's recursive entry points,
/// `parse_statements`, `parse_command`, `try_parse_redirect`, `parse_word`,
/// `parse_dollar_like`, `parse_arith_ternary`, `parse_arith_binary`,
/// `parse_arith_unary`, `parse_test_unary` and `parse_test_negatable_primary`;
/// every cycle in the parser's call graph passes through one of them.
///
/// The value is measured on the smallest stack the parser will run on in
/// production, 2 MiB (as for `ast.rs`'s `MAX_WALK_DEPTH`), in a debug build,
/// whose frames are the largest: `parse_command` alone takes about 30 KB
/// there, as every branch keeps its own temporaries. The costliest nesting is
/// a default value in a double-quoted expansion (`echo "${x:-echo "${x:-…`),
/// about 29.8 KB per counted level. Over 94 nesting shapes at their deepest
/// within the 10,000-unit command length and the 3,847 deepest inputs of the
/// oracle corpora, the parse takes at most 927,105 bytes at 32 (44% of 2 MiB)
/// and 1,881,473 at 64. A release build takes at most 139,737 bytes at 32
/// (7%); the same constant holds for both builds, and the release margin is
/// not used to raise it. Of 491 commands written by hand the deepest is
/// `echo $((a[(($n+1))]))` at 17 (`echo $(echo $(echo nested))` is 11). CC
/// under Node runs out of stack only at 2,803 or more, so the bound never
/// builds a tree where Node returns `null`; a command it stops that Node
/// parses asks where CC may not.
const MAX_PARSE_DEPTH: usize = 32;

thread_local! {
    /// Depth of the parse running on this thread; see [`MAX_PARSE_DEPTH`].
    static PARSE_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// One counted level of the parse, released when the counted function
/// returns, aborted or not. A thread-local count keeps the parser's
/// signatures CC's; a parse is synchronous, so a thread runs one at a time.
struct ParseDepth;

impl ParseDepth {
    fn enter() -> PResult<Self> {
        let depth = PARSE_DEPTH.with(|depth| {
            depth.set(depth.get() + 1);
            depth.get()
        });
        let level = Self;
        if depth > MAX_PARSE_DEPTH {
            return Err(ParseAbort::Depth);
        }
        Ok(level)
    }
}

impl Drop for ParseDepth {
    fn drop(&mut self) {
        PARSE_DEPTH.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Maps to: CC `bashParser.ts:610-631` `parseSource` (the module's `parse`).
/// `Err` is CC's `null`, with its reason.
///
/// The wall clock follows CC: a parse still running `timeout_ms` after it
/// started stops at the next 128th node ([`check_budget`]), and CC's
/// `PARSE_TIMEOUT_MS` is the default. Unit-test builds default to no deadline
/// instead, as CC's tests call `parse(src, Infinity)`: a wall-clock bound
/// would make a test's result depend on how loaded the machine is. An explicit
/// `timeout_ms` is honored in every build.
///
/// CC packs the lexer position into one number (`saveLex`, `:754-762`), which
/// round-trips only while the code-unit index and the byte offset both stay
/// below 65,536. CC parses only after `parseCommandRaw`'s `MAX_COMMAND_LENGTH`
/// check (10,000 code units, at most 30,000 bytes), and so does this port's
/// caller; within that length the pair [`save_lex`] keeps and CC's number hold
/// the same position.
fn parse_source(source: &str, timeout_ms: Option<f64>) -> Result<TsNode<'_>, ParseAbort> {
    let l = make_lexer(source);
    let src_bytes = byte_length_utf8(source);
    let timeout_ms = timeout_ms.unwrap_or(if cfg!(test) {
        f64::INFINITY
    } else {
        PARSE_TIMEOUT_MS
    });
    let mut p = ParseState {
        l,
        src: source,
        src_bytes,
        node_count: 0,
        deadline: (Instant::now(), timeout_ms),
        aborted: None,
        in_backtick: 0,
        stop_token: None,
    };
    let program = parse_program(&mut p)?;
    if let Some(reason) = p.aborted {
        return Err(reason);
    }
    Ok(program)
}

/// Maps to: CC `bashParser.ts:633-645` `byteLengthUtf8`: for a string
/// without lone surrogates, which a Rust `str` cannot hold, CC's count is the
/// UTF-8 length.
fn byte_length_utf8(s: &str) -> usize {
    s.len()
}

/// Maps to: CC `bashParser.ts:647-657` `checkBudget`.
fn check_budget(p: &mut ParseState) -> PResult<()> {
    p.node_count += 1;
    if p.node_count > MAX_NODES {
        p.aborted = Some(ParseAbort::Budget);
        return Err(ParseAbort::Budget);
    }
    // `performance.now() > P.deadline`
    let (started, timeout_ms) = p.deadline;
    if (p.node_count & 0x7f) == 0 && started.elapsed().as_secs_f64() * 1000.0 > timeout_ms {
        p.aborted = Some(ParseAbort::Timeout);
        return Err(ParseAbort::Timeout);
    }
    Ok(())
}

/// Maps to: CC `bashParser.ts:659-675` `mk`.
fn mk<'a>(
    p: &mut ParseState<'a>,
    r#type: &'a str,
    start: usize,
    end: usize,
    children: Vec<TsNode<'a>>,
) -> PResult<TsNode<'a>> {
    check_budget(p)?;
    Ok(TsNode {
        r#type,
        text: slice_bytes(p, start, end),
        start_index: start,
        end_index: end,
        children,
    })
}

/// Maps to: CC `bashParser.ts:677-700` `sliceBytes`.
///
/// CC slices the JS string: directly when the source is ASCII, otherwise at
/// the first code unit whose `byteTable` offset is at or past each byte
/// offset. A Rust string is the UTF-8 bytes, so the byte range is the slice;
/// at a code-point boundary the two agree, past the end both clamp, and an end
/// before the start gives `''` in both.
fn slice_bytes<'a>(p: &ParseState<'a>, start_byte: usize, end_byte: usize) -> &'a str {
    utf8_slice(p.src, start_byte, end_byte)
}

/// Maps to: CC `bashParser.ts:702-704` `leaf`.
fn leaf<'a>(p: &mut ParseState<'a>, r#type: &'a str, tok: Token<'a>) -> PResult<TsNode<'a>> {
    mk(p, r#type, tok.start, tok.end, vec![])
}

/// Maps to: CC `bashParser.ts:706-752` `parseProgram`.
fn parse_program<'a>(p: &mut ParseState<'a>) -> PResult<TsNode<'a>> {
    let mut children = Vec::new();
    // Skip leading whitespace & newlines — program start is first content byte
    skip_blanks(&mut p.l);
    loop {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Newline {
            skip_blanks(&mut p.l);
            continue;
        }
        restore_lex(&mut p.l, save);
        break;
    }
    let prog_start = p.l.b;
    while p.l.i < p.l.len {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Eof {
            break;
        }
        if t.r#type == TokenType::Newline {
            continue;
        }
        if t.r#type == TokenType::Comment {
            children.push(leaf(p, "comment", t)?);
            continue;
        }
        restore_lex(&mut p.l, save);
        let stmts = parse_statements(p, None)?;
        let stmts_len = stmts.len();
        children.extend(stmts);
        if stmts_len == 0 {
            // Couldn't parse — emit ERROR and skip one token
            let err_tok = next_token(&mut p.l, Ctx::Cmd);
            if err_tok.r#type == TokenType::Eof {
                break;
            }
            // Stray `;;` at program level (e.g., `var=;;` outside case) — tree-sitter
            // silently elides. Keep leading `;` as ERROR (security: paste artifact).
            if err_tok.r#type == TokenType::Op && err_tok.value == ";;" && !children.is_empty() {
                continue;
            }
            children.push(mk(p, "ERROR", err_tok.start, err_tok.end, vec![])?);
        }
    }
    // tree-sitter includes trailing whitespace in program extent
    let prog_end = if !children.is_empty() {
        p.src_bytes
    } else {
        prog_start
    };
    mk(p, "program", prog_start, prog_end, children)
}

/// Maps to: CC `bashParser.ts:754-755` `LexSave`, which CC packs as
/// `b * 0x10000 + i`; see [`parse_source`] for why a pair holds the same
/// position.
type LexSave = (usize, usize);

/// Maps to: CC `bashParser.ts:756-758` `saveLex`.
fn save_lex(l: &Lexer) -> LexSave {
    (l.i, l.b)
}

/// Maps to: CC `bashParser.ts:759-762` `restoreLex`. Like CC's, it restores
/// the position only: heredocs registered since the save stay pending.
fn restore_lex(l: &mut Lexer, s: LexSave) {
    l.i = s.0;
    l.b = s.1;
}

/// Maps to: CC `bashParser.ts:764-871` `parseStatements`.
///
/// Parse a sequence of statements separated by ; & newline. Returns a flat list
/// where ; and & are sibling leaves (NOT wrapped in 'list' — only && || get
/// that). Stops at terminator or EOF.
fn parse_statements<'a>(
    p: &mut ParseState<'a>,
    terminator: Option<&str>,
) -> PResult<Vec<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    let mut out = Vec::new();
    loop {
        skip_blanks(&mut p.l);
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Eof {
            restore_lex(&mut p.l, save);
            break;
        }
        if t.r#type == TokenType::Newline {
            // Process pending heredocs
            if !p.l.heredocs.is_empty() {
                scan_heredoc_bodies(p);
            }
            continue;
        }
        if t.r#type == TokenType::Comment {
            out.push(leaf(p, "comment", t)?);
            continue;
        }
        if terminator.is_some_and(|terminator| t.r#type == TokenType::Op && t.value == terminator) {
            restore_lex(&mut p.l, save);
            break;
        }
        if t.r#type == TokenType::Op
            && matches!(t.value, ")" | "}" | ";;" | ";&" | ";;&" | "))" | "]]" | "]")
        {
            restore_lex(&mut p.l, save);
            break;
        }
        if t.r#type == TokenType::Backtick && p.in_backtick > 0 {
            restore_lex(&mut p.l, save);
            break;
        }
        if t.r#type == TokenType::Word
            && matches!(
                t.value,
                "then" | "elif" | "else" | "fi" | "do" | "done" | "esac"
            )
        {
            restore_lex(&mut p.l, save);
            break;
        }
        restore_lex(&mut p.l, save);
        let Some(stmt) = parse_and_or(p)? else {
            break;
        };
        out.push(stmt);
        // Look for separator
        skip_blanks(&mut p.l);
        let save2 = save_lex(&p.l);
        let sep = next_token(&mut p.l, Ctx::Cmd);
        if sep.r#type == TokenType::Op && (sep.value == ";" || sep.value == "&") {
            // Check if terminator follows — if so, emit separator but stop
            let save3 = save_lex(&p.l);
            let after = next_token(&mut p.l, Ctx::Cmd);
            restore_lex(&mut p.l, save3);
            out.push(leaf(p, sep.value, sep)?);
            if after.r#type == TokenType::Eof
                || (after.r#type == TokenType::Op
                    && matches!(after.value, ")" | "}" | ";;" | ";&" | ";;&"))
                || (after.r#type == TokenType::Word
                    && matches!(
                        after.value,
                        "then" | "elif" | "else" | "fi" | "do" | "done" | "esac"
                    ))
            {
                // Trailing separator — don't include it at program level unless
                // there's content after. But at inner levels we keep it.
                continue;
            }
        } else if sep.r#type == TokenType::Newline {
            if !p.l.heredocs.is_empty() {
                scan_heredoc_bodies(p);
            }
            continue;
        } else {
            restore_lex(&mut p.l, save2);
        }
    }
    // Trim trailing separator if at program level
    Ok(out)
}

/// Maps to: CC `bashParser.ts:873-919` `parseAndOr`.
///
/// Parse pipeline chains joined by && ||. Left-associative nesting.
/// tree-sitter quirk: trailing redirect on the last pipeline wraps the ENTIRE
/// list in a redirected_statement — `a > x && b > y` becomes
/// redirected_statement(list(redirected_statement(a,>x), &&, b), >y).
fn parse_and_or<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let Some(mut left) = parse_pipeline(p)? else {
        return Ok(None);
    };
    loop {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Op && (t.value == "&&" || t.value == "||") {
            let op = leaf(p, t.value, t)?;
            skip_newlines(p);
            let Some(right) = parse_pipeline(p)? else {
                left = mk(p, "list", left.start_index, op.end_index, vec![left, op])?;
                break;
            };
            // If right is a redirected_statement, hoist its redirects to wrap the list.
            if right.r#type == "redirected_statement" && right.children.len() >= 2 {
                let mut inner = right.children;
                let redirs = inner.split_off(1);
                let inner = inner.pop().expect("a redirected_statement child");
                let list_node = mk(
                    p,
                    "list",
                    left.start_index,
                    inner.end_index,
                    vec![left, op, inner],
                )?;
                let last_r = redirs.last().expect("a redirect").end_index;
                left = mk(
                    p,
                    "redirected_statement",
                    list_node.start_index,
                    last_r,
                    nodes![list_node, ..redirs],
                )?;
            } else {
                left = mk(
                    p,
                    "list",
                    left.start_index,
                    right.end_index,
                    vec![left, op, right],
                )?;
            }
        } else {
            restore_lex(&mut p.l, save);
            break;
        }
    }
    Ok(Some(left))
}

/// Maps to: CC `bashParser.ts:921-930` `skipNewlines`.
fn skip_newlines(p: &mut ParseState) {
    loop {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type != TokenType::Newline {
            restore_lex(&mut p.l, save);
            break;
        }
    }
}

/// Maps to: CC `bashParser.ts:932-992` `parsePipeline`.
///
/// Parse commands joined by | or |&. Flat children with operator leaves.
/// tree-sitter quirk: `a | b 2>nul | c` hoists the redirect on `b` to wrap
/// the preceding pipeline fragment — pipeline(redirected_statement(
/// pipeline(a,|,b), 2>nul), |, c). CC also assigns the wrapped node to
/// `first`, which is not read again.
fn parse_pipeline<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let Some(first) = parse_command(p)? else {
        return Ok(None);
    };
    let mut parts = vec![first];
    loop {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Op && (t.value == "|" || t.value == "|&") {
            let op = leaf(p, t.value, t)?;
            skip_newlines(p);
            let Some(next) = parse_command(p)? else {
                parts.push(op);
                break;
            };
            // Hoist trailing redirect on `next` to wrap current pipeline fragment
            if next.r#type == "redirected_statement"
                && next.children.len() >= 2
                && !parts.is_empty()
            {
                let mut inner = next.children;
                let redirs = inner.split_off(1);
                let inner = inner.pop().expect("a redirected_statement child");
                let inner_end = inner.end_index;
                // Wrap existing parts + op + inner as a pipeline
                let pipe_kids = nodes![..std::mem::take(&mut parts), op, inner];
                let pipe_start = pipe_kids[0].start_index;
                let pipe_node = mk(p, "pipeline", pipe_start, inner_end, pipe_kids)?;
                let last_r = redirs.last().expect("a redirect").end_index;
                let wrapped = mk(
                    p,
                    "redirected_statement",
                    pipe_node.start_index,
                    last_r,
                    nodes![pipe_node, ..redirs],
                )?;
                parts.push(wrapped);
                continue;
            }
            parts.push(op);
            parts.push(next);
        } else {
            restore_lex(&mut p.l, save);
            break;
        }
    }
    if parts.len() == 1 {
        return Ok(parts.pop());
    }
    let last = parts.last().expect("parts").end_index;
    let start = parts[0].start_index;
    Ok(Some(mk(p, "pipeline", start, last, parts)?))
}

/// Maps to: CC `bashParser.ts:994-1135` `parseCommand`.
///
/// Parse a single command: simple, compound, or control structure.
fn parse_command<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    skip_blanks(&mut p.l);
    let save = save_lex(&p.l);
    let t = next_token(&mut p.l, Ctx::Cmd);

    if t.r#type == TokenType::Eof {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }

    // Negation — tree-sitter wraps just the command, redirects go outside.
    // `! cmd > out` → redirected_statement(negated_command(!, cmd), >out)
    if t.r#type == TokenType::Op && t.value == "!" {
        let bang = leaf(p, "!", t)?;
        let Some(inner) = parse_command(p)? else {
            restore_lex(&mut p.l, save);
            return Ok(None);
        };
        // If inner is a redirected_statement, hoist redirects outside negation
        if inner.r#type == "redirected_statement" && inner.children.len() >= 2 {
            let mut cmd = inner.children;
            let redirs = cmd.split_off(1);
            let cmd = cmd.pop().expect("a redirected_statement child");
            let neg = mk(
                p,
                "negated_command",
                bang.start_index,
                cmd.end_index,
                vec![bang, cmd],
            )?;
            let last_r = redirs.last().expect("a redirect").end_index;
            return Ok(Some(mk(
                p,
                "redirected_statement",
                neg.start_index,
                last_r,
                nodes![neg, ..redirs],
            )?));
        }
        return Ok(Some(mk(
            p,
            "negated_command",
            bang.start_index,
            inner.end_index,
            vec![bang, inner],
        )?));
    }

    if t.r#type == TokenType::Op && t.value == "(" {
        let open = leaf(p, "(", t)?;
        let body = parse_statements(p, Some(")"))?;
        let close_tok = next_token(&mut p.l, Ctx::Cmd);
        let close = if close_tok.r#type == TokenType::Op && close_tok.value == ")" {
            leaf(p, ")", close_tok)?
        } else {
            mk(p, ")", open.end_index, open.end_index, vec![])?
        };
        let node = mk(
            p,
            "subshell",
            open.start_index,
            close.end_index,
            nodes![open, ..body, close],
        )?;
        return Ok(Some(maybe_redirect(p, node, false)?));
    }

    if t.r#type == TokenType::Op && t.value == "((" {
        let open = leaf(p, "((", t)?;
        let exprs = parse_arith_comma_list(p, "))", ArithMode::Var)?;
        let close_tok = next_token(&mut p.l, Ctx::Cmd);
        let close = if close_tok.value == "))" {
            leaf(p, "))", close_tok)?
        } else {
            mk(p, "))", open.end_index, open.end_index, vec![])?
        };
        return Ok(Some(mk(
            p,
            "compound_statement",
            open.start_index,
            close.end_index,
            nodes![open, ..exprs, close],
        )?));
    }

    if t.r#type == TokenType::Op && t.value == "{" {
        let open = leaf(p, "{", t)?;
        let body = parse_statements(p, Some("}"))?;
        let close_tok = next_token(&mut p.l, Ctx::Cmd);
        let close = if close_tok.r#type == TokenType::Op && close_tok.value == "}" {
            leaf(p, "}", close_tok)?
        } else {
            mk(p, "}", open.end_index, open.end_index, vec![])?
        };
        let node = mk(
            p,
            "compound_statement",
            open.start_index,
            close.end_index,
            nodes![open, ..body, close],
        )?;
        return Ok(Some(maybe_redirect(p, node, false)?));
    }

    if t.r#type == TokenType::Op && (t.value == "[" || t.value == "[[") {
        let open = leaf(p, t.value, t)?;
        let closer = if t.value == "[" { "]" } else { "]]" };
        // Grammar: `[` can contain choice(_expression, redirected_statement).
        // Try _expression first; if we don't reach `]`, backtrack and parse as
        // redirected_statement (handles `[ ! cmd -v go &>/dev/null ]`).
        let expr_save = save_lex(&p.l);
        let mut expr = parse_test_expr(p, closer)?;
        skip_blanks(&mut p.l);
        if t.value == "[" && peek(&p.l, 0) != b']' {
            // Expression parse didn't reach `]` — try as redirected_statement.
            // Thread `]` stop-token so parseSimpleCommand doesn't eat it as arg.
            restore_lex(&mut p.l, expr_save);
            let prev_stop = p.stop_token;
            p.stop_token = Some("]");
            let rstmt = parse_command(p)?;
            p.stop_token = prev_stop;
            if let Some(rstmt) = rstmt.filter(|rstmt| rstmt.r#type == "redirected_statement") {
                expr = Some(rstmt);
            } else {
                // Neither worked — restore and keep the expression result
                restore_lex(&mut p.l, expr_save);
                expr = parse_test_expr(p, closer)?;
            }
            skip_blanks(&mut p.l);
        }
        let close_tok = next_token(&mut p.l, Ctx::Arg);
        let close = if close_tok.value == closer {
            leaf(p, closer, close_tok)?
        } else {
            mk(p, closer, open.end_index, open.end_index, vec![])?
        };
        let open_start = open.start_index;
        let close_end = close.end_index;
        let kids = match expr {
            Some(expr) => vec![open, expr, close],
            None => vec![open, close],
        };
        return Ok(Some(mk(p, "test_command", open_start, close_end, kids)?));
    }

    if t.r#type == TokenType::Word {
        if t.value == "if" {
            let node = parse_if(p, t)?;
            return Ok(Some(maybe_redirect(p, node, true)?));
        }
        if t.value == "while" || t.value == "until" {
            let node = parse_while(p, t)?;
            return Ok(Some(maybe_redirect(p, node, true)?));
        }
        if t.value == "for" {
            let node = parse_for(p, t)?;
            return Ok(Some(maybe_redirect(p, node, true)?));
        }
        if t.value == "select" {
            let node = parse_for(p, t)?;
            return Ok(Some(maybe_redirect(p, node, true)?));
        }
        if t.value == "case" {
            let node = parse_case(p, t)?;
            return Ok(Some(maybe_redirect(p, node, true)?));
        }
        if t.value == "function" {
            return Ok(Some(parse_function(p, t)?));
        }
        if DECL_KEYWORDS.contains(&t.value) {
            let node = parse_declaration(p, t)?;
            return Ok(Some(maybe_redirect(p, node, false)?));
        }
        if t.value == "unset" || t.value == "unsetenv" {
            let node = parse_unset(p, t)?;
            return Ok(Some(maybe_redirect(p, node, false)?));
        }
    }

    restore_lex(&mut p.l, save);
    parse_simple_command(p)
}

/// Maps to: CC `bashParser.ts:1137-1404` `parseSimpleCommand`.
///
/// Parse a simple command: [assignment]* word [arg|redirect]*
/// Returns variable_assignment if only one assignment and no command.
fn parse_simple_command<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    // CC's module-level `SHELL_KEYWORDS` (`:87-103`). This file's module-level
    // constant still holds the tree-sitter loader's 17 words for `ast.rs`.
    const SHELL_KEYWORDS: [&str; 15] = [
        "if", "then", "elif", "else", "fi", "while", "until", "for", "in", "do", "done", "case",
        "esac", "function", "select",
    ];
    let start = p.l.b;
    let mut assignments = Vec::new();
    let mut pre_redirects = Vec::new();

    loop {
        skip_blanks(&mut p.l);
        if let Some(a) = try_parse_assignment(p)? {
            assignments.push(a);
            continue;
        }
        if let Some(r) = try_parse_redirect(p, false)? {
            pre_redirects.push(r);
            continue;
        }
        break;
    }

    skip_blanks(&mut p.l);
    let save = save_lex(&p.l);
    let name_tok = next_token(&mut p.l, Ctx::Cmd);
    if name_tok.r#type == TokenType::Eof
        || name_tok.r#type == TokenType::Newline
        || name_tok.r#type == TokenType::Comment
        || (name_tok.r#type == TokenType::Op
            && name_tok.value != "{"
            && name_tok.value != "["
            && name_tok.value != "[[")
        || (name_tok.r#type == TokenType::Word
            && SHELL_KEYWORDS.contains(&name_tok.value)
            && name_tok.value != "in")
    {
        restore_lex(&mut p.l, save);
        // No command — standalone assignment(s) or redirect
        if assignments.len() == 1 && pre_redirects.is_empty() {
            return Ok(assignments.pop());
        }
        if !pre_redirects.is_empty() && assignments.is_empty() {
            // Bare redirect → redirected_statement with just file_redirect children
            let last = pre_redirects.last().expect("a redirect").end_index;
            let first = pre_redirects[0].start_index;
            return Ok(Some(mk(
                p,
                "redirected_statement",
                first,
                last,
                pre_redirects,
            )?));
        }
        if assignments.len() > 1 && pre_redirects.is_empty() {
            // `A=1 B=2` with no command → variable_assignments (plural)
            let last = assignments.last().expect("an assignment").end_index;
            let first = assignments[0].start_index;
            return Ok(Some(mk(
                p,
                "variable_assignments",
                first,
                last,
                assignments,
            )?));
        }
        if !assignments.is_empty() || !pre_redirects.is_empty() {
            let all = nodes![..assignments, ..pre_redirects];
            let last = all.last().expect("a node").end_index;
            return Ok(Some(mk(p, "command", start, last, all)?));
        }
        return Ok(None);
    }
    restore_lex(&mut p.l, save);

    // Check for function definition: name() { ... }
    let fn_save = save_lex(&p.l);
    let nm = parse_word(p, Ctx::Cmd)?;
    if let Some(nm) = nm.filter(|nm| nm.r#type == "word") {
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b'(' && peek(&p.l, 1) == b')' {
            let o_tok = next_token(&mut p.l, Ctx::Cmd);
            let c_tok = next_token(&mut p.l, Ctx::Cmd);
            let o_paren = leaf(p, "(", o_tok)?;
            let c_paren = leaf(p, ")", c_tok)?;
            skip_blanks(&mut p.l);
            skip_newlines(p);
            if let Some(body) = parse_command(p)? {
                // If body is redirected_statement(compound_statement, file_redirect...),
                // hoist redirects to function_definition level per tree-sitter grammar
                let body_kids = if body.r#type == "redirected_statement"
                    && body.children.len() >= 2
                    && body.children[0].r#type == "compound_statement"
                {
                    body.children
                } else {
                    vec![body]
                };
                let last = body_kids.last().expect("a body").end_index;
                return Ok(Some(mk(
                    p,
                    "function_definition",
                    nm.start_index,
                    last,
                    nodes![nm, o_paren, c_paren, ..body_kids],
                )?));
            }
        }
    }
    restore_lex(&mut p.l, fn_save);

    let Some(name_arg) = parse_word(p, Ctx::Cmd)? else {
        if assignments.len() == 1 {
            return Ok(assignments.pop());
        }
        return Ok(None);
    };

    let cmd_name = mk(
        p,
        "command_name",
        name_arg.start_index,
        name_arg.end_index,
        vec![name_arg],
    )?;

    let mut args = Vec::new();
    let mut redirects = Vec::new();
    let mut heredoc_redirect: Option<TsNode<'a>> = None;

    loop {
        skip_blanks(&mut p.l);
        // Post-command redirects are greedy (repeat1 $._literal) — once a redirect
        // appears after command_name, subsequent literals attach to it per grammar's
        // prec.left. `grep 2>/dev/null -q foo` → file_redirect eats `-q foo`.
        // Args parsed BEFORE the first redirect still go to command (cat a b > out).
        if let Some(r) = try_parse_redirect(p, true)? {
            if r.r#type == "heredoc_redirect" {
                heredoc_redirect = Some(r);
            } else if r.r#type == "herestring_redirect" {
                args.push(r);
            } else {
                redirects.push(r);
            }
            continue;
        }
        // Once a file_redirect has been seen, command args are done — grammar's
        // command rule doesn't allow file_redirect in its post-name choice, so
        // anything after belongs to redirected_statement's file_redirect children.
        if !redirects.is_empty() {
            break;
        }
        // `[` test_command backtrack — stop at `]` so outer handler can consume it
        if p.stop_token == Some("]") && peek(&p.l, 0) == b']' {
            break;
        }
        let save2 = save_lex(&p.l);
        let pk = next_token(&mut p.l, Ctx::Arg);
        if pk.r#type == TokenType::Eof
            || pk.r#type == TokenType::Newline
            || pk.r#type == TokenType::Comment
            || (pk.r#type == TokenType::Op
                && matches!(
                    pk.value,
                    "|" | "|&" | "&&" | "||" | ";" | ";;" | ";&" | ";;&" | "&" | ")" | "}" | "))"
                ))
        {
            restore_lex(&mut p.l, save2);
            break;
        }
        restore_lex(&mut p.l, save2);
        let Some(arg) = parse_word(p, Ctx::Arg)? else {
            // Lone `(` in arg position — tree-sitter parses this as subshell arg
            // e.g., `echo =(cmd)` → command has ERROR(=), subshell(cmd) as args
            if peek(&p.l, 0) == b'(' {
                let o_tok = next_token(&mut p.l, Ctx::Cmd);
                let open = leaf(p, "(", o_tok)?;
                let body = parse_statements(p, Some(")"))?;
                let c_tok = next_token(&mut p.l, Ctx::Cmd);
                let close = if c_tok.r#type == TokenType::Op && c_tok.value == ")" {
                    leaf(p, ")", c_tok)?
                } else {
                    mk(p, ")", open.end_index, open.end_index, vec![])?
                };
                let subshell = mk(
                    p,
                    "subshell",
                    open.start_index,
                    close.end_index,
                    nodes![open, ..body, close],
                )?;
                args.push(subshell);
                continue;
            }
            break;
        };
        // Lone `=` in arg position is a parse error in bash — tree-sitter wraps
        // it in ERROR for recovery. Happens in `echo =(cmd)` (zsh process-sub).
        if arg.r#type == "word" && arg.text == "=" {
            let error = mk(p, "ERROR", arg.start_index, arg.end_index, vec![arg])?;
            args.push(error);
            continue;
        }
        // Word immediately followed by `(` (no whitespace) is a parse error —
        // bash doesn't allow glob-then-subshell adjacency. tree-sitter wraps the
        // word in ERROR. Catches zsh glob qualifiers like `*.(e:'cmd':)`.
        if (arg.r#type == "word" || arg.r#type == "concatenation")
            && peek(&p.l, 0) == b'('
            && p.l.b == arg.end_index
        {
            let error = mk(p, "ERROR", arg.start_index, arg.end_index, vec![arg])?;
            args.push(error);
            continue;
        }
        args.push(arg);
    }

    // preRedirects (e.g., `2>&1 cat`, `<<<str cmd`) go INSIDE the command node
    // before command_name per tree-sitter grammar, not in redirected_statement.
    // With a heredoc they also go into the redirected statement (`:1384`): JS
    // shares the nodes between the two, Rust clones them.
    let shared_pre_redirects = if heredoc_redirect.is_some() {
        pre_redirects.clone()
    } else {
        Vec::new()
    };
    let cmd_name_end = cmd_name.end_index;
    let cmd_children = nodes![..assignments, ..pre_redirects, cmd_name, ..args];
    let cmd_end = if !cmd_children.is_empty() {
        cmd_children.last().expect("a child").end_index
    } else {
        cmd_name_end
    };
    let cmd_start = cmd_children[0].start_index;
    let cmd = mk(p, "command", cmd_start, cmd_end, cmd_children)?;

    if let Some(mut heredoc_redirect) = heredoc_redirect {
        // Scan heredoc body now
        scan_heredoc_bodies(p);
        let hd = p.l.heredocs.pop_front();
        if let Some(hd) = hd.filter(|_| heredoc_redirect.children.len() >= 2) {
            let body_children = if hd.quoted {
                vec![]
            } else {
                parse_heredoc_body_content(p, hd.body_start, hd.body_end)?
            };
            let body_node = mk(p, "heredoc_body", hd.body_start, hd.body_end, body_children)?;
            let end_node = mk(p, "heredoc_end", hd.end_start, hd.end_end, vec![])?;
            heredoc_redirect.children.push(body_node);
            heredoc_redirect.children.push(end_node);
            heredoc_redirect.end_index = hd.end_end;
            heredoc_redirect.text = slice_bytes(p, heredoc_redirect.start_index, hd.end_end);
        }
        let r_start = if !shared_pre_redirects.is_empty() {
            cmd.start_index.min(shared_pre_redirects[0].start_index)
        } else {
            cmd.start_index
        };
        let heredoc_end = heredoc_redirect.end_index;
        let all_r = nodes![..shared_pre_redirects, heredoc_redirect, ..redirects];
        return Ok(Some(mk(
            p,
            "redirected_statement",
            r_start,
            heredoc_end,
            nodes![cmd, ..all_r],
        )?));
    }

    if !redirects.is_empty() {
        let last = redirects.last().expect("a redirect").end_index;
        return Ok(Some(mk(
            p,
            "redirected_statement",
            cmd.start_index,
            last,
            nodes![cmd, ..redirects],
        )?));
    }

    Ok(Some(cmd))
}

/// Maps to: CC `bashParser.ts:1406-1429` `maybeRedirect`; CC's
/// `allowHerestring = false` default is written out.
fn maybe_redirect<'a>(
    p: &mut ParseState<'a>,
    node: TsNode<'a>,
    allow_herestring: bool,
) -> PResult<TsNode<'a>> {
    let mut redirects = Vec::new();
    loop {
        skip_blanks(&mut p.l);
        let save = save_lex(&p.l);
        let Some(r) = try_parse_redirect(p, false)? else {
            break;
        };
        if r.r#type == "herestring_redirect" && !allow_herestring {
            restore_lex(&mut p.l, save);
            break;
        }
        redirects.push(r);
    }
    if redirects.is_empty() {
        return Ok(node);
    }
    let last = redirects.last().expect("a redirect").end_index;
    mk(
        p,
        "redirected_statement",
        node.start_index,
        last,
        nodes![node, ..redirects],
    )
}

/// Maps to: CC `bashParser.ts:1431-1519` `tryParseAssignment`.
fn try_parse_assignment<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let save = save_lex(&p.l);
    skip_blanks(&mut p.l);
    let start_b = p.l.b;
    // Must start with identifier
    if !is_ident_start(peek(&p.l, 0)) {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    while is_ident_char(peek(&p.l, 0)) {
        advance(&mut p.l);
    }
    let name_end = p.l.b;
    // Optional subscript
    let mut sub_end = name_end;
    if peek(&p.l, 0) == b'[' {
        advance(&mut p.l);
        let mut depth = 1;
        while p.l.i < p.l.len && depth > 0 {
            let c = peek(&p.l, 0);
            if c == b'[' {
                depth += 1;
            } else if c == b']' {
                depth -= 1;
            }
            advance(&mut p.l);
        }
        sub_end = p.l.b;
    }
    let c = peek(&p.l, 0);
    let c1 = peek(&p.l, 1);
    let op = if c == b'=' && c1 != b'=' {
        "="
    } else if c == b'+' && c1 == b'=' {
        "+="
    } else {
        restore_lex(&mut p.l, save);
        return Ok(None);
    };
    let name_node = mk(p, "variable_name", start_b, name_end, vec![])?;
    // Subscript handling: wrap in subscript node if present
    let lhs = if sub_end > name_end {
        let br_open = mk(p, "[", name_end, name_end + 1, vec![])?;
        let idx = parse_subscript_index(p, name_end + 1, sub_end - 1)?;
        let br_close = mk(p, "]", sub_end - 1, sub_end, vec![])?;
        mk(
            p,
            "subscript",
            start_b,
            sub_end,
            vec![name_node, br_open, idx, br_close],
        )?
    } else {
        name_node
    };
    let op_start = p.l.b;
    advance(&mut p.l);
    if op == "+=" {
        advance(&mut p.l);
    }
    let op_end = p.l.b;
    let op_node = mk(p, op, op_start, op_end, vec![])?;
    let mut val = None;
    if peek(&p.l, 0) == b'(' {
        // Array
        let ao_tok = next_token(&mut p.l, Ctx::Cmd);
        let a_open = leaf(p, "(", ao_tok)?;
        let (a_open_start, a_open_end) = (a_open.start_index, a_open.end_index);
        let mut elems = vec![a_open];
        loop {
            skip_blanks(&mut p.l);
            if peek(&p.l, 0) == b')' {
                break;
            }
            let Some(e) = parse_word(p, Ctx::Arg)? else {
                break;
            };
            elems.push(e);
        }
        let ac_tok = next_token(&mut p.l, Ctx::Cmd);
        let a_close = if ac_tok.value == ")" {
            leaf(p, ")", ac_tok)?
        } else {
            mk(p, ")", a_open_end, a_open_end, vec![])?
        };
        let a_close_end = a_close.end_index;
        elems.push(a_close);
        val = Some(mk(p, "array", a_open_start, a_close_end, elems)?);
    } else {
        let c2 = peek(&p.l, 0);
        if c2 != NONE
            && c2 != b' '
            && c2 != b'\t'
            && c2 != b'\n'
            && c2 != b';'
            && c2 != b'&'
            && c2 != b'|'
            && c2 != b')'
            && c2 != b'}'
        {
            val = parse_word(p, Ctx::Arg)?;
        }
    }
    let end = val.as_ref().map_or(op_end, |val| val.end_index);
    let kids = match val {
        Some(val) => vec![lhs, op_node, val],
        None => vec![lhs, op_node],
    };
    Ok(Some(mk(p, "variable_assignment", start_b, end, kids)?))
}

/// Maps to: CC `bashParser.ts:1521-1559` `parseSubscriptIndexInline`.
///
/// Parse subscript index content. Parsed arithmetically per tree-sitter grammar:
/// `${a[1+2]}` → binary_expression; `${a[++i]}` → unary_expression(word);
/// `${a[(($n+1))]}` → compound_statement(binary_expression). Falls back to
/// simple patterns (@, *) as word.
fn parse_subscript_index_inline<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    let c = peek(&p.l, 0);
    // @ or * alone → word (associative array all-keys)
    if (c == b'@' || c == b'*') && peek(&p.l, 1) == b']' {
        let s = p.l.b;
        advance(&mut p.l);
        return Ok(Some(mk(p, "word", s, p.l.b, vec![])?));
    }
    // ((expr)) → compound_statement wrapping the inner arithmetic
    if c == b'(' && peek(&p.l, 1) == b'(' {
        let o_start = p.l.b;
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "((", o_start, p.l.b, vec![])?;
        let inner = parse_arith_expr(p, "))", ArithMode::Var)?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b')' && peek(&p.l, 1) == b')' {
            let cs = p.l.b;
            advance(&mut p.l);
            advance(&mut p.l);
            mk(p, "))", cs, p.l.b, vec![])?
        } else {
            mk(p, "))", p.l.b, p.l.b, vec![])?
        };
        let (open_start, close_end) = (open.start_index, close.end_index);
        let kids = match inner {
            Some(inner) => vec![open, inner, close],
            None => vec![open, close],
        };
        return Ok(Some(mk(
            p,
            "compound_statement",
            open_start,
            close_end,
            kids,
        )?));
    }
    // Arithmetic — but bare identifiers in subscript use 'word' mode per
    // tree-sitter (${words[++counter]} → unary_expression(word)).
    parse_arith_expr(p, "]", ArithMode::Word)
}

/// Maps to: CC `bashParser.ts:1561-1581` `parseSubscriptIndex`.
///
/// Legacy byte-range subscript index parser — kept for callers that pre-scan.
fn parse_subscript_index<'a>(
    p: &mut ParseState<'a>,
    start_b: usize,
    end_b: usize,
) -> PResult<TsNode<'a>> {
    let text = slice_bytes(p, start_b, end_b);
    if is_digits(text) {
        return mk(p, "number", start_b, end_b, vec![]);
    }
    if is_dollar_identifier(text) {
        let dollar = mk(p, "$", start_b, start_b + 1, vec![])?;
        let vn = mk(p, "variable_name", start_b + 1, end_b, vec![])?;
        return mk(p, "simple_expansion", start_b, end_b, vec![dollar, vn]);
    }
    // `text.length === 2` counts code units; it can hold only for `$` and an
    // ASCII special variable, which are two bytes as well.
    let bytes = text.as_bytes();
    if bytes.len() == 2 && bytes[0] == b'$' && SPECIAL_VARS.contains(&bytes[1]) {
        let dollar = mk(p, "$", start_b, start_b + 1, vec![])?;
        let vn = mk(p, "special_variable_name", start_b + 1, end_b, vec![])?;
        return mk(p, "simple_expansion", start_b, end_b, vec![dollar, vn]);
    }
    mk(p, "word", start_b, end_b, vec![])
}

/// Maps to: CC `bashParser.ts:1583-1614` `isRedirectLiteralStart`.
///
/// Can the current position start a redirect destination literal?
/// Returns false at redirect ops, terminators, or file-descriptor-prefixed ops
/// so file_redirect's repeat1($._literal) stops at the right boundary.
fn is_redirect_literal_start(p: &ParseState) -> bool {
    let c = peek(&p.l, 0);
    if c == NONE || c == b'\n' {
        return false;
    }
    // Shell terminators and operators
    if c == b'|' || c == b'&' || c == b';' || c == b'(' || c == b')' {
        return false;
    }
    // Redirect operators (< > with any suffix; <( >( handled by caller)
    if c == b'<' || c == b'>' {
        // <( >( are process substitutions — those ARE literals
        return peek(&p.l, 1) == b'(';
    }
    // N< N> file descriptor prefix — starts a new redirect, not a literal
    if is_digit(c) {
        let mut j = p.l.i;
        while j < p.l.len && is_digit(char_at(&p.l, j)) {
            j += 1;
        }
        let after = if j < p.l.len { char_at(&p.l, j) } else { NONE };
        if after == b'>' || after == b'<' {
            return false;
        }
    }
    // `}` only terminates if we're in a context where it's a closer — but
    // file_redirect sees `}` as word char (e.g., `>$HOME}` is valid path char).
    // Actually `}` at top level terminates compound_statement — need to stop.
    if c == b'}' {
        return false;
    }
    // Test command closer — when parseSimpleCommand is called from `[` context,
    // `]` must terminate so parseCommand can return and `[` handler consume it.
    if p.stop_token == Some("]") && c == b']' {
        return false;
    }
    true
}

/// DEVIATION(SECURITY): the heredoc delimiter's next character, as bash reads
/// it. CC appends `peek(P.L)` (`:1670`, `:1680`, `:1685`, `:1692`), one UTF-16
/// code unit, while `advance` steps over a whole surrogate pair: a character
/// above U+FFFF (an emoji) enters the delimiter as its high half only, no line
/// of the body can match it, and the heredoc runs to the end of the command.
/// `cat <<'😀'`, a body line, `😀`, then `rm -rf /tmp/x` gives CC a
/// `heredoc_body` that swallows the `rm`; bash 3.2.57 and zsh 5.9 end the
/// heredoc at the `😀` line and run it. CC's internal build then allows that
/// command where a `Bash(rm:*)` deny should apply. Rust appends the whole
/// character, so the body ends where bash's does and the `rm` is a command of
/// its own. The `delimLen` that `scanHeredocBodies` advances by is counted to
/// match ([`scan_heredoc_bodies`]). A delimiter within the BMP is unchanged.
fn peek_code_point<'l>(l: &'l Lexer) -> &'l [u16] {
    let u = l.units[l.i];
    let width = if (0xd800..=0xdbff).contains(&u) && l.i + 1 < l.len {
        2
    } else {
        1
    };
    &l.units[l.i..l.i + width]
}

/// Maps to: CC `bashParser.ts:1616-1859` `tryParseRedirect`; CC's
/// `greedy = false` default is written out.
///
/// Parse a redirect operator + destination(s).
/// `greedy`: When true, file_redirect consumes repeat1($._literal) per
///   grammar's prec.left — `cmd >f a b c` attaches `a b c` to the redirect.
///   When false (preRedirect context), takes only 1 destination because
///   command's dynamic precedence beats redirected_statement's prec(-1).
fn try_parse_redirect<'a>(p: &mut ParseState<'a>, greedy: bool) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    let save = save_lex(&p.l);
    skip_blanks(&mut p.l);
    // File descriptor prefix?
    let mut fd = None;
    if is_digit(peek(&p.l, 0)) {
        let start_b = p.l.b;
        let mut j = p.l.i;
        while j < p.l.len && is_digit(char_at(&p.l, j)) {
            j += 1;
        }
        let after = if j < p.l.len { char_at(&p.l, j) } else { NONE };
        if after == b'>' || after == b'<' {
            while p.l.i < j {
                advance(&mut p.l);
            }
            fd = Some(mk(p, "file_descriptor", start_b, p.l.b, vec![])?);
        }
    }
    let t = next_token(&mut p.l, Ctx::Arg);
    if t.r#type != TokenType::Op {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    let v = t.value;
    if v == "<<<" {
        let op = leaf(p, "<<<", t)?;
        skip_blanks(&mut p.l);
        let target = parse_word(p, Ctx::Arg)?;
        let end = target
            .as_ref()
            .map_or(op.end_index, |target| target.end_index);
        let start = fd.as_ref().map_or(op.start_index, |fd| fd.start_index);
        let kids = match target {
            Some(target) => vec![op, target],
            None => vec![op],
        };
        let kids = match fd {
            Some(fd) => nodes![fd, ..kids],
            None => kids,
        };
        return Ok(Some(mk(p, "herestring_redirect", start, end, kids)?));
    }
    if v == "<<" || v == "<<-" {
        let op = leaf(p, v, t)?;
        // Heredoc start — delimiter word (may be quoted)
        skip_blanks(&mut p.l);
        let d_start = p.l.b;
        let mut quoted = false;
        let mut delim: Vec<u16> = Vec::new();
        let dc = peek(&p.l, 0);
        if dc == b'\'' || dc == b'"' {
            quoted = true;
            advance(&mut p.l);
            while p.l.i < p.l.len && peek(&p.l, 0) != dc {
                delim.extend_from_slice(peek_code_point(&p.l));
                advance(&mut p.l);
            }
            if p.l.i < p.l.len {
                advance(&mut p.l);
            }
        } else if dc == b'\\' {
            // Backslash-escaped delimiter: \X — exactly one escaped char, body is
            // quoted (literal). Covers <<\EOF <<\' <<\\ etc.
            quoted = true;
            advance(&mut p.l);
            if p.l.i < p.l.len && peek(&p.l, 0) != b'\n' {
                delim.extend_from_slice(peek_code_point(&p.l));
                advance(&mut p.l);
            }
            // May be followed by more ident chars (e.g. <<\EOF → delim "EOF")
            while p.l.i < p.l.len && is_ident_char(peek(&p.l, 0)) {
                delim.extend_from_slice(peek_code_point(&p.l));
                advance(&mut p.l);
            }
        } else {
            // Unquoted delimiter: bash accepts most non-metacharacters (not just
            // identifiers). Allow !, -, ., etc. — stop at shell metachars.
            while p.l.i < p.l.len && is_heredoc_delim_char(peek(&p.l, 0)) {
                delim.extend_from_slice(peek_code_point(&p.l));
                advance(&mut p.l);
            }
        }
        let d_end = p.l.b;
        let start_node = mk(p, "heredoc_start", d_start, d_end, vec![])?;
        // Register pending heredoc — body scanned at next newline
        p.l.heredocs.push_back(HeredocPending {
            delim,
            strip_tabs: v == "<<-",
            quoted,
            body_start: 0,
            body_end: 0,
            end_start: 0,
            end_end: 0,
        });
        let start_idx = fd.as_ref().map_or(op.start_index, |fd| fd.start_index);
        let mut kids = match fd {
            Some(fd) => vec![fd, op, start_node],
            None => vec![op, start_node],
        };
        // SECURITY: tree-sitter nests any pipeline/list/file_redirect appearing
        // between heredoc_start and the newline as a CHILD of heredoc_redirect.
        // `ls <<'EOF' | rm -rf /tmp/evil` must not silently drop the rm. Parse
        // trailing words and file_redirects properly (ast.ts walkHeredocRedirect
        // fails closed on any unrecognized child via tooComplex). Pipeline / list
        // operators (| && || ;) are structurally complex — emit ERROR so the same
        // fail-closed path rejects them.
        loop {
            skip_blanks(&mut p.l);
            let tc = peek(&p.l, 0);
            if tc == b'\n' || tc == NONE || p.l.i >= p.l.len {
                break;
            }
            // File redirect after delimiter: cat <<EOF > out.txt
            if tc == b'>' || tc == b'<' || is_digit(tc) {
                let r_save = save_lex(&p.l);
                let r = try_parse_redirect(p, false)?;
                if let Some(r) = r.filter(|r| r.r#type == "file_redirect") {
                    kids.push(r);
                    continue;
                }
                restore_lex(&mut p.l, r_save);
            }
            // Pipeline after heredoc_start: `one <<EOF | grep two` — tree-sitter
            // nests the pipeline as a child of heredoc_redirect. ast.ts
            // walkHeredocRedirect fails closed on pipeline/command via tooComplex.
            if tc == b'|' && peek(&p.l, 1) != b'|' {
                advance(&mut p.l);
                skip_blanks(&mut p.l);
                let mut pipe_cmds = Vec::new();
                loop {
                    let Some(cmd) = parse_command(p)? else {
                        break;
                    };
                    pipe_cmds.push(cmd);
                    skip_blanks(&mut p.l);
                    if peek(&p.l, 0) == b'|' && peek(&p.l, 1) != b'|' {
                        let ps = p.l.b;
                        advance(&mut p.l);
                        pipe_cmds.push(mk(p, "|", ps, p.l.b, vec![])?);
                        skip_blanks(&mut p.l);
                        continue;
                    }
                    break;
                }
                if !pipe_cmds.is_empty() {
                    let pl = pipe_cmds.last().expect("a command").end_index;
                    let ps = pipe_cmds[0].start_index;
                    // tree-sitter always wraps in pipeline after `|`, even single command
                    kids.push(mk(p, "pipeline", ps, pl, pipe_cmds)?);
                }
                continue;
            }
            // && / || after heredoc_start: `cat <<-EOF || die "..."` — tree-sitter
            // nests just the RHS command (not a list) as a child of heredoc_redirect.
            if (tc == b'&' && peek(&p.l, 1) == b'&') || (tc == b'|' && peek(&p.l, 1) == b'|') {
                advance(&mut p.l);
                advance(&mut p.l);
                skip_blanks(&mut p.l);
                if let Some(rhs) = parse_command(p)? {
                    kids.push(rhs);
                }
                continue;
            }
            // Terminator / unhandled metachar — consume rest of line as ERROR so
            // ast.ts rejects it. Covers ; & ( )
            if tc == b'&' || tc == b';' || tc == b'(' || tc == b')' {
                let e_start = p.l.b;
                while p.l.i < p.l.len && peek(&p.l, 0) != b'\n' {
                    advance(&mut p.l);
                }
                kids.push(mk(p, "ERROR", e_start, p.l.b, vec![])?);
                break;
            }
            // Trailing word argument: newins <<-EOF - org.freedesktop.service
            if let Some(w) = parse_word(p, Ctx::Arg)? {
                kids.push(w);
                continue;
            }
            // Unrecognized — consume rest of line as ERROR
            let e_start = p.l.b;
            while p.l.i < p.l.len && peek(&p.l, 0) != b'\n' {
                advance(&mut p.l);
            }
            if p.l.b > e_start {
                kids.push(mk(p, "ERROR", e_start, p.l.b, vec![])?);
            }
            break;
        }
        return Ok(Some(mk(p, "heredoc_redirect", start_idx, p.l.b, kids)?));
    }
    // Close-fd variants: `<&-` `>&-` have OPTIONAL destination (0 or 1)
    if v == "<&-" || v == ">&-" {
        let op = leaf(p, v, t)?;
        let start_idx = fd.as_ref().map_or(op.start_index, |fd| fd.start_index);
        let op_end = op.end_index;
        let mut kids = Vec::new();
        if let Some(fd) = fd {
            kids.push(fd);
        }
        kids.push(op);
        // Optional single destination — only consume if next is a literal
        skip_blanks(&mut p.l);
        let d_save = save_lex(&p.l);
        let dest = if is_redirect_literal_start(p) {
            parse_word(p, Ctx::Arg)?
        } else {
            None
        };
        let end = dest.as_ref().map_or(op_end, |dest| dest.end_index);
        match dest {
            Some(dest) => kids.push(dest),
            None => restore_lex(&mut p.l, d_save),
        }
        return Ok(Some(mk(p, "file_redirect", start_idx, end, kids)?));
    }
    if matches!(v, ">" | ">>" | ">&" | ">|" | "&>" | "&>>" | "<" | "<&") {
        let op = leaf(p, v, t)?;
        let start_idx = fd.as_ref().map_or(op.start_index, |fd| fd.start_index);
        // Grammar: destination is repeat1($._literal) — greedily consume literals
        // until a non-literal (redirect op, terminator, etc). tree-sitter's
        // prec.left makes `cmd >f a b c` attach `a b c` to the file_redirect,
        // NOT to the command. Structural quirk but required for corpus parity.
        // In preRedirect context (greedy=false), take only 1 literal because
        // command's dynamic precedence beats redirected_statement's prec(-1).
        let mut end = op.end_index;
        let mut kids = Vec::new();
        if let Some(fd) = fd {
            kids.push(fd);
        }
        kids.push(op);
        let mut taken = 0;
        loop {
            skip_blanks(&mut p.l);
            if !is_redirect_literal_start(p) {
                break;
            }
            if !greedy && taken >= 1 {
                break;
            }
            let tc = peek(&p.l, 0);
            let tc1 = peek(&p.l, 1);
            let target = if (tc == b'<' || tc == b'>') && tc1 == b'(' {
                parse_process_sub(p)?
            } else {
                parse_word(p, Ctx::Arg)?
            };
            let Some(target) = target else {
                break;
            };
            end = target.end_index;
            kids.push(target);
            taken += 1;
        }
        return Ok(Some(mk(p, "file_redirect", start_idx, end, kids)?));
    }
    restore_lex(&mut p.l, save);
    Ok(None)
}

/// Maps to: CC `bashParser.ts:1861-1883` `parseProcessSub`.
fn parse_process_sub<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let c = peek(&p.l, 0);
    if (c != b'<' && c != b'>') || peek(&p.l, 1) != b'(' {
        return Ok(None);
    }
    let start = p.l.b;
    advance(&mut p.l);
    advance(&mut p.l);
    // CC's `c + '('`
    let open = mk(p, if c == b'<' { "<(" } else { ">(" }, start, p.l.b, vec![])?;
    let body = parse_statements(p, Some(")"))?;
    skip_blanks(&mut p.l);
    let close = if peek(&p.l, 0) == b')' {
        let cs = p.l.b;
        advance(&mut p.l);
        mk(p, ")", cs, p.l.b, vec![])?
    } else {
        mk(p, ")", p.l.b, p.l.b, vec![])?
    };
    let close_end = close.end_index;
    Ok(Some(mk(
        p,
        "process_substitution",
        start,
        close_end,
        nodes![open, ..body, close],
    )?))
}

/// Maps to: CC `bashParser.ts:1885-1927` `scanHeredocBodies`.
///
/// Like CC, it returns once the first pending heredoc finds its delimiter
/// line; the others are scanned at a later newline.
fn scan_heredoc_bodies(p: &mut ParseState) {
    // Skip to newline if not already there
    while p.l.i < p.l.len && char_at(&p.l, p.l.i) != b'\n' {
        advance(&mut p.l);
    }
    if p.l.i < p.l.len {
        advance(&mut p.l);
    }
    for k in 0..p.l.heredocs.len() {
        p.l.heredocs[k].body_start = p.l.b;
        let delim_len = p.l.heredocs[k].delim.len();
        while p.l.i < p.l.len {
            let line_start = p.l.i;
            let line_start_b = p.l.b;
            // Skip leading tabs if <<-
            let mut check_i = line_start;
            if p.l.heredocs[k].strip_tabs {
                while check_i < p.l.len && char_at(&p.l, check_i) == b'\t' {
                    check_i += 1;
                }
            }
            // Check if this line is the delimiter
            let l = &p.l;
            if l.units[check_i..].starts_with(&l.heredocs[k].delim)
                && (check_i + delim_len >= l.len
                    || char_at(l, check_i + delim_len) == b'\n'
                    || char_at(l, check_i + delim_len) == b'\r')
            {
                p.l.heredocs[k].body_end = line_start_b;
                // Advance past tabs
                while p.l.i < check_i {
                    advance(&mut p.l);
                }
                p.l.heredocs[k].end_start = p.l.b;
                // Advance past delimiter. CC advances `delimLen` times, one code
                // unit each for the delimiters it can match (within the BMP);
                // advancing to the delimiter's end is the same there, and steps
                // over a surrogate pair of [`peek_code_point`]'s whole once.
                while p.l.i < check_i + delim_len {
                    advance(&mut p.l);
                }
                p.l.heredocs[k].end_end = p.l.b;
                // Skip trailing newline
                if p.l.i < p.l.len && char_at(&p.l, p.l.i) == b'\n' {
                    advance(&mut p.l);
                }
                return;
            }
            // Consume line
            while p.l.i < p.l.len && char_at(&p.l, p.l.i) != b'\n' {
                advance(&mut p.l);
            }
            if p.l.i < p.l.len {
                advance(&mut p.l);
            }
        }
        // Unterminated
        let b = p.l.b;
        let hd = &mut p.l.heredocs[k];
        hd.body_end = b;
        hd.end_start = b;
        hd.end_end = b;
    }
}

/// Maps to: CC `bashParser.ts:1929-1987` `parseHeredocBodyContent`.
fn parse_heredoc_body_content<'a>(
    p: &mut ParseState<'a>,
    start: usize,
    end: usize,
) -> PResult<Vec<TsNode<'a>>> {
    // Parse expansions inside an unquoted heredoc body.
    let saved = save_lex(&p.l);
    // Position lexer at body start
    restore_lex_to_byte(p, start);
    let mut out = Vec::new();
    let mut content_start = p.l.b;
    // tree-sitter-bash's heredoc_body rule hides the initial text segment
    // (_heredoc_body_beginning) — only content AFTER the first expansion is
    // emitted as heredoc_content. Track whether we've seen an expansion yet.
    let mut saw_expansion = false;
    while p.l.b < end {
        let c = peek(&p.l, 0);
        // Backslash escapes suppress expansion: \$ \` stay literal in heredoc.
        if c == b'\\' {
            let nxt = peek(&p.l, 1);
            if nxt == b'$' || nxt == b'`' || nxt == b'\\' {
                advance(&mut p.l);
                advance(&mut p.l);
                continue;
            }
            advance(&mut p.l);
            continue;
        }
        if c == b'$' || c == b'`' {
            let pre_b = p.l.b;
            let exp = parse_dollar_like(p)?;
            // Bare `$` followed by non-name (e.g. `$'` in a regex) returns a lone
            // '$' leaf, not an expansion — treat as literal content, don't split.
            if let Some(exp) = exp.filter(|exp| {
                matches!(
                    exp.r#type,
                    "simple_expansion"
                        | "expansion"
                        | "command_substitution"
                        | "arithmetic_expansion"
                )
            }) {
                if saw_expansion && pre_b > content_start {
                    out.push(mk(p, "heredoc_content", content_start, pre_b, vec![])?);
                }
                out.push(exp);
                content_start = p.l.b;
                saw_expansion = true;
            }
            continue;
        }
        advance(&mut p.l);
    }
    // Only emit heredoc_content children if there were expansions — otherwise
    // the heredoc_body is a leaf node (tree-sitter convention).
    if saw_expansion {
        out.push(mk(p, "heredoc_content", content_start, end, vec![])?);
    }
    restore_lex(&mut p.l, saved);
    Ok(out)
}

/// Maps to: CC `bashParser.ts:1989-2001` `restoreLexToByte`.
fn restore_lex_to_byte(p: &mut ParseState, target_byte: usize) {
    if p.l.byte_table.is_none() {
        byte_at(&mut p.l, 0);
    }
    let t = p.l.byte_table.as_ref().expect("built above");
    let mut lo = 0;
    let mut hi = p.l.len;
    while lo < hi {
        let m = (lo + hi) >> 1;
        if (t[m] as usize) < target_byte {
            lo = m + 1;
        } else {
            hi = m;
        }
    }
    p.l.i = lo;
    p.l.b = target_byte;
}

/// Maps to: CC `bashParser.ts:2003-2161` `parseWord`.
///
/// Parse a word-position element: bare word, string, expansion, or concatenation
/// thereof. Returns a single node; if multiple adjacent fragments, wraps in
/// concatenation.
fn parse_word<'a>(p: &mut ParseState<'a>, _ctx: Ctx) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    skip_blanks(&mut p.l);
    let mut parts = Vec::new();
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if matches!(
            c,
            b' ' | b'\t' | b'\n' | b'\r' | NONE | b'|' | b'&' | b';' | b'(' | b')'
        ) {
            break;
        }
        // < > are redirect operators unless <( >( (process substitution)
        if c == b'<' || c == b'>' {
            if peek(&p.l, 1) == b'(' {
                if let Some(ps) = parse_process_sub(p)? {
                    parts.push(ps);
                }
                continue;
            }
            break;
        }
        if c == b'"' {
            parts.push(parse_double_quoted(p)?);
            continue;
        }
        if c == b'\'' {
            let tok = next_token(&mut p.l, Ctx::Arg);
            parts.push(leaf(p, "raw_string", tok)?);
            continue;
        }
        if c == b'$' {
            let c1 = peek(&p.l, 1);
            if c1 == b'\'' {
                let tok = next_token(&mut p.l, Ctx::Arg);
                parts.push(leaf(p, "ansi_c_string", tok)?);
                continue;
            }
            if c1 == b'"' {
                // Translated string: emit $ leaf + string node
                let d_tok = Token {
                    r#type: TokenType::Dollar,
                    value: "$",
                    start: p.l.b,
                    end: p.l.b + 1,
                };
                advance(&mut p.l);
                parts.push(leaf(p, "$", d_tok)?);
                parts.push(parse_double_quoted(p)?);
                continue;
            }
            if c1 == b'`' {
                // `$` followed by backtick — tree-sitter elides the $ entirely
                // and emits just (command_substitution). Consume $ and let next
                // iteration handle the backtick.
                advance(&mut p.l);
                continue;
            }
            if let Some(exp) = parse_dollar_like(p)? {
                parts.push(exp);
            }
            continue;
        }
        if c == b'`' {
            if p.in_backtick > 0 {
                break;
            }
            if let Some(bt) = parse_backtick(p)? {
                parts.push(bt);
            }
            continue;
        }
        // Brace expression {1..5} or {a,b,c} — only if looks like one
        if c == b'{' {
            if let Some(be) = try_parse_brace_expr(p)? {
                parts.push(be);
                continue;
            }
            // SECURITY: if `{` is immediately followed by a command terminator
            // (; | & newline or EOF), it's a standalone word — don't slurp the
            // rest of the line via tryParseBraceLikeCat. `echo {;touch /tmp/evil`
            // must split on `;` so the security walker sees `touch`.
            let nc = peek(&p.l, 1);
            if matches!(nc, b';' | b'|' | b'&' | b'\n' | NONE | b')' | b' ' | b'\t') {
                let b_start = p.l.b;
                advance(&mut p.l);
                parts.push(mk(p, "word", b_start, p.l.b, vec![])?);
                continue;
            }
            // Otherwise treat { and } as word fragments
            if let Some(cat) = try_parse_brace_like_cat(p)? {
                parts.extend(cat);
                continue;
            }
        }
        // Standalone `}` in arg position is a word (e.g., `echo }foo`).
        // parseBareWord breaks on `}` so handle it here.
        if c == b'}' {
            let b_start = p.l.b;
            advance(&mut p.l);
            parts.push(mk(p, "word", b_start, p.l.b, vec![])?);
            continue;
        }
        // `[` and `]` are single-char word fragments (tree-sitter splits at
        // brackets: `[:lower:]` → `[` `:lower:` `]`, `{o[k]}` → 6 words).
        if c == b'[' || c == b']' {
            let b_start = p.l.b;
            advance(&mut p.l);
            parts.push(mk(p, "word", b_start, p.l.b, vec![])?);
            continue;
        }
        // Bare word fragment
        let Some(frag) = parse_bare_word(p)? else {
            break;
        };
        // `NN#${...}` or `NN#$(...)` → (number (expansion|command_substitution)).
        // Grammar: number can be seq(/-?(0x)?[0-9]+#/, choice(expansion, cmd_sub)).
        // `10#${cmd}` must NOT be concatenation — it's a single number node with
        // the expansion as child. Detect here: frag ends with `#`, next is $ {/(.
        if frag.r#type == "word"
            && is_base_prefix(frag.text)
            && peek(&p.l, 0) == b'$'
            && (peek(&p.l, 1) == b'{' || peek(&p.l, 1) == b'(')
        {
            if let Some(exp) = parse_dollar_like(p)? {
                // Prefix `NN#` is an anonymous pattern in grammar — only the
                // expansion/cmd_sub is a named child.
                let number = mk(p, "number", frag.start_index, exp.end_index, vec![exp])?;
                parts.push(number);
                continue;
            }
        }
        parts.push(frag);
    }
    if parts.is_empty() {
        return Ok(None);
    }
    if parts.len() == 1 {
        return Ok(parts.pop());
    }
    // Concatenation
    let first = parts[0].start_index;
    let last = parts.last().expect("parts").end_index;
    Ok(Some(mk(p, "concatenation", first, last, parts)?))
}

/// Maps to: CC `bashParser.ts:2163-2213` `parseBareWord`. CC tests the
/// number regex on `P.src.slice(startI, P.L.i)`, the same text as the bytes
/// from `start` to the lexer's offset.
fn parse_bare_word<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let start = p.l.b;
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\\' {
            if p.l.i + 1 >= p.l.len {
                // Trailing unpaired `\` at true EOF — tree-sitter emits word WITHOUT
                // the `\` plus a sibling ERROR node. Stop here; caller emits ERROR.
                break;
            }
            let nx = char_at(&p.l, p.l.i + 1);
            if nx == b'\n' || (nx == b'\r' && char_at(&p.l, p.l.i + 2) == b'\n') {
                // Line continuation BREAKS the word (tree-sitter quirk) — handles \r?\n
                break;
            }
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if matches!(
            c,
            b' ' | b'\t'
                | b'\n'
                | b'\r'
                | NONE
                | b'|'
                | b'&'
                | b';'
                | b'('
                | b')'
                | b'<'
                | b'>'
                | b'"'
                | b'\''
                | b'$'
                | b'`'
                | b'{'
                | b'}'
                | b'['
                | b']'
        ) {
            break;
        }
        advance(&mut p.l);
    }
    if p.l.b == start {
        return Ok(None);
    }
    let text = slice_bytes(p, start, p.l.b);
    let r#type = if is_signed_number(text) {
        "number"
    } else {
        "word"
    };
    Ok(Some(mk(p, r#type, start, p.l.b, vec![])?))
}

/// Maps to: CC `bashParser.ts:2215-2266` `tryParseBraceExpr`.
fn try_parse_brace_expr<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    // {N..M} where N, M are numbers or single chars
    let save = save_lex(&p.l);
    if peek(&p.l, 0) != b'{' {
        return Ok(None);
    }
    let o_start = p.l.b;
    advance(&mut p.l);
    let o_end = p.l.b;
    // First part
    let p1_start = p.l.b;
    while is_digit(peek(&p.l, 0)) || is_ident_start(peek(&p.l, 0)) {
        advance(&mut p.l);
    }
    let p1_end = p.l.b;
    if p1_end == p1_start || peek(&p.l, 0) != b'.' || peek(&p.l, 1) != b'.' {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    let dot_start = p.l.b;
    advance(&mut p.l);
    advance(&mut p.l);
    let dot_end = p.l.b;
    let p2_start = p.l.b;
    while is_digit(peek(&p.l, 0)) || is_ident_start(peek(&p.l, 0)) {
        advance(&mut p.l);
    }
    let p2_end = p.l.b;
    if p2_end == p2_start || peek(&p.l, 0) != b'}' {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    let c_start = p.l.b;
    advance(&mut p.l);
    let c_end = p.l.b;
    let p1_text = slice_bytes(p, p1_start, p1_end);
    let p2_text = slice_bytes(p, p2_start, p2_end);
    let p1_is_num = is_digits(p1_text);
    let p2_is_num = is_digits(p2_text);
    // Valid brace expression: both numbers OR both single chars. Mixed = reject.
    if p1_is_num != p2_is_num {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    // `p1Text.length` counts code units; both parts are ASCII ([0-9A-Za-z_]),
    // one unit per byte.
    if !p1_is_num && (p1_text.len() != 1 || p2_text.len() != 1) {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    let p1_type = if p1_is_num { "number" } else { "word" };
    let p2_type = if p2_is_num { "number" } else { "word" };
    let open = mk(p, "{", o_start, o_end, vec![])?;
    let first = mk(p, p1_type, p1_start, p1_end, vec![])?;
    let dots = mk(p, "..", dot_start, dot_end, vec![])?;
    let second = mk(p, p2_type, p2_start, p2_end, vec![])?;
    let close = mk(p, "}", c_start, c_end, vec![])?;
    Ok(Some(mk(
        p,
        "brace_expression",
        o_start,
        c_end,
        vec![open, first, dots, second, close],
    )?))
}

/// Maps to: CC `bashParser.ts:2268-2337` `tryParseBraceLikeCat`.
fn try_parse_brace_like_cat<'a>(p: &mut ParseState<'a>) -> PResult<Option<Vec<TsNode<'a>>>> {
    // {a,b,c} or {} → split into word fragments like tree-sitter does
    if peek(&p.l, 0) != b'{' {
        return Ok(None);
    }
    let o_start = p.l.b;
    advance(&mut p.l);
    let o_end = p.l.b;
    let mut inner = vec![mk(p, "word", o_start, o_end, vec![])?];
    while p.l.i < p.l.len {
        let bc = peek(&p.l, 0);
        // SECURITY: stop at command terminators so `{foo;rm x` splits correctly.
        if matches!(
            bc,
            b'}' | b'\n' | b';' | b'|' | b'&' | b' ' | b'\t' | b'<' | b'>' | b'(' | b')'
        ) {
            break;
        }
        // `[` and `]` are single-char words: {o[k]} → { o [ k ] }
        if bc == b'[' || bc == b']' {
            let b_start = p.l.b;
            advance(&mut p.l);
            inner.push(mk(p, "word", b_start, p.l.b, vec![])?);
            continue;
        }
        let mid_start = p.l.b;
        while p.l.i < p.l.len {
            let mc = peek(&p.l, 0);
            if matches!(
                mc,
                b'}' | b'\n'
                    | b';'
                    | b'|'
                    | b'&'
                    | b' '
                    | b'\t'
                    | b'<'
                    | b'>'
                    | b'('
                    | b')'
                    | b'['
                    | b']'
            ) {
                break;
            }
            advance(&mut p.l);
        }
        let mid_end = p.l.b;
        if mid_end > mid_start {
            let mid_text = slice_bytes(p, mid_start, mid_end);
            let mid_type = if is_signed_number(mid_text) {
                "number"
            } else {
                "word"
            };
            inner.push(mk(p, mid_type, mid_start, mid_end, vec![])?);
        } else {
            break;
        }
    }
    if peek(&p.l, 0) == b'}' {
        let c_start = p.l.b;
        advance(&mut p.l);
        inner.push(mk(p, "word", c_start, p.l.b, vec![])?);
    }
    Ok(Some(inner))
}

/// Maps to: CC `bashParser.ts:2339-2427` `parseDoubleQuoted`. CC tracks
/// `contentStartI` next to `contentStart` only to slice the text it tests; the
/// bytes from `content_start` are the same text.
fn parse_double_quoted<'a>(p: &mut ParseState<'a>) -> PResult<TsNode<'a>> {
    let q_start = p.l.b;
    advance(&mut p.l);
    let q_end = p.l.b;
    let open_q = mk(p, "\"", q_start, q_end, vec![])?;
    let mut parts = vec![open_q];
    let mut content_start = p.l.b;
    let flush_content = |p: &mut ParseState<'a>,
                         parts: &mut Vec<TsNode<'a>>,
                         content_start: usize|
     -> PResult<()> {
        if p.l.b > content_start {
            // Tree-sitter's extras rule /\s/ has higher precedence than
            // string_content (prec -1), so whitespace-only segments are elided.
            // `" ${x} "` → (string (expansion)) not (string (string_content)(expansion)(string_content)).
            // Note: this intentionally diverges from preserving all content — cc
            // tests relying on whitespace-only string_content need updating
            // (CCReconcile).
            let txt = slice_bytes(p, content_start, p.l.b);
            if !is_blank_run(txt) {
                parts.push(mk(p, "string_content", content_start, p.l.b, vec![])?);
            }
        }
        Ok(())
    };
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'"' {
            break;
        }
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'\n' {
            // Split string_content at newline
            flush_content(p, &mut parts, content_start)?;
            advance(&mut p.l);
            content_start = p.l.b;
            continue;
        }
        if c == b'$' {
            let c1 = peek(&p.l, 1);
            if c1 == b'('
                || c1 == b'{'
                || is_ident_start(c1)
                || SPECIAL_VARS.contains(&c1)
                || is_digit(c1)
            {
                flush_content(p, &mut parts, content_start)?;
                if let Some(exp) = parse_dollar_like(p)? {
                    parts.push(exp);
                }
                content_start = p.l.b;
                continue;
            }
            // Bare $ not at end-of-string: tree-sitter emits it as an anonymous
            // '$' token, which splits string_content. $ immediately before the
            // closing " is absorbed into the preceding string_content.
            if c1 != b'"' && c1 != NONE {
                flush_content(p, &mut parts, content_start)?;
                let d_s = p.l.b;
                advance(&mut p.l);
                parts.push(mk(p, "$", d_s, p.l.b, vec![])?);
                content_start = p.l.b;
                continue;
            }
        }
        if c == b'`' {
            flush_content(p, &mut parts, content_start)?;
            if let Some(bt) = parse_backtick(p)? {
                parts.push(bt);
            }
            content_start = p.l.b;
            continue;
        }
        advance(&mut p.l);
    }
    flush_content(p, &mut parts, content_start)?;
    let close = if peek(&p.l, 0) == b'"' {
        let c_start = p.l.b;
        advance(&mut p.l);
        mk(p, "\"", c_start, p.l.b, vec![])?
    } else {
        mk(p, "\"", p.l.b, p.l.b, vec![])?
    };
    let close_end = close.end_index;
    parts.push(close);
    mk(p, "string", q_start, close_end, parts)
}

/// Maps to: CC `bashParser.ts:2429-2553` `parseDollarLike`. Every branch
/// returns a node; the `| null` of CC's signature is kept.
fn parse_dollar_like<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    let c1 = peek(&p.l, 1);
    let d_start = p.l.b;
    if c1 == b'(' && peek(&p.l, 2) == b'(' {
        // $(( arithmetic ))
        advance(&mut p.l);
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "$((", d_start, p.l.b, vec![])?;
        let exprs = parse_arith_comma_list(p, "))", ArithMode::Var)?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b')' && peek(&p.l, 1) == b')' {
            let c_start = p.l.b;
            advance(&mut p.l);
            advance(&mut p.l);
            mk(p, "))", c_start, p.l.b, vec![])?
        } else {
            mk(p, "))", p.l.b, p.l.b, vec![])?
        };
        let close_end = close.end_index;
        return Ok(Some(mk(
            p,
            "arithmetic_expansion",
            d_start,
            close_end,
            nodes![open, ..exprs, close],
        )?));
    }
    if c1 == b'[' {
        // $[ arithmetic ] — legacy bash syntax, same as $((...))
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "$[", d_start, p.l.b, vec![])?;
        let exprs = parse_arith_comma_list(p, "]", ArithMode::Var)?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b']' {
            let c_start = p.l.b;
            advance(&mut p.l);
            mk(p, "]", c_start, p.l.b, vec![])?
        } else {
            mk(p, "]", p.l.b, p.l.b, vec![])?
        };
        let close_end = close.end_index;
        return Ok(Some(mk(
            p,
            "arithmetic_expansion",
            d_start,
            close_end,
            nodes![open, ..exprs, close],
        )?));
    }
    if c1 == b'(' {
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "$(", d_start, p.l.b, vec![])?;
        let mut body = parse_statements(p, Some(")"))?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b')' {
            let c_start = p.l.b;
            advance(&mut p.l);
            mk(p, ")", c_start, p.l.b, vec![])?
        } else {
            mk(p, ")", p.l.b, p.l.b, vec![])?
        };
        // $(< file) shorthand: unwrap redirected_statement → bare file_redirect
        // tree-sitter emits (command_substitution (file_redirect (word))) directly
        if body.len() == 1
            && body[0].r#type == "redirected_statement"
            && body[0].children.len() == 1
            && body[0].children[0].r#type == "file_redirect"
        {
            body = body.pop().expect("one statement").children;
        }
        let close_end = close.end_index;
        return Ok(Some(mk(
            p,
            "command_substitution",
            d_start,
            close_end,
            nodes![open, ..body, close],
        )?));
    }
    if c1 == b'{' {
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "${", d_start, p.l.b, vec![])?;
        let inner = parse_expansion_body(p)?;
        let close = if peek(&p.l, 0) == b'}' {
            let c_start = p.l.b;
            advance(&mut p.l);
            mk(p, "}", c_start, p.l.b, vec![])?
        } else {
            mk(p, "}", p.l.b, p.l.b, vec![])?
        };
        let close_end = close.end_index;
        return Ok(Some(mk(
            p,
            "expansion",
            d_start,
            close_end,
            nodes![open, ..inner, close],
        )?));
    }
    // Simple expansion $VAR or $? $$ $@ etc
    advance(&mut p.l);
    let d_end = p.l.b;
    let dollar = mk(p, "$", d_start, d_end, vec![])?;
    let nc = peek(&p.l, 0);
    // $_ is special_variable_name only when not followed by more ident chars
    if nc == b'_' && !is_ident_char(peek(&p.l, 1)) {
        let v_start = p.l.b;
        advance(&mut p.l);
        let vn = mk(p, "special_variable_name", v_start, p.l.b, vec![])?;
        return Ok(Some(mk(
            p,
            "simple_expansion",
            d_start,
            p.l.b,
            vec![dollar, vn],
        )?));
    }
    if is_ident_start(nc) {
        let v_start = p.l.b;
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        let vn = mk(p, "variable_name", v_start, p.l.b, vec![])?;
        return Ok(Some(mk(
            p,
            "simple_expansion",
            d_start,
            p.l.b,
            vec![dollar, vn],
        )?));
    }
    if is_digit(nc) {
        let v_start = p.l.b;
        advance(&mut p.l);
        let vn = mk(p, "variable_name", v_start, p.l.b, vec![])?;
        return Ok(Some(mk(
            p,
            "simple_expansion",
            d_start,
            p.l.b,
            vec![dollar, vn],
        )?));
    }
    if SPECIAL_VARS.contains(&nc) {
        let v_start = p.l.b;
        advance(&mut p.l);
        let vn = mk(p, "special_variable_name", v_start, p.l.b, vec![])?;
        return Ok(Some(mk(
            p,
            "simple_expansion",
            d_start,
            p.l.b,
            vec![dollar, vn],
        )?));
    }
    // Bare $ — just a $ leaf (tree-sitter treats trailing $ as literal)
    Ok(Some(dollar))
}

/// Maps to: CC `bashParser.ts:2555-2805` `parseExpansionBody`.
fn parse_expansion_body<'a>(p: &mut ParseState<'a>) -> PResult<Vec<TsNode<'a>>> {
    let mut out = Vec::new();
    skip_blanks(&mut p.l);
    // Bizarre cases: ${#!} ${!#} ${!##} ${!# } ${!## } all emit empty (expansion)
    // — both # and ! become anonymous nodes when only combined with each other
    // and optional trailing space before }. Note ${!##/} does NOT match (has
    // content after), so it parses normally as (special_variable_name)(regex).
    {
        let c0 = peek(&p.l, 0);
        let c1 = peek(&p.l, 1);
        if c0 == b'#' && c1 == b'!' && peek(&p.l, 2) == b'}' {
            advance(&mut p.l);
            advance(&mut p.l);
            return Ok(out);
        }
        if c0 == b'!' && c1 == b'#' {
            // ${!#} ${!##} with optional trailing space then }
            let mut j = 2;
            if peek(&p.l, j) == b'#' {
                j += 1;
            }
            if peek(&p.l, j) == b' ' {
                j += 1;
            }
            if peek(&p.l, j) == b'}' {
                for _ in 0..j {
                    advance(&mut p.l);
                }
                return Ok(out);
            }
        }
    }
    // Optional # prefix for length
    if peek(&p.l, 0) == b'#' {
        let s = p.l.b;
        advance(&mut p.l);
        out.push(mk(p, "#", s, p.l.b, vec![])?);
    }
    // Optional ! prefix for indirect expansion: ${!varname} ${!prefix*} ${!prefix@}
    // Only when followed by an identifier — ${!} alone is special var $!
    // Also = ~ prefixes (zsh-style ${=var} ${~var})
    let pc = peek(&p.l, 0);
    if (pc == b'!' || pc == b'=' || pc == b'~')
        && (is_ident_start(peek(&p.l, 1)) || is_digit(peek(&p.l, 1)))
    {
        let s = p.l.b;
        advance(&mut p.l);
        out.push(mk(p, ascii(pc), s, p.l.b, vec![])?);
    }
    skip_blanks(&mut p.l);
    // Variable name
    if is_ident_start(peek(&p.l, 0)) {
        let s = p.l.b;
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        out.push(mk(p, "variable_name", s, p.l.b, vec![])?);
    } else if is_digit(peek(&p.l, 0)) {
        let s = p.l.b;
        while is_digit(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        out.push(mk(p, "variable_name", s, p.l.b, vec![])?);
    } else if SPECIAL_VARS.contains(&peek(&p.l, 0)) {
        let s = p.l.b;
        advance(&mut p.l);
        out.push(mk(p, "special_variable_name", s, p.l.b, vec![])?);
    }
    // Optional subscript [idx] — parsed arithmetically
    if peek(&p.l, 0) == b'[' {
        // CC's `varNode = out[out.length - 1]`, replaced in place below
        let br_open = p.l.b;
        advance(&mut p.l);
        let br_open_node = mk(p, "[", br_open, p.l.b, vec![])?;
        let idx = parse_subscript_index_inline(p)?;
        skip_blanks(&mut p.l);
        let br_close = p.l.b;
        if peek(&p.l, 0) == b']' {
            advance(&mut p.l);
        }
        let br_close_node = mk(p, "]", br_close, p.l.b, vec![])?;
        if let Some(var_node) = out.pop() {
            let var_start = var_node.start_index;
            let kids = match idx {
                Some(idx) => vec![var_node, br_open_node, idx, br_close_node],
                None => vec![var_node, br_open_node, br_close_node],
            };
            out.push(mk(p, "subscript", var_start, p.l.b, kids)?);
        }
    }
    skip_blanks(&mut p.l);
    // Trailing * or @ for indirect expansion (${!prefix*} ${!prefix@}) or
    // @operator for parameter transformation (${var@U} ${var@Q}) — anonymous
    let tc = peek(&p.l, 0);
    if (tc == b'*' || tc == b'@') && peek(&p.l, 1) == b'}' {
        let s = p.l.b;
        advance(&mut p.l);
        out.push(mk(p, ascii(tc), s, p.l.b, vec![])?);
        return Ok(out);
    }
    if tc == b'@' && is_ident_start(peek(&p.l, 1)) {
        // ${var@U} transformation — @ is anonymous, consume op char(s)
        let s = p.l.b;
        advance(&mut p.l);
        out.push(mk(p, "@", s, p.l.b, vec![])?);
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        return Ok(out);
    }
    // Operator :- := :? :+ - = ? + # ## % %% / // ^ ^^ , ,, etc.
    let c = peek(&p.l, 0);
    // Bare `:` substring operator ${var:off:len} — offset and length parsed
    // arithmetically. Must come BEFORE the generic operator handling so `(` after
    // `:` goes to parenthesized_expression not the array path. `:-` `:=` `:?`
    // `:+` (no space) remain default-value operators; `: -1` (with space before
    // -1) is substring with negative offset.
    if c == b':' {
        let c1 = peek(&p.l, 1);
        // `:\n` or `:}` — empty substring expansion, emits nothing (variable_name only)
        if c1 == b'\n' || c1 == b'}' {
            advance(&mut p.l);
            while peek(&p.l, 0) == b'\n' {
                advance(&mut p.l);
            }
            return Ok(out);
        }
        if c1 != b'-' && c1 != b'=' && c1 != b'?' && c1 != b'+' {
            advance(&mut p.l);
            skip_blanks(&mut p.l);
            // Offset — arithmetic. `-N` at top level is a single number node per
            // tree-sitter; inside parens it's unary_expression(number).
            let off_c = peek(&p.l, 0);
            let off = if off_c == b'-' && is_digit(peek(&p.l, 1)) {
                let ns = p.l.b;
                advance(&mut p.l);
                while is_digit(peek(&p.l, 0)) {
                    advance(&mut p.l);
                }
                Some(mk(p, "number", ns, p.l.b, vec![])?)
            } else {
                parse_arith_expr(p, ":}", ArithMode::Var)?
            };
            if let Some(off) = off {
                out.push(off);
            }
            skip_blanks(&mut p.l);
            if peek(&p.l, 0) == b':' {
                advance(&mut p.l);
                skip_blanks(&mut p.l);
                let len_c = peek(&p.l, 0);
                let len = if len_c == b'-' && is_digit(peek(&p.l, 1)) {
                    let ns = p.l.b;
                    advance(&mut p.l);
                    while is_digit(peek(&p.l, 0)) {
                        advance(&mut p.l);
                    }
                    Some(mk(p, "number", ns, p.l.b, vec![])?)
                } else {
                    parse_arith_expr(p, "}", ArithMode::Var)?
                };
                if let Some(len) = len {
                    out.push(len);
                }
            }
            return Ok(out);
        }
    }
    if matches!(
        c,
        b':' | b'#' | b'%' | b'/' | b'^' | b',' | b'-' | b'=' | b'?' | b'+'
    ) {
        let s = p.l.b;
        let c1 = peek(&p.l, 1);
        // CC's `c + c1` and `c + c` are the two ASCII characters just consumed.
        let op = if c == b':' && (c1 == b'-' || c1 == b'=' || c1 == b'?' || c1 == b'+') {
            advance(&mut p.l);
            advance(&mut p.l);
            slice_bytes(p, s, p.l.b)
        } else if matches!(c, b'#' | b'%' | b'/' | b'^' | b',') && c1 == c {
            // Doubled operators: ## %% // ^^ ,,
            advance(&mut p.l);
            advance(&mut p.l);
            slice_bytes(p, s, p.l.b)
        } else {
            advance(&mut p.l);
            ascii(c)
        };
        out.push(mk(p, op, s, p.l.b, vec![])?);
        // Rest is the default/replacement — parse as word or regex until }
        // Pattern-matching operators (# ## % %% / // ^ ^^ , ,,) emit regex;
        // value-substitution operators (:- := :? :+ - = ? + :) emit word.
        // `/` and `//` split at next `/` into (regex)+(word) for pat/repl.
        let is_pattern = matches!(
            op,
            "#" | "##" | "%" | "%%" | "/" | "//" | "^" | "^^" | "," | ",,"
        );
        if op == "/" || op == "//" {
            // Optional /# or /% anchor prefix — anonymous node
            let ac = peek(&p.l, 0);
            if ac == b'#' || ac == b'%' {
                let a_start = p.l.b;
                advance(&mut p.l);
                out.push(mk(p, ascii(ac), a_start, p.l.b, vec![])?);
            }
            // Pattern: per grammar _expansion_regex_replacement, pattern is
            // choice(regex, string, cmd_sub, seq(string, regex)). If it STARTS
            // with ", emit (string) and any trailing chars become (regex).
            // `${v//"${old}"/}` → (string(expansion)); `${v//"${c}"\//}` →
            // (string)(regex).
            if peek(&p.l, 0) == b'"' {
                out.push(parse_double_quoted(p)?);
                if let Some(tail) = parse_expansion_rest(p, "regex", true)? {
                    out.push(tail);
                }
            } else if let Some(regex) = parse_expansion_rest(p, "regex", true)? {
                out.push(regex);
            }
            if peek(&p.l, 0) == b'/' {
                let sep_start = p.l.b;
                advance(&mut p.l);
                out.push(mk(p, "/", sep_start, p.l.b, vec![])?);
                // Replacement: per grammar, choice includes `seq(cmd_sub, word)`
                // which emits TWO siblings (not concatenation). Also `(` at start
                // of replacement is a regular word char, NOT array — unlike `:-`
                // default-value context. `${v/(/(Gentoo ${x}, }` replacement
                // `(Gentoo ${x}, ` is (concatenation (word)(expansion)(word)).
                if let Some(repl) = parse_expansion_rest(p, "replword", false)? {
                    // seq(cmd_sub, word) special case → siblings. Detected when
                    // replacement is a concatenation of exactly 2 parts with first
                    // being command_substitution.
                    if repl.r#type == "concatenation"
                        && repl.children.len() == 2
                        && repl.children[0].r#type == "command_substitution"
                    {
                        out.extend(repl.children);
                    } else {
                        out.push(repl);
                    }
                }
            }
        } else if matches!(op, "#" | "##" | "%" | "%%") {
            // Pattern-removal: per grammar _expansion_regex, pattern is
            // repeat(choice(regex, string, raw_string, ')')). Each quote/string
            // is a SIBLING, not absorbed into one regex. `${f%'str'*}` →
            // (raw_string)(regex); `${f/'str'*}` (slash) stays single regex.
            out.extend(parse_expansion_regex_segmented(p)?);
        } else if let Some(rest) =
            parse_expansion_rest(p, if is_pattern { "regex" } else { "word" }, false)?
        {
            out.push(rest);
        }
    }
    Ok(out)
}

/// Maps to: CC `bashParser.ts:2807-3031` `parseExpansionRest`.
fn parse_expansion_rest<'a>(
    p: &mut ParseState<'a>,
    node_type: &str,
    stop_at_slash: bool,
) -> PResult<Option<TsNode<'a>>> {
    // Don't skipBlanks — `${var:- }` space IS the word. Stop at } or newline
    // (`${var:\n}` emits no word). stopAtSlash=true stops at `/` for pat/repl
    // split in ${var/pat/repl}. nodeType 'replword' is word-mode for the
    // replacement in `/` `//` — same as 'word' but `(` is NOT array.
    let start = p.l.b;
    // Value-substitution RHS starting with `(` parses as array: ${var:-(x)} →
    // (expansion (variable_name) (array (word))). Only for 'word' context (not
    // pattern-matching operators which emit regex, and not 'replword' where `(`
    // is a regular char per grammar `_expansion_regex_replacement`).
    if node_type == "word" && peek(&p.l, 0) == b'(' {
        advance(&mut p.l);
        let open = mk(p, "(", start, p.l.b, vec![])?;
        let mut elems = vec![open];
        while p.l.i < p.l.len {
            skip_blanks(&mut p.l);
            let c = peek(&p.l, 0);
            if c == b')' || c == b'}' || c == b'\n' || c == NONE {
                break;
            }
            let w_start = p.l.b;
            while p.l.i < p.l.len {
                let wc = peek(&p.l, 0);
                if matches!(wc, b')' | b'}' | b' ' | b'\t' | b'\n' | NONE) {
                    break;
                }
                advance(&mut p.l);
            }
            if p.l.b > w_start {
                elems.push(mk(p, "word", w_start, p.l.b, vec![])?);
            } else {
                break;
            }
        }
        if peek(&p.l, 0) == b')' {
            let c_start = p.l.b;
            advance(&mut p.l);
            elems.push(mk(p, ")", c_start, p.l.b, vec![])?);
        }
        while peek(&p.l, 0) == b'\n' {
            advance(&mut p.l);
        }
        return Ok(Some(mk(p, "array", start, p.l.b, elems)?));
    }
    // REGEX mode: flat single-span scan. Quotes are opaque (skipped past so
    // `/` inside them doesn't break stopAtSlash), but NOT emitted as separate
    // nodes — the entire range becomes one regex node.
    if node_type == "regex" {
        let mut brace_depth = 0;
        while p.l.i < p.l.len {
            let c = peek(&p.l, 0);
            if c == b'\n' {
                break;
            }
            if brace_depth == 0 {
                if c == b'}' {
                    break;
                }
                if stop_at_slash && c == b'/' {
                    break;
                }
            }
            if c == b'\\' && p.l.i + 1 < p.l.len {
                advance(&mut p.l);
                advance(&mut p.l);
                continue;
            }
            if c == b'"' || c == b'\'' {
                advance(&mut p.l);
                while p.l.i < p.l.len && peek(&p.l, 0) != c {
                    if peek(&p.l, 0) == b'\\' && p.l.i + 1 < p.l.len {
                        advance(&mut p.l);
                    }
                    advance(&mut p.l);
                }
                if peek(&p.l, 0) == c {
                    advance(&mut p.l);
                }
                continue;
            }
            // Skip past nested ${...} $(...) $[...] so their } / don't terminate us
            if c == b'$' {
                let c1 = peek(&p.l, 1);
                if c1 == b'{' {
                    let mut d = 0;
                    advance(&mut p.l);
                    advance(&mut p.l);
                    d += 1;
                    while p.l.i < p.l.len && d > 0 {
                        let nc = peek(&p.l, 0);
                        if nc == b'{' {
                            d += 1;
                        } else if nc == b'}' {
                            d -= 1;
                        }
                        advance(&mut p.l);
                    }
                    continue;
                }
                if c1 == b'(' {
                    let mut d = 0;
                    advance(&mut p.l);
                    advance(&mut p.l);
                    d += 1;
                    while p.l.i < p.l.len && d > 0 {
                        let nc = peek(&p.l, 0);
                        if nc == b'(' {
                            d += 1;
                        } else if nc == b')' {
                            d -= 1;
                        }
                        advance(&mut p.l);
                    }
                    continue;
                }
            }
            if c == b'{' {
                brace_depth += 1;
            } else if c == b'}' && brace_depth > 0 {
                brace_depth -= 1;
            }
            advance(&mut p.l);
        }
        let end = p.l.b;
        while peek(&p.l, 0) == b'\n' {
            advance(&mut p.l);
        }
        if end == start {
            return Ok(None);
        }
        return Ok(Some(mk(p, "regex", start, end, vec![])?));
    }
    // WORD mode: segmenting parser — recognize nested ${...}, $(...), $'...',
    // "...", '...', $ident, <(...)/>(...); bare chars accumulate into word
    // segments. Multiple parts → wrapped in concatenation.
    let mut parts = Vec::new();
    let mut seg_start = p.l.b;
    let mut brace_depth = 0;
    let flush_seg =
        |p: &mut ParseState<'a>, parts: &mut Vec<TsNode<'a>>, seg_start: usize| -> PResult<()> {
            if p.l.b > seg_start {
                parts.push(mk(p, "word", seg_start, p.l.b, vec![])?);
            }
            Ok(())
        };
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\n' {
            break;
        }
        if brace_depth == 0 {
            if c == b'}' {
                break;
            }
            if stop_at_slash && c == b'/' {
                break;
            }
        }
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        let c1 = peek(&p.l, 1);
        if c == b'$' {
            if c1 == b'{' || c1 == b'(' || c1 == b'[' {
                flush_seg(p, &mut parts, seg_start)?;
                if let Some(exp) = parse_dollar_like(p)? {
                    parts.push(exp);
                }
                seg_start = p.l.b;
                continue;
            }
            if c1 == b'\'' {
                // $'...' ANSI-C string
                flush_seg(p, &mut parts, seg_start)?;
                let a_start = p.l.b;
                advance(&mut p.l);
                advance(&mut p.l);
                while p.l.i < p.l.len && peek(&p.l, 0) != b'\'' {
                    if peek(&p.l, 0) == b'\\' && p.l.i + 1 < p.l.len {
                        advance(&mut p.l);
                    }
                    advance(&mut p.l);
                }
                if peek(&p.l, 0) == b'\'' {
                    advance(&mut p.l);
                }
                parts.push(mk(p, "ansi_c_string", a_start, p.l.b, vec![])?);
                seg_start = p.l.b;
                continue;
            }
            if is_ident_start(c1) || is_digit(c1) || SPECIAL_VARS.contains(&c1) {
                flush_seg(p, &mut parts, seg_start)?;
                if let Some(exp) = parse_dollar_like(p)? {
                    parts.push(exp);
                }
                seg_start = p.l.b;
                continue;
            }
        }
        if c == b'"' {
            flush_seg(p, &mut parts, seg_start)?;
            parts.push(parse_double_quoted(p)?);
            seg_start = p.l.b;
            continue;
        }
        if c == b'\'' {
            flush_seg(p, &mut parts, seg_start)?;
            let r_start = p.l.b;
            advance(&mut p.l);
            while p.l.i < p.l.len && peek(&p.l, 0) != b'\'' {
                advance(&mut p.l);
            }
            if peek(&p.l, 0) == b'\'' {
                advance(&mut p.l);
            }
            parts.push(mk(p, "raw_string", r_start, p.l.b, vec![])?);
            seg_start = p.l.b;
            continue;
        }
        if (c == b'<' || c == b'>') && c1 == b'(' {
            flush_seg(p, &mut parts, seg_start)?;
            if let Some(ps) = parse_process_sub(p)? {
                parts.push(ps);
            }
            seg_start = p.l.b;
            continue;
        }
        if c == b'`' {
            flush_seg(p, &mut parts, seg_start)?;
            if let Some(bt) = parse_backtick(p)? {
                parts.push(bt);
            }
            seg_start = p.l.b;
            continue;
        }
        // Brace tracking so nested {a,b} brace-expansion chars don't prematurely
        // terminate (rare, but the `?` in `${cond}? (` should be treated as word).
        if c == b'{' {
            brace_depth += 1;
        } else if c == b'}' && brace_depth > 0 {
            brace_depth -= 1;
        }
        advance(&mut p.l);
    }
    flush_seg(p, &mut parts, seg_start)?;
    // Consume trailing newlines before } so caller sees }
    while peek(&p.l, 0) == b'\n' {
        advance(&mut p.l);
    }
    // Tree-sitter skips leading whitespace (extras) in expansion RHS when
    // there's content after: `${2+ ${2}}` → just (expansion). But `${v:- }`
    // (space-only RHS) keeps the space as (word). So drop leading whitespace-
    // only word segment if it's NOT the only part.
    if parts.len() > 1 && parts[0].r#type == "word" && is_blank_run(parts[0].text) {
        parts.remove(0);
    }
    if parts.is_empty() {
        return Ok(None);
    }
    if parts.len() == 1 {
        return Ok(parts.pop());
    }
    // Multiple parts: wrap in concatenation (word mode keeps concat wrapping;
    // regex mode also concats per tree-sitter for mixed quote+glob patterns).
    let first = parts[0].start_index;
    let last = parts.last().expect("parts").end_index;
    Ok(Some(mk(p, "concatenation", first, last, parts)?))
}

/// Maps to: CC `bashParser.ts:3033-3099` `parseExpansionRegexSegmented`.
///
/// Pattern for # ## % %% operators — per grammar _expansion_regex:
/// repeat(choice(regex, string, raw_string, ')', /\s+/→regex)). Each quote
/// becomes a SIBLING node, not absorbed. `${f%'str'*}` → (raw_string)(regex).
fn parse_expansion_regex_segmented<'a>(p: &mut ParseState<'a>) -> PResult<Vec<TsNode<'a>>> {
    let mut out = Vec::new();
    let mut seg_start = p.l.b;
    let flush_regex =
        |p: &mut ParseState<'a>, out: &mut Vec<TsNode<'a>>, seg_start: usize| -> PResult<()> {
            if p.l.b > seg_start {
                out.push(mk(p, "regex", seg_start, p.l.b, vec![])?);
            }
            Ok(())
        };
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'}' || c == b'\n' {
            break;
        }
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'"' {
            flush_regex(p, &mut out, seg_start)?;
            out.push(parse_double_quoted(p)?);
            seg_start = p.l.b;
            continue;
        }
        if c == b'\'' {
            flush_regex(p, &mut out, seg_start)?;
            let r_start = p.l.b;
            advance(&mut p.l);
            while p.l.i < p.l.len && peek(&p.l, 0) != b'\'' {
                advance(&mut p.l);
            }
            if peek(&p.l, 0) == b'\'' {
                advance(&mut p.l);
            }
            out.push(mk(p, "raw_string", r_start, p.l.b, vec![])?);
            seg_start = p.l.b;
            continue;
        }
        // Nested ${...} $(...) — opaque scan so their } doesn't terminate us
        if c == b'$' {
            let c1 = peek(&p.l, 1);
            if c1 == b'{' {
                let mut d = 1;
                advance(&mut p.l);
                advance(&mut p.l);
                while p.l.i < p.l.len && d > 0 {
                    let nc = peek(&p.l, 0);
                    if nc == b'{' {
                        d += 1;
                    } else if nc == b'}' {
                        d -= 1;
                    }
                    advance(&mut p.l);
                }
                continue;
            }
            if c1 == b'(' {
                let mut d = 1;
                advance(&mut p.l);
                advance(&mut p.l);
                while p.l.i < p.l.len && d > 0 {
                    let nc = peek(&p.l, 0);
                    if nc == b'(' {
                        d += 1;
                    } else if nc == b')' {
                        d -= 1;
                    }
                    advance(&mut p.l);
                }
                continue;
            }
        }
        advance(&mut p.l);
    }
    flush_regex(p, &mut out, seg_start)?;
    while peek(&p.l, 0) == b'\n' {
        advance(&mut p.l);
    }
    Ok(out)
}

/// Maps to: CC `bashParser.ts:3101-3150` `parseBacktick`.
fn parse_backtick<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    let start = p.l.b;
    advance(&mut p.l);
    let open = mk(p, "`", start, p.l.b, vec![])?;
    p.in_backtick += 1;
    // Parse statements inline — stop at closing backtick
    let mut body = Vec::new();
    loop {
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b'`' || peek(&p.l, 0) == NONE {
            break;
        }
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Eof || t.r#type == TokenType::Backtick {
            restore_lex(&mut p.l, save);
            break;
        }
        if t.r#type == TokenType::Newline {
            continue;
        }
        restore_lex(&mut p.l, save);
        let Some(stmt) = parse_and_or(p)? else {
            break;
        };
        body.push(stmt);
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b'`' {
            break;
        }
        let save2 = save_lex(&p.l);
        let sep = next_token(&mut p.l, Ctx::Cmd);
        if sep.r#type == TokenType::Op && (sep.value == ";" || sep.value == "&") {
            body.push(leaf(p, sep.value, sep)?);
        } else if sep.r#type != TokenType::Newline {
            restore_lex(&mut p.l, save2);
        }
    }
    p.in_backtick -= 1;
    let close = if peek(&p.l, 0) == b'`' {
        let c_start = p.l.b;
        advance(&mut p.l);
        mk(p, "`", c_start, p.l.b, vec![])?
    } else {
        mk(p, "`", p.l.b, p.l.b, vec![])?
    };
    // Empty backticks (whitespace/newline only) are elided entirely by
    // tree-sitter — used as a line-continuation hack: "foo"`<newline>`"bar"
    // → (concatenation (string) (string)) with no command_substitution.
    if body.is_empty() {
        return Ok(None);
    }
    let close_end = close.end_index;
    Ok(Some(mk(
        p,
        "command_substitution",
        start,
        close_end,
        nodes![open, ..body, close],
    )?))
}

/// Maps to: CC `bashParser.ts:3152-3187` `parseIf`.
fn parse_if<'a>(p: &mut ParseState<'a>, if_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let if_kw = leaf(p, "if", if_tok)?;
    let if_start = if_kw.start_index;
    let mut kids = vec![if_kw];
    let cond = parse_statements(p, None)?;
    kids.extend(cond);
    consume_keyword(p, "then", &mut kids)?;
    let body = parse_statements(p, None)?;
    kids.extend(body);
    loop {
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Cmd);
        if t.r#type == TokenType::Word && t.value == "elif" {
            let e_kw = leaf(p, "elif", t)?;
            let e_start = e_kw.start_index;
            let e_cond = parse_statements(p, None)?;
            let mut e_kids = nodes![e_kw, ..e_cond];
            consume_keyword(p, "then", &mut e_kids)?;
            let e_body = parse_statements(p, None)?;
            e_kids.extend(e_body);
            let last = e_kids.last().expect("elif").end_index;
            kids.push(mk(p, "elif_clause", e_start, last, e_kids)?);
        } else if t.r#type == TokenType::Word && t.value == "else" {
            let el_kw = leaf(p, "else", t)?;
            let el_body = parse_statements(p, None)?;
            let last = el_body
                .last()
                .map_or(el_kw.end_index, |last| last.end_index);
            let el_start = el_kw.start_index;
            kids.push(mk(
                p,
                "else_clause",
                el_start,
                last,
                nodes![el_kw, ..el_body],
            )?);
        } else {
            restore_lex(&mut p.l, save);
            break;
        }
    }
    consume_keyword(p, "fi", &mut kids)?;
    let last = kids.last().expect("if").end_index;
    mk(p, "if_statement", if_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3189-3198` `parseWhile`.
fn parse_while<'a>(p: &mut ParseState<'a>, kw_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let kw = leaf(p, kw_tok.value, kw_tok)?;
    let kw_start = kw.start_index;
    let mut kids = vec![kw];
    let cond = parse_statements(p, None)?;
    kids.extend(cond);
    if let Some(dg) = parse_do_group(p)? {
        kids.push(dg);
    }
    let last = kids.last().expect("while").end_index;
    mk(p, "while_statement", kw_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3200-3304` `parseFor`.
fn parse_for<'a>(p: &mut ParseState<'a>, for_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let for_kw = leaf(p, for_tok.value, for_tok)?;
    let for_start = for_kw.start_index;
    skip_blanks(&mut p.l);
    // C-style for (( ; ; )) — only for `for`, not `select`
    if for_tok.value == "for" && peek(&p.l, 0) == b'(' && peek(&p.l, 1) == b'(' {
        let o_start = p.l.b;
        advance(&mut p.l);
        advance(&mut p.l);
        let open = mk(p, "((", o_start, p.l.b, vec![])?;
        let mut kids = vec![for_kw, open];
        // init; cond; update — all three use 'assign' mode so `c = expr` emits
        // variable_assignment, while bare idents (c in `c<=5`) → word. Each
        // clause may be a comma-separated list.
        for k in 0..3 {
            skip_blanks(&mut p.l);
            let es = parse_arith_comma_list(p, if k < 2 { ";" } else { "))" }, ArithMode::Assign)?;
            kids.extend(es);
            if k < 2 && peek(&p.l, 0) == b';' {
                let s = p.l.b;
                advance(&mut p.l);
                kids.push(mk(p, ";", s, p.l.b, vec![])?);
            }
        }
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b')' && peek(&p.l, 1) == b')' {
            let c_start = p.l.b;
            advance(&mut p.l);
            advance(&mut p.l);
            kids.push(mk(p, "))", c_start, p.l.b, vec![])?);
        }
        // Optional ; or newline
        let save = save_lex(&p.l);
        let sep = next_token(&mut p.l, Ctx::Cmd);
        if sep.r#type == TokenType::Op && sep.value == ";" {
            kids.push(leaf(p, ";", sep)?);
        } else if sep.r#type != TokenType::Newline {
            restore_lex(&mut p.l, save);
        }
        if let Some(dg) = parse_do_group(p)? {
            kids.push(dg);
        } else {
            // C-style for can also use `{ ... }` body instead of `do ... done`
            skip_newlines(p);
            skip_blanks(&mut p.l);
            if peek(&p.l, 0) == b'{' {
                let b_open = p.l.b;
                advance(&mut p.l);
                let brace = mk(p, "{", b_open, p.l.b, vec![])?;
                let body = parse_statements(p, Some("}"))?;
                let b_close = if peek(&p.l, 0) == b'}' {
                    let cs = p.l.b;
                    advance(&mut p.l);
                    mk(p, "}", cs, p.l.b, vec![])?
                } else {
                    mk(p, "}", p.l.b, p.l.b, vec![])?
                };
                let (brace_start, close_end) = (brace.start_index, b_close.end_index);
                kids.push(mk(
                    p,
                    "compound_statement",
                    brace_start,
                    close_end,
                    nodes![brace, ..body, b_close],
                )?);
            }
        }
        let last = kids.last().expect("for").end_index;
        return mk(p, "c_style_for_statement", for_start, last, kids);
    }
    // Regular for VAR in words; do ... done
    let mut kids = vec![for_kw];
    let var_tok = next_token(&mut p.l, Ctx::Arg);
    kids.push(mk(p, "variable_name", var_tok.start, var_tok.end, vec![])?);
    skip_blanks(&mut p.l);
    let save = save_lex(&p.l);
    let in_tok = next_token(&mut p.l, Ctx::Arg);
    if in_tok.r#type == TokenType::Word && in_tok.value == "in" {
        kids.push(leaf(p, "in", in_tok)?);
        loop {
            skip_blanks(&mut p.l);
            let c = peek(&p.l, 0);
            if c == b';' || c == b'\n' || c == NONE {
                break;
            }
            let Some(w) = parse_word(p, Ctx::Arg)? else {
                break;
            };
            kids.push(w);
        }
    } else {
        restore_lex(&mut p.l, save);
    }
    // Separator
    let save2 = save_lex(&p.l);
    let sep = next_token(&mut p.l, Ctx::Cmd);
    if sep.r#type == TokenType::Op && sep.value == ";" {
        kids.push(leaf(p, ";", sep)?);
    } else if sep.r#type != TokenType::Newline {
        restore_lex(&mut p.l, save2);
    }
    if let Some(dg) = parse_do_group(p)? {
        kids.push(dg);
    }
    let last = kids.last().expect("for").end_index;
    mk(p, "for_statement", for_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3306-3320` `parseDoGroup`.
fn parse_do_group<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    skip_newlines(p);
    let save = save_lex(&p.l);
    let do_tok = next_token(&mut p.l, Ctx::Cmd);
    if do_tok.r#type != TokenType::Word || do_tok.value != "do" {
        restore_lex(&mut p.l, save);
        return Ok(None);
    }
    let do_kw = leaf(p, "do", do_tok)?;
    let do_start = do_kw.start_index;
    let body = parse_statements(p, None)?;
    let mut kids = nodes![do_kw, ..body];
    consume_keyword(p, "done", &mut kids)?;
    let last = kids.last().expect("do").end_index;
    Ok(Some(mk(p, "do_group", do_start, last, kids)?))
}

/// Maps to: CC `bashParser.ts:3322-3348` `parseCase`.
fn parse_case<'a>(p: &mut ParseState<'a>, case_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let case_kw = leaf(p, "case", case_tok)?;
    let case_start = case_kw.start_index;
    let mut kids = vec![case_kw];
    skip_blanks(&mut p.l);
    if let Some(word) = parse_word(p, Ctx::Arg)? {
        kids.push(word);
    }
    skip_blanks(&mut p.l);
    consume_keyword(p, "in", &mut kids)?;
    skip_newlines(p);
    loop {
        skip_blanks(&mut p.l);
        skip_newlines(p);
        let save = save_lex(&p.l);
        let t = next_token(&mut p.l, Ctx::Arg);
        if t.r#type == TokenType::Word && t.value == "esac" {
            kids.push(leaf(p, "esac", t)?);
            break;
        }
        if t.r#type == TokenType::Eof {
            break;
        }
        restore_lex(&mut p.l, save);
        let Some(item) = parse_case_item(p)? else {
            break;
        };
        kids.push(item);
    }
    let last = kids.last().expect("case").end_index;
    mk(p, "case_statement", case_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3350-3439` `parseCaseItem`.
fn parse_case_item<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    let start = p.l.b;
    let mut kids = Vec::new();
    // Optional leading '(' before pattern — bash allows (pattern) syntax
    if peek(&p.l, 0) == b'(' {
        let s = p.l.b;
        advance(&mut p.l);
        kids.push(mk(p, "(", s, p.l.b, vec![])?);
    }
    // Pattern(s)
    let mut is_first_alt = true;
    loop {
        skip_blanks(&mut p.l);
        let c = peek(&p.l, 0);
        if c == b')' || c == NONE {
            break;
        }
        let pats = parse_case_pattern(p)?;
        if pats.is_empty() {
            break;
        }
        // tree-sitter quirk: first alternative with quotes is inlined as flat
        // siblings; subsequent alternatives are wrapped in (concatenation) with
        // `word` instead of `extglob_pattern` for bare segments.
        if !is_first_alt && pats.len() > 1 {
            let mut rewritten = Vec::with_capacity(pats.len());
            for pat in pats {
                rewritten.push(if pat.r#type == "extglob_pattern" {
                    mk(p, "word", pat.start_index, pat.end_index, vec![])?
                } else {
                    pat
                });
            }
            let first = rewritten[0].start_index;
            let last = rewritten.last().expect("patterns").end_index;
            kids.push(mk(p, "concatenation", first, last, rewritten)?);
        } else {
            kids.extend(pats);
        }
        is_first_alt = false;
        skip_blanks(&mut p.l);
        // \<newline> line continuation between alternatives
        if peek(&p.l, 0) == b'\\' && peek(&p.l, 1) == b'\n' {
            advance(&mut p.l);
            advance(&mut p.l);
            skip_blanks(&mut p.l);
        }
        if peek(&p.l, 0) == b'|' {
            let s = p.l.b;
            advance(&mut p.l);
            kids.push(mk(p, "|", s, p.l.b, vec![])?);
            // \<newline> after | is also a line continuation
            if peek(&p.l, 0) == b'\\' && peek(&p.l, 1) == b'\n' {
                advance(&mut p.l);
                advance(&mut p.l);
            }
        } else {
            break;
        }
    }
    if peek(&p.l, 0) == b')' {
        let s = p.l.b;
        advance(&mut p.l);
        kids.push(mk(p, ")", s, p.l.b, vec![])?);
    }
    let body = parse_statements(p, None)?;
    let body_len = body.len();
    kids.extend(body);
    let save = save_lex(&p.l);
    let term = next_token(&mut p.l, Ctx::Cmd);
    if term.r#type == TokenType::Op && matches!(term.value, ";;" | ";&" | ";;&") {
        kids.push(leaf(p, term.value, term)?);
    } else {
        restore_lex(&mut p.l, save);
    }
    if kids.is_empty() {
        return Ok(None);
    }
    // tree-sitter quirk: case_item with EMPTY body and a single pattern matching
    // extglob-operator-char-prefix (no actual glob metachars) downgrades to word.
    // `-o) owner=$2 ;;` (has body) → extglob_pattern; `-g) ;;` (empty) → word.
    if body_len == 0 {
        for i in 0..kids.len() {
            if kids[i].r#type != "extglob_pattern" {
                continue;
            }
            let text = slice_bytes(p, kids[i].start_index, kids[i].end_index);
            if starts_with_extglob_operator(text) && !has_glob_or_paren(text) {
                kids[i] = mk(p, "word", kids[i].start_index, kids[i].end_index, vec![])?;
            }
        }
    }
    let last = kids.last().expect("case item").end_index;
    Ok(Some(mk(p, "case_item", start, last, kids)?))
}

/// Maps to: CC `bashParser.ts:3441-3520` `parseCasePattern`. CC tests its
/// regexes on `P.src.slice(startI, P.L.i)`, the same text as the bytes from
/// `start` to the lexer's offset.
fn parse_case_pattern<'a>(p: &mut ParseState<'a>) -> PResult<Vec<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    let save = save_lex(&p.l);
    let start = p.l.b;
    let mut paren_depth = 0;
    let mut has_dollar = false;
    let mut has_bracket_outside_paren = false;
    let mut has_quote = false;
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\\' && p.l.i + 1 < p.l.len {
            // Escaped char — consume both (handles `bar\ baz` as single pattern)
            // \<newline> is a line continuation; eat it but stay in pattern.
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'"' || c == b'\'' {
            has_quote = true;
            // Skip past the quoted segment so its content (spaces, |, etc.) doesn't
            // break the peek-ahead scan.
            advance(&mut p.l);
            while p.l.i < p.l.len && peek(&p.l, 0) != c {
                if peek(&p.l, 0) == b'\\' && p.l.i + 1 < p.l.len {
                    advance(&mut p.l);
                }
                advance(&mut p.l);
            }
            if peek(&p.l, 0) == c {
                advance(&mut p.l);
            }
            continue;
        }
        // Paren counting: any ( inside pattern opens a scope; don't break at ) or |
        // until balanced. Handles extglob *(a|b) and nested shapes *([0-9])([0-9]).
        if c == b'(' {
            paren_depth += 1;
            advance(&mut p.l);
            continue;
        }
        if paren_depth > 0 {
            if c == b')' {
                paren_depth -= 1;
                advance(&mut p.l);
                continue;
            }
            if c == b'\n' {
                break;
            }
            advance(&mut p.l);
            continue;
        }
        if c == b')' || c == b'|' || c == b' ' || c == b'\t' || c == b'\n' {
            break;
        }
        if c == b'$' {
            has_dollar = true;
        }
        if c == b'[' {
            has_bracket_outside_paren = true;
        }
        advance(&mut p.l);
    }
    if p.l.b == start {
        return Ok(vec![]);
    }
    let text = slice_bytes(p, start, p.l.b);
    let has_extglob_paren = has_extglob_paren(text);
    // Quoted segments in pattern: tree-sitter splits at quote boundaries into
    // multiple sibling nodes. `*"foo"*` → (extglob_pattern)(string)(extglob_pattern).
    // Re-scan with a segmenting pass.
    if has_quote && !has_extglob_paren {
        restore_lex(&mut p.l, save);
        return parse_case_pattern_segmented(p);
    }
    // tree-sitter splits patterns with [ or $ into concatenation via word parsing
    // UNLESS pattern has extglob parens (those override and emit extglob_pattern).
    // `*.[1357]` → concat(word word number word); `${PN}.pot` → concat(expansion word);
    // but `*([0-9])` → extglob_pattern (has extglob paren).
    if !has_extglob_paren && (has_dollar || has_bracket_outside_paren) {
        restore_lex(&mut p.l, save);
        let w = parse_word(p, Ctx::Arg)?;
        return Ok(w.into_iter().collect());
    }
    // Patterns starting with extglob operator chars (+ - ? * @ !) followed by
    // identifier chars are extglob_pattern per tree-sitter, even without parens
    // or glob metachars. `-o)` → extglob_pattern; plain `foo)` → word.
    let r#type = if has_extglob_paren || has_glob(text) || starts_with_extglob_operator(text) {
        "extglob_pattern"
    } else {
        "word"
    };
    Ok(vec![mk(p, r#type, start, p.l.b, vec![])?])
}

/// Maps to: CC `bashParser.ts:3522-3563` `parseCasePatternSegmented`.
///
/// Segmented scan for case patterns containing quotes: `*"foo"*` →
/// [extglob_pattern, string, extglob_pattern]. Bare segments → extglob_pattern
/// if they have */?, else word. Stops at ) | space tab newline outside quotes.
fn parse_case_pattern_segmented<'a>(p: &mut ParseState<'a>) -> PResult<Vec<TsNode<'a>>> {
    let mut parts = Vec::new();
    let mut seg_start = p.l.b;
    let mut seg_start_i = p.l.i;
    let flush_seg = |p: &mut ParseState<'a>,
                     parts: &mut Vec<TsNode<'a>>,
                     seg_start: usize,
                     seg_start_i: usize|
     -> PResult<()> {
        if p.l.i > seg_start_i {
            let t = slice_bytes(p, seg_start, p.l.b);
            let r#type = if has_glob(t) {
                "extglob_pattern"
            } else {
                "word"
            };
            parts.push(mk(p, r#type, seg_start, p.l.b, vec![])?);
        }
        Ok(())
    };
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'"' {
            flush_seg(p, &mut parts, seg_start, seg_start_i)?;
            parts.push(parse_double_quoted(p)?);
            seg_start = p.l.b;
            seg_start_i = p.l.i;
            continue;
        }
        if c == b'\'' {
            flush_seg(p, &mut parts, seg_start, seg_start_i)?;
            let tok = next_token(&mut p.l, Ctx::Arg);
            parts.push(leaf(p, "raw_string", tok)?);
            seg_start = p.l.b;
            seg_start_i = p.l.i;
            continue;
        }
        if c == b')' || c == b'|' || c == b' ' || c == b'\t' || c == b'\n' {
            break;
        }
        advance(&mut p.l);
    }
    flush_seg(p, &mut parts, seg_start, seg_start_i)?;
    Ok(parts)
}

/// Maps to: CC `bashParser.ts:3565-3596` `parseFunction`.
fn parse_function<'a>(p: &mut ParseState<'a>, fn_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let fn_kw = leaf(p, "function", fn_tok)?;
    let fn_start = fn_kw.start_index;
    skip_blanks(&mut p.l);
    let name_tok = next_token(&mut p.l, Ctx::Arg);
    let name = mk(p, "word", name_tok.start, name_tok.end, vec![])?;
    let mut kids = vec![fn_kw, name];
    skip_blanks(&mut p.l);
    if peek(&p.l, 0) == b'(' && peek(&p.l, 1) == b')' {
        let o = next_token(&mut p.l, Ctx::Cmd);
        let c = next_token(&mut p.l, Ctx::Cmd);
        kids.push(leaf(p, "(", o)?);
        kids.push(leaf(p, ")", c)?);
    }
    skip_blanks(&mut p.l);
    skip_newlines(p);
    if let Some(body) = parse_command(p)? {
        // Hoist redirects from redirected_statement(compound_statement, ...) to
        // function_definition level per tree-sitter grammar
        if body.r#type == "redirected_statement"
            && body.children.len() >= 2
            && body.children[0].r#type == "compound_statement"
        {
            kids.extend(body.children);
        } else {
            kids.push(body);
        }
    }
    let last = kids.last().expect("function").end_index;
    mk(p, "function_definition", fn_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3598-3648` `parseDeclaration`.
fn parse_declaration<'a>(p: &mut ParseState<'a>, kw_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let kw = leaf(p, kw_tok.value, kw_tok)?;
    let kw_start = kw.start_index;
    let mut kids = vec![kw];
    loop {
        skip_blanks(&mut p.l);
        let c = peek(&p.l, 0);
        if matches!(c, NONE | b'\n' | b';' | b'&' | b'|' | b')' | b'<' | b'>') {
            break;
        }
        if let Some(a) = try_parse_assignment(p)? {
            kids.push(a);
            continue;
        }
        // Quoted string or concatenation: `export "FOO=bar"`, `export 'X'`
        if c == b'"' || c == b'\'' || c == b'$' {
            if let Some(w) = parse_word(p, Ctx::Arg)? {
                kids.push(w);
                continue;
            }
            break;
        }
        // Flag like -a or bare variable name
        let save = save_lex(&p.l);
        let tok = next_token(&mut p.l, Ctx::Arg);
        if tok.r#type == TokenType::Word || tok.r#type == TokenType::Number {
            if tok.value.starts_with('-') {
                kids.push(leaf(p, "word", tok)?);
            } else if is_ident_start(tok.value.bytes().next().unwrap_or(NONE)) {
                // `tok.value[0] ?? ''`: the first code unit is ASCII exactly
                // when the first byte is.
                kids.push(mk(p, "variable_name", tok.start, tok.end, vec![])?);
            } else {
                kids.push(leaf(p, "word", tok)?);
            }
        } else {
            restore_lex(&mut p.l, save);
            break;
        }
    }
    let last = kids.last().expect("declaration").end_index;
    mk(p, "declaration_command", kw_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3650-3686` `parseUnset`.
fn parse_unset<'a>(p: &mut ParseState<'a>, kw_tok: Token<'a>) -> PResult<TsNode<'a>> {
    let kw = leaf(p, "unset", kw_tok)?;
    let kw_start = kw.start_index;
    let mut kids = vec![kw];
    loop {
        skip_blanks(&mut p.l);
        let c = peek(&p.l, 0);
        if matches!(c, NONE | b'\n' | b';' | b'&' | b'|' | b')' | b'<' | b'>') {
            break;
        }
        // SECURITY: use parseWord (not raw nextToken) so quoted strings like
        // `unset 'a[$(id)]'` emit a raw_string child that ast.ts can reject.
        // Previously `break` silently dropped non-WORD args — hiding the
        // arithmetic-subscript code-exec vector from the security walker.
        let Some(arg) = parse_word(p, Ctx::Arg)? else {
            break;
        };
        if arg.r#type == "word" {
            if arg.text.starts_with('-') {
                kids.push(arg);
            } else {
                kids.push(mk(
                    p,
                    "variable_name",
                    arg.start_index,
                    arg.end_index,
                    vec![],
                )?);
            }
        } else {
            kids.push(arg);
        }
    }
    let last = kids.last().expect("unset").end_index;
    mk(p, "unset_command", kw_start, last, kids)
}

/// Maps to: CC `bashParser.ts:3688-3697` `consumeKeyword`.
fn consume_keyword<'a>(
    p: &mut ParseState<'a>,
    name: &'static str,
    kids: &mut Vec<TsNode<'a>>,
) -> PResult<()> {
    skip_newlines(p);
    let save = save_lex(&p.l);
    let t = next_token(&mut p.l, Ctx::Cmd);
    if t.r#type == TokenType::Word && t.value == name {
        kids.push(leaf(p, name, t)?);
    } else {
        restore_lex(&mut p.l, save);
    }
    Ok(())
}

// ───────────────────── Test & Arithmetic Expressions ─────────────────────

/// Maps to: CC `bashParser.ts:3701-3703` `parseTestExpr`.
fn parse_test_expr<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    parse_test_or(p, closer)
}

/// Maps to: CC `bashParser.ts:3705-3731` `parseTestOr`.
fn parse_test_or<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    let Some(mut left) = parse_test_and(p, closer)? else {
        return Ok(None);
    };
    loop {
        skip_blanks(&mut p.l);
        let save = save_lex(&p.l);
        if peek(&p.l, 0) == b'|' && peek(&p.l, 1) == b'|' {
            let s = p.l.b;
            advance(&mut p.l);
            advance(&mut p.l);
            let op = mk(p, "||", s, p.l.b, vec![])?;
            let Some(right) = parse_test_and(p, closer)? else {
                restore_lex(&mut p.l, save);
                break;
            };
            left = mk(
                p,
                "binary_expression",
                left.start_index,
                right.end_index,
                vec![left, op, right],
            )?;
        } else {
            break;
        }
    }
    Ok(Some(left))
}

/// Maps to: CC `bashParser.ts:3733-3755` `parseTestAnd`.
fn parse_test_and<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    let Some(mut left) = parse_test_unary(p, closer)? else {
        return Ok(None);
    };
    loop {
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b'&' && peek(&p.l, 1) == b'&' {
            let s = p.l.b;
            advance(&mut p.l);
            advance(&mut p.l);
            let op = mk(p, "&&", s, p.l.b, vec![])?;
            let Some(right) = parse_test_unary(p, closer)? else {
                break;
            };
            left = mk(
                p,
                "binary_expression",
                left.start_index,
                right.end_index,
                vec![left, op, right],
            )?;
        } else {
            break;
        }
    }
    Ok(Some(left))
}

/// Maps to: CC `bashParser.ts:3757-3784` `parseTestUnary`.
fn parse_test_unary<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    skip_blanks(&mut p.l);
    let c = peek(&p.l, 0);
    if c == b'(' {
        let s = p.l.b;
        advance(&mut p.l);
        let open = mk(p, "(", s, p.l.b, vec![])?;
        let inner = parse_test_or(p, closer)?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b')' {
            let cs = p.l.b;
            advance(&mut p.l);
            mk(p, ")", cs, p.l.b, vec![])?
        } else {
            mk(p, ")", p.l.b, p.l.b, vec![])?
        };
        let (open_start, close_end) = (open.start_index, close.end_index);
        let kids = match inner {
            Some(inner) => vec![open, inner, close],
            None => vec![open, close],
        };
        return Ok(Some(mk(
            p,
            "parenthesized_expression",
            open_start,
            close_end,
            kids,
        )?));
    }
    parse_test_binary(p, closer)
}

/// Maps to: CC `bashParser.ts:3786-3819` `parseTestNegatablePrimary`.
///
/// Parse `!`-negated or test-operator (`-f`) or parenthesized primary — but NOT
/// a binary comparison. Used as LHS of binary_expression so `! x =~ y` binds
/// `!` to `x` only, not the whole `x =~ y`.
fn parse_test_negatable_primary<'a>(
    p: &mut ParseState<'a>,
    closer: &str,
) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    skip_blanks(&mut p.l);
    let c = peek(&p.l, 0);
    if c == b'!' {
        let s = p.l.b;
        advance(&mut p.l);
        let bang = mk(p, "!", s, p.l.b, vec![])?;
        let Some(inner) = parse_test_negatable_primary(p, closer)? else {
            return Ok(Some(bang));
        };
        return Ok(Some(mk(
            p,
            "unary_expression",
            bang.start_index,
            inner.end_index,
            vec![bang, inner],
        )?));
    }
    if c == b'-' && is_ident_start(peek(&p.l, 1)) {
        let s = p.l.b;
        advance(&mut p.l);
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        let op = mk(p, "test_operator", s, p.l.b, vec![])?;
        skip_blanks(&mut p.l);
        let Some(arg) = parse_test_primary(p, closer)? else {
            return Ok(Some(op));
        };
        return Ok(Some(mk(
            p,
            "unary_expression",
            op.start_index,
            arg.end_index,
            vec![op, arg],
        )?));
    }
    parse_test_primary(p, closer)
}

/// Maps to: CC `bashParser.ts:3821-3933` `parseTestBinary`.
fn parse_test_binary<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    // `!` in test context binds tighter than =~/==.
    // `[[ ! "x" =~ y ]]` → (binary_expression (unary_expression (string)) (regex))
    // `[[ ! -f x ]]` → (unary_expression ! (unary_expression (test_operator) (word)))
    let Some(left) = parse_test_negatable_primary(p, closer)? else {
        return Ok(None);
    };
    skip_blanks(&mut p.l);
    // Binary comparison: == != =~ -eq -lt etc.
    let c = peek(&p.l, 0);
    let c1 = peek(&p.l, 1);
    let os = p.l.b;
    let op = if c == b'=' && c1 == b'=' {
        advance(&mut p.l);
        advance(&mut p.l);
        Some(mk(p, "==", os, p.l.b, vec![])?)
    } else if c == b'!' && c1 == b'=' {
        advance(&mut p.l);
        advance(&mut p.l);
        Some(mk(p, "!=", os, p.l.b, vec![])?)
    } else if c == b'=' && c1 == b'~' {
        advance(&mut p.l);
        advance(&mut p.l);
        Some(mk(p, "=~", os, p.l.b, vec![])?)
    } else if c == b'=' && c1 != b'=' {
        advance(&mut p.l);
        Some(mk(p, "=", os, p.l.b, vec![])?)
    } else if c == b'<' && c1 != b'<' {
        advance(&mut p.l);
        Some(mk(p, "<", os, p.l.b, vec![])?)
    } else if c == b'>' && c1 != b'>' {
        advance(&mut p.l);
        Some(mk(p, ">", os, p.l.b, vec![])?)
    } else if c == b'-' && is_ident_start(c1) {
        advance(&mut p.l);
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        Some(mk(p, "test_operator", os, p.l.b, vec![])?)
    } else {
        None
    };
    let Some(op) = op else {
        return Ok(Some(left));
    };
    skip_blanks(&mut p.l);
    // In [[ ]], RHS of ==/!=/=/=~ gets special pattern parsing: paren counting
    // so @(a|b|c) doesn't break on |, and segments become extglob_pattern/regex.
    if closer == "]]" {
        let op_text = op.r#type;
        if op_text == "=~" {
            skip_blanks(&mut p.l);
            // If the ENTIRE RHS is a quoted string, emit string/raw_string not
            // regex: `[[ "$x" =~ "$y" ]]` → (binary_expression (string) (string)).
            // If there's content after the quote (`' boop '(.*)$`), the whole RHS
            // stays a single (regex). Peek past the quote to check.
            let rc = peek(&p.l, 0);
            let mut rhs = None;
            if rc == b'"' || rc == b'\'' {
                let save = save_lex(&p.l);
                let quoted = if rc == b'"' {
                    parse_double_quoted(p)?
                } else {
                    let tok = next_token(&mut p.l, Ctx::Arg);
                    leaf(p, "raw_string", tok)?
                };
                // Check if RHS ends here: only whitespace then ]] or &&/|| or newline
                let mut j = p.l.i;
                while j < p.l.len && (char_at(&p.l, j) == b' ' || char_at(&p.l, j) == b'\t') {
                    j += 1;
                }
                let nc = char_at(&p.l, j);
                let nc1 = char_at(&p.l, j + 1);
                if (nc == b']' && nc1 == b']')
                    || (nc == b'&' && nc1 == b'&')
                    || (nc == b'|' && nc1 == b'|')
                    || nc == b'\n'
                    || nc == NONE
                {
                    rhs = Some(quoted);
                } else {
                    restore_lex(&mut p.l, save);
                }
            }
            if rhs.is_none() {
                rhs = parse_test_regex_rhs(p)?;
            }
            let Some(rhs) = rhs else {
                return Ok(Some(left));
            };
            return Ok(Some(mk(
                p,
                "binary_expression",
                left.start_index,
                rhs.end_index,
                vec![left, op, rhs],
            )?));
        }
        // Single `=` emits (regex) per tree-sitter; `==` and `!=` emit extglob_pattern
        if op_text == "=" {
            let Some(rhs) = parse_test_regex_rhs(p)? else {
                return Ok(Some(left));
            };
            return Ok(Some(mk(
                p,
                "binary_expression",
                left.start_index,
                rhs.end_index,
                vec![left, op, rhs],
            )?));
        }
        if op_text == "==" || op_text == "!=" {
            let parts = parse_test_extglob_rhs(p)?;
            if parts.is_empty() {
                return Ok(Some(left));
            }
            let last = parts.last().expect("parts").end_index;
            return Ok(Some(mk(
                p,
                "binary_expression",
                left.start_index,
                last,
                nodes![left, op, ..parts],
            )?));
        }
    }
    let Some(right) = parse_test_primary(p, closer)? else {
        return Ok(Some(left));
    };
    Ok(Some(mk(
        p,
        "binary_expression",
        left.start_index,
        right.end_index,
        vec![left, op, right],
    )?))
}

/// Maps to: CC `bashParser.ts:3935-3977` `parseTestRegexRhs`.
///
/// RHS of =~ in [[ ]] — scan as single (regex) node with paren/bracket counting
/// so | ( ) inside the regex don't break parsing. Stop at ]] or ws+&&/||.
fn parse_test_regex_rhs<'a>(p: &mut ParseState<'a>) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    let start = p.l.b;
    let mut paren_depth = 0;
    let mut bracket_depth = 0;
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'\n' {
            break;
        }
        if paren_depth == 0 && bracket_depth == 0 {
            if c == b']' && peek(&p.l, 1) == b']' {
                break;
            }
            if c == b' ' || c == b'\t' {
                // Peek past blanks for ]] or &&/||
                let mut j = p.l.i;
                while j < p.l.len && (char_at(&p.l, j) == b' ' || char_at(&p.l, j) == b'\t') {
                    j += 1;
                }
                let nc = char_at(&p.l, j);
                let nc1 = char_at(&p.l, j + 1);
                if (nc == b']' && nc1 == b']')
                    || (nc == b'&' && nc1 == b'&')
                    || (nc == b'|' && nc1 == b'|')
                {
                    break;
                }
                advance(&mut p.l);
                continue;
            }
        }
        if c == b'(' {
            paren_depth += 1;
        } else if c == b')' && paren_depth > 0 {
            paren_depth -= 1;
        } else if c == b'[' {
            bracket_depth += 1;
        } else if c == b']' && bracket_depth > 0 {
            bracket_depth -= 1;
        }
        advance(&mut p.l);
    }
    if p.l.b == start {
        return Ok(None);
    }
    Ok(Some(mk(p, "regex", start, p.l.b, vec![])?))
}

/// Maps to: CC `bashParser.ts:3979-4061` `parseTestExtglobRhs`.
///
/// RHS of ==/!=/= in [[ ]] — returns array of parts. Bare text → extglob_pattern
/// (with paren counting for @(a|b)); $(...)/${}/quoted → proper node types.
/// Multiple parts become flat children of binary_expression per tree-sitter.
fn parse_test_extglob_rhs<'a>(p: &mut ParseState<'a>) -> PResult<Vec<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    let mut parts = Vec::new();
    let mut seg_start = p.l.b;
    let mut seg_start_i = p.l.i;
    let mut paren_depth = 0;
    let flush_seg = |p: &mut ParseState<'a>,
                     parts: &mut Vec<TsNode<'a>>,
                     seg_start: usize,
                     seg_start_i: usize|
     -> PResult<()> {
        if p.l.i > seg_start_i {
            let text = slice_bytes(p, seg_start, p.l.b);
            // Pure number stays number; everything else is extglob_pattern
            let r#type = if is_digits(text) {
                "number"
            } else {
                "extglob_pattern"
            };
            parts.push(mk(p, r#type, seg_start, p.l.b, vec![])?);
        }
        Ok(())
    };
    while p.l.i < p.l.len {
        let c = peek(&p.l, 0);
        if c == b'\\' && p.l.i + 1 < p.l.len {
            advance(&mut p.l);
            advance(&mut p.l);
            continue;
        }
        if c == b'\n' {
            break;
        }
        if paren_depth == 0 {
            if c == b']' && peek(&p.l, 1) == b']' {
                break;
            }
            if c == b' ' || c == b'\t' {
                let mut j = p.l.i;
                while j < p.l.len && (char_at(&p.l, j) == b' ' || char_at(&p.l, j) == b'\t') {
                    j += 1;
                }
                let nc = char_at(&p.l, j);
                let nc1 = char_at(&p.l, j + 1);
                if (nc == b']' && nc1 == b']')
                    || (nc == b'&' && nc1 == b'&')
                    || (nc == b'|' && nc1 == b'|')
                {
                    break;
                }
                advance(&mut p.l);
                continue;
            }
        }
        // $ " ' must be parsed even inside @( ) extglob parens — parseDollarLike
        // consumes matching ) so parenDepth stays consistent.
        if c == b'$' {
            let c1 = peek(&p.l, 1);
            if c1 == b'(' || c1 == b'{' || is_ident_start(c1) || SPECIAL_VARS.contains(&c1) {
                flush_seg(p, &mut parts, seg_start, seg_start_i)?;
                if let Some(exp) = parse_dollar_like(p)? {
                    parts.push(exp);
                }
                seg_start = p.l.b;
                seg_start_i = p.l.i;
                continue;
            }
        }
        if c == b'"' {
            flush_seg(p, &mut parts, seg_start, seg_start_i)?;
            parts.push(parse_double_quoted(p)?);
            seg_start = p.l.b;
            seg_start_i = p.l.i;
            continue;
        }
        if c == b'\'' {
            flush_seg(p, &mut parts, seg_start, seg_start_i)?;
            let tok = next_token(&mut p.l, Ctx::Arg);
            parts.push(leaf(p, "raw_string", tok)?);
            seg_start = p.l.b;
            seg_start_i = p.l.i;
            continue;
        }
        if c == b'(' {
            paren_depth += 1;
        } else if c == b')' && paren_depth > 0 {
            paren_depth -= 1;
        }
        advance(&mut p.l);
    }
    flush_seg(p, &mut parts, seg_start, seg_start_i)?;
    Ok(parts)
}

/// Maps to: CC `bashParser.ts:4063-4069` `parseTestPrimary`.
fn parse_test_primary<'a>(p: &mut ParseState<'a>, closer: &str) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    // Stop at closer
    if closer == "]" && peek(&p.l, 0) == b']' {
        return Ok(None);
    }
    if closer == "]]" && peek(&p.l, 0) == b']' && peek(&p.l, 1) == b']' {
        return Ok(None);
    }
    parse_word(p, Ctx::Arg)
}

/// Maps to: CC `bashParser.ts:4071-4077` `ArithMode`.
///
/// Arithmetic context modes:
/// - 'var': bare identifiers → variable_name (default, used in $((..)), ((..)))
/// - 'word': bare identifiers → word (c-style for head condition/update clauses)
/// - 'assign': identifiers with = → variable_assignment (c-style for init clause)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArithMode {
    Var,
    Word,
    Assign,
}

/// Maps to: CC `bashParser.ts:4079-4111` `ARITH_PREC`.
///
/// Operator precedence table (higher = tighter binding).
const ARITH_PREC: [(&str, u32); 30] = [
    ("=", 2),
    ("+=", 2),
    ("-=", 2),
    ("*=", 2),
    ("/=", 2),
    ("%=", 2),
    ("<<=", 2),
    (">>=", 2),
    ("&=", 2),
    ("^=", 2),
    ("|=", 2),
    ("||", 4),
    ("&&", 5),
    ("|", 6),
    ("^", 7),
    ("&", 8),
    ("==", 9),
    ("!=", 9),
    ("<", 10),
    (">", 10),
    ("<=", 10),
    (">=", 10),
    ("<<", 11),
    (">>", 11),
    ("+", 12),
    ("-", 12),
    ("*", 13),
    ("/", 13),
    ("%", 13),
    ("**", 14),
];

/// Maps to: CC `bashParser.ts:4113-4127` `ARITH_RIGHT_ASSOC`.
///
/// Right-associative operators (assignment and exponent).
const ARITH_RIGHT_ASSOC: [&str; 12] = [
    "=", "+=", "-=", "*=", "/=", "%=", "<<=", ">>=", "&=", "^=", "|=", "**",
];

/// Maps to: CC `bashParser.ts:4129-4135` `parseArithExpr`; CC's
/// `mode = 'var'` default is written out.
fn parse_arith_expr<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    parse_arith_ternary(p, stop, mode)
}

/// Maps to: CC `bashParser.ts:4137-4155` `parseArithCommaList`.
///
/// Top-level: comma-separated list. arithmetic_expansion emits multiple children.
fn parse_arith_comma_list<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Vec<TsNode<'a>>> {
    let mut out = Vec::new();
    loop {
        if let Some(e) = parse_arith_ternary(p, stop, mode)? {
            out.push(e);
        }
        skip_blanks(&mut p.l);
        if peek(&p.l, 0) == b',' && !is_arith_stop(p, stop) {
            advance(&mut p.l);
            continue;
        }
        break;
    }
    Ok(out)
}

/// Maps to: CC `bashParser.ts:4157-4188` `parseArithTernary`.
fn parse_arith_ternary<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    let Some(cond) = parse_arith_binary(p, stop, 0, mode)? else {
        return Ok(None);
    };
    skip_blanks(&mut p.l);
    if peek(&p.l, 0) == b'?' {
        let qs = p.l.b;
        advance(&mut p.l);
        let q = mk(p, "?", qs, p.l.b, vec![])?;
        let t = parse_arith_binary(p, ":", 0, mode)?;
        skip_blanks(&mut p.l);
        let colon = if peek(&p.l, 0) == b':' {
            let cs = p.l.b;
            advance(&mut p.l);
            mk(p, ":", cs, p.l.b, vec![])?
        } else {
            mk(p, ":", p.l.b, p.l.b, vec![])?
        };
        let f = parse_arith_ternary(p, stop, mode)?;
        let last = f.as_ref().map_or(colon.end_index, |f| f.end_index);
        let cond_start = cond.start_index;
        let mut kids = vec![cond, q];
        if let Some(t) = t {
            kids.push(t);
        }
        kids.push(colon);
        if let Some(f) = f {
            kids.push(f);
        }
        return Ok(Some(mk(p, "ternary_expression", cond_start, last, kids)?));
    }
    Ok(Some(cond))
}

/// Maps to: CC `bashParser.ts:4190-4229` `scanArithOp`.
///
/// Scan next arithmetic binary operator; returns [text, length] or null.
fn scan_arith_op(p: &ParseState) -> Option<(&'static str, usize)> {
    let c = peek(&p.l, 0);
    let c1 = peek(&p.l, 1);
    let c2 = peek(&p.l, 2);
    // 3-char: <<= >>=
    if c == b'<' && c1 == b'<' && c2 == b'=' {
        return Some(("<<=", 3));
    }
    if c == b'>' && c1 == b'>' && c2 == b'=' {
        return Some((">>=", 3));
    }
    // 2-char
    if c == b'*' && c1 == b'*' {
        return Some(("**", 2));
    }
    if c == b'<' && c1 == b'<' {
        return Some(("<<", 2));
    }
    if c == b'>' && c1 == b'>' {
        return Some((">>", 2));
    }
    if c == b'=' && c1 == b'=' {
        return Some(("==", 2));
    }
    if c == b'!' && c1 == b'=' {
        return Some(("!=", 2));
    }
    if c == b'<' && c1 == b'=' {
        return Some(("<=", 2));
    }
    if c == b'>' && c1 == b'=' {
        return Some((">=", 2));
    }
    if c == b'&' && c1 == b'&' {
        return Some(("&&", 2));
    }
    if c == b'|' && c1 == b'|' {
        return Some(("||", 2));
    }
    if c == b'+' && c1 == b'=' {
        return Some(("+=", 2));
    }
    if c == b'-' && c1 == b'=' {
        return Some(("-=", 2));
    }
    if c == b'*' && c1 == b'=' {
        return Some(("*=", 2));
    }
    if c == b'/' && c1 == b'=' {
        return Some(("/=", 2));
    }
    if c == b'%' && c1 == b'=' {
        return Some(("%=", 2));
    }
    if c == b'&' && c1 == b'=' {
        return Some(("&=", 2));
    }
    if c == b'^' && c1 == b'=' {
        return Some(("^=", 2));
    }
    if c == b'|' && c1 == b'=' {
        return Some(("|=", 2));
    }
    // 1-char — but NOT ++ -- (those are pre/postfix)
    if c == b'+' && c1 != b'+' {
        return Some(("+", 1));
    }
    if c == b'-' && c1 != b'-' {
        return Some(("-", 1));
    }
    if c == b'*' {
        return Some(("*", 1));
    }
    if c == b'/' {
        return Some(("/", 1));
    }
    if c == b'%' {
        return Some(("%", 1));
    }
    if c == b'<' {
        return Some(("<", 1));
    }
    if c == b'>' {
        return Some((">", 1));
    }
    if c == b'&' {
        return Some(("&", 1));
    }
    if c == b'|' {
        return Some(("|", 1));
    }
    if c == b'^' {
        return Some(("^", 1));
    }
    if c == b'=' {
        return Some(("=", 1));
    }
    None
}

/// Maps to: CC `bashParser.ts:4231-4262` `parseArithBinary`.
///
/// Precedence-climbing binary expression parser.
fn parse_arith_binary<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    min_prec: u32,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    let Some(mut left) = parse_arith_unary(p, stop, mode)? else {
        return Ok(None);
    };
    loop {
        skip_blanks(&mut p.l);
        if is_arith_stop(p, stop) {
            break;
        }
        if peek(&p.l, 0) == b',' {
            break;
        }
        let Some((op_text, op_len)) = scan_arith_op(p) else {
            break;
        };
        // `ARITH_PREC[opText]`
        let prec = ARITH_PREC
            .iter()
            .find(|&&(op, _)| op == op_text)
            .map(|&(_, prec)| prec);
        let Some(prec) = prec.filter(|&prec| prec >= min_prec) else {
            break;
        };
        let os = p.l.b;
        for _ in 0..op_len {
            advance(&mut p.l);
        }
        let op = mk(p, op_text, os, p.l.b, vec![])?;
        let next_min = if ARITH_RIGHT_ASSOC.contains(&op_text) {
            prec
        } else {
            prec + 1
        };
        let Some(right) = parse_arith_binary(p, stop, next_min, mode)? else {
            break;
        };
        left = mk(
            p,
            "binary_expression",
            left.start_index,
            right.end_index,
            vec![left, op, right],
        )?;
    }
    Ok(Some(left))
}

/// Maps to: CC `bashParser.ts:4264-4300` `parseArithUnary`.
fn parse_arith_unary<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    let _depth = ParseDepth::enter()?;
    skip_blanks(&mut p.l);
    if is_arith_stop(p, stop) {
        return Ok(None);
    }
    let c = peek(&p.l, 0);
    let c1 = peek(&p.l, 1);
    // Prefix ++ --
    if (c == b'+' && c1 == b'+') || (c == b'-' && c1 == b'-') {
        let s = p.l.b;
        advance(&mut p.l);
        advance(&mut p.l);
        // CC's `c + c1`
        let op = mk(p, if c == b'+' { "++" } else { "--" }, s, p.l.b, vec![])?;
        let Some(inner) = parse_arith_unary(p, stop, mode)? else {
            return Ok(Some(op));
        };
        return Ok(Some(mk(
            p,
            "unary_expression",
            op.start_index,
            inner.end_index,
            vec![op, inner],
        )?));
    }
    if c == b'-' || c == b'+' || c == b'!' || c == b'~' {
        // In 'word'/'assign' mode (c-style for head), `-N` is a single number
        // literal per tree-sitter, not unary_expression. 'var' mode uses unary.
        if mode != ArithMode::Var && c == b'-' && is_digit(c1) {
            let s = p.l.b;
            advance(&mut p.l);
            while is_digit(peek(&p.l, 0)) {
                advance(&mut p.l);
            }
            return Ok(Some(mk(p, "number", s, p.l.b, vec![])?));
        }
        let s = p.l.b;
        advance(&mut p.l);
        let op = mk(p, ascii(c), s, p.l.b, vec![])?;
        let Some(inner) = parse_arith_unary(p, stop, mode)? else {
            return Ok(Some(op));
        };
        return Ok(Some(mk(
            p,
            "unary_expression",
            op.start_index,
            inner.end_index,
            vec![op, inner],
        )?));
    }
    parse_arith_postfix(p, stop, mode)
}

/// Maps to: CC `bashParser.ts:4302-4319` `parseArithPostfix`.
fn parse_arith_postfix<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    let Some(prim) = parse_arith_primary(p, stop, mode)? else {
        return Ok(None);
    };
    let c = peek(&p.l, 0);
    let c1 = peek(&p.l, 1);
    if (c == b'+' && c1 == b'+') || (c == b'-' && c1 == b'-') {
        let s = p.l.b;
        advance(&mut p.l);
        advance(&mut p.l);
        // CC's `c + c1`
        let op = mk(p, if c == b'+' { "++" } else { "--" }, s, p.l.b, vec![])?;
        return Ok(Some(mk(
            p,
            "postfix_expression",
            prim.start_index,
            op.end_index,
            vec![prim, op],
        )?));
    }
    Ok(Some(prim))
}

/// Maps to: CC `bashParser.ts:4321-4424` `parseArithPrimary`.
fn parse_arith_primary<'a>(
    p: &mut ParseState<'a>,
    stop: &str,
    mode: ArithMode,
) -> PResult<Option<TsNode<'a>>> {
    skip_blanks(&mut p.l);
    if is_arith_stop(p, stop) {
        return Ok(None);
    }
    let c = peek(&p.l, 0);
    if c == b'(' {
        let s = p.l.b;
        advance(&mut p.l);
        let open = mk(p, "(", s, p.l.b, vec![])?;
        // Parenthesized expression may contain comma-separated exprs
        let inners = parse_arith_comma_list(p, ")", mode)?;
        skip_blanks(&mut p.l);
        let close = if peek(&p.l, 0) == b')' {
            let cs = p.l.b;
            advance(&mut p.l);
            mk(p, ")", cs, p.l.b, vec![])?
        } else {
            mk(p, ")", p.l.b, p.l.b, vec![])?
        };
        let (open_start, close_end) = (open.start_index, close.end_index);
        return Ok(Some(mk(
            p,
            "parenthesized_expression",
            open_start,
            close_end,
            nodes![open, ..inners, close],
        )?));
    }
    if c == b'"' {
        return Ok(Some(parse_double_quoted(p)?));
    }
    if c == b'$' {
        return parse_dollar_like(p);
    }
    if is_digit(c) {
        let s = p.l.b;
        while is_digit(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        // Hex: 0x1f
        if p.l.b - s == 1 && c == b'0' && (peek(&p.l, 0) == b'x' || peek(&p.l, 0) == b'X') {
            advance(&mut p.l);
            while is_hex_digit(peek(&p.l, 0)) {
                advance(&mut p.l);
            }
        }
        // Base notation: BASE#DIGITS e.g. 2#1010, 16#ff
        else if peek(&p.l, 0) == b'#' {
            advance(&mut p.l);
            while is_base_digit(peek(&p.l, 0)) {
                advance(&mut p.l);
            }
        }
        return Ok(Some(mk(p, "number", s, p.l.b, vec![])?));
    }
    if is_ident_start(c) {
        let s = p.l.b;
        while is_ident_char(peek(&p.l, 0)) {
            advance(&mut p.l);
        }
        let nc = peek(&p.l, 0);
        // Assignment in 'assign' mode (c-style for init): emit variable_assignment
        // so chained `a = b = c = 1` nests correctly. Other modes treat `=` as a
        // binary_expression operator via the precedence table.
        if mode == ArithMode::Assign {
            skip_blanks(&mut p.l);
            let ac = peek(&p.l, 0);
            let ac1 = peek(&p.l, 1);
            if ac == b'=' && ac1 != b'=' {
                let vn = mk(p, "variable_name", s, p.l.b, vec![])?;
                let es = p.l.b;
                advance(&mut p.l);
                let eq = mk(p, "=", es, p.l.b, vec![])?;
                // RHS may itself be another assignment (chained)
                let val = parse_arith_ternary(p, stop, mode)?;
                let end = val.as_ref().map_or(eq.end_index, |val| val.end_index);
                let kids = match val {
                    Some(val) => vec![vn, eq, val],
                    None => vec![vn, eq],
                };
                return Ok(Some(mk(p, "variable_assignment", s, end, kids)?));
            }
        }
        // Subscript
        if nc == b'[' {
            let vn = mk(p, "variable_name", s, p.l.b, vec![])?;
            let br_s = p.l.b;
            advance(&mut p.l);
            let br_open = mk(p, "[", br_s, p.l.b, vec![])?;
            // `parseArithTernary(P, ']', 'var') ?? parseDollarLike(P)`
            let idx = match parse_arith_ternary(p, "]", ArithMode::Var)? {
                Some(idx) => Some(idx),
                None => parse_dollar_like(p)?,
            };
            skip_blanks(&mut p.l);
            let br_close = if peek(&p.l, 0) == b']' {
                let cs = p.l.b;
                advance(&mut p.l);
                mk(p, "]", cs, p.l.b, vec![])?
            } else {
                mk(p, "]", p.l.b, p.l.b, vec![])?
            };
            let close_end = br_close.end_index;
            let kids = match idx {
                Some(idx) => vec![vn, br_open, idx, br_close],
                None => vec![vn, br_open, br_close],
            };
            return Ok(Some(mk(p, "subscript", s, close_end, kids)?));
        }
        // Bare identifier: variable_name in 'var' mode, word in 'word'/'assign' mode.
        // 'assign' mode falls through to word when no `=` follows (c-style for
        // cond/update clauses: `c<=5` → binary_expression(word, number)).
        let ident_type = if mode == ArithMode::Var {
            "variable_name"
        } else {
            "word"
        };
        return Ok(Some(mk(p, ident_type, s, p.l.b, vec![])?));
    }
    Ok(None)
}

/// Maps to: CC `bashParser.ts:4426-4436` `isArithStop`.
fn is_arith_stop(p: &ParseState, stop: &str) -> bool {
    let c = peek(&p.l, 0);
    if stop == "))" {
        return c == b')' && peek(&p.l, 1) == b')';
    }
    if stop == ")" {
        return c == b')';
    }
    if stop == ";" {
        return c == b';';
    }
    if stop == ":" {
        return c == b':';
    }
    if stop == "]" {
        return c == b']';
    }
    if stop == "}" {
        return c == b'}';
    }
    if stop == ":}" {
        return c == b':' || c == b'}';
    }
    c == NONE || c == b'\n'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Result<TsNode<'_>, ParseAbort> {
        (get_parser_module().expect("module").parse)(src, None)
    }

    /// CC's `text`: the UTF-8 slice of the source at [start, end), clamped to
    /// the source, `''` when the end is at or before the start.
    fn cc_text(src: &str, start: usize, end: usize) -> &str {
        let (s, e) = (start.min(src.len()), end.min(src.len()));
        if e <= s { "" } else { &src[s..e] }
    }

    /// The tree as the fixture writes it, preorder `[type, start, end,
    /// childCount]`, checking each node's text on the way.
    fn flat(src: &str, root: &TsNode) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            assert_eq!(n.text, cc_text(src, n.start_index, n.end_index), "{src:?}");
            out.push(serde_json::json!([
                n.r#type,
                n.start_index,
                n.end_index,
                n.children.len()
            ]));
            stack.extend(n.children.iter().rev());
        }
        out
    }

    /// Expected trees are CC 2.1.88's `bashParser.ts`, `parse(src, Infinity)`,
    /// run under Node 24.12 and cross-checked under Bun 1.4.2 (no row
    /// differs). The rows are the hand-written commands, the two shortest
    /// inputs for each CC function, node type and parent/child type pair hit
    /// in a seeded random run of 1,000,000 inputs (every one of which matched
    /// this port), a sample of that run, and the abort shapes: the node
    /// budget, `null` where Node's own stack ran out, and the depth bound.
    /// Each row is `{"s", "t"}`, `"t"` being CC's tree as a preorder list of
    /// `[type, startIndex, endIndex, children.length]`, or `null`; CC's `text`
    /// is always [`cc_text`], checked for every node when the file was made,
    /// so the rows leave it out. A `{"s", "d": "D3"}` row is one where CC
    /// builds a tree and [`MAX_PARSE_DEPTH`] stops this port (DEVIATION).
    /// Delimiters above U+FFFF, the other deviation, are in
    /// `heredoc_delimiter_above_the_bmp_ends_where_bash_ends_it`. The rows run
    /// on a large stack, so that a parse past the bound (the bound broken)
    /// fails a row instead of overflowing; the stack itself is
    /// `deep_nesting_stops_the_parse_on_the_smallest_production_stack`'s.
    #[test]
    fn parse_matches_cc_2_1_88_oracle_corpus() {
        let corpus = include_str!("../../../tests/fixtures/oracles/bash-parser-2.1.88/trees.jsonl");
        let (rows, mismatches) = std::thread::Builder::new()
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                let mut rows = 0;
                let mismatches = corpus
                    .lines()
                    .filter_map(|line| {
                        rows += 1;
                        let row: serde_json::Value = serde_json::from_str(line).unwrap();
                        let s = row["s"].as_str().unwrap();
                        let result = parse(s);
                        let ok = if row["d"] == "D3" {
                            result == Err(ParseAbort::Depth)
                        } else if row["t"].is_null() {
                            result.is_err()
                        } else {
                            result
                                .as_ref()
                                .is_ok_and(|tree| serde_json::json!(flat(s, tree)) == row["t"])
                        };
                        (!ok).then(|| (s.chars().take(200).collect::<String>(), result.err()))
                    })
                    .collect::<Vec<_>>();
                (rows, mismatches)
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(mismatches, Vec::new());
        assert_eq!(rows, 3110);
    }

    /// DEVIATION(SECURITY) D1 ([`peek_code_point`]). CC builds the delimiter
    /// from single code units, so for each of these it never finds the end
    /// line: its tree is one `redirected_statement` whose `heredoc_body` runs
    /// to the end of the source, the last line included (Node and Bun alike).
    /// bash 3.2.57 and zsh 5.9 end the heredoc at the delimiter line and run
    /// the line after it, which is a command of its own here.
    #[test]
    fn heredoc_delimiter_above_the_bmp_ends_where_bash_ends_it() {
        let cases = [
            (
                "cat <<'😀'\nx\n😀\nrm -rf /tmp/x",
                "x\n",
                "😀",
                "rm -rf /tmp/x",
            ),
            ("cat <<'E😀'\nhi\nE😀\nrm -rf ~", "hi\n", "E😀", "rm -rf ~"),
            ("cat <<😀\nx\n😀\necho after", "x\n", "😀", "echo after"),
            ("cat <<\\😀\nx\n😀\necho after", "x\n", "😀", "echo after"),
            ("cat <<\"😀\"\nx\n😀\nls", "x\n", "😀", "ls"),
            ("cat <<-'😀'\n\tx\n\t😀\nls", "\tx\n", "😀", "ls"),
        ];
        for (src, body, end, next) in cases {
            let program = parse(src).unwrap();
            let [statement, command] = program.children.as_slice() else {
                panic!("{src:?}: {program:#?}");
            };
            let heredoc = &statement.children[1];
            let texts = heredoc
                .children
                .iter()
                .map(|n| (n.r#type, n.text))
                .collect::<Vec<_>>();
            assert!(
                texts.contains(&("heredoc_body", body)),
                "{src:?}: {texts:?}"
            );
            assert!(texts.contains(&("heredoc_end", end)), "{src:?}: {texts:?}");
            assert_eq!((command.r#type, command.text), ("command", next), "{src:?}");
        }
        // Within the BMP the delimiter is CC's (and is in the oracle corpus).
        let program = parse("cat <<'é'\nx\né\necho after").unwrap();
        assert_eq!(program.children.len(), 2);
    }

    /// The bound counts live calls of the counted functions: `n` nested
    /// subshells take `parse_statements` and `parse_command` per level, the
    /// same two for `x`, and `try_parse_redirect` for its first word, 2n + 3
    /// in all (CC's counts of the same functions agree).
    #[test]
    fn parse_depth_bound_admits_its_own_depth() {
        let subshells = |n: usize| format!("{}x{}", "( ".repeat(n), " )".repeat(n));
        assert!(parse(&subshells(14)).is_ok());
        assert_eq!(parse(&subshells(15)), Err(ParseAbort::Depth));
        // Every level is released as the parse returns, aborted or not.
        assert_eq!(PARSE_DEPTH.with(Cell::get), 0);
        assert!(parse(&subshells(14)).is_ok());
    }

    /// Recursive shapes at their deepest within CC's 10,000-unit command
    /// length, costliest per level first. Each stops at [`MAX_PARSE_DEPTH`].
    const DEEP_NESTINGS: [(&str, &str, &str, &str, &str); 40] = [
        ("", "echo \"${x:-", "y", "}\"", ""),
        ("", "echo ${x:-\"", "y", "\"}", ""),
        ("", "${x:-", "y", "}", ""),
        ("", "echo \"`", "a", "`\"", ""),
        ("", "a=\"$(", "b", ")\" b", ""),
        ("", "export a=\"$(", "b", ")\"", ""),
        ("", "echo x\"$(", "b", ")\"", ""),
        ("", "echo \"$(a&&", "a", ")\"", ""),
        ("", "a <<< \"$(", "b", ")\"", ""),
        ("", "a > \"$(", "b", ")\"", ""),
        ("", "echo \"$(", "echo x", ")\"", ""),
        ("", "[[ x == \"$(", "a", ")\" ]]", ""),
        ("", "a=$(", "x", ")", ""),
        ("", "$(", "x", ")", ""),
        ("", "! $(", "a", ")", ""),
        ("", "f() ( ", "a", " )", ""),
        ("", "a=${b:-$(", "c", ")}", ""),
        ("", "while a; do ", "b", "; done", ""),
        ("", "if a; then ", "b", "; fi", ""),
        ("", "case x in a) ", "b", ";; esac", ""),
        ("", "for a in b; do ", "c", "; done", ""),
        ("", "f() { ", "x", "; }", ""),
        ("", "(a&&", "a", ")", ""),
        ("", "! (", "x", ")", ""),
        ("", "( ", "x", " )", ""),
        ("", "{ ", "x", "; }", ""),
        ("", "<(", "x", ")", ""),
        ("", "cat <<E ", "", "", ""),
        ("", "! ", "x", "", ""),
        ("[[ ", "( ", "x", " )", " ]]"),
        ("[[ ", "! ", "x", "", " ]]"),
        ("", "[ \"$(", "a", ")\" ]", ""),
        ("", "((", "x", "))", ""),
        ("echo $((", "(", "1", ")", "))"),
        ("echo $((", "-", "1", "", "))"),
        ("echo $((", "a=", "1", "", "))"),
        ("echo $((", "a**", "1", "", "))"),
        ("echo $((", "a?a:", "1", "", "))"),
        ("echo $((", "a[", "1", "]", "))"),
        ("", "$[", "1", "]", ""),
    ];

    /// Shapes the parser builds in a loop, into trees thousands of levels deep:
    /// they parse, and dropping their trees recurses once per level.
    const DEEP_CHAINS: [&str; 5] = ["a&&", "a>b&&", "a 2>b | ", "a||", "a | "];

    fn deepest(shape: (&str, &str, &str, &str, &str)) -> String {
        let (head, prefix, middle, suffix, tail) = shape;
        let units = |s: &str| s.encode_utf16().count();
        let levels =
            (10_000 - units(head) - units(middle) - units(tail)) / (units(prefix) + units(suffix));
        format!(
            "{head}{}{middle}{}{tail}",
            prefix.repeat(levels),
            suffix.repeat(levels)
        )
    }

    /// Before [`MAX_PARSE_DEPTH`] these overflowed a 2 MiB stack in a debug
    /// build, which aborts the process, so the test runs in a child process.
    /// The smallest stack the parser will run on in production is 2 MiB, as
    /// for `ast.rs`'s walk (`MAX_WALK_DEPTH`).
    #[test]
    fn deep_nesting_stops_the_parse_on_the_smallest_production_stack() {
        if !crate::utils::test_env::in_child_process(
            module_path!(),
            "deep_nesting_stops_the_parse_on_the_smallest_production_stack",
            &[],
        ) {
            return;
        }
        let (nestings, chains) = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let nestings = DEEP_NESTINGS
                    .iter()
                    .map(|&shape| {
                        let src = deepest(shape);
                        let result = parse(&src).err();
                        (src.chars().take(30).collect::<String>(), result)
                    })
                    .collect::<Vec<_>>();
                let chains = DEEP_CHAINS
                    .iter()
                    .map(|&link| {
                        let src = format!("{}a", link.repeat((10_000 - 1) / link.len()));
                        let tree = parse(&src);
                        let depth = tree
                            .as_ref()
                            .map(|tree| {
                                let mut max = 0;
                                let mut stack = vec![(tree, 1)];
                                while let Some((n, d)) = stack.pop() {
                                    max = max.max(d);
                                    stack.extend(n.children.iter().map(|c| (c, d + 1)));
                                }
                                max
                            })
                            .map_err(|abort| *abort);
                        drop(tree);
                        (link, depth)
                    })
                    .collect::<Vec<_>>();
                (nestings, chains)
            })
            .unwrap()
            .join()
            .unwrap();
        let not_stopped = nestings
            .into_iter()
            .filter(|(_, result)| *result != Some(ParseAbort::Depth))
            .collect::<Vec<_>>();
        assert_eq!(not_stopped, Vec::new());
        for (link, depth) in chains {
            // A plain pipeline is one flat node; the others nest per link.
            let flat_pipeline = link == "a | ";
            assert!(
                depth.is_ok_and(|depth| flat_pipeline || depth > 1000),
                "{link:?}: {depth:?}"
            );
        }
    }

    /// CC counts every `mk` call, the nodes it builds and drops when it
    /// backtracks included. Each `a;` takes five: `command_name`, `word`,
    /// `command` and `;`, plus the `word` that `parseSimpleCommand` builds to
    /// test for a function definition and drops. The program node is one more:
    /// 9,999 of them and an `x` (`command_name`, `word`, `command` and the
    /// dropped `word`) are exactly 50,000 calls; one more word is 50,001.
    #[test]
    fn node_budget_counts_every_mk_call_as_cc() {
        let commands = "a;".repeat(9999);
        assert!(parse(&format!("{commands}x")).is_ok());
        assert_eq!(parse(&format!("{commands}x y")), Err(ParseAbort::Budget));
        // Without the dropped words this would be 40,001 calls.
        assert_eq!(parse(&format!("{commands}a;")), Err(ParseAbort::Budget));
    }

    /// CC checks `performance.now() > deadline` at every 128th call. A
    /// negative timeout has passed whenever it is checked, so the abort
    /// depends on the count alone: 25 `a;` take 126 calls and never reach a
    /// check, 30 take 151. An infinite or NaN timeout never passes.
    #[test]
    fn deadline_is_checked_every_128th_node_as_cc() {
        let module = get_parser_module().unwrap();
        assert!((module.parse)(&"a;".repeat(25), Some(-1.0)).is_ok());
        assert_eq!(
            (module.parse)(&"a;".repeat(30), Some(-1.0)),
            Err(ParseAbort::Timeout)
        );
        assert!((module.parse)(&"a;".repeat(30), Some(f64::INFINITY)).is_ok());
        assert!((module.parse)(&"a;".repeat(30), Some(f64::NAN)).is_ok());
    }
}
