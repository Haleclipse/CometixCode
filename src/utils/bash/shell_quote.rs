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
}
