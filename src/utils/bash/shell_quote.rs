//! Maps to: CC `utils/bash/shellQuote.ts`, and to the `shell-quote` 1.8.3
//! package it wraps (`node_modules/shell-quote/parse.js` and `quote.js`),
//! which is ported here 1:1.
//!
//! JS strings are UTF-16 and `parse.js` indexes them by code unit (`charAt`,
//! `slice`, `indexOf`, `length`), so each chunk is scanned as a `Vec<u16>`.
//! Where JS leaves a lone surrogate in a word (a special parameter swallows
//! the high half of a non-BMP character), the Rust word has U+FFFD in its
//! place (`String::from_utf16_lossy`).
//!
//! The regexes keep their JS classes: `\s` is [`JS_WHITESPACE_CLASS`] (BOM
//! in, NEL out) and `\w`/`\d` are ASCII. The chunker runs on the UTF-8 text:
//! without the `u` flag JS matches code units, but every class here takes
//! both halves of a surrogate pair or neither, so the match bounds are the
//! same. Rust `regex` is leftmost-first, which for patterns with no
//! backreference and no lookaround is the match a JS backtracking engine
//! finds, lazy `*?` included; it is also linear-time, so the catastrophic
//! backtracking CC guards against in `commands.ts:207-209` cannot occur (the
//! guard itself, which changes the comment text, is ported with
//! `splitCommandWithOperators`).

use crate::utils::string_utils::JS_WHITESPACE_CLASS;
use regex::Regex;
use std::sync::LazyLock;

/// Maps to: shell-quote's `ParseEntry` (re-exported at `shellQuote.ts:14`):
/// a word, `{ op }`, `{ op: 'glob', pattern }` or `{ comment }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseEntry {
    String(String),
    Operator(String),
    Glob(String),
    Comment(String),
}

/// Maps to: shell-quote 1.8.3 `parse.js:3-16` `CONTROL`; `<(` is process
/// substitution, parsed as a control operator. JS's identity escapes (`\&`,
/// `\<`) are written bare: in Rust `regex`, `\<` is a word boundary.
const CONTROL: &str = r"(?:\|\||&&|;;|\|&|<\(|<<<|>>|>&|<&|[&;()|<>])";

/// Maps to: `parse.js:17` `controlRE`.
static CONTROL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("^{CONTROL}$")).expect("valid shell-quote controlRE"));

/// Maps to: `parse.js:18` `META`, as the inside of a character class (`\t`
/// is a tab there, as in the JS pattern).
const META: &str = r"|&;()<> \t";

/// Maps to: `parse.js:19` `SINGLE_QUOTE`. It matches a double-quoted string;
/// the names are shell-quote's.
const SINGLE_QUOTE: &str = r#""((\\"|[^"])*?)""#;

/// Maps to: `parse.js:20` `DOUBLE_QUOTE`. It matches a single-quoted string.
const DOUBLE_QUOTE: &str = r"'((\\'|[^'])*?)'";

/// Maps to: `parse.js:23-25` `SQ`, `DQ`, `DS`, and `parse.js:70` `BS`, which
/// is `\` because CC passes no `opts`.
const SQ: u16 = b'\'' as u16;
const DQ: u16 = b'"' as u16;
const DS: u16 = b'$' as u16;
const BS: u16 = b'\\' as u16;

/// Maps to: `parse.js:27-31` `TOKEN`: four `(0x100000000 *
/// Math.random()).toString(16)` joined, drawn once per process. Nothing
/// outside the process can know its digits, so the Rust value keeps its
/// shape (hex digits and `.`) rather than JavaScriptCore's digit count.
static TOKEN: LazyLock<String> = LazyLock::new(|| {
    let mut bytes = [0u8; 32];
    // `Math.random()` cannot fail; without OS randomness the digits are 0.
    let _ = getrandom::fill(&mut bytes);
    let mut token = String::new();
    for chunk in bytes.chunks_exact(8) {
        let random = u64::from_le_bytes(chunk.try_into().unwrap_or_default()) >> 11;
        // `random / 2^53 * 2^32`: 32 integer bits, 21 fraction bits.
        token.push_str(&format!("{:x}", random >> 21));
        let fraction = random & 0x1f_ffff;
        if fraction != 0 {
            token.push('.');
            token.push_str(format!("{:06x}", fraction << 3).trim_end_matches('0'));
        }
    }
    token
});

/// Maps to: `parse.js:71-76` `BAREWORD` and `chunker`: a control operator, or
/// a run of barewords and quoted strings. A bareword character is a backslash
/// before a quote or `META` character, or anything but JS whitespace, a quote
/// or `META`.
static CHUNKER: LazyLock<Regex> = LazyLock::new(|| {
    let bareword = format!(r#"(\\['"{META}]|[^{JS_WHITESPACE_CLASS}'"{META}])+"#);
    Regex::new(&format!(
        "({CONTROL})|({bareword}|{SINGLE_QUOTE}|{DOUBLE_QUOTE})+"
    ))
    .expect("valid shell-quote chunker")
});

/// Maps to: `parse.js:34-50` `matchAll`: `r.exec` from `lastIndex` until it
/// finds nothing, stepping past an empty match. `exec` finds nothing once
/// `lastIndex` is past the end. JS steps one code unit and Rust one
/// character; the chunker cannot match the empty string (every alternative
/// takes at least one character), so `parseInternal` never takes that step.
fn match_all<'s>(s: &'s str, r: &Regex) -> Vec<regex::Match<'s>> {
    let mut matches = Vec::new();
    let mut last_index = 0;
    while last_index <= s.len() {
        let Some(match_obj) = r.find_at(s, last_index) else {
            break;
        };
        matches.push(match_obj);
        last_index = match_obj.end();
        if last_index == match_obj.start() {
            last_index += s[last_index..].chars().next().map_or(1, char::len_utf8);
        }
    }
    matches
}

/// The JS value `getVar` reads (`parse.js:53`), as far as `typeof` tells it
/// apart there.
enum EnvValue {
    Undefined,
    String(String),
    /// An object, held as its `JSON.stringify` text.
    Object(&'static str),
}

/// `env[key]` on the `{}` that `parse.js:83-85` puts in when CC passes no
/// env. It has no own property, so only the ones it inherits from
/// `Object.prototype` (Bun's JavaScriptCore) answer: a method is a function,
/// which `getVar`'s `pre + r` turns into its source text; `__proto__` is
/// `Object.prototype` itself, an object that `JSON.stringify` writes as `{}`.
fn object_prototype_property(key: &str) -> EnvValue {
    match key {
        "toString"
        | "toLocaleString"
        | "valueOf"
        | "hasOwnProperty"
        | "propertyIsEnumerable"
        | "isPrototypeOf"
        | "__defineGetter__"
        | "__defineSetter__"
        | "__lookupGetter__"
        | "__lookupSetter__" => EnvValue::String(format!("function {key}() {{ [native code] }}")),
        "constructor" => EnvValue::String("function Object() { [native code] }".to_string()),
        "__proto__" => EnvValue::Object("{}"),
        _ => EnvValue::Undefined,
    }
}

/// Whether `key` is one of the names a plain JS object inherits from
/// `Object.prototype`, so `obj[key]` on CC's lookup tables is defined even
/// though the table has no such entry.
pub(crate) fn is_object_prototype_key(key: &str) -> bool {
    !matches!(object_prototype_property(key), EnvValue::Undefined)
}

/// Maps to: `parse.js:52-64` `getVar`. A missing value is `''`, or `$` for
/// the empty name; an object is wrapped in `TOKEN`s.
fn get_var(env: Option<&dyn Fn(&str) -> Option<String>>, pre: &str, key: &str) -> String {
    let r = match env {
        Some(env) => env(key).map_or(EnvValue::Undefined, EnvValue::String),
        None => object_prototype_property(key),
    };
    let r = match r {
        EnvValue::Undefined if !key.is_empty() => String::new(),
        EnvValue::Undefined => "$".to_string(),
        EnvValue::Object(json) => {
            let token = TOKEN.as_str();
            return format!("{pre}{token}{json}{token}");
        }
        EnvValue::String(r) => r,
    };
    format!("{pre}{r}")
}

/// Maps to: `parse.js:115-147` `parseEnvVar`, the closure over the chunk `s`
/// and the loop index `i`. On entry `s[i]` is the `$`; on return `i` is the
/// index the caller's `i++` steps from. A special parameter's `i += 1`
/// (`:133`) and that `i++` both run, so the character after it is skipped.
fn parse_env_var(
    s: &[u16],
    i: &mut usize,
    env: Option<&dyn Fn(&str) -> Option<String>>,
) -> Result<String, String> {
    *i += 1;
    let varname: &[u16];
    // `s.charAt(i)`: `''` (here `None`) past the end.
    let char = s.get(*i).copied();

    if char == Some(u16::from(b'{')) {
        *i += 1;
        if s.get(*i) == Some(&u16::from(b'}')) {
            return Err(format!(
                "Bad substitution: {}",
                String::from_utf16_lossy(&s[*i - 2..*i + 1])
            ));
        }
        // `s.indexOf('}', i)`.
        let from = (*i).min(s.len());
        let Some(varend) = s[from..]
            .iter()
            .position(|unit| *unit == u16::from(b'}'))
            .map(|offset| from + offset)
        else {
            return Err(format!(
                "Bad substitution: {}",
                String::from_utf16_lossy(&s[from..])
            ));
        };
        varname = &s[*i..varend];
        *i = varend;
    } else if char.is_some_and(|unit| {
        // `/[*@#?$!_-]/.test(char)`.
        b"*@#?$!_-"
            .iter()
            .any(|special| u16::from(*special) == unit)
    }) {
        varname = &s[*i..*i + 1];
        *i += 1;
    } else {
        let sliced_from_i = &s[(*i).min(s.len())..];
        // `/[^\w\d_]/`, ASCII `\w` and `\d`.
        match sliced_from_i.iter().position(|unit| {
            !(*unit < 0x80 && (*unit as u8 == b'_' || (*unit as u8).is_ascii_alphanumeric()))
        }) {
            None => {
                varname = sliced_from_i;
                *i = s.len();
            }
            Some(index) => {
                varname = &sliced_from_i[..index];
                // `i += varend.index - 1`: `i` is at least 1 (the `$`).
                *i = *i + index - 1;
            }
        }
    }
    Ok(get_var(env, "", &String::from_utf16_lossy(varname)))
}

/// Maps to: `parse.js:66-204` `parseInternal`, `opts` absent (CC passes
/// none). Each chunk the chunker finds is mapped (`:89-199`) and the results
/// concatenated (`:200-203`).
fn parse_internal(
    string: &str,
    env: Option<&dyn Fn(&str) -> Option<String>>,
) -> Result<Vec<ParseEntry>, String> {
    let matches = match_all(string, &CHUNKER);

    if matches.is_empty() {
        return Ok(Vec::new());
    }
    // `:83-85` `env = {}` when none is given: `None` here, which `get_var`
    // reads as `{}`.

    let string_units = string.encode_utf16().collect::<Vec<_>>();
    let mut commented = false;
    // `match.index` in UTF-16 code units, counted as the matches go by.
    let mut index_bytes = 0;
    let mut index_units = 0;

    let mapped = matches
        .iter()
        .map(|matched| -> Result<Option<Vec<ParseEntry>>, String> {
            index_units += string[index_bytes..matched.start()].encode_utf16().count();
            index_bytes = matched.start();
            let match_index = index_units;

            let s = matched.as_str().encode_utf16().collect::<Vec<_>>();
            if s.is_empty() || commented {
                return Ok(None);
            }
            if CONTROL_RE.is_match(matched.as_str()) {
                return Ok(Some(vec![ParseEntry::Operator(
                    matched.as_str().to_string(),
                )]));
            }

            // `:98-108`: single quotes keep everything; double quotes keep
            // everything but `$` variables and a backslash before `"`, `\`
            // or `$`; outside quotes a backslash escapes the next character;
            // quote contexts switch mid-word.
            let mut quote: Option<u16> = None;
            let mut esc = false;
            let mut out: Vec<u16> = Vec::new();
            let mut is_glob = false;
            let mut i = 0usize;

            while i < s.len() {
                let c = s[i];
                is_glob =
                    is_glob || (quote.is_none() && (c == u16::from(b'*') || c == u16::from(b'?')));
                if esc {
                    out.push(c);
                    esc = false;
                } else if let Some(active) = quote {
                    if c == active {
                        quote = None;
                    } else if active == SQ {
                        out.push(c);
                    } else {
                        // Double quote.
                        if c == BS {
                            i += 1;
                            // `s.charAt(i)`: `''` past the end.
                            let c = s.get(i).copied();
                            if c == Some(DQ) || c == Some(BS) || c == Some(DS) {
                                out.extend(c);
                            } else {
                                out.push(BS);
                                out.extend(c);
                            }
                        } else if c == DS {
                            out.extend(parse_env_var(&s, &mut i, env)?.encode_utf16());
                        } else {
                            out.push(c);
                        }
                    }
                } else if c == DQ || c == SQ {
                    quote = Some(c);
                } else if char::from_u32(u32::from(c))
                    .is_some_and(|c| CONTROL_RE.is_match(c.encode_utf8(&mut [0; 4])))
                {
                    return Ok(Some(vec![ParseEntry::Operator(
                        matched.as_str().to_string(),
                    )]));
                } else if c == u16::from(b'#') {
                    // `hash.test(c)`, `parse.js:21`.
                    commented = true;
                    let comment_obj = ParseEntry::Comment(String::from_utf16_lossy(
                        &string_units[(match_index + i + 1).min(string_units.len())..],
                    ));
                    if !out.is_empty() {
                        return Ok(Some(vec![
                            ParseEntry::String(String::from_utf16_lossy(&out)),
                            comment_obj,
                        ]));
                    }
                    return Ok(Some(vec![comment_obj]));
                } else if c == BS {
                    esc = true;
                } else if c == DS {
                    out.extend(parse_env_var(&s, &mut i, env)?.encode_utf16());
                } else {
                    out.push(c);
                }
                i += 1;
            }

            let out = String::from_utf16_lossy(&out);
            if is_glob {
                return Ok(Some(vec![ParseEntry::Glob(out)]));
            }

            Ok(Some(vec![ParseEntry::String(out)]))
        })
        .collect::<Result<Vec<_>, _>>()?;

    // `:200-203`: `undefined` is dropped and a comment's array spread.
    Ok(mapped.into_iter().flatten().flatten().collect())
}

/// Maps to: `parse.js:206-226` `parse`, which `shellQuote.ts:8` imports as
/// `shellQuoteParse`. With a function `env`, `:211-225` splits each string
/// token around `TOKEN…TOKEN` to put back the objects `getVar` wrapped. A
/// Rust `env` returns a string or nothing (as CC's only function env,
/// `env => '$' + env`, does), so `getVar` wraps nothing; a split would need
/// the input itself to hold this process's random `TOKEN` twice, which no
/// one outside the process can write. The step is a no-op and not ported.
pub fn shell_quote_parse(
    s: &str,
    env: Option<&dyn Fn(&str) -> Option<String>>,
) -> Result<Vec<ParseEntry>, String> {
    parse_internal(s, env)
}

/// Maps to: shell-quote 1.8.3 `quote.js:3-19`, which `shellQuote.ts:9`
/// imports as `shellQuoteQuote`. CC hands it strings only (`quote` and
/// `tryQuoteShellArgs` turn every argument into one first), so the `{ op }`
/// branch (`:8-10`) is not ported.
pub fn shell_quote_quote(xs: &[&str]) -> String {
    static SINGLE_QUOTE_TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"["{JS_WHITESPACE_CLASS}\\]"#)).expect("valid quote.js regex")
    });
    static DOUBLE_QUOTE_TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r#"["'{JS_WHITESPACE_CLASS}]"#)).expect("valid quote.js regex")
    });
    static DOUBLE_QUOTE_ESCAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(["\\$`!])"#).expect("valid quote.js regex"));
    static PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"([A-Za-z]:)?([#!"$&'()*,:;<=>?@\[\\\]^`{|}])"#).expect("valid quote.js regex")
    });

    xs.iter()
        .map(|s| {
            if s.is_empty() {
                return "''".to_string();
            }
            if SINGLE_QUOTE_TEST.is_match(s) && !s.contains('\'') {
                return format!("'{}'", s.replace('\'', "\\'"));
            }
            if DOUBLE_QUOTE_TEST.is_match(s) {
                return format!("\"{}\"", DOUBLE_QUOTE_ESCAPE.replace_all(s, r"\$1"));
            }
            PUNCTUATION.replace_all(s, r"${1}\${2}").into_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Maps to: CC `shellQuote.ts:24-45` `tryParseShellCommand(cmd, env?)`.
/// `env` is CC's optional argument. `None` is a call without one: `$NAME`
/// becomes `''` and a lone `$` stays `$`. The CC callers that pass one pass
/// `` env => `$${env}` ``, written at each Rust call site as
/// `Some(&|env| Some(format!("${env}")))`, which keeps variables as written.
pub fn try_parse_shell_command(
    cmd: &str,
    env: Option<&dyn Fn(&str) -> Option<String>>,
) -> Result<Vec<ParseEntry>, String> {
    // `:31-34`: both branches pass `env` on unchanged.
    shell_quote_parse(cmd, env).inspect_err(|error| {
        // `:37-39`; shell-quote throws `Error`s only, so `:42` is the message.
        // The logged error carries no stack: a JS `Error` has its stack for
        // free, while `LogError::new` would format a Rust backtrace on every
        // parse failure, and one Bash permission check parses several times.
        crate::utils::log::log_error(crate::utils::log::LogError {
            name: "Error".to_string(),
            message: error.clone(),
            stack: None,
            axios: None,
        });
    })
}

/// Maps to: CC `shellQuote.ts:267-304` `quote(args)`. Rust callers pass
/// strings, which `tryQuoteShellArgs` (`:47-95`) returns unchanged and cannot
/// fail on, so this is `shellQuoteQuote(args)`. The lenient fallback
/// (`:275-303`) is for non-string values and has no Rust counterpart, nor
/// does `tryQuoteShellArgs`, whose only caller is `quote`.
pub fn quote(args: &[&str]) -> String {
    shell_quote_quote(args)
}

/// Maps to: CC `shellQuote.ts:190-265` `hasShellQuoteSingleQuoteBug(command)`.
/// CC walks UTF-16 code units; walking characters gives the same answer, as
/// every character it tests is ASCII and a skipped high surrogate leaves a
/// low one that tests as nothing.
pub fn has_shell_quote_single_quote_bug(command: &str) -> bool {
    let chars = command.chars().collect::<Vec<_>>();
    let mut in_single = false;
    let mut in_double = false;
    let mut index = 0usize;
    while index < chars.len() {
        let character = chars[index];
        if character == '\\' && !in_single {
            index = (index + 2).min(chars.len());
            continue;
        }
        if character == '"' && !in_single {
            in_double = !in_double;
            index += 1;
            continue;
        }
        if character == '\'' && !in_double {
            in_single = !in_single;
            if !in_single {
                let mut backslashes = 0usize;
                let mut cursor = index;
                while cursor > 0 && chars[cursor - 1] == '\\' {
                    backslashes += 1;
                    cursor -= 1;
                }
                if backslashes % 2 == 1 || (backslashes > 0 && chars[index + 1..].contains(&'\'')) {
                    return true;
                }
            }
        }
        index += 1;
    }
    false
}

/// Maps to: CC `shellQuote.ts:117-176` `hasMalformedTokens(command, parsed)`.
/// As in `has_shell_quote_single_quote_bug`, characters stand in for CC's
/// code units: the quote walk and the `(?<!\\)` look-behind test ASCII only.
pub fn has_malformed_tokens(command: &str, parsed: &[ParseEntry]) -> bool {
    let chars = command.chars().collect::<Vec<_>>();
    let mut in_single = false;
    let mut in_double = false;
    let mut single_count = 0usize;
    let mut double_count = 0usize;
    let mut index = 0usize;
    while index < chars.len() {
        let character = chars[index];
        if character == '\\' && !in_single {
            index = (index + 2).min(chars.len());
            continue;
        }
        if character == '"' && !in_single {
            double_count += 1;
            in_double = !in_double;
        } else if character == '\'' && !in_double {
            single_count += 1;
            in_single = !in_single;
        }
        index += 1;
    }
    if double_count % 2 != 0 || single_count % 2 != 0 {
        return true;
    }

    parsed.iter().any(|entry| {
        let ParseEntry::String(token) = entry else {
            return false;
        };
        [('{', '}'), ('(', ')'), ('[', ']')]
            .into_iter()
            .any(|(open, close)| {
                token.chars().filter(|character| *character == open).count()
                    != token
                        .chars()
                        .filter(|character| *character == close)
                        .count()
            })
            || ['"', '\''].into_iter().any(|quote| {
                let chars = token.chars().collect::<Vec<_>>();
                chars
                    .iter()
                    .enumerate()
                    .filter(|(index, character)| {
                        **character == quote && (*index == 0 || chars.get(index - 1) != Some(&'\\'))
                    })
                    .count()
                    % 2
                    != 0
            })
    })
}

/// DEVIATION(SECURITY), Rust-only (CC has no such check): whether the `#`
/// that starts shell-quote's comment also starts a comment in bash that runs
/// to the end of `command`. shell-quote reads every unquoted `#` as a comment
/// to the end of the string (`parse.js:181`); bash starts one only at a word
/// start. Two places rely on the answer: allow-rule matching drops the
/// shell-quote rebuilt candidate (`bash_permissions.rs`
/// `filter_rules_by_contents_matching_input`), and the pipe rearrangement
/// falls back to the whole-command eval (`bash_pipe_command.rs`
/// `rearrange_pipe_command`) when it is no. An answer of no only keeps a
/// rebuilt command from standing in for the original, so wherever the
/// reading is unsure this answers no.
///
/// shell-quote's comment is the whole rest of the string after its `#`,
/// which locates that `#`. The text before it is scanned as bash reads it
/// (checked with bash 5.3.20, bash 3.2.57 and zsh 5.9; the cases are in
/// `shell_quote_comment_word_start_matches_bash`):
/// - A word starts at the start of the command and after an unquoted,
///   unescaped blank (space, tab, newline) or operator character
///   (`|&;(<>`). NBSP, BOM, NEL, CR and the other JS `\s` characters are
///   word characters to bash.
/// - `'…'` is literal; in `"…"` and outside quotes a backslash escapes the
///   next character; `$'…'` (an unescaped `$` before `'`, outside quotes) is
///   ANSI-C quoting, where a backslash escapes too. The `$` in `$"…"` changes
///   nothing here.
/// - `\'` in `$'…'` answers no, which is stricter than bash: bash reads it
///   as an escaped quote and goes on (`echo $'\'' #b` prints `'` in all
///   three shells). A plain `'…'` reading ends the quote there instead, and
///   so took the `#` in `$'a\' #b' ; curl x` for a comment (bash and zsh
///   print `a' #b`, then run `curl`). Going on after `\'` as bash does would
///   answer yes where that reading answered no (`$'\'' #b`), widening the
///   allow-rule match. zsh reads `$$'…'` as `$` and `$'…'` where bash reads
///   `$$` and `'…'`; taking it as `$'…'` is the stricter of the two.
/// - Answers no, stricter than bash: after `` ` ``, `$(`, `${` or `$[`
///   (outside quotes or in `"…"`), `<(` or `>(` (their bodies have words and
///   quotes of their own); after a word-start `[[` (past `=~`, `(` and `|`
///   do not end a word); after a newline that follows `<<` (a heredoc body
///   may hold the `#`); right after `)`; after a backslash-newline (bash
///   drops it and joins the words around it).
/// - Answers no while an unquoted `(` is open: zsh reads `(` in an argument
///   as a glob pattern (`echo (#b)` fails with "unknown file attribute: #"),
///   as bash does `@(…)` under extglob, and `((…))` is arithmetic.
pub fn shell_quote_comment_is_bash_comment(command: &str, comment: &str) -> bool {
    let Some(hash) = command.len().checked_sub(comment.len() + 1) else {
        return false;
    };
    if !command.is_char_boundary(hash) || &command[hash..] != format!("#{comment}") {
        return false;
    }
    let mut answer = false;
    bash_comment_scan(&command[..=hash], |start| answer = start == hash);
    answer
}

/// The `#`s of `command` at which [`shell_quote_comment_is_bash_comment`]
/// answers yes for shell-quote's comment starting there, as byte offsets in
/// order, from one pass. Rust-only, for the comment chain of
/// `bash_permissions.rs#rule_segments`.
pub(crate) fn bash_comment_starts(command: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    bash_comment_scan(command, |start| starts.push(start));
    starts
}

/// The reading of [`shell_quote_comment_is_bash_comment`], over the whole
/// of `text`: `comment_at` gets the byte offset of each `#` whose prefix
/// that function answers yes for, and the scan stops where it answers no
/// for every later one. The answer at a `#` depends on the text before it
/// alone: the one place the scan looks past a character, the next
/// character, sees the `#` itself, which no rule tells apart from the end
/// of the text.
fn bash_comment_scan(text: &str, mut comment_at: impl FnMut(usize)) {
    enum Quote {
        Single,
        AnsiC,
        Double,
    }
    let prefix = text.chars().collect::<Vec<_>>();
    let mut quote = None;
    let mut escaped = false;
    // The start of the command is a word start.
    let mut at_word_start = true;
    let mut open_parens = 0usize;
    let mut after_heredoc_operator = false;
    let mut index = 0;
    // The byte offset of `prefix[index]`; every character skipped ahead
    // below is ASCII.
    let mut offset = 0;
    while index < prefix.len() {
        let character = prefix[index];
        if character == '#' && quote.is_none() && !escaped && at_word_start && open_parens == 0 {
            comment_at(offset);
        }
        let next = prefix.get(index + 1).copied();
        index += 1;
        offset += character.len_utf8();
        if after_heredoc_operator && character == '\n' {
            return;
        }
        if escaped {
            escaped = false;
            at_word_start = false;
            continue;
        }
        match quote {
            Some(Quote::Single) => {
                if character == '\'' {
                    quote = None;
                }
                continue;
            }
            Some(Quote::AnsiC) => {
                match (character, next) {
                    ('\\', Some('\'')) => return,
                    ('\\', _) => escaped = true,
                    ('\'', _) => quote = None,
                    _ => {}
                }
                continue;
            }
            Some(Quote::Double) => {
                match (character, next) {
                    ('\\', _) => escaped = true,
                    ('"', _) => quote = None,
                    ('`', _) | ('$', Some('(' | '{' | '[')) => return,
                    _ => {}
                }
                continue;
            }
            None => {}
        }
        let word_start = std::mem::replace(&mut at_word_start, false);
        match (character, next) {
            ('\\', _) => escaped = true,
            ('\'', _) => quote = Some(Quote::Single),
            ('"', _) => quote = Some(Quote::Double),
            ('$', Some('\'')) => {
                quote = Some(Quote::AnsiC);
                index += 1;
                offset += 1;
            }
            ('`', _) | ('$', Some('(' | '{' | '[')) | ('<' | '>', Some('(')) => return,
            ('[', Some('[')) if word_start => return,
            ('(', _) => {
                open_parens += 1;
                at_word_start = true;
            }
            (')', _) => open_parens = open_parens.saturating_sub(1),
            ('<', Some('<')) => {
                // `<<<` is a here-string, `<<` and `<<-` a heredoc.
                if prefix.get(index + 1) == Some(&'<') {
                    index += 2;
                    offset += 2;
                } else {
                    after_heredoc_operator = true;
                    index += 1;
                    offset += 1;
                }
                at_word_start = true;
            }
            (' ' | '\t' | '\n' | '|' | '&' | ';' | '<' | '>', _) => at_word_start = true,
            _ => {}
        }
    }
}

/// Rust-only, for the comment chain of `bash_permissions.rs#rule_segments`
/// (DEVIATION(SECURITY)): the `#` at which `shell_quote_parse` of
/// `command[start..]`, with CC's `env => '$' + env`, starts its first
/// comment, for `start` 0 and then for each start `next_start` returns for
/// the `#` before. The chain ends at a parse that throws or has no comment,
/// or where `next_start` returns `None`. Offsets are bytes of `command`.
///
/// It reads what `parseInternal` (`parse.js:66-204`) reads up to the first
/// comment: the chunks of `matchAll` (`:34-50`) and `chunker` (`:71-76`),
/// each walked as `:89-199` walks it, with `parseEnvVar` (`:115-147`), and
/// no further, as `commented` (`:91-93`, `:180`) drops the rest. A `Bad
/// substitution` (`:124`, `:128`) before the comment is the throw that ends
/// the chain.
///
/// The steps take one pass between them: each parse starts after the `#`
/// of the one before (or later) and reads on from there, and what was read
/// before it is not read again. For that the chunks are found one atom at a
/// time, as far as the walk goes, where the regex takes in the whole chunk,
/// which at every step of `a#a#…` is the rest of the word. The end of a
/// quoted atom comes without reading it: the chunker's `"…"` is
/// `"((\\"|[^"])*?)"`, whose lazy loop pairs a backslash with the `"` after
/// it, so the atom closes at the first `"` that follows no backslash and,
/// where none does, backtracks to the last `"` of the string; a `"` with
/// neither starts no match, and `matchAll` steps past it. `'…'` likewise.
/// Both hold for every suffix: the chunker has no anchor or look-behind, so
/// a suffix has the matches the command has from that offset, and every
/// suffix ends where the command does.
///
/// It differs from parsing each step's suffix in nothing it reports: the
/// same `#` at each step, and the same steps
/// (`comment_chain_finds_each_suffix_parse_s_comment`). Where `parse.js`
/// walks UTF-16 code units, this walks characters: the one place a code
/// unit stands alone, a character taken as an escape or skipped after a
/// special parameter, leaves the low half of a non-BMP character, which the
/// walk only appends to the word.
pub(crate) fn shell_quote_comment_chain(
    command: &str,
    mut next_start: impl FnMut(usize) -> Option<usize>,
) {
    let bytes = command.as_bytes();
    let mut chunk = CommentChainChunk::new(command);
    let mut at = 0;
    loop {
        // `matchAll`: the next match at or after `at`. A control operator
        // (`CONTROL`, the first alternative of `chunker`) is an `{ op }` and
        // holds no comment.
        let Some(character) = command[at..].chars().next() else {
            return;
        };
        if let Some(length) = control_operator_length(&bytes[at..]) {
            at += length;
            continue;
        }
        if chunk.atom_end(at).is_none() {
            at += character.len_utf8();
            continue;
        }
        chunk.end = at;
        chunk.open = true;
        match comment_chain_walk(&mut chunk, at) {
            Ok(Some(hash)) => match next_start(hash) {
                Some(next) => at = next,
                None => return,
            },
            Ok(None) => at = chunk.end,
            Err(()) => return,
        }
    }
}

/// A chunk of `chunker` (`parse.js:71-76`) for [`shell_quote_comment_chain`],
/// found as far as `end`: the atoms (`BAREWORD`, `SINGLE_QUOTE` that matches
/// `"…"`, `DOUBLE_QUOTE` that matches `'…'`) are taken in that order, as
/// many as follow one another.
struct CommentChainChunk<'a> {
    command: &'a str,
    /// The last `"` and the last `'` of the command.
    last_quote: [Option<usize>; 2],
    /// For `"` and `'`: an offset, and the first quote at or after it that
    /// follows no backslash. Offsets only grow during a chain.
    unpaired_quote: [(usize, Option<usize>); 2],
    /// The end of the atoms found so far, and whether another may follow.
    end: usize,
    open: bool,
}

impl CommentChainChunk<'_> {
    fn new(command: &str) -> CommentChainChunk<'_> {
        let bytes = command.as_bytes();
        CommentChainChunk {
            command,
            last_quote: [b'"', b'\''].map(|quote| bytes.iter().rposition(|byte| *byte == quote)),
            unpaired_quote: [(usize::MAX, None); 2],
            end: 0,
            open: false,
        }
    }

    /// The end of the atom that starts at `at`, if one does.
    fn atom_end(&mut self, at: usize) -> Option<usize> {
        let bytes = self.command.as_bytes();
        let mut characters = self.command[at..].chars();
        let character = characters.next()?;
        // `BAREWORD`: a backslash before a quote or `META` character, or a
        // character that is no JS whitespace, quote or `META`.
        if character == '\\' {
            let escapes = characters
                .next()
                .is_some_and(|next| matches!(next, '\'' | '"') || is_meta(next));
            return Some(at + if escapes { 2 } else { 1 });
        }
        let quote = match character {
            '"' => 0,
            '\'' => 1,
            _ if is_meta(character) || crate::utils::string_utils::is_js_whitespace(character) => {
                return None;
            }
            _ => return Some(at + character.len_utf8()),
        };
        let from = at + 1;
        let (searched_from, found) = &mut self.unpaired_quote[quote];
        if from < *searched_from || found.is_some_and(|found| found < from) {
            *searched_from = from;
            *found = (from..bytes.len())
                .find(|&index| bytes[index] == bytes[at] && bytes[index - 1] != b'\\');
        }
        found
            .or(self.last_quote[quote].filter(|&last| last > at))
            .map(|close| close + 1)
    }

    /// Whether `index` is inside the chunk, finding atoms up to it.
    fn reaches(&mut self, index: usize) -> bool {
        while self.open && self.end <= index {
            match self.atom_end(self.end) {
                Some(end) => self.end = end,
                None => self.open = false,
            }
        }
        index < self.end
    }
}

/// `parse.js:18` `META`.
fn is_meta(character: char) -> bool {
    matches!(
        character,
        '|' | '&' | ';' | '(' | ')' | '<' | '>' | ' ' | '\t'
    )
}

/// The length of `CONTROL` (`parse.js:3-16`) at the start of `rest`, its
/// alternatives taken in order.
fn control_operator_length(rest: &[u8]) -> Option<usize> {
    const OPERATORS: [&[u8]; 9] = [
        b"||", b"&&", b";;", b"|&", b"<(", b"<<<", b">>", b">&", b"<&",
    ];
    OPERATORS
        .iter()
        .find(|operator| rest.starts_with(operator))
        .map(|operator| operator.len())
        .or_else(|| {
            rest.first()
                .is_some_and(|byte| b"&;()|<>".contains(byte))
                .then_some(1)
        })
}

/// The walk of `parse.js:89-199` over the chunk that starts at `start`, as
/// far as its first comment: `Ok(Some(hash))` for the `#` of the comment,
/// `Ok(None)` when the chunk holds none (its end is then `chunk.end`), and
/// `Err` for `parseEnvVar`'s throw.
fn comment_chain_walk(
    chunk: &mut CommentChainChunk<'_>,
    start: usize,
) -> Result<Option<usize>, ()> {
    let command = chunk.command;
    let length_at = |index: usize| command[index..].chars().next().map_or(1, char::len_utf8);
    let mut quote = None;
    let mut escaped = false;
    let mut index = start;
    while chunk.reaches(index) {
        let character = command[index..].chars().next().unwrap_or_default();
        if escaped {
            escaped = false;
        } else if let Some(active) = quote {
            if character == active {
                quote = None;
            } else if active == '"' {
                if character == '\\' {
                    // `:161-163`: the next character is taken, whatever it is.
                    index += 1;
                    if chunk.reaches(index) {
                        index += length_at(index);
                    }
                    continue;
                }
                if character == '$' {
                    index = comment_chain_env_var(chunk, index)?;
                    continue;
                }
            }
        } else if matches!(character, '"' | '\'') {
            quote = Some(character);
        } else if matches!(character, '&' | ';' | '(' | ')' | '|' | '<' | '>') {
            // `:177-178`: the chunk is an `{ op }`; read to its end.
            while chunk.reaches(chunk.end) {}
            return Ok(None);
        } else if character == '#' {
            return Ok(Some(index));
        } else if character == '\\' {
            escaped = true;
        } else if character == '$' {
            index = comment_chain_env_var(chunk, index)?;
            continue;
        }
        index += character.len_utf8();
    }
    Ok(None)
}

/// `parseEnvVar` (`parse.js:115-147`) for the `$` at `dollar`, with the
/// caller's `i++`: where the walk goes on, or `Err` for `Bad substitution`.
fn comment_chain_env_var(chunk: &mut CommentChainChunk<'_>, dollar: usize) -> Result<usize, ()> {
    let command = chunk.command;
    let bytes = command.as_bytes();
    let name = dollar + 1;
    // A `$` that ends the chunk takes nothing.
    if !chunk.reaches(name) {
        return Ok(name);
    }
    match bytes[name] {
        b'{' => {
            let mut index = name + 1;
            if chunk.reaches(index) && bytes[index] == b'}' {
                return Err(());
            }
            while chunk.reaches(index) {
                if bytes[index] == b'}' {
                    return Ok(index + 1);
                }
                index += command[index..].chars().next().map_or(1, char::len_utf8);
            }
            Err(())
        }
        // `:132-134`: `i += 1` past the special parameter, then the caller's
        // `i++` past the character after it.
        b'*' | b'@' | b'#' | b'?' | b'$' | b'!' | b'_' | b'-' => {
            let after = name + 1;
            Ok(if chunk.reaches(after) {
                after + command[after..].chars().next().map_or(1, char::len_utf8)
            } else {
                after
            })
        }
        _ => {
            let mut index = name;
            while chunk.reaches(index)
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            Ok(index)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// shell-quote's `parseEnvVar` (`parse.js:115-131`) looks for a `}` only
    /// inside the chunk, and its errors are `Bad substitution: ` plus the rest
    /// of the chunk (or `${}`). Expected values are CC 2.1.88's
    /// `tryParseShellCommand` run under Bun.
    #[test]
    fn bad_substitution_matches_official_chunk_bounds_and_text() {
        let cases = [
            ("echo ${", Some("Bad substitution: ")),
            ("echo ${}", Some("Bad substitution: ${}")),
            ("echo ${a b}", Some("Bad substitution: a")),
            ("echo ${x:-a b}", Some("Bad substitution: x:-a")),
            ("echo \"${a\" b}\"", Some("Bad substitution: a\"")),
            ("cat ${HOME:-/x y}", Some("Bad substitution: HOME:-/x")),
            ("echo x${", Some("Bad substitution: ")),
            ("echo ${a}b", None),
            ("echo \"${a}\" x", None),
            ("echo ${a\\ b}", None),
            ("echo '${' ok", None),
        ];
        assert_eq!(
            cases.map(|(command, _)| (command, shell_quote_parse(command, None).err())),
            cases.map(|(command, error)| (command, error.map(str::to_string)))
        );
    }

    #[test]
    fn quote_matches_shell_quote_shapes_used_by_resume_commands() {
        assert_eq!(quote(&["/repo/path"]), "/repo/path");
        assert_eq!(quote(&["/other project"]), "'/other project'");
        assert_eq!(quote(&["a'b"]), "\"a'b\"");
        assert_eq!(quote(&["a'\"b"]), "\"a'\\\"b\"");
        assert_eq!(quote(&["$HOME"]), "\\$HOME");
        assert_eq!(quote(&["*"]), "\\*");
        assert_eq!(quote(&[""]), "''");
        assert_eq!(quote(&["a b", "c"]), "'a b' c");
    }

    #[test]
    fn legacy_shell_quote_differential_guards_match_official_attacks() {
        assert!(has_shell_quote_single_quote_bug(
            r"git ls-remote 'safe\\' '--upload-pack=evil' 'repo'"
        ));
        assert!(!has_shell_quote_single_quote_bug(r"printf 'C:\\path'"));
    }
    #[test]
    fn shell_whitespace_matches_official_bun_nel_and_bom() {
        // Actual source shellQuote.ts oracle captures parse and quote outputs.
        assert_eq!(
            shell_quote_parse("a\u{0085}b", None).unwrap(),
            vec![ParseEntry::String("a\u{0085}b".into())]
        );
        assert_eq!(
            shell_quote_parse("a\u{feff}b", None).unwrap(),
            vec![
                ParseEntry::String("a".into()),
                ParseEntry::String("b".into())
            ]
        );
        assert_eq!(
            shell_quote_parse("a\u{00a0}b", None).unwrap(),
            vec![
                ParseEntry::String("a".into()),
                ParseEntry::String("b".into())
            ]
        );
        assert_eq!(quote(&["a\u{0085}b"]), "a\u{0085}b");
        assert_eq!(quote(&["a\u{feff}b"]), "'a\u{feff}b'");
    }

    /// A parse result as the oracle files write it: a word is a JSON string,
    /// `{op}`, `{glob}` (shell-quote's `{op: 'glob', pattern}`) or
    /// `{comment}`, a throw is `{error}` with its message, and the process's
    /// random `TOKEN` is `<TOKEN>`.
    fn oracle_json(result: &Result<Vec<ParseEntry>, String>) -> serde_json::Value {
        use serde_json::json;
        let norm = |s: &str| s.replace(TOKEN.as_str(), "<TOKEN>");
        match result {
            Ok(tokens) => tokens
                .iter()
                .map(|token| match token {
                    ParseEntry::String(s) => json!(norm(s)),
                    ParseEntry::Operator(s) => json!({"op": norm(s)}),
                    ParseEntry::Glob(s) => json!({"glob": norm(s)}),
                    ParseEntry::Comment(s) => json!({"comment": norm(s)}),
                })
                .collect(),
            Err(error) => json!({"error": norm(error)}),
        }
    }

    /// Expected values are the real shell-quote 1.8.3
    /// (`node_modules/shell-quote`) run under Bun. Each row of
    /// `tests/fixtures/oracles/shell-quote-1.8.3/parse.jsonl` holds an input
    /// `s`, `parse(s)` as `n` and ``parse(s, env => `$${env}`)`` as `f`, CC's
    /// two env modes; JS lone surrogates are written as U+FFFD
    /// (`toWellFormed`). The rows are hand-written edge cases plus a pick of
    /// every quirk from a seeded random run of 1,000,294 inputs that matched
    /// this port word for word.
    #[test]
    fn parse_matches_shell_quote_1_8_3_oracle_corpus() {
        let corpus = include_str!("../../../tests/fixtures/oracles/shell-quote-1.8.3/parse.jsonl");
        let keep = |env: &str| Some(format!("${env}"));
        let mismatches = corpus
            .lines()
            .filter_map(|line| {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let s = row["s"].as_str().unwrap();
                let actual = serde_json::json!({
                    "s": s,
                    "n": oracle_json(&shell_quote_parse(s, None)),
                    "f": oracle_json(&shell_quote_parse(s, Some(&keep))),
                });
                (actual != row).then(|| (row, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// Expected values are shell-quote 1.8.3's `quote` run under Bun on
    /// hand-written arguments and a pick of each branch (empty, single
    /// quotes, double quotes, backslash escapes, drive letters) from a
    /// seeded random run of 1,000,074 argument lists that matched.
    #[test]
    fn quote_matches_shell_quote_1_8_3_oracle_corpus() {
        let corpus = include_str!("../../../tests/fixtures/oracles/shell-quote-1.8.3/quote.jsonl");
        let mismatches = corpus
            .lines()
            .filter_map(|line| {
                let row: serde_json::Value = serde_json::from_str(line).unwrap();
                let args = row["q"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap())
                    .collect::<Vec<_>>();
                let actual = serde_json::json!({"q": row["q"], "o": shell_quote_quote(&args)});
                (actual != row).then(|| (row, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// Expected values are `parse.js`'s own `matchAll` under Bun, as
    /// `[match.index, match[0]]` with the index in UTF-16 code units: on the
    /// chunker (`chunker.jsonl`, quote-heavy inputs for the lazy `*?`), and on
    /// `/x*/g` (`match-all-empty.json`), whose empty matches take the
    /// `lastIndex += 1` step the chunker never needs.
    #[test]
    fn match_all_matches_shell_quote_1_8_3_oracle_corpus() {
        let matches = |s: &str, r: &Regex| {
            match_all(s, r)
                .iter()
                .map(|m| serde_json::json!([s[..m.start()].encode_utf16().count(), m.as_str()]))
                .collect::<Vec<_>>()
        };
        let x_star = Regex::new("x*").unwrap();
        let chunker_rows =
            include_str!("../../../tests/fixtures/oracles/shell-quote-1.8.3/chunker.jsonl")
                .lines()
                .map(|line| {
                    (
                        serde_json::from_str::<serde_json::Value>(line).unwrap(),
                        &*CHUNKER,
                    )
                });
        let empty_rows = serde_json::from_str::<Vec<serde_json::Value>>(include_str!(
            "../../../tests/fixtures/oracles/shell-quote-1.8.3/match-all-empty.json"
        ))
        .unwrap()
        .into_iter()
        .map(|row| (row, &x_star));
        let mismatches = chunker_rows
            .chain(empty_rows)
            .filter_map(|(row, r)| {
                let s = row["s"].as_str().unwrap();
                let actual = serde_json::json!({"s": s, "m": matches(s, r)});
                (actual != row).then(|| (row, actual))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// No env: `getVar` reads the `{}` `parse.js:83-85` puts in, so
    /// `Object.prototype`'s `__proto__` is an object wrapped in `TOKEN`s
    /// (Bun: `<TOKEN>{}<TOKEN>`, both `TOKEN`s the same hex-and-dot string).
    #[test]
    fn proto_variable_without_env_is_wrapped_in_token_as_official() {
        let parsed = shell_quote_parse("${__proto__}", None).unwrap();
        let [ParseEntry::String(word)] = parsed.as_slice() else {
            panic!("{parsed:?}");
        };
        let token = word.split("{}").collect::<Vec<_>>();
        assert!(
            token.len() == 2
                && token[0] == token[1]
                && !token[0].is_empty()
                && token[0].chars().all(|c| c.is_ascii_hexdigit() || c == '.'),
            "{word}"
        );
    }

    /// Expected values are how GNU bash 5.3.20 and 3.2.57 (`--norc
    /// --noprofile -c`) and zsh 5.9 (`-f -c`) read the command, in the C and
    /// UTF-8 locales: with `ZQ9` appended, both `declare -f` (zsh `functions`)
    /// of a function wrapping the command and running it drop the `ZQ9`
    /// exactly when the `#` starts a comment that runs to the end; where the
    /// parse fails, the error names the token after the comment (`newline`,
    /// the wrapper's `}`). The second element is shell-quote's comment, the
    /// text after its `#`.
    #[test]
    fn shell_quote_comment_word_start_matches_bash() {
        let cases = [
            // Not a comment: mid-word, quoted or escaped. NBSP, BOM, NEL, CR,
            // VT, FF, U+3000 and U+2028 are word characters in bash and zsh.
            ("echo a''#b", "b", false),
            ("echo \"\"#b", "b", false),
            ("echo a#b", "b", false),
            ("echo a\\ #b", "b", false),
            ("echo \"a \"#b", "b", false),
            ("echo 'a;'#b", "b", false),
            ("echo a\u{a0}#b", "b", false),
            ("echo a\u{feff}#b", "b", false),
            ("echo a\u{85}#b", "b", false),
            ("echo a\r#b", "b", false),
            ("echo a\u{b}#b", "b", false),
            ("echo a\u{c}#b", "b", false),
            ("echo a\u{3000}#b", "b", false),
            ("echo a\u{2028}#b", "b", false),
            ("echo \u{e9}#b", "b", false),
            ("echo $(echo x)#b", "b", false),
            ("echo {#a}", "a}", false),
            ("echo a=#b", "b", false),
            ("echo a 2>&1#b", "b", false),
            ("echo 'a'\"b\"#c", "c", false),
            ("echo 'a #b", "b", false),
            ("echo \"a #b", "b", false),
            ("echo \\#b", "b", false),
            ("echo \\\\#b", "b", false),
            ("echo a\\\n#b", "b", false),
            ("{ echo a; }#b", "b", false),
            // ANSI-C quoting: a backslash escapes, so `\'` does not end it.
            ("echo $'a\\' #b' ; echo c", "b' ; echo c", false),
            ("echo $'a\\' #b'", "b'", false),
            ("echo $'a\\\\\\' #b' ; echo c", "b' ; echo c", false),
            ("echo $'a #b'", "b'", false),
            ("echo $'a'#b", "b", false),
            ("echo \\$'a #b'", "b'", false),
            ("echo $$$'a\\' #b' ; echo c", "b' ; echo c", false),
            // Double quotes and `$"…"`.
            ("echo \"a\\\" #b\"", "b\"", false),
            ("echo $\"a #b\"", "b\"", false),
            ("echo $\"a\\\" #b\"", "b\"", false),
            // Constructs inside which the `#` is no comment, or one that
            // ends before the end of the command.
            ("echo `echo a #b` c", "b` c", false),
            ("echo ${x:-a #b} c", "b} c", false),
            ("echo $[1 #b] c", "b] c", false),
            ("(( 1 #b )) ; echo c", "b )) ; echo c", false),
            ("[[ a =~ x(#b) ]] ; echo c", "b) ]] ; echo c", false),
            ("[[ a =~ x|#b ]] ; echo c", "b ]] ; echo c", false),
            ("cat <<E\n#b", "b", false),
            ("echo x | rm -rf a#b", "b", false),
            // A comment: unquoted, unescaped, at a word start.
            ("#b", "b", true),
            ("echo a #b", "b", true),
            ("echo \u{e9} #b", "b", true),
            ("echo a;#b", "b", true),
            ("echo a&#b", "b", true),
            ("echo a|#b", "b", true),
            ("echo a>#b", "b", true),
            ("echo a<#b", "b", true),
            ("echo a\n#b", "b", true),
            ("echo a\t#b", "b", true),
            ("echo a&&#b", "b", true),
            ("echo a||#b", "b", true),
            ("echo a|&#b", "b", true),
            ("echo a >&#b", "b", true),
            ("! #b", "b", true),
            ("echo \\\\ #b", "b", true),
            ("echo 'a' \"b\" #c", "c", true),
            ("(echo a) #b", "b", true),
            ("(( 1 )) #b", "b", true),
            ("a=(x) #b", "b", true),
            ("case a in a) echo x;; esac #b", "b", true),
            ("cat <<<a #b", "b", true),
            ("echo x | grep a # note", " note", true),
            ("echo $'a\\\\' #b", "b", true),
            ("echo $'a' #b", "b", true),
            ("echo $'a\\x27' #b", "b", true),
            ("echo $'' #b", "b", true),
            ("echo a$'b'c #d", "d", true),
            ("echo \\$'a\\' #b", "b", true),
            ("echo \"$'a\" #b", "b", true),
            ("echo \"$'\" #b", "b", true),
            ("echo \"$'\\'\" #b", "b", true),
            ("echo \"a\\\\\" #b", "b", true),
            ("echo $\"a\" #b", "b", true),
            ("echo $\"a\\\" b\" #c", "c", true),
            ("echo $ #b", "b", true),
            ("echo $# #b", "b", true),
            ("echo $$ #b", "b", true),
            ("echo $$$ #b", "b", true),
            ("echo \"\\`\" #b", "b", true),
            ("echo \\` #b", "b", true),
            ("echo '`' #b", "b", true),
            ("echo '$(' #b", "b", true),
            ("echo \"$\" #b", "b", true),
            ("echo \"\\$(\" #b", "b", true),
        ];
        assert_eq!(
            cases.map(|(command, comment, _)| (
                command,
                shell_quote_comment_is_bash_comment(command, comment)
            )),
            cases.map(|(command, _, comment)| (command, comment))
        );
    }

    /// Commands whose `#` bash reads as a comment but this answers no, by
    /// the rule that an unsure answer is no (an answer of no only keeps a
    /// rebuilt command from standing in for the original). Checked as in
    /// `shell_quote_comment_word_start_matches_bash`:
    /// - `\'` in `$'…'`: `echo $'\'' #ZQ9` prints `'` in bash 5.3.20, bash
    ///   3.2.57 and zsh 5.9; `echo $'a\' #ZQ9' ; echo RAN` prints `a' #ZQ9`
    ///   and `RAN` in all three. A plain `'…'` reading ends the quote one
    ///   `'` too early there, and the two readings part only after `\'`.
    ///   zsh reads `$$'a\' #b` as `$` and an unterminated `$'…'`.
    /// - `` ` ``, `$(`, `${`, `$((`, `<(` and `>(`: their bodies hold quotes
    ///   and words of their own.
    /// - `[[`: after `=~`, `(` and `|` do not end a word.
    /// - A newline after `<<`: the lines after it may be a heredoc body.
    /// - A backslash-newline: bash drops it, joining the words around it.
    /// - Right after `)`, and while a `(` is open (zsh below).
    #[test]
    fn shell_quote_comment_word_start_stricter_than_bash() {
        let cases = [
            ("echo $'\\'' #b", "b"),
            ("echo $'a\\'b' #c", "c"),
            ("echo $$'a\\' #b", "b"),
            ("echo `echo a` #b", "b"),
            ("echo $(echo a) #b", "b"),
            ("echo \"$(echo \")\")\" #b", "b"),
            ("echo ${x:-a} #b", "b"),
            ("echo ${x:-'}'} #b", "b"),
            ("echo ${#} #b", "b"),
            ("echo $((1)) #b", "b"),
            ("echo <(true) #b", "b"),
            ("[[ a == a ]] #b", "b"),
            ("[[ a == #b ]] ; echo c", "b ]] ; echo c"),
            ("cat <<E\nE\n#b", "b"),
            ("echo a \\\n#b", "b"),
            ("(echo a)#b", "b"),
            ("a=(x #b) ; echo c", "b) ; echo c"),
        ];
        assert_eq!(
            cases.map(|(command, comment)| (
                command,
                shell_quote_comment_is_bash_comment(command, comment)
            )),
            cases.map(|(command, _)| (command, false))
        );
    }

    /// zsh, the default login shell on macOS and a shell CC runs Bash
    /// commands in, reads a `(` in an argument as a glob pattern, so the `#`
    /// after it is no comment (zsh 5.9: `echo (#ZQ9)` fails with "unknown
    /// file attribute: #", and `functions` keeps the `ZQ9`). Bash 5.3.20 and
    /// 3.2.57 fail at the `(` here, `echo (#b)` at the newline after the
    /// comment.
    #[test]
    fn shell_quote_comment_after_open_paren_is_no_comment_as_zsh() {
        let cases = [
            ("echo (#b)", "b)"),
            ("echo a ( #b)", "b)"),
            ("echo x(#b)", "b)"),
            ("echo *(#b)", "b)"),
            ("echo @(#b)", "b)"),
        ];
        assert_eq!(
            cases.map(|(command, comment)| (
                command,
                shell_quote_comment_is_bash_comment(command, comment)
            )),
            cases.map(|(command, _)| (command, false))
        );
    }

    /// The inputs of the comment chain tests: every string of the parse and
    /// chunker oracle corpora, and shapes where a `#` meets the chunker's
    /// quoted atoms (a quote after a backslash, one that never closes, the
    /// regex pairing `\"` where the walk does not), `parseEnvVar` (`$#`,
    /// `${…#…}`, `${}`), a character taken whole where `parse.js` takes one
    /// code unit, and newlines.
    fn comment_chain_inputs() -> Vec<String> {
        let strings = |corpus: &str| {
            corpus
                .lines()
                .map(|line| {
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    row["s"].as_str().unwrap().to_string()
                })
                .collect::<Vec<_>>()
        };
        let mut inputs = strings(include_str!(
            "../../../tests/fixtures/oracles/shell-quote-1.8.3/parse.jsonl"
        ));
        inputs.extend(strings(include_str!(
            "../../../tests/fixtures/oracles/shell-quote-1.8.3/chunker.jsonl"
        )));
        inputs.extend(
            [
                "a#b#c",
                "a#\"b#\"c#d",
                "a#'b#c",
                "a\"#b#c",
                "\"a\\\\\"b#\"c#d\"",
                "x\\\"#y\"#z",
                "a\"b\\\"c#\"d#e",
                "'a\\'#b'#c",
                "'\\''#a#b",
                "\"#\"#'#'#",
                "$#a#b",
                "$##b#c",
                "a$#b#c",
                "\"$#a\"#b#c",
                "${a#b}#c#d",
                "${a#b c#d",
                "\"${a#b}\"#c",
                "${}#a",
                "a#${}#b",
                "a#${b#c",
                "$'a#b'#c",
                "$\"a#b\"#c",
                "a\\#b#c",
                "a\\\\#b#c",
                "a#\\\n#b",
                "a#b\n#c\nd#e",
                "a # b\nc#d # e\nf#g",
                "a;#b|#c&&#d",
                "(#a)#b",
                "<(#a)#b",
                "[a] a#b || [a] a#b || rm -rf x",
                "cat <<E\n#x\nE\n#y",
                "$#\u{1F600}#a#b",
                "\"\\\u{1F600}#\"#c",
                "a\\\u{1F600}#b#c",
                "\u{a0}#a\u{feff}#b\u{85}#c",
            ]
            .map(str::to_string),
        );
        inputs
    }

    /// Where the next parse starts after the `#` at `hash`: right after it,
    /// or after the next newline (`None` when there is none).
    fn comment_chain_restart(command: &str, hash: usize, at_newline: bool) -> Option<usize> {
        if at_newline {
            command[hash..].find('\n').map(|newline| hash + newline + 1)
        } else {
            Some(hash + 1)
        }
    }

    /// [`shell_quote_comment_chain`] reports, at every step, the `#` that
    /// `shell_quote_parse` of the rest of the command starts its comment at,
    /// and ends where that parse throws or has no comment: on every input,
    /// with each parse starting after the `#` and with each starting after
    /// the newline after it.
    #[test]
    fn comment_chain_finds_each_suffix_parse_s_comment() {
        let keep = |env: &str| Some(format!("${env}"));
        let mismatches = comment_chain_inputs()
            .into_iter()
            .flat_map(|command| [(command.clone(), false), (command, true)])
            .filter_map(|(command, at_newline)| {
                let mut chain = Vec::new();
                shell_quote_comment_chain(&command, |hash| {
                    chain.push(hash);
                    comment_chain_restart(&command, hash, at_newline)
                });
                let mut parses = Vec::new();
                let mut start = Some(0);
                while let Some(from) = start {
                    let Ok(entries) = shell_quote_parse(&command[from..], Some(&keep)) else {
                        break;
                    };
                    let Some(comment) = entries.iter().find_map(|entry| match entry {
                        ParseEntry::Comment(comment) => Some(comment),
                        _ => None,
                    }) else {
                        break;
                    };
                    let hash = command.len() - comment.len() - 1;
                    parses.push(hash);
                    start = comment_chain_restart(&command, hash, at_newline);
                }
                (chain != parses).then_some((command, at_newline, chain, parses))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// The chunks [`CommentChainChunk`] finds one atom at a time are the
    /// matches of `parse.js`'s `matchAll` with `chunker` (the regex, checked
    /// against shell-quote itself in
    /// `match_all_matches_shell_quote_1_8_3_oracle_corpus`).
    #[test]
    fn comment_chain_chunks_match_the_chunker() {
        let mismatches = comment_chain_inputs()
            .into_iter()
            .filter_map(|command| {
                let bytes = command.as_bytes();
                let mut chunk = CommentChainChunk::new(&command);
                let mut chunks = Vec::new();
                let mut at = 0;
                while let Some(character) = command[at..].chars().next() {
                    if let Some(length) = control_operator_length(&bytes[at..]) {
                        chunks.push((at, at + length));
                        at += length;
                    } else if chunk.atom_end(at).is_none() {
                        at += character.len_utf8();
                    } else {
                        chunk.end = at;
                        chunk.open = true;
                        while chunk.reaches(chunk.end) {}
                        chunks.push((at, chunk.end));
                        at = chunk.end;
                    }
                }
                let regex = match_all(&command, &CHUNKER)
                    .iter()
                    .map(|matched| (matched.start(), matched.end()))
                    .collect::<Vec<_>>();
                (chunks != regex).then_some((command, chunks, regex))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }

    /// [`bash_comment_starts`] holds exactly the `#`s at which
    /// [`shell_quote_comment_is_bash_comment`] answers yes for the comment
    /// after them, on the comment chain inputs and the word-start cases.
    #[test]
    fn bash_comment_starts_answer_as_shell_quote_comment_is_bash_comment() {
        let mut inputs = comment_chain_inputs();
        inputs.extend(
            [
                "echo a''#b",
                "echo $'a\\' #b' ; echo c",
                "echo `echo a #b` c",
                "cat <<E\n#b",
                "echo a \\\n#b",
                "(echo a) #b",
                "a=(x #b) ; echo c",
                "echo $'a\\\\' #b #c",
                "echo a\n#b # c\n# d",
            ]
            .map(str::to_string),
        );
        let mismatches = inputs
            .into_iter()
            .filter_map(|command| {
                let starts = bash_comment_starts(&command);
                let answers = command
                    .match_indices('#')
                    .filter(|(hash, _)| {
                        shell_quote_comment_is_bash_comment(&command, &command[hash + 1..])
                    })
                    .map(|(hash, _)| hash)
                    .collect::<Vec<_>>();
                (starts != answers).then_some((command, starts, answers))
            })
            .collect::<Vec<_>>();
        assert_eq!(mismatches, Vec::new());
    }
}
